use std::{
    collections::{BTreeSet, HashMap},
    fs,
    io::{self, Read},
    path::Path,
    sync::{
        Arc, Condvar, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use cleansync_api::{
    CancellationToken, CompareOptions, Comparison, CopyBackend, CopyConcurrency, CopyOptions,
    DeviceBudget, DeviceClass, ErrorCode, FilterOptions, Filters, FolderPair, OsCopyBackend,
    Performance, PlanOptions, Profile, ResourceLimits, RunRequest, STAGING_PREFIX, Safety,
    StagedFile, SyncError, SyncMode, VolumeIdentity, cleanup_staging_files, execute_copies,
};

fn write_at(path: &Path, data: &[u8], secs: u64) {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).unwrap();
    }
    fs::write(path, data).unwrap();
    fs::File::options()
        .write(true)
        .open(path)
        .unwrap()
        .set_modified(UNIX_EPOCH + Duration::from_secs(secs))
        .unwrap();
}

fn plan_for(base: &Path, left: &Path, right: &Path, verify: bool) -> cleansync_api::Plan {
    let profile = Profile {
        name: "copy-test".into(),
        folders: vec![FolderPair::new(left, right)],
        mode: SyncMode::Update,
        comparison: Comparison::TimeAndSize,
        filters: Filters::default(),
        safety: Safety {
            verify_after_copy: verify,
            ..Safety::default()
        },
        performance: Performance::default(),
        custom_rules: None,
    };
    let cancel = CancellationToken::default();
    let scan = RunRequest {
        profile,
        excluded_pairs: BTreeSet::new(),
    }
    .scan(base, &FilterOptions::default(), &cancel, |_| {})
    .unwrap();
    let report = scan
        .compare(CompareOptions::default(), &cancel, |_| {})
        .unwrap();
    report.plan(PlanOptions::default()).unwrap()
}

fn has_staging_files(dir: &Path) -> bool {
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        let Ok(entries) = fs::read_dir(&d) else {
            continue;
        };
        for entry in entries.flatten() {
            let p = entry.path();
            if p.is_dir() {
                stack.push(p);
            } else if p
                .file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.starts_with(STAGING_PREFIX))
            {
                return true;
            }
        }
    }
    false
}

#[derive(Clone, Debug)]
enum Fault {
    None,
    DiskFullOnWrite,
    QuotaOnWrite,
    FlushError,
    CorruptVerify,
    RenameLocked,
    TransientWriteOnce,
    SwapVolumeBeforeReplace,
    CancelMidWrite(CancellationToken),
}

struct FaultBackend {
    inner: OsCopyBackend,
    fault: Fault,
    available_override: Option<u64>,
    volume_override: Mutex<Option<VolumeIdentity>>,
    peak_copies: Arc<AtomicUsize>,
    delay: Duration,
}

impl FaultBackend {
    fn new(fault: Fault) -> Self {
        Self {
            inner: OsCopyBackend,
            fault,
            available_override: None,
            volume_override: Mutex::new(None),
            peak_copies: Arc::new(AtomicUsize::new(0)),
            delay: Duration::ZERO,
        }
    }
}

struct FaultStaged {
    inner: Box<dyn StagedFile>,
    fault: Fault,
    attempts: Arc<AtomicUsize>,
    active: Arc<AtomicUsize>,
    peak: Arc<AtomicUsize>,
    delay: Duration,
}

impl StagedFile for FaultStaged {
    fn path(&self) -> &Path {
        self.inner.path()
    }

    fn write_all(&mut self, buf: &[u8]) -> io::Result<()> {
        // Finished files stay open until their group commits, so count writes.
        let now = self.active.fetch_add(1, Ordering::AcqRel) + 1;
        self.peak.fetch_max(now, Ordering::AcqRel);
        std::thread::sleep(self.delay);
        self.active.fetch_sub(1, Ordering::AcqRel);
        match &self.fault {
            Fault::DiskFullOnWrite => {
                return Err(io::Error::new(io::ErrorKind::StorageFull, "disk full"));
            }
            Fault::QuotaOnWrite => {
                return Err(io::Error::new(
                    io::ErrorKind::QuotaExceeded,
                    "quota exceeded",
                ));
            }
            Fault::TransientWriteOnce => {
                if self.attempts.fetch_add(1, Ordering::AcqRel) == 0 {
                    return Err(io::Error::new(io::ErrorKind::Interrupted, "interrupted"));
                }
            }
            Fault::CancelMidWrite(token) => {
                token.cancel();
                self.inner.write_all(buf)?;
                return Ok(());
            }
            _ => {}
        }
        self.inner.write_all(buf)
    }

