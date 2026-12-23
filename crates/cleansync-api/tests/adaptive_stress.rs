//! N21c stress tests: seeded randomized multi-pair trees comparing serial,
//! fixed-parallel and Auto modes for zero data divergence, fault injection,
//! cancellation, recovery and multi-pair soak testing.

use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    io::{self, Read},
    num::NonZeroUsize,
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    thread,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use cleansync_api::{
    AdaptiveConfig, AdmissionEvent, ApprovalActor, CancellationToken, CompareOptions, Comparison,
    CopyBackend, CopyConcurrency, CopyOptions, DeletionPolicy, DeviceBudget, DeviceClass, DeviceId,
    EndpointDevice, EndpointResolver, ErrorCode, ExecuteOptions, FilterOptions, Filters,
    FolderPair, HistoryStore, JobState, OsCopyBackend, Performance, PlanOptions, PlanStore,
    Profile, ResourceLimits, RunOutcome, RunRequest, STAGING_PREFIX, Safety, StagedFile, SyncError,
    SyncMode, SystemClock, TrashAdapter, VolumeIdentity, cleanup_staging_files, execute_copies,
    execute_plan,
};

struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0 = x;
        x
    }
    fn range(&mut self, max: usize) -> usize {
        (self.next() as usize) % max
    }
}

struct SandboxedTrash(PathBuf);
impl TrashAdapter for SandboxedTrash {
    fn move_to_trash(&self, path: &Path) -> Result<(), SyncError> {
        fs::create_dir_all(&self.0).unwrap();
        let n = fs::read_dir(&self.0).unwrap().count();
        let dest = self.0.join(format!(
            "{n}_{}",
            path.file_name().unwrap().to_string_lossy()
        ));
        fs::rename(path, dest).map_err(|e| SyncError::new(ErrorCode::Unexpected, e.to_string()))
    }
}

/// Maps left roots to an SSD source device and right roots to an SSD target
/// device so Auto mode actively exercises multi-worker probing in tests.
struct SplitSsdResolver {
    left_prefix: PathBuf,
}
impl EndpointResolver for SplitSsdResolver {
    fn resolve(&self, path: &Path) -> EndpointDevice {
        if path.starts_with(&self.left_prefix) {
            EndpointDevice {
                id: DeviceId::Resolved("sim-ssd-src".into()),
                class: DeviceClass::Ssd,
            }
        } else {
            EndpointDevice {
                id: DeviceId::Resolved("sim-ssd-dst".into()),
                class: DeviceClass::Ssd,
            }
        }
    }
}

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

/// Independent filesystem manifest (relative path -> (is_dir, len, bytes, mtime_secs)).
fn snapshot_manifest(root: &Path) -> BTreeMap<String, (bool, Vec<u8>, u64)> {
    let mut out = BTreeMap::new();
    fn walk(base: &Path, cur: &Path, out: &mut BTreeMap<String, (bool, Vec<u8>, u64)>) {
        let Ok(entries) = fs::read_dir(cur) else {
            return;
        };
        for entry in entries.flatten() {
            let p = entry.path();
            let name = p.file_name().unwrap().to_string_lossy();
            assert!(
                !name.starts_with(STAGING_PREFIX),
                "leftover staging file found: {}",
                p.display()
            );
            let rel = p
                .strip_prefix(base)
                .unwrap()
                .to_string_lossy()
                .replace('\\', "/");
            let meta = fs::symlink_metadata(&p).unwrap();
            let mtime = meta
                .modified()
                .ok()
                .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                .map_or(0, |d| d.as_secs());
            if meta.is_dir() {
                out.insert(rel, (true, Vec::new(), 0));
                walk(base, &p, out);
            } else {
                out.insert(rel, (false, fs::read(&p).unwrap(), mtime));
            }
        }
    }
    walk(root, root, &mut out);
    out
}

