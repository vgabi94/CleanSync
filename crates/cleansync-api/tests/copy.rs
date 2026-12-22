use std::{
    collections::{BTreeSet, HashMap},
    fs,
    io::{self, Read},
    path::Path,
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use cleansync_api::{
    CancellationToken, CompareOptions, Comparison, CopyBackend, CopyConcurrency, CopyOptions,
    ErrorCode, FilterOptions, Filters, FolderPair, OsCopyBackend, Performance, PlanOptions,
    Profile, RunRequest, STAGING_PREFIX, Safety, StagedFile, SyncError, SyncMode, VolumeIdentity,
    cleanup_staging_files, execute_copies,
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
    active_copies: AtomicUsize,
    peak_copies: AtomicUsize,
    delay: Duration,
}

impl FaultBackend {
    fn new(fault: Fault) -> Self {
        Self {
            inner: OsCopyBackend,
            fault,
            available_override: None,
            volume_override: Mutex::new(None),
            active_copies: AtomicUsize::new(0),
            peak_copies: AtomicUsize::new(0),
            delay: Duration::ZERO,
        }
    }
}

struct FaultStaged {
    inner: Box<dyn StagedFile>,
    fault: Fault,
    attempts: Arc<AtomicUsize>,
    active: Arc<AtomicUsize>,
    delay: Duration,
}

impl Drop for FaultStaged {
    fn drop(&mut self) {
        self.active.fetch_sub(1, Ordering::AcqRel);
    }
}

impl StagedFile for FaultStaged {
    fn path(&self) -> &Path {
        self.inner.path()
    }

    fn write_all(&mut self, buf: &[u8]) -> io::Result<()> {
        if !self.delay.is_zero() {
            std::thread::sleep(self.delay);
        }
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
        let now = self.active.fetch_add(1, Ordering::AcqRel) + 1;
        let _ = self.inner.active_copies.fetch_max(now, Ordering::AcqRel);
        let _ = self.inner.peak_copies.fetch_max(now, Ordering::AcqRel);
        let staged = self.inner.inner.create_staged(target_dir)?;
        Ok(Box::new(FaultStaged {
            inner: staged,
            fault: self.inner.fault.clone(),
            attempts: self.attempts.clone(),
            active: self.active.clone(),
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
        |_, _| {},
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
            execute_copies(&plan, &backend, &CopyOptions::default(), &cancel, |_, _| {}).unwrap();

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
        |_, _| {},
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
    // >256 KiB so the second read loop sees cancellation cleanly.
    write_at(&left.join("big.bin"), &vec![b'X'; 300_000], 1_700_000_500);
    write_at(&right.join("big.bin"), b"keep-old", 1_700_000_100);
    let plan = plan_for(dir.path(), &left, &right, false);
    let backend = SharedFaultBackend::new(Fault::CancelMidWrite(cancel.clone()));
    let err =
        execute_copies(&plan, &backend, &CopyOptions::default(), &cancel, |_, _| {}).unwrap_err();
    assert_eq!(err.code, ErrorCode::Cancelled);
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
        |_, _| {},
    )
    .unwrap_err();
    assert_eq!(err.code, ErrorCode::SafetyCheckFailed);
    assert!(fs::read_dir(&right).unwrap().next().is_none());

    // 2. Insufficient available space fails preflight with zero writes.
    let mut low_space = SharedFaultBackend::new(Fault::None);
    low_space.inner.available_override = Some(1024);
    let err = execute_copies(
        &plan,
        &low_space,
        &CopyOptions::default(),
        &cancel,
        |_, _| {},
    )
    .unwrap_err();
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
        |_, _| {},
    )
    .unwrap();
    assert!(report.failed.is_empty());
    assert_eq!(report.copied_files.len(), 6);
    assert!(bounded.inner.peak_copies.load(Ordering::Acquire) <= 2);

    // 4. Orphaned staging cleanup removes only `.cleansync-stage-*.tmp`.
    fs::write(right.join(format!("{STAGING_PREFIX}orphan.tmp")), b"junk").unwrap();
    fs::write(right.join("user.tmp"), b"keep").unwrap();
    assert_eq!(cleanup_staging_files(&right).unwrap(), 1);
    assert!(!has_staging_files(&right));
    assert_eq!(fs::read(right.join("user.tmp")).unwrap(), b"keep");
}