    fn flush_and_sync(&mut self) -> io::Result<()> {
        if matches!(self.fault, Fault::FlushError) {
            return Err(io::Error::other("flush failed"));
        }
        self.inner.flush_and_sync()
    }

    fn set_modified(&mut self, mtime: SystemTime) -> io::Result<()> {
        self.inner.set_modified(mtime)
    }
}

struct SharedFaultBackend {
    inner: FaultBackend,
    attempts: Arc<AtomicUsize>,
    active: Arc<AtomicUsize>,
}

impl SharedFaultBackend {
    fn new(fault: Fault) -> Self {
        Self {
            inner: FaultBackend::new(fault),
            attempts: Arc::new(AtomicUsize::new(0)),
            active: Arc::new(AtomicUsize::new(0)),
        }
    }
}

impl CopyBackend for SharedFaultBackend {
    fn volume_identity(&self, root: &Path) -> Result<VolumeIdentity, SyncError> {
        if let Some(v) = self.inner.volume_override.lock().unwrap().clone() {
            return Ok(v);
        }
        self.inner.inner.volume_identity(root)
    }

    fn available_space(&self, dir: &Path) -> Result<Option<u64>, SyncError> {
        if let Some(bytes) = self.inner.available_override {
            return Ok(Some(bytes));
        }
        self.inner.inner.available_space(dir)
    }

    fn create_dir_all(&self, path: &Path) -> io::Result<()> {
        self.inner.inner.create_dir_all(path)
    }

    fn open_read(&self, path: &Path) -> io::Result<Box<dyn Read + Send>> {
        self.inner.inner.open_read(path)
    }

    fn read_modified(&self, path: &Path) -> io::Result<Option<SystemTime>> {
        self.inner.inner.read_modified(path)
    }

    fn create_staged(&self, target_dir: &Path) -> io::Result<Box<dyn StagedFile>> {
        let staged = self.inner.inner.create_staged(target_dir)?;
        Ok(Box::new(FaultStaged {
            inner: staged,
            fault: self.inner.fault.clone(),
            attempts: self.attempts.clone(),
            active: self.active.clone(),
            peak: self.inner.peak_copies.clone(),
            delay: self.inner.delay,
        }))
    }

    fn verify_staged(
        &self,
        staged_path: &Path,
        expected_blake3: &[u8; 32],
        cancel: &CancellationToken,
    ) -> Result<(), SyncError> {
        if matches!(self.inner.fault, Fault::SwapVolumeBeforeReplace) {
            *self.inner.volume_override.lock().unwrap() =
                Some(VolumeIdentity("swapped-volume".into()));
        }
        if matches!(self.inner.fault, Fault::CorruptVerify) {
            let mut corrupted = *expected_blake3;
            corrupted[0] ^= 0xff;
            return self
                .inner
                .inner
                .verify_staged(staged_path, &corrupted, cancel);
        }
        self.inner
            .inner
            .verify_staged(staged_path, expected_blake3, cancel)
    }

    fn replace_target(&self, staged_path: &Path, target_path: &Path) -> io::Result<()> {
        if matches!(self.inner.fault, Fault::SwapVolumeBeforeReplace) {
            *self.inner.volume_override.lock().unwrap() =
                Some(VolumeIdentity("swapped-volume".into()));
        }
        if matches!(self.inner.fault, Fault::RenameLocked) {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "target locked",
            ));
        }
        self.inner.inner.replace_target(staged_path, target_path)
    }

    fn remove_staged(&self, staged_path: &Path) -> io::Result<()> {
        self.inner.inner.remove_staged(staged_path)
    }

    fn sync_names(&self, dir: &Path, entries: &[&Path]) -> io::Result<()> {
        self.inner.inner.sync_names(dir, entries)
    }
}