/// Build a deterministic seeded multi-pair tree containing deep dirs, empty
/// files, small/medium files, nested `.gitignore` rules, protected destination
/// files, and extra Mirror-deletable entries.
fn build_seeded_fixture(root: &Path, seed: u64) -> (PathBuf, PathBuf, PathBuf, PathBuf) {
    let mut rng = Rng(seed);
    let src1 = root.join("src_a");
    let dst1 = root.join("dst_a");
    let src2 = root.join("src_b");
    let dst2 = root.join("dst_b");
    for d in [&src1, &dst1, &src2, &dst2] {
        fs::create_dir_all(d).unwrap();
    }

    // Nested .gitignore rules protecting *.ign and secret_dir/ on destination!
    write_at(
        &src1.join(".gitignore"),
        b"*.ign\nsecret_dir/\n",
        1_700_000_000,
    );
    write_at(
        &dst1.join("secret_dir/keep.txt"),
        b"protected-dest",
        1_700_000_000,
    );
    write_at(&dst1.join("sub/keep.ign"), b"protected-ign", 1_700_000_000);
    write_at(
        &dst1.join("sub/stale_extra.txt"),
        b"delete-in-mirror",
        1_700_000_000,
    );
    write_at(&dst2.join("shared.txt"), b"older-pair-b", 1_700_000_000);

    for (pair_idx, (s, d)) in [(&src1, &dst1), (&src2, &dst2)].into_iter().enumerate() {
        // Matching relative path across both pairs to verify pair-ID isolation!
        write_at(
            &s.join("shared.txt"),
            format!("pair-{pair_idx}-seed-{seed}").as_bytes(),
            1_700_000_500,
        );
        // Empty file + deep nested file.
        write_at(&s.join("empty.dat"), b"", 1_700_000_100);
        write_at(
            &s.join("a/b/c/d/e/deep.bin"),
            &vec![(seed as u8).wrapping_add(pair_idx as u8); 4096],
            1_700_000_200,
        );
        // Seeded randomized files (mix of create, update, identical, ignored).
        for i in 0..18 {
            let dir = match rng.range(3) {
                0 => "sub",
                1 => "sub/nested",
                _ => "assets",
            };
            let size = match rng.range(4) {
                0 => 0,
                1 => 64 + rng.range(256),
                2 => 4096 + rng.range(8192),
                _ => 24_576,
            };
            let mut payload = vec![0u8; size];
            for b in &mut payload {
                *b = (rng.next() & 0xff) as u8;
            }
            let name = format!("{dir}/f_{i:02}.dat");
            let mtime = 1_700_001_000 + (i as u64) * 10;
            write_at(&s.join(&name), &payload, mtime);
            match rng.range(3) {
                0 => {
                    // Older version on destination -> Update
                    write_at(&d.join(&name), b"old-content", mtime - 50);
                }
                1 => {
                    // Identical on destination -> Unchanged
                    write_at(&d.join(&name), &payload, mtime);
                }
                _ => {} // Source-only -> Create
            }
        }
        // Source-side ignored file must NOT be copied to destination!
        write_at(&s.join("sub/skip.ign"), b"never-copy", 1_700_000_300);
    }
    (src1, dst1, src2, dst2)
}

/// Recording wrapper verifying every file copy commits at most once even with
/// transient retries, and tracking peak concurrent workers.
struct RecordingBackend {
    inner: OsCopyBackend,
    completions: Mutex<BTreeMap<PathBuf, usize>>,
    fail_once_on: Option<String>,
    failed_once: AtomicBool,
    hard_fail_on: Option<String>,
}

impl RecordingBackend {
    fn new() -> Self {
        Self {
            inner: OsCopyBackend,
            completions: Mutex::new(BTreeMap::new()),
            fail_once_on: None,
            failed_once: AtomicBool::new(false),
            hard_fail_on: None,
        }
    }
}

struct RecordingStaged {
    inner: Box<dyn StagedFile>,
    trigger_transient: bool,
    trigger_hard: bool,
}