#[test]
fn real_safe_copy_preserves_timestamps_verifies_and_plans_zero_writes_on_rerun() {
    let dir = tempfile::tempdir().unwrap();
    let left = dir.path().join("src");
    let right = dir.path().join("dst");
    write_at(&left.join("nested/new.txt"), b"hello-new", 1_700_000_200);
    write_at(&left.join("replace.txt"), b"updated-payload", 1_700_000_500);
    write_at(&right.join("replace.txt"), b"original", 1_700_000_100);

    let plan = plan_for(dir.path(), &left, &right, true);
    let cancel = CancellationToken::default();
    let report = execute_copies(
        &plan,
        &OsCopyBackend,
        &CopyOptions::default(),
        &cancel,
        |_| {},
    )
    .unwrap();

    assert!(report.failed.is_empty());
    assert_eq!(report.copied_files.len(), 2);
    assert_eq!(report.bytes_copied, 9 + 15);
    assert_eq!(
        fs::read(right.join("nested/new.txt")).unwrap(),
        b"hello-new"
    );
    assert_eq!(
        fs::read(right.join("replace.txt")).unwrap(),
        b"updated-payload"
    );
    assert_eq!(
        fs::metadata(right.join("replace.txt"))
            .unwrap()
            .modified()
            .unwrap(),
        UNIX_EPOCH + Duration::from_secs(1_700_000_500)
    );
    assert!(!has_staging_files(&right));

    // Second run plans zero writes!
    let second = plan_for(dir.path(), &left, &right, true);
    assert_eq!(second.counts().total_changes(), 0);
}

#[test]
fn injected_write_flush_verify_rename_and_cancel_failures_preserve_original_target() {
    for (fault, expected_code, verify) in [
        (Fault::DiskFullOnWrite, ErrorCode::SafetyCheckFailed, false),
        (Fault::QuotaOnWrite, ErrorCode::SafetyCheckFailed, false),
        (Fault::FlushError, ErrorCode::Unexpected, false),
        (Fault::CorruptVerify, ErrorCode::VerificationFailed, true),
        (
            Fault::SwapVolumeBeforeReplace,
            ErrorCode::SafetyCheckFailed,
            true,
        ),
        (Fault::RenameLocked, ErrorCode::PermissionDenied, false),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let left = dir.path().join("src");
        let right = dir.path().join("dst");
        write_at(&left.join("target.txt"), b"new-version", 1_700_000_500);
        write_at(&right.join("target.txt"), b"old-intact", 1_700_000_100);

        let plan = plan_for(dir.path(), &left, &right, verify);
        let backend = SharedFaultBackend::new(fault.clone());
        let cancel = CancellationToken::default();
        let report =
            execute_copies(&plan, &backend, &CopyOptions::default(), &cancel, |_| {}).unwrap();

        assert_eq!(report.copied_files.len(), 0, "{fault:?}");
        assert_eq!(report.failed.len(), 1, "{fault:?}");
        assert_eq!(report.failed[0].1.code, expected_code, "{fault:?}");
        assert_eq!(
            fs::read(right.join("target.txt")).unwrap(),
            b"old-intact",
            "original target must survive {fault:?}"
        );
        assert!(
            !has_staging_files(&right),
            "no orphan staging for {fault:?}"
        );
    }

    // Transient error retries and succeeds cleanly.
    let dir = tempfile::tempdir().unwrap();
    let left = dir.path().join("src");
    let right = dir.path().join("dst");
    write_at(&left.join("retry.txt"), b"good-data", 1_700_000_500);
    write_at(&right.join("retry.txt"), b"old", 1_700_000_100);
    let plan = plan_for(dir.path(), &left, &right, true);
    let backend = SharedFaultBackend::new(Fault::TransientWriteOnce);
    let report = execute_copies(
        &plan,
        &backend,
        &CopyOptions::default(),
        &CancellationToken::default(),
        |_| {},
    )
    .unwrap();
    assert!(report.failed.is_empty());
    assert_eq!(fs::read(right.join("retry.txt")).unwrap(), b"good-data");
    assert_eq!(backend.attempts.load(Ordering::Acquire), 2);

    // Mid-write cancellation cleans up staging and leaves original intact.
    let cancel = CancellationToken::default();
    let dir = tempfile::tempdir().unwrap();
    let left = dir.path().join("src");
    let right = dir.path().join("dst");
    // >1 MiB so the second read loop sees cancellation cleanly.
    write_at(&left.join("big.bin"), &vec![b'X'; 1_200_000], 1_700_000_500);
    write_at(&right.join("big.bin"), b"keep-old", 1_700_000_100);
    let plan = plan_for(dir.path(), &left, &right, false);
    let backend = SharedFaultBackend::new(Fault::CancelMidWrite(cancel.clone()));
    let report = execute_copies(&plan, &backend, &CopyOptions::default(), &cancel, |_| {}).unwrap();
    assert!(report.cancelled);
    assert!(report.copied_files.is_empty() && report.failed.is_empty());
    assert_eq!(fs::read(right.join("big.bin")).unwrap(), b"keep-old");
    assert!(!has_staging_files(&right));
}

#[test]
fn preflight_rejects_volume_change_and_low_space_and_bounds_concurrency_per_device() {
    let dir = tempfile::tempdir().unwrap();
    let left = dir.path().join("src");
    let right = dir.path().join("dst");
    for i in 0..6 {
        write_at(
            &left.join(format!("f{i}.bin")),
            &[b'A'; 4096],
            1_700_000_200,
        );
    }
    fs::create_dir(&right).unwrap();
    let plan = plan_for(dir.path(), &left, &right, false);
    let pair_id = plan.profile.folders[0].id;
    let cancel = CancellationToken::default();

    // 1. Mismatched expected destination volume fails preflight with zero writes.
    let mut expected = HashMap::new();
    expected.insert(pair_id, VolumeIdentity("different-drive".into()));
    let err = execute_copies(
        &plan,
        &OsCopyBackend,
        &CopyOptions {
            expected_volumes: expected,
            ..Default::default()
        },
        &cancel,
        |_| {},
    )
    .unwrap_err();
    assert_eq!(err.code, ErrorCode::SafetyCheckFailed);
    assert!(fs::read_dir(&right).unwrap().next().is_none());

    // 2. Insufficient available space fails preflight with zero writes.
    let mut low_space = SharedFaultBackend::new(Fault::None);
    low_space.inner.available_override = Some(1024);
    let err =
        execute_copies(&plan, &low_space, &CopyOptions::default(), &cancel, |_| {}).unwrap_err();
    assert_eq!(err.code, ErrorCode::SafetyCheckFailed);
    assert!(fs::read_dir(&right).unwrap().next().is_none());

    // 3. Concurrency limit of 2 per device is never exceeded across 6 files.
    let mut bounded = SharedFaultBackend::new(Fault::None);
    bounded.inner.delay = Duration::from_millis(20);
    let report = execute_copies(
        &plan,
        &bounded,
        &CopyOptions {
            concurrency: Some(CopyConcurrency::Fixed(2.try_into().unwrap())),
            ..Default::default()
        },
        &cancel,
        |_| {},
    )
    .unwrap();
    assert!(report.failed.is_empty());
    assert_eq!(report.copied_files.len(), 6);
    let peak = bounded.inner.peak_copies.load(Ordering::Acquire);
    assert!((1..=2).contains(&peak), "{peak}");

    // 4. Orphaned staging cleanup removes only `.cleansync-stage-*.tmp`.
    fs::write(right.join(format!("{STAGING_PREFIX}orphan.tmp")), b"junk").unwrap();
    fs::write(right.join("user.tmp"), b"keep").unwrap();
    assert_eq!(cleanup_staging_files(&right).unwrap(), 1);
    assert!(!has_staging_files(&right));
    assert_eq!(fs::read(right.join("user.tmp")).unwrap(), b"keep");
}

/// Logs each durability step and can fail one of them.
#[derive(Clone, Default)]
struct GroupBackend {
    log: Arc<Mutex<Vec<&'static str>>>,
    /// Acts like a filesystem without a shared flush, such as exFAT.
    no_shared_flush: bool,
    fail: Option<&'static str>,
    /// Fail only this occurrence of `fail`, counted from zero.
    fail_at: Option<usize>,
    cancel_on_write: Option<(usize, CancellationToken)>,
    // A test can hold the first commit until the next file is staged.
    overlap: Option<Arc<(Mutex<bool>, Condvar)>>,
    hard_flush_error: bool,
    class: Option<DeviceClass>,
    shared_disk: bool,
    /// Each side reports a drive of its own.
    two_drives: bool,
    reads: Arc<Mutex<Vec<std::thread::ThreadId>>>,
    writers: Arc<Mutex<std::collections::HashSet<std::thread::ThreadId>>>,
}

impl GroupBackend {
    fn step(&self, name: &'static str) -> io::Result<()> {
        let mut log = self.log.lock().unwrap();
        let seen = log.iter().filter(|n| **n == name).count();
        log.push(name);
        if self.fail == Some(name) && self.fail_at.is_none_or(|at| at == seen) {
            return Err(io::Error::other(format!("{name} failed")));
        }
        Ok(())
    }

    fn count(&self, name: &str) -> usize {
        let log = self.log.lock().unwrap();
        log.iter().filter(|n| **n == name).count()
    }
}

struct GroupStaged(Box<dyn StagedFile>, GroupBackend);