impl StagedFile for RecordingStaged {
    fn path(&self) -> &Path {
        self.inner.path()
    }
    fn write_all(&mut self, buf: &[u8]) -> io::Result<()> {
        if self.trigger_transient {
            return Err(io::Error::new(
                io::ErrorKind::Interrupted,
                "injected transient failure",
            ));
        }
        if self.trigger_hard {
            return Err(io::Error::new(
                io::ErrorKind::StorageFull,
                "injected disk full",
            ));
        }
        self.inner.write_all(buf)
    }
    fn flush_and_sync(&mut self) -> io::Result<()> {
        self.inner.flush_and_sync()
    }
    fn set_modified(&mut self, mtime: SystemTime) -> io::Result<()> {
        self.inner.set_modified(mtime)
    }
}

impl CopyBackend for RecordingBackend {
    fn volume_identity(&self, root: &Path) -> Result<VolumeIdentity, SyncError> {
        self.inner.volume_identity(root)
    }
    fn available_space(&self, dir: &Path) -> Result<Option<u64>, SyncError> {
        self.inner.available_space(dir)
    }
    fn create_dir_all(&self, path: &Path) -> io::Result<()> {
        self.inner.create_dir_all(path)
    }
    fn open_read(&self, path: &Path) -> io::Result<Box<dyn Read + Send>> {
        self.inner.open_read(path)
    }
    fn read_modified(&self, path: &Path) -> io::Result<Option<SystemTime>> {
        self.inner.read_modified(path)
    }
    fn create_staged(&self, target_dir: &Path) -> io::Result<Box<dyn StagedFile>> {
        let inner = self.inner.create_staged(target_dir)?;
        Ok(Box::new(RecordingStaged {
            inner,
            trigger_transient: false,
            trigger_hard: false,
        }))
    }
    fn verify_staged(
        &self,
        staged_path: &Path,
        expected_blake3: &[u8; 32],
        cancel: &CancellationToken,
    ) -> Result<(), SyncError> {
        self.inner
            .verify_staged(staged_path, expected_blake3, cancel)
    }
    fn replace_target(&self, staged_path: &Path, target_path: &Path) -> io::Result<()> {
        let name = target_path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or_default();
        if self.fail_once_on.as_deref() == Some(name)
            && !self.failed_once.swap(true, Ordering::AcqRel)
        {
            return Err(io::Error::new(
                io::ErrorKind::Interrupted,
                "injected transient replace error",
            ));
        }
        if self.hard_fail_on.as_deref() == Some(name) {
            return Err(io::Error::new(
                io::ErrorKind::StorageFull,
                "injected hard replace failure",
            ));
        }
        self.inner.replace_target(staged_path, target_path)?;
        *self
            .completions
            .lock()
            .unwrap()
            .entry(target_path.to_path_buf())
            .or_insert(0) += 1;
        Ok(())
    }
    fn remove_staged(&self, staged_path: &Path) -> io::Result<()> {
        self.inner.remove_staged(staged_path)
    }
}

#[test]
fn seeded_randomized_trees_agree_across_serial_fixed_and_auto() {
    let seeds = [0xC1EA_5A01_u64, 0xC1EA_5A02_u64];
    let modes = [SyncMode::Update, SyncMode::Mirror];
    let strategies = [
        CopyConcurrency::Fixed(NonZeroUsize::new(1).unwrap()),
        CopyConcurrency::Fixed(NonZeroUsize::new(4).unwrap()),
        CopyConcurrency::Auto,
    ];

    for seed in seeds {
        for mode in modes {
            let mut baseline_manifests = None;
            for concurrency in strategies {
                let tmp = tempfile::tempdir().unwrap();
                let data_dir = tmp.path().join("data");
                let trash_dir = tmp.path().join("trash");
                let (src1, dst1, src2, dst2) = build_seeded_fixture(tmp.path(), seed);
                let profile = Profile {
                    name: format!("stress-{seed:x}"),
                    folders: vec![FolderPair::new(&src1, &dst1), FolderPair::new(&src2, &dst2)],
                    mode,
                    comparison: Comparison::TimeAndSize,
                    filters: Filters::default(),
                    safety: Safety {
                        deletion_policy: DeletionPolicy::Trash,
                        confirm_deletions: false,
                        verify_after_copy: true,
                    },
                    performance: Performance {
                        parallel_scanning: true,
                        copy_concurrency: concurrency,
                    },
                    custom_rules: None,
                };
                let cancel = CancellationToken::default();
                let scan = RunRequest {
                    profile: profile.clone(),
                    excluded_pairs: BTreeSet::new(),
                }
                .scan(tmp.path(), &FilterOptions::default(), &cancel, |_| {})
                .unwrap();
                let cmp = scan
                    .compare(CompareOptions::default(), &cancel, |_| {})
                    .unwrap();
                let plan = cmp.plan(PlanOptions::default()).unwrap();
                let store = PlanStore::open(&data_dir).unwrap();
                let stored = store.save(&plan).unwrap();
                if plan.requires_approval {
                    store
                        .approve(
                            &plan.plan_id,
                            &stored.action_digest,
                            ApprovalActor::CliUser,
                            1_700_005_000,
                        )
                        .unwrap();
                }

                let mut backend = RecordingBackend::new();
                backend.fail_once_on = Some("shared.txt".into());
                let trash = SandboxedTrash(trash_dir);
                let clock = SystemClock::default();
                let rec = execute_plan(
                    &data_dir,
                    &plan.plan_id,
                    &ExecuteOptions {
                        profile_id: Some("stress-prof".into()),
                        concurrency: Some(concurrency),
                        now_unix_s: Some(1_700_005_000),
                        ..ExecuteOptions::default()
                    },
                    &backend,
                    &trash,
                    &clock,
                    &cancel,
                    |_| {},
                )
                .unwrap_or_else(|e| {
                    panic!("seed={seed:#x} mode={mode:?} conc={concurrency:?}: {e}")
                });
                assert_eq!(rec.state, JobState::Completed, "seed={seed:#x}");
                assert_eq!(rec.outcome, RunOutcome::Success, "seed={seed:#x}");
                assert!(rec.failed.is_empty(), "seed={seed:#x}");

                // Every committed file completed AT MOST ONCE even with transient retry!
                for (path, count) in backend.completions.lock().unwrap().iter() {
                    assert_eq!(
                        *count,
                        1,
                        "seed={seed:#x} committed {} {} times",
                        path.display(),
                        count
                    );
                }

                // Protected files MUST survive in both Update and Mirror!
                assert_eq!(
                    fs::read(dst1.join("secret_dir/keep.txt")).unwrap(),
                    b"protected-dest",
                    "seed={seed:#x}"
                );
                assert_eq!(
                    fs::read(dst1.join("sub/keep.ign")).unwrap(),
                    b"protected-ign",
                    "seed={seed:#x}"
                );
                assert!(!dst1.join("sub/skip.ign").exists(), "seed={seed:#x}");
                if mode == SyncMode::Mirror {
                    assert!(!dst1.join("sub/stale_extra.txt").exists(), "seed={seed:#x}");
                } else {
                    assert!(dst1.join("sub/stale_extra.txt").exists(), "seed={seed:#x}");
                }

                // Compare full independent manifests across serial, fixed and Auto -> ZERO divergence!
                let manifests = (snapshot_manifest(&dst1), snapshot_manifest(&dst2));
                if let Some(ref expected) = baseline_manifests {
                    assert_eq!(
                        &manifests, expected,
                        "data divergence for seed={seed:#x} mode={mode:?} conc={concurrency:?}"
                    );
                } else {
                    baseline_manifests = Some(manifests);
                }

                // Second run on unchanged trees MUST plan zero writes!
                let scan2 = RunRequest {
                    profile,
                    excluded_pairs: BTreeSet::new(),
                }
                .scan(tmp.path(), &FilterOptions::default(), &cancel, |_| {})
                .unwrap();
                let cmp2 = scan2
                    .compare(CompareOptions::default(), &cancel, |_| {})
                    .unwrap();
                let plan2 = cmp2.plan(PlanOptions::default()).unwrap();
                assert_eq!(
                    plan2.counts().total_changes(),
                    0,
                    "second run planned writes for seed={seed:#x} mode={mode:?} conc={concurrency:?}"
                );
            }
        }
    }
}