impl StagedFile for GroupStaged {
    fn path(&self) -> &Path {
        self.0.path()
    }
    fn write_all(&mut self, buf: &[u8]) -> io::Result<()> {
        self.1
            .writers
            .lock()
            .unwrap()
            .insert(std::thread::current().id());
        self.1.step("write")?;
        if let Some(gate) = &self.1.overlap
            && self.1.count("write") == 2
        {
            *gate.0.lock().unwrap() = true;
            gate.1.notify_all();
        }
        if let Some((at, token)) = &self.1.cancel_on_write
            && self.1.count("write") == *at
        {
            token.cancel();
        }
        self.0.write_all(buf)
    }
    fn flush_and_sync(&mut self) -> io::Result<()> {
        self.1.step("sync")?;
        if let Some(gate) = &self.1.overlap {
            let (started, _) = gate
                .1
                .wait_timeout_while(gate.0.lock().unwrap(), Duration::from_secs(5), |started| {
                    !*started
                })
                .unwrap();
            assert!(*started, "second file could not start during first flush");
        }
        if self.1.hard_flush_error {
            return Err(io::Error::from(io::ErrorKind::StorageFull));
        }
        self.0.flush_and_sync()
    }
    fn write_back(&mut self) -> io::Result<bool> {
        if self.1.no_shared_flush {
            return Ok(false);
        }
        self.1.step("write_back")?;
        self.0.write_back()?;
        Ok(true)
    }
    fn set_modified(&mut self, mtime: SystemTime) -> io::Result<()> {
        self.0.set_modified(mtime)
    }
}

impl CopyBackend for GroupBackend {
    fn disk_id(&self, _: &Path) -> Option<String> {
        self.shared_disk.then(|| "same-disk".to_string())
    }
    fn device_class(&self, _: &Path) -> DeviceClass {
        self.class.unwrap_or(DeviceClass::Unknown)
    }
    fn volume_identity(&self, root: &Path) -> Result<VolumeIdentity, SyncError> {
        if self.two_drives {
            return Ok(VolumeIdentity(root.display().to_string()));
        }
        OsCopyBackend.volume_identity(root)
    }
    fn available_space(&self, dir: &Path) -> Result<Option<u64>, SyncError> {
        OsCopyBackend.available_space(dir)
    }
    fn create_dir_all(&self, path: &Path) -> io::Result<()> {
        OsCopyBackend.create_dir_all(path)
    }
    fn open_read(&self, path: &Path) -> io::Result<Box<dyn Read + Send>> {
        self.reads.lock().unwrap().push(std::thread::current().id());
        self.step("open")?;
        OsCopyBackend.open_read(path)
    }
    fn read_modified(&self, path: &Path) -> io::Result<Option<SystemTime>> {
        OsCopyBackend.read_modified(path)
    }
    fn create_staged(&self, target_dir: &Path) -> io::Result<Box<dyn StagedFile>> {
        let staged = OsCopyBackend.create_staged(target_dir)?;
        Ok(Box::new(GroupStaged(staged, self.clone())))
    }
    fn verify_staged(
        &self,
        staged_path: &Path,
        expected_blake3: &[u8; 32],
        cancel: &CancellationToken,
    ) -> Result<(), SyncError> {
        OsCopyBackend.verify_staged(staged_path, expected_blake3, cancel)
    }
    fn replace_target(&self, staged_path: &Path, target_path: &Path) -> io::Result<()> {
        self.step("rename")?;
        OsCopyBackend.replace_target(staged_path, target_path)
    }
    fn remove_staged(&self, staged_path: &Path) -> io::Result<()> {
        OsCopyBackend.remove_staged(staged_path)
    }
    fn write_back_names(&self, dir: &Path) -> io::Result<bool> {
        if self.no_shared_flush {
            return Ok(false);
        }
        self.step("write_back_names")?;
        let _ = OsCopyBackend.write_back_names(dir)?;
        Ok(true)
    }
    fn sync_names(&self, dir: &Path, entries: &[&Path]) -> io::Result<()> {
        self.step("names")?;
        OsCopyBackend.sync_names(dir, entries)
    }
}

/// Ten small updates, copied by one worker as a single group.
fn copy_group(
    backend: &GroupBackend,
    options: &CopyOptions,
    cancel: &CancellationToken,
) -> (cleansync_api::CopyReport, Vec<bool>, bool) {
    let dir = tempfile::tempdir().unwrap();
    let left = dir.path().join("src");
    let right = dir.path().join("dst");
    for i in 0..10 {
        let name = format!("f{i}.txt");
        write_at(&left.join(&name), format!("new-{i}").as_bytes(), 2_000);
        write_at(&right.join(&name), b"old", 1_000);
    }
    let plan = plan_for(dir.path(), &left, &right, false);
    let options = CopyOptions {
        concurrency: options
            .concurrency
            .or(Some(CopyConcurrency::Fixed(1.try_into().unwrap()))),
        ..options.clone()
    };
    let report = execute_copies(&plan, backend, &options, cancel, |_| {}).unwrap();
    // Every target is complete: either the old contents or the new ones.
    let updated = (0..10)
        .map(|i| {
            let data = fs::read(right.join(format!("f{i}.txt"))).unwrap();
            assert!(data == b"old" || data == format!("new-{i}").as_bytes());
            data != b"old"
        })
        .collect();
    let leftovers = has_staging_files(&right);
    (report, updated, leftovers)
}

#[test]
fn groups_are_flushed_before_any_rename_on_every_filesystem() {
    for no_shared_flush in [false, true] {
        check_group_order(no_shared_flush);
    }
}

#[test]
fn batch_size_is_configurable_and_bounded() {
    let mut options = CopyOptions {
        batch_files: Some(4),
        ..Default::default()
    };
    let backend = GroupBackend::default();
    let (report, ..) = copy_group(&backend, &options, &Default::default());
    assert_eq!(report.copied_files.len(), 10);
    // 4 + 4 + 2 files, each batch confirmed once.
    assert_eq!((backend.count("sync"), backend.count("names")), (3, 3));

    let dir = tempfile::tempdir().unwrap();
    let left = dir.path().join("src");
    write_at(&left.join("a.txt"), b"a", 1_000);
    let plan = plan_for(dir.path(), &left, &dir.path().join("dst"), false);
    for bad in [0, 1025] {
        options.batch_files = Some(bad);
        let err = execute_copies(&plan, &backend, &options, &Default::default(), |_| {});
        assert_eq!(err.unwrap_err().code, ErrorCode::InvalidArguments);
    }
}

fn check_group_order(no_shared_flush: bool) {
    let backend = GroupBackend {
        no_shared_flush,
        ..Default::default()
    };
    let (report, updated, leftovers) =
        copy_group(&backend, &CopyOptions::default(), &Default::default());
    assert_eq!(report.copied_files.len(), 10);
    assert!(report.failed.is_empty() && !leftovers);
    assert!(updated.iter().all(|u| *u));
    let mut expected = if no_shared_flush {
        vec!["sync"; 9]
    } else {
        vec!["write_back"; 9]
    };
    expected.push("sync");
    expected.extend(["rename"; 10]);
    expected.push("names");
    let steps: Vec<_> = backend
        .log
        .lock()
        .unwrap()
        .iter()
        .copied()
        .filter(|s| !matches!(*s, "open" | "write"))
        .collect();
    assert_eq!(steps, expected);
}

#[test]
fn group_failures_only_report_files_that_are_not_safely_saved() {
    let run_on = |no_shared_flush, fail, fail_at| {
        let backend = GroupBackend {
            no_shared_flush,
            fail: Some(fail),
            fail_at,
            ..Default::default()
        };
        let (report, updated, leftovers) =
            copy_group(&backend, &CopyOptions::default(), &Default::default());
        assert!(!leftovers, "{fail}");
        let updated = updated.iter().filter(|u| **u).count();
        (report, updated)
    };
    let run = |fail, fail_at| run_on(false, fail, fail_at);

    // Without the shared flush nothing is safe, so nothing is renamed.
    let (report, updated) = run("sync", Some(0));
    assert_eq!((report.failed.len(), updated), (10, 0));

    // One bad file does not take the rest of its group with it.
    for step in ["write_back", "rename"] {
        let (report, updated) = run(step, Some(3));
        assert_eq!((report.failed.len(), updated), (1, 9), "{step}");
        assert_eq!(report.copied_files.len(), 9, "{step}");
    }

    // Files that are flushed separately also fail separately.
    let (report, updated) = run_on(true, "sync", Some(3));
    assert_eq!((report.failed.len(), updated), (1, 9));

    // Renamed but never confirmed: not claimed as copied.
    let (report, updated) = run("names", None);
    assert_eq!((report.failed.len(), updated), (10, 10));
    assert!(report.copied_files.is_empty());
    for (_, err) in &report.failed {
        assert_eq!(err.code, ErrorCode::PartialCompletion);
    }
    // A brief lock is waited out.
    let (report, _) = run("names", Some(0));
    assert_eq!(report.copied_files.len(), 10);
}