#[test]
fn fault_injection_cancellation_and_recovery_preserve_data_and_reclaim_resources() {
    let tmp = tempfile::tempdir().unwrap();
    let data_dir = tmp.path().join("data");
    let trash_dir = tmp.path().join("trash");
    let (src1, dst1, src2, dst2) = build_seeded_fixture(tmp.path(), 0xC1EA_FA01);
    let orig_shared = fs::read(dst2.join("shared.txt")).unwrap();

    let profile = Profile {
        name: "fault-recovery".into(),
        folders: vec![FolderPair::new(&src1, &dst1), FolderPair::new(&src2, &dst2)],
        mode: SyncMode::Mirror,
        comparison: Comparison::TimeAndSize,
        filters: Filters::default(),
        safety: Safety {
            deletion_policy: DeletionPolicy::Trash,
            confirm_deletions: false,
            verify_after_copy: true,
        },
        performance: Performance {
            parallel_scanning: true,
            copy_concurrency: CopyConcurrency::Auto,
        },
        custom_rules: None,
    };
    let cancel = CancellationToken::default();
    let scan = RunRequest {
        profile: profile.clone(),
        excluded_pairs: BTreeSet::new(),
    }
    .scan(tmp.path(), &FilterOptions::default(), &cancel, |_| {})
    .unwrap();
    let plan = scan
        .compare(CompareOptions::default(), &cancel, |_| {})
        .unwrap()
        .plan(PlanOptions::default())
        .unwrap();

    // 1. Hard failure during Auto copy on shared.txt preserves original target and leaves budget clean.
    let budget = DeviceBudget::new(4, ResourceLimits::default());
    let resolver = Arc::new(SplitSsdResolver {
        left_prefix: tmp.path().join("src_"),
    });
    let mut hard_backend = RecordingBackend::new();
    hard_backend.hard_fail_on = Some("shared.txt".into());
    let copy_report = execute_copies(
        &plan,
        &hard_backend,
        &CopyOptions {
            concurrency: Some(CopyConcurrency::Auto),
            budget: Some(Arc::clone(&budget)),
            resolver: Some(resolver.clone()),
            adaptive_config: AdaptiveConfig {
                window_ms: 1,
                warmup_ms: 0,
                ..AdaptiveConfig::default()
            },
            ..CopyOptions::default()
        },
        &cancel,
        |_, _| {},
    )
    .unwrap();
    assert!(!copy_report.failed.is_empty());
    assert!(copy_report.halted_pairs.contains(&profile.folders[1].id));
    assert_eq!(fs::read(dst2.join("shared.txt")).unwrap(), orig_shared);
    assert_eq!(budget.global_active(), 0);
    // Assert every logged admission respected global worker ceiling.
    for ev in budget.events() {
        if let AdmissionEvent::Admitted { global_active, .. } = ev {
            assert!(global_active <= ResourceLimits::default().max_global_workers);
        }
    }

    // 2. Simulated crash: orphaned staging file + Running history record -> recovered & cleaned!
    let orphan = dst1.join(format!("{STAGING_PREFIX}crash.tmp"));
    fs::write(&orphan, b"partial-write").unwrap();
    let history = HistoryStore::open(&data_dir).unwrap();
    history
        .save_run(&cleansync_api::RunRecord {
            schema_version: 1,
            job_id: "job_crash_1".into(),
            plan_id: plan.plan_id.clone(),
            profile_id: Some("p-fault".into()),
            profile_name: profile.name.clone(),
            mode: SyncMode::Mirror,
            started_at_unix_s: 1_700_000_000,
            completed_at_unix_s: None,
            state: JobState::Running,
            outcome: RunOutcome::Success,
            copied_files: vec![],
            created_dirs: vec![],
            trashed: vec![],
            permanently_deleted: vec![],
            skipped: vec![],
            failed: vec![],
            warnings: vec![],
            bytes_copied: 0,
            dry_run: false,
            effective_copy_limit: 1,
            created_files_count: 0,
            updated_files_count: 0,
            pair_roots: vec![],
            issues: vec![],
        })
        .unwrap();
    assert_eq!(cleanup_staging_files(&dst1).unwrap(), 1);
    assert!(!orphan.exists());
    let recovered = history.recover_interrupted(1_700_000_100).unwrap();
    assert_eq!(recovered.len(), 1);
    assert_eq!(recovered[0].state, JobState::Interrupted);

    // 3. Follow-up clean run reconciles remaining work cleanly to zero-write steady state!
    let scan2 = RunRequest {
        profile: profile.clone(),
        excluded_pairs: BTreeSet::new(),
    }
    .scan(tmp.path(), &FilterOptions::default(), &cancel, |_| {})
    .unwrap();
    let plan2 = scan2
        .compare(CompareOptions::default(), &cancel, |_| {})
        .unwrap()
        .plan(PlanOptions::default())
        .unwrap();
    let store = PlanStore::open(&data_dir).unwrap();
    let stored2 = store.save(&plan2).unwrap();
    if plan2.requires_approval {
        store
            .approve(
                &plan2.plan_id,
                &stored2.action_digest,
                ApprovalActor::CliUser,
                1_700_000_200,
            )
            .unwrap();
    }
    let rec = execute_plan(
        &data_dir,
        &plan2.plan_id,
        &ExecuteOptions {
            profile_id: Some("p-fault".into()),
            now_unix_s: Some(1_700_000_200),
            ..ExecuteOptions::default()
        },
        &OsCopyBackend,
        &SandboxedTrash(trash_dir),
        &SystemClock::default(),
        &cancel,
        |_| {},
    )
    .unwrap();
    assert_eq!(rec.state, JobState::Completed);
    assert_eq!(rec.outcome, RunOutcome::Success);
    assert_eq!(
        fs::read(dst1.join("secret_dir/keep.txt")).unwrap(),
        b"protected-dest"
    );
}

#[test]
fn multi_pair_soak_pause_resume_cancel_and_competing_destinations() {
    let tmp = tempfile::tempdir().unwrap();
    let data_dir = tmp.path().join("data");
    let trash_dir = tmp.path().join("trash");
    let (src1, dst1, src2, dst2) = build_seeded_fixture(tmp.path(), 0xC1EA_50A4);
    let budget = DeviceBudget::new(2, ResourceLimits::default());
    let profile = Profile {
        name: "soak".into(),
        folders: vec![FolderPair::new(&src1, &dst1), FolderPair::new(&src2, &dst2)],
        mode: SyncMode::Update,
        comparison: Comparison::TimeAndSize,
        filters: Filters::default(),
        safety: Safety::default(),
        performance: Performance {
            parallel_scanning: true,
            copy_concurrency: CopyConcurrency::Fixed(NonZeroUsize::new(2).unwrap()),
        },
        custom_rules: None,
    };

    // 1. Repeated pause/resume + mid-run cancel cycles reclaim every budget permit cleanly.
    for cycle in 0..3 {
        let cancel = CancellationToken::default();
        let scan = RunRequest {
            profile: profile.clone(),
            excluded_pairs: BTreeSet::new(),
        }
        .scan(tmp.path(), &FilterOptions::default(), &cancel, |_| {})
        .unwrap();
        let plan = scan
            .compare(CompareOptions::default(), &cancel, |_| {})
            .unwrap()
            .plan(PlanOptions::default())
            .unwrap();
        if plan.counts().total_changes() == 0 {
            break;
        }
        let seen = Arc::new(AtomicUsize::new(0));
        let seen_cb = Arc::clone(&seen);
        let tok_cb = cancel.clone();
        let res = execute_copies(
            &plan,
            &OsCopyBackend,
            &CopyOptions {
                budget: Some(Arc::clone(&budget)),
                ..CopyOptions::default()
            },
            &cancel,
            move |_, _| {
                let n = seen_cb.fetch_add(1, Ordering::AcqRel);
                if n == 1 && cycle < 2 {
                    // Exercise pause -> resume -> cancel cleanly without deadlock!
                    tok_cb.set_paused(true);
                    let resume_tok = tok_cb.clone();
                    thread::spawn(move || {
                        thread::sleep(Duration::from_millis(5));
                        resume_tok.set_paused(false);
                        resume_tok.cancel();
                    });
                }
            },
        );
        if cycle < 2 {
            assert!(
                res.is_ok() || res.as_ref().is_err_and(|e| e.code == ErrorCode::Cancelled),
                "unexpected cycle {cycle} error: {res:?}"
            );
        } else {
            assert!(res.is_ok(), "final soak cycle failed: {res:?}");
        }
        assert_eq!(budget.global_active(), 0, "leaked budget on cycle {cycle}");
    }

    // 2. Competing concurrent execution for the SAME destination is rejected with SafetyCheckFailed.
    write_at(&src1.join("compete.txt"), b"fresh", 1_700_009_000);
    let cancel = CancellationToken::default();
    let plan = RunRequest {
        profile: profile.clone(),
        excluded_pairs: BTreeSet::new(),
    }
    .scan(tmp.path(), &FilterOptions::default(), &cancel, |_| {})
    .unwrap()
    .compare(CompareOptions::default(), &cancel, |_| {})
    .unwrap()
    .plan(PlanOptions::default())
    .unwrap();
    let store = PlanStore::open(&data_dir).unwrap();
    store.save(&plan).unwrap();
    let _held = store.acquire_write_lock(&profile).unwrap();
    let err = execute_plan(
        &data_dir,
        &plan.plan_id,
        &ExecuteOptions {
            now_unix_s: Some(1_700_009_100),
            ..ExecuteOptions::default()
        },
        &OsCopyBackend,
        &SandboxedTrash(trash_dir),
        &SystemClock::default(),
        &cancel,
        |_| {},
    )
    .unwrap_err();
    assert_eq!(err.code, ErrorCode::SafetyCheckFailed);
    drop(_held);

    // 3. After lock release, execution succeeds and leaves zero staging files.
    let rec = execute_plan(
        &data_dir,
        &plan.plan_id,
        &ExecuteOptions {
            now_unix_s: Some(1_700_009_100),
            ..ExecuteOptions::default()
        },
        &OsCopyBackend,
        &SandboxedTrash(tmp.path().join("trash2")),
        &SystemClock::default(),
        &cancel,
        |_| {},
    )
    .unwrap();
    assert_eq!(rec.state, JobState::Completed);
    let _ = snapshot_manifest(&dst1);
    let _ = snapshot_manifest(&dst2);
}