#[test]
fn cancelling_keeps_finished_files_and_leaves_the_rest_alone() {
    let cancel = CancellationToken::default();
    let backend = GroupBackend {
        cancel_on_write: Some((4, cancel.clone())),
        ..Default::default()
    };
    let (report, updated, leftovers) = copy_group(&backend, &CopyOptions::default(), &cancel);
    assert!(report.cancelled && report.failed.is_empty() && !leftovers);
    assert_eq!(report.copied_files.len(), 3);
    assert_eq!(updated.iter().filter(|u| **u).count(), 3);
}

#[test]
fn small_files_are_read_ahead_only_from_another_drive() {
    for two_drives in [false, true] {
        let backend = GroupBackend {
            two_drives,
            ..Default::default()
        };
        let (report, updated, _) =
            copy_group(&backend, &CopyOptions::default(), &Default::default());
        assert_eq!(report.copied_files.len(), 10);
        assert!(updated.iter().all(|u| *u));
        // Each file is read once, whoever reads it.
        let reads = backend.reads.lock().unwrap();
        assert_eq!(reads.len(), 10);
        if !two_drives {
            let writers = backend.writers.lock().unwrap();
            assert!(reads.iter().all(|id| writers.contains(id)));
        }
    }

    // A failed read is repeated by the worker or reported, never dropped.
    let backend = GroupBackend {
        fail: Some("open"),
        fail_at: Some(9),
        two_drives: true,
        ..Default::default()
    };
    let (report, updated, _) = copy_group(&backend, &CopyOptions::default(), &Default::default());
    let updated = updated.iter().filter(|u| **u).count();
    assert_eq!(updated, report.copied_files.len());
    assert_eq!(updated + report.failed.len(), 10);
}

#[test]
fn multi_folder_batches_coalesce_directory_flushes_when_supported() {
    for no_shared_flush in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let left = dir.path().join("src");
        let right = dir.path().join("dst");
        for folder in ["a", "b", "c"] {
            for i in 0..2 {
                let rel = format!("{folder}/f{i}.txt");
                write_at(
                    &left.join(&rel),
                    format!("data-{folder}-{i}").as_bytes(),
                    2_000,
                );
                // Pre-create destination folders so Step 1 has no folder-creation flushes.
                fs::create_dir_all(right.join(folder)).unwrap();
            }
        }
        let plan = plan_for(dir.path(), &left, &right, false);
        let backend = GroupBackend {
            no_shared_flush,
            ..Default::default()
        };
        let options = CopyOptions {
            concurrency: Some(CopyConcurrency::Fixed(1.try_into().unwrap())),
            ..Default::default()
        };
        let report =
            execute_copies(&plan, &backend, &options, &Default::default(), |_| {}).unwrap();
        assert_eq!(report.copied_files.len(), 6);
        assert!(report.failed.is_empty());
        if no_shared_flush {
            assert_eq!(backend.count("write_back_names"), 0);
            assert_eq!(backend.count("names"), 3);
        } else {
            // 3 folders -> 2 write_back_names + 1 full sync_names barrier.
            assert_eq!(backend.count("write_back_names"), 2);
            assert_eq!(backend.count("names"), 1);
        }
    }
}

#[test]
fn preallocated_multi_chunk_files_copy_exact_bytes_and_verify() {
    let dir = tempfile::tempdir().unwrap();
    let left = dir.path().join("src");
    let right = dir.path().join("dst");
    let medium: Vec<u8> = (0..200_000).map(|i| (i % 251) as u8).collect();
    let large: Vec<u8> = (0..1_500_000).map(|i| ((i * 7) % 253) as u8).collect();
    write_at(&left.join("medium.bin"), &medium, 1_700_000_200);
    write_at(&left.join("large.bin"), &large, 1_700_000_300);

    let plan = plan_for(dir.path(), &left, &right, true);
    let report = execute_copies(
        &plan,
        &OsCopyBackend,
        &CopyOptions::default(),
        &CancellationToken::default(),
        |_| {},
    )
    .unwrap();
    assert!(report.failed.is_empty());
    assert_eq!(report.copied_files.len(), 2);
    assert_eq!(report.bytes_copied, (medium.len() + large.len()) as u64);
    assert_eq!(fs::read(right.join("medium.bin")).unwrap(), medium);
    assert_eq!(fs::read(right.join("large.bin")).unwrap(), large);
    assert!(!has_staging_files(&right));
}

#[test]
fn auto_overlaps_one_commit_and_discards_speculative_files_on_hard_failure() {
    for hard_flush_error in [false, true] {
        let backend = GroupBackend {
            two_drives: true,
            overlap: Some(Default::default()),
            hard_flush_error,
            ..Default::default()
        };
        let budget = DeviceBudget::new(1, ResourceLimits::default());
        let options = CopyOptions {
            concurrency: Some(CopyConcurrency::Auto),
            batch_files: Some(1),
            budget: Some(budget.clone()),
            ..Default::default()
        };
        let (report, updated, leftovers) = copy_group(&backend, &options, &Default::default());
        assert!(!leftovers);
        assert_eq!(budget.global_active(), 0);
        if hard_flush_error {
            assert_eq!(backend.count("write"), 2);
            assert_eq!(report.failed.len(), 1);
            assert_eq!(report.skipped.len(), 9);
            assert!(report.copied_files.is_empty());
            assert!(updated.iter().all(|u| !u));
        } else {
            assert_eq!(report.copied_files.len(), 10);
            assert!(updated.iter().all(|u| *u));
            let steps = backend.log.lock().unwrap();
            let commits: Vec<_> = steps
                .iter()
                .filter(|s| matches!(**s, "sync" | "rename" | "names"))
                .copied()
                .collect();
            assert_eq!(commits, ["sync", "rename", "names"].repeat(10));
        }
    }
}

#[test]
fn auto_drains_an_inflight_commit_on_cancel() {
    let cancel = CancellationToken::default();
    let backend = GroupBackend {
        two_drives: true,
        overlap: Some(Default::default()),
        cancel_on_write: Some((2, cancel.clone())),
        ..Default::default()
    };
    let options = CopyOptions {
        concurrency: Some(CopyConcurrency::Auto),
        batch_files: Some(1),
        ..Default::default()
    };
    let (report, updated, leftovers) = copy_group(&backend, &options, &cancel);
    assert!(report.cancelled && !leftovers);
    assert_eq!(report.copied_files.len(), 1);
    assert_eq!(updated.iter().filter(|u| **u).count(), 1);
}

#[test]
fn auto_serializes_same_drive_hdd_and_resource_limited_copies() {
    for (two_drives, class, restricted, shared_disk) in [
        (false, DeviceClass::Unknown, false, false),
        (true, DeviceClass::Unknown, false, true),
        (true, DeviceClass::Hdd, false, false),
        (true, DeviceClass::Unknown, true, false),
    ] {
        let backend = GroupBackend {
            two_drives,
            class: Some(class),
            shared_disk,
            ..Default::default()
        };
        let mut options = CopyOptions {
            concurrency: Some(CopyConcurrency::Auto),
            batch_files: Some(1),
            ..Default::default()
        };
        if restricted {
            options.resource_limits.max_open_files = 2;
            options.resource_limits.max_buffer_bytes = 1024 * 1024;
            options.batch_files = Some(256);
        }
        let (report, updated, leftovers) = copy_group(&backend, &options, &Default::default());
        assert_eq!(report.copied_files.len(), 10);
        assert!(updated.iter().all(|u| *u) && !leftovers);
        let steps = backend.log.lock().unwrap();
        let writes: Vec<_> = steps.iter().filter(|s| **s != "open").copied().collect();
        assert_eq!(writes, ["write", "sync", "rename", "names"].repeat(10));
    }
}

#[test]
fn auto_streaming_keeps_final_sync_and_preserves_original_if_write_back_fails() {
    let dir = tempfile::tempdir().unwrap();
    let left = dir.path().join("src");
    let right = dir.path().join("dst");
    let data = vec![47; 17 * 1024 * 1024 + 7];
    write_at(&left.join("large.bin"), &data, 2_000);
    write_at(&right.join("large.bin"), b"old", 1_000);
    let plan = plan_for(dir.path(), &left, &right, true);
    for fail in [Some("write_back"), None] {
        let backend = GroupBackend {
            fail,
            ..Default::default()
        };
        let report = execute_copies(
            &plan,
            &backend,
            &Default::default(),
            &Default::default(),
            |_| {},
        )
        .unwrap();
        assert_eq!(backend.count("write_back"), 1);
        assert!(!has_staging_files(&right));
        if fail.is_some() {
            assert_eq!(report.failed.len(), 1);
            assert_eq!(backend.count("rename"), 0);
            assert_eq!(fs::read(right.join("large.bin")).unwrap(), b"old");
        } else {
            assert_eq!(report.copied_files.len(), 1);
            assert_eq!(backend.count("sync"), 1);
            assert_eq!(fs::read(right.join("large.bin")).unwrap(), data);
        }
    }
}