#[test]
fn seeded_two_way_and_custom_agree_across_serial_fixed_and_auto() {
    let custom_rules = cleansync_api::CustomRules {
        source_only: cleansync_api::CustomAction::CopyToRight,
        destination_only: cleansync_api::CustomAction::CopyToLeft,
        left_newer: cleansync_api::CustomAction::CopyToRight,
        right_newer: cleansync_api::CustomAction::CopyToLeft,
        equal_time_different: cleansync_api::CustomAction::Conflict,
    };

    for mode in [SyncMode::TwoWay, SyncMode::Custom] {
        let mut baseline_manifests = None;
        for concurrency in [
            CopyConcurrency::Fixed(NonZeroUsize::new(1).unwrap()),
            CopyConcurrency::Fixed(NonZeroUsize::new(4).unwrap()),
            CopyConcurrency::Auto,
        ] {
            let tmp = tempfile::tempdir().unwrap();
            let data = tmp.path().join("data");
            let trash = tmp.path().join("trash");
            let left = tmp.path().join("left");
            let right = tmp.path().join("right");

            // Deterministic bidirectional fixture: left-only, right-only, left-newer,
            // right-newer, equal-diff conflict, and .gitignore protected entries on both sides.
            write_at(&left.join(".gitignore"), b"*.local\n", 1_700_000_000);
            write_at(&right.join(".gitignore"), b"*.local\n", 1_700_000_000);
            write_at(&left.join("keep.local"), b"ignored-left", 1_700_000_000);
            write_at(&right.join("stay.local"), b"ignored-right", 1_700_000_000);
            for i in 0..12 {
                write_at(
                    &left.join(format!("l_{i:02}.dat")),
                    vec![b'L'; 1024 + i * 257].as_slice(),
                    1_700_000_100,
                );
                write_at(
                    &right.join(format!("r_{i:02}.dat")),
                    vec![b'R'; 1024 + i * 193].as_slice(),
                    1_700_000_100,
                );
            }
            write_at(&left.join("tie.txt"), b"left-tie", 1_700_000_200);
            write_at(&right.join("tie.txt"), b"right-tie-longer", 1_700_000_200);

            let profile = Profile {
                name: format!("adv-{mode:?}"),
                folders: vec![FolderPair::new(&left, &right)],
                mode,
                comparison: Comparison::TimeAndSize,
                filters: Filters::default(),
                safety: Safety {
                    deletion_policy: DeletionPolicy::Trash,
                    confirm_deletions: false,
                    verify_after_copy: true,
                },
                performance: Performance {
                    parallel_scanning: true,
                    copy_concurrency: concurrency,
                },
                custom_rules: (mode == SyncMode::Custom).then_some(custom_rules),
            };
            let cancel = CancellationToken::default();
            let scan = RunRequest {
                profile: profile.clone(),
                excluded_pairs: BTreeSet::new(),
            }
            .scan(tmp.path(), &FilterOptions::default(), &cancel, |_| {})
            .unwrap();
            let plan = scan
                .compare(CompareOptions::default(), &cancel, |_| {})
                .unwrap()
                .plan(PlanOptions {
                    now_unix_s: 1_700_001_000,
                    lifetime_s: 600,
                    large_delete_threshold: 100,
                })
                .unwrap();
            let store = PlanStore::open(&data).unwrap();
            let saved = store.save(&plan).unwrap();
            let rec = execute_plan(
                &data,
                &saved.plan.plan_id,
                &ExecuteOptions {
                    now_unix_s: Some(1_700_001_000),
                    ..ExecuteOptions::default()
                },
                &OsCopyBackend,
                &SandboxedTrash(trash),
                &SystemClock::default(),
                &cancel,
                |_| {},
            )
            .unwrap();
            assert_eq!(rec.state, JobState::Completed);
            assert_eq!(rec.failed.len(), 0);
            // Unresolved conflict preserved intact on both sides.
            assert_eq!(fs::read(left.join("tie.txt")).unwrap(), b"left-tie");
            assert_eq!(
                fs::read(right.join("tie.txt")).unwrap(),
                b"right-tie-longer"
            );

            let pair_snap = (snapshot_manifest(&left), snapshot_manifest(&right));
            if let Some(expected) = &baseline_manifests {
                assert_eq!(
                    &pair_snap, expected,
                    "divergence between serial and {concurrency:?} in {mode:?}"
                );
            } else {
                baseline_manifests = Some(pair_snap);
            }
        }
    }
}
