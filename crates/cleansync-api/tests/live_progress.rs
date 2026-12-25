//! Live progress must match what really happened, as it happens.

use std::{
    collections::BTreeMap,
    fs,
    io::{self, Read},
    path::{Path, PathBuf},
    sync::{
        Mutex,
        atomic::{AtomicU64, AtomicUsize, Ordering},
    },
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use cleansync_api::{
    ActionEvent, ActionOutcome, ActiveJobRegistry, ApprovalActor, CancellationToken,
    CompareOptions, CopyBackend, CopyConcurrency, CopyOptions, DeletionPolicy, EntryKey, ErrorCode,
    ExecuteOptions, FilterOptions, FolderPair, JobState, MonotonicClock, OperationKind,
    OsCopyBackend, Phase, Plan, PlanOptions, PlanStore, Profile, RelativePath, RemoveOptions,
    RunRecord, RunRequest, Side, StageStatus, StagedFile, SyncError, SyncMode, SystemClock,
    TransferSnapshot, TransferStage, TransferTracker, TrashAdapter, TrashOutcome, VolumeIdentity,
    execute_copies, execute_deletions, execute_plan, inspection::JobStatusInput,
};

const SIDE: Side = Side::Right;

fn write_at(path: &Path, data: &[u8], secs: u64) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, data).unwrap();
    let file = fs::File::options().write(true).open(path).unwrap();
    file.set_modified(UNIX_EPOCH + Duration::from_secs(secs))
        .unwrap();
}

struct Fixture {
    dir: tempfile::TempDir,
    pairs: Vec<FolderPair>,
}

impl Fixture {
    fn new(pairs: usize) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let pairs = (0..pairs)
            .map(|i| {
                let (l, r) = (
                    dir.path().join(format!("l{i}")),
                    dir.path().join(format!("r{i}")),
                );
                fs::create_dir_all(&l).unwrap();
                fs::create_dir_all(&r).unwrap();
                FolderPair::new(l, r)
            })
            .collect();
        Self { dir, pairs }
    }

    fn data(&self) -> PathBuf {
        self.dir.path().join("data")
    }

    fn plan(&self, mode: SyncMode, policy: DeletionPolicy, verify: bool) -> Plan {
        let mut profile = Profile {
            name: "Live".into(),
            folders: self.pairs.clone(),
            mode,
            comparison: Default::default(),
            filters: Default::default(),
            safety: Default::default(),
            performance: Default::default(),
            custom_rules: None,
        };
        profile.safety.deletion_policy = policy;
        profile.safety.verify_after_copy = verify;
        let cancel = CancellationToken::default();
        RunRequest {
            profile,
            excluded_pairs: Default::default(),
        }
        .scan(self.dir.path(), &FilterOptions::default(), &cancel, |_| {})
        .unwrap()
        .compare(CompareOptions::default(), &cancel, |_| {})
        .unwrap()
        .plan(PlanOptions::default())
        .unwrap()
    }

    #[allow(clippy::too_many_arguments)]
    fn run(
        &self,
        plan: &Plan,
        workers: usize,
        backend: &TestBackend,
        clock: &dyn MonotonicClock,
        cancel: &CancellationToken,
        on_progress: impl Fn(TransferSnapshot) + Send + Sync,
    ) -> Result<RunRecord, SyncError> {
        let store = PlanStore::open(&self.data()).unwrap();
        let digest = store.save(plan).unwrap().action_digest;
        let now = cleansync_api::plan_store::now_unix_s();
        store
            .approve(&plan.plan_id, &digest, ApprovalActor::CliUser, now)
            .unwrap();
        execute_plan(
            &self.data(),
            &plan.plan_id,
            &ExecuteOptions {
                concurrency: Some(CopyConcurrency::Fixed(workers.try_into().unwrap())),
                ..Default::default()
            },
            backend,
            &Bin::new(self.dir.path()),
            clock,
            cancel,
            on_progress,
        )
    }
}

/// Real files, with slow or failing replacements. Counts every change it makes.
#[derive(Default)]
struct TestBackend {
    changes: AtomicUsize,
    delay: Duration,
    /// File name, error kind and how often it fails.
    failures: Mutex<Vec<(&'static str, io::ErrorKind, usize)>>,
}

impl CopyBackend for TestBackend {
    fn volume_identity(&self, root: &Path) -> Result<VolumeIdentity, SyncError> {
        OsCopyBackend.volume_identity(root)
    }
    fn available_space(&self, dir: &Path) -> Result<Option<u64>, SyncError> {
        OsCopyBackend.available_space(dir)
    }
    fn create_dir_all(&self, path: &Path) -> io::Result<()> {
        OsCopyBackend.create_dir_all(path)
    }
    fn open_read(&self, path: &Path) -> io::Result<Box<dyn Read + Send>> {
        OsCopyBackend.open_read(path)
    }
    fn read_modified(&self, path: &Path) -> io::Result<Option<SystemTime>> {
        OsCopyBackend.read_modified(path)
    }
    fn create_staged(&self, target_dir: &Path) -> io::Result<Box<dyn StagedFile>> {
        self.changes.fetch_add(1, Ordering::AcqRel);
        std::thread::sleep(self.delay);
        OsCopyBackend.create_staged(target_dir)
    }
    fn verify_staged(
        &self,
        staged: &Path,
        digest: &[u8; 32],
        cancel: &CancellationToken,
    ) -> Result<(), SyncError> {
        OsCopyBackend.verify_staged(staged, digest, cancel)
    }
    fn replace_target(&self, staged: &Path, target: &Path) -> io::Result<()> {
        self.changes.fetch_add(1, Ordering::AcqRel);
        std::thread::sleep(self.delay);
        for (name, kind, left) in self.failures.lock().unwrap().iter_mut() {
            if target.ends_with(*name) && *left > 0 {
                *left -= 1;
                return Err((*kind).into());
            }
        }
        OsCopyBackend.replace_target(staged, target)
    }
    fn remove_staged(&self, staged: &Path) -> io::Result<()> {
        OsCopyBackend.remove_staged(staged)
    }
    fn sync_names(&self, dir: &Path, entries: &[&Path]) -> io::Result<()> {
        OsCopyBackend.sync_names(dir, entries)
    }
}

type Hook<'a> = Box<dyn Fn(usize) -> Result<TrashOutcome, SyncError> + Send + Sync + 'a>;

/// Sandboxed bin. The hook picks the outcome of the nth removal.
struct Bin<'a> {
    dir: PathBuf,
    count: AtomicUsize,
    hook: Hook<'a>,
}

impl<'a> Bin<'a> {
    fn new(dir: &Path) -> Self {
        Self::with(dir, Box::new(|_| Ok(TrashOutcome::Recycled)))
    }

    fn with(dir: &Path, hook: Hook<'a>) -> Self {
        let dir = dir.join("bin");
        fs::create_dir_all(&dir).unwrap();
        Self {
            dir,
            count: AtomicUsize::new(0),
            hook,
        }
    }
}

impl TrashAdapter for Bin<'_> {
    fn check_root(&self, _: &Path) -> Result<(), SyncError> {
        Ok(())
    }
    fn move_to_trash(&self, path: &Path) -> Result<TrashOutcome, SyncError> {
        let n = self.count.fetch_add(1, Ordering::AcqRel);
        let outcome = (self.hook)(n)?;
        fs::rename(path, self.dir.join(uuid(n))).unwrap();
        Ok(outcome)
    }
}

fn uuid(n: usize) -> String {
    static NEXT: AtomicUsize = AtomicUsize::new(0);
    format!("{n}-{}", NEXT.fetch_add(1, Ordering::Relaxed))
}

fn name(outcome: ActionOutcome) -> &'static str {
    match outcome {
        ActionOutcome::Copied { .. } => "copied",
        ActionOutcome::CreatedFolder => "folder",
        ActionOutcome::Recycled => "recycled",
        ActionOutcome::PermanentlyDeleted => "permanent",
        ActionOutcome::LostInsteadOfRecycled(_) => "lost",
        ActionOutcome::Skipped => "skipped",
        ActionOutcome::Failed(_) => "failed",
    }
}

/// Outcomes by path. Panics if anything finishes twice.
#[derive(Default)]
struct Outcomes(Mutex<BTreeMap<String, &'static str>>);

impl Outcomes {
    fn record(&self, key: &EntryKey, outcome: ActionOutcome) {
        let path = key.relative_path.as_path().display().to_string();
        let path = path.replace('\\', "/");
        let before = self.0.lock().unwrap().insert(path.clone(), name(outcome));
        assert_eq!(before, None, "{path} finished twice");
    }

    fn count(&self, name: &str) -> usize {
        let all = self.0.lock().unwrap();
        all.values().filter(|n| **n == name).count()
    }
}

#[test]
fn copies_finish_exactly_once_and_only_when_the_target_is_real() {
    for workers in [1, 4] {
        let f = Fixture::new(2);
        let (l0, r0) = (&f.pairs[0].left, &f.pairs[0].right);
        for name in [
            "zero.txt",
            "sub/a.txt",
            "retry.txt",
            "locked.txt",
            "upd.txt",
        ] {
            let data = if name == "zero.txt" { "" } else { name };
            write_at(&l0.join(name), data.as_bytes(), 2_000);
        }
        write_at(&r0.join("upd.txt"), b"old", 1_000);
        // The second pair hits a full drive at once.
        for i in 0..6 {
            write_at(&f.pairs[1].left.join(format!("x{i}.txt")), b"x", 2_000);
        }
        let backend = TestBackend {
            delay: Duration::from_millis(5),
            ..Default::default()
        };
        let mut failures = vec![
            ("retry.txt", io::ErrorKind::Interrupted, 1),
            ("locked.txt", io::ErrorKind::PermissionDenied, usize::MAX),
        ];
        for x in ["x0.txt", "x1.txt", "x2.txt", "x3.txt", "x4.txt", "x5.txt"] {
            failures.push((x, io::ErrorKind::StorageFull, usize::MAX));
        }
        *backend.failures.lock().unwrap() = failures;
        let plan = f.plan(SyncMode::Update, DeletionPolicy::Trash, true);

        let seen = Outcomes::default();
        let starts = Mutex::new(BTreeMap::<EntryKey, usize>::new());
        let tracker = Mutex::new(TransferTracker::for_plan("j".into(), &plan, 0));
        let report = execute_copies(
            &plan,
            &backend,
            &CopyOptions {
                concurrency: Some(CopyConcurrency::Fixed(workers.try_into().unwrap())),
                batch_files: Some(1),
                ..Default::default()
            },
            &CancellationToken::default(),
            |event| {
                tracker.lock().unwrap().apply(event, 0);
                match event {
                    ActionEvent::Started { key, .. } => {
                        *starts.lock().unwrap().entry(key.clone()).or_default() += 1;
                    }
                    ActionEvent::Finished { key, side, outcome } => {
                        assert_eq!(side, SIDE);
                        let pair = f.pairs.iter().find(|p| p.id == key.pair_id).unwrap();
                        let path = key.relative_path.as_path();
                        match outcome {
                            ActionOutcome::Copied { bytes } => {
                                let data = fs::read(pair.right.join(path)).unwrap();
                                assert_eq!(data, fs::read(pair.left.join(path)).unwrap());
                                assert_eq!(data.len() as u64, bytes);
                            }
                            ActionOutcome::CreatedFolder => {
                                assert!(pair.right.join(path).is_dir());
                            }
                            _ => {}
                        }
                        seen.record(key, outcome);
                    }
                    _ => {}
                }
            },
        )
        .unwrap();

        let all = seen.0.lock().unwrap().clone();
        assert_eq!(all.len(), plan.counts().total_changes(), "{all:?}");
        for (path, expected) in [
            ("zero.txt", "copied"),
            ("sub", "folder"),
            ("sub/a.txt", "copied"),
            ("retry.txt", "copied"),
            ("upd.txt", "copied"),
            ("locked.txt", "failed"),
        ] {
            assert_eq!(all[path], expected, "{path}");
        }
        assert_eq!(seen.count("skipped"), report.skipped.len());
        assert_eq!(seen.count("failed"), report.failed.len());
        assert_eq!(seen.count("copied"), report.copied_files.len());
        let (failed, skipped) = (report.failed.len() - 1, report.skipped.len());
        assert_eq!(failed + skipped, 6);
        assert!(failed <= workers && skipped > 0, "{failed} {skipped}");

        // A retry starts over without counting its bytes twice.
        let starts = starts.into_inner().unwrap();
        let retried = starts
            .iter()
            .find(|(k, _)| k.relative_path.as_path().ends_with("retry.txt"));
        assert_eq!(retried.unwrap().1, &2);
        let snap = tracker.into_inner().unwrap().snapshot(0);
        assert_eq!(snap.bytes_completed, report.bytes_copied);
        assert_eq!(snap.remaining_items, 0);
        assert_eq!(
            (snap.totals.files_created, snap.totals.files_updated),
            (3, 1)
        );
        assert_eq!(snap.totals.folders_created, 1);
        assert_eq!(snap.items_completed, 5);
        assert_eq!(snap.skipped_items as usize, skipped);
        assert!(snap.active_files.is_empty() && snap.current.is_none());
    }
}

fn deletion_fixture(files: usize) -> Fixture {
    let f = Fixture::new(1);
    for i in 0..files {
        let path = format!("old/f{i:02}.txt");
        write_at(&f.pairs[0].right.join(path), b"old", 1_000);
    }
    f
}

#[test]
fn removals_are_reported_as_they_happen_whatever_the_outcome() {
    let refused = || Err(SyncError::new(ErrorCode::SafetyCheckFailed, "refused"));
    let lost = || Ok(TrashOutcome::UnexpectedPermanentDeletion);
    type Case<'a> = (
        DeletionPolicy,
        Option<&'a (dyn Fn() -> Result<TrashOutcome, SyncError> + Send + Sync)>,
        &'a [(&'a str, usize)],
    );
    // Four files and their folder. The third removal misbehaves.
    let cases: [Case; 4] = [
        (DeletionPolicy::Trash, None, &[("recycled", 5)]),
        (DeletionPolicy::Permanent, None, &[("permanent", 5)]),
        (
            DeletionPolicy::Trash,
            Some(&refused),
            &[("recycled", 2), ("failed", 1), ("skipped", 2)],
        ),
        (
            DeletionPolicy::Trash,
            Some(&lost),
            &[("recycled", 2), ("lost", 1), ("skipped", 2)],
        ),
    ];
    for (policy, third, expected) in cases {
        let f = deletion_fixture(4);
        let plan = f.plan(SyncMode::Mirror, policy, false);
        let bin = Bin::with(
            f.dir.path(),
            Box::new(move |n| match third {
                Some(third) if n == 2 => third(),
                _ => Ok(TrashOutcome::Recycled),
            }),
        );
        let seen = Outcomes::default();
        let options = RemoveOptions {
            allow_permanent: true,
            ..Default::default()
        };
        let cancel = CancellationToken::default();
        let report = execute_deletions(&plan, &OsCopyBackend, &bin, &options, &cancel, |event| {
            let ActionEvent::Finished { key, outcome, .. } = event else {
                return;
            };
            seen.record(key, outcome);
            let gone = !f.pairs[0].right.join(key.relative_path.as_path()).exists();
            let removed = ["recycled", "permanent", "lost"].contains(&name(outcome));
            assert_eq!(gone, removed);
            // Told straight away, not after the batch.
            if policy == DeletionPolicy::Trash && removed {
                let so_far = seen.0.lock().unwrap().len();
                assert_eq!(bin.count.load(Ordering::Acquire), so_far);
            }
        })
        .unwrap();
        for (outcome, count) in expected {
            assert_eq!(seen.count(outcome), *count, "{outcome}");
        }
        assert_eq!(seen.0.lock().unwrap().len(), 5);
        assert_eq!(report.skipped.len(), seen.count("skipped"));
        let failed = seen.count("failed") + seen.count("lost");
        assert_eq!(report.failed.len(), failed);
        assert_eq!(report.trashed.len(), seen.count("recycled"));
        assert_eq!(
            report.permanently_deleted.len(),
            seen.count("permanent") + seen.count("lost")
        );
    }
}

#[test]
fn deletions_pause_and_cancel_between_entries() {
    for (policy, resume) in [
        (DeletionPolicy::Trash, true),
        (DeletionPolicy::Trash, false),
        (DeletionPolicy::Permanent, true),
    ] {
        let f = deletion_fixture(8);
        let old = f.pairs[0].right.join("old");
        let left = || fs::read_dir(&old).map_or(0, |d| d.count());
        let plan = f.plan(SyncMode::Mirror, policy, false);
        let cancel = CancellationToken::default();
        let bin = Bin::new(f.dir.path());
        let (seen, next) = (Outcomes::default(), Mutex::new(Vec::new()));
        let options = RemoveOptions {
            allow_permanent: true,
            ..Default::default()
        };
        let report = std::thread::scope(|scope| {
            let worker = scope.spawn(|| {
                execute_deletions(&plan, &OsCopyBackend, &bin, &options, &cancel, |event| {
                    match event {
                        ActionEvent::Finished { key, outcome, .. } => {
                            seen.record(key, outcome);
                            if seen.0.lock().unwrap().len() == 3 {
                                cancel.set_paused(true);
                            }
                        }
                        ActionEvent::Next { key, .. } => next.lock().unwrap().push(key.clone()),
                        _ => {}
                    }
                })
                .unwrap()
            });
            while !cancel.is_settled() {
                std::thread::yield_now();
            }
            // Stopped after three, with the fourth named and still there.
            std::thread::sleep(Duration::from_millis(50));
            assert_eq!(left(), 5);
            let upcoming = next.lock().unwrap().clone();
            assert_eq!(upcoming.len(), 1);
            let path = upcoming[0].relative_path.as_path();
            assert!(f.pairs[0].right.join(path).exists());
            if resume {
                cancel.set_paused(false);
            } else {
                cancel.cancel();
            }
            worker.join().unwrap()
        });
        let removed = if resume { 9 } else { 3 };
        assert_eq!(seen.0.lock().unwrap().len(), removed);
        assert_eq!(report.cancelled, !resume);
        assert!(report.failed.is_empty() && report.skipped.is_empty());
        assert_eq!(
            report.trashed.len() + report.permanently_deleted.len(),
            removed
        );
        assert_eq!(left(), if resume { 0 } else { 5 });
    }
}

fn keys(count: usize) -> Vec<EntryKey> {
    let pair_id = FolderPair::new("l", "r").id;
    (0..count)
        .map(|i| EntryKey {
            pair_id,
            relative_path: RelativePath::try_from(format!("f{i}")).unwrap(),
        })
        .collect()
}

fn finish(tracker: &mut TransferTracker, key: &EntryKey, outcome: ActionOutcome, now: u64) {
    let side = SIDE;
    tracker.apply(ActionEvent::Finished { key, side, outcome }, now);
}

fn copy(tracker: &mut TransferTracker, key: &EntryKey, bytes: u64, now: u64) {
    tracker.apply(ActionEvent::Started { key, side: SIDE }, now);
    if bytes > 0 {
        tracker.apply(ActionEvent::Bytes { key, bytes }, now);
    }
    tracker.apply(ActionEvent::Written { key }, now);
    finish(tracker, key, ActionOutcome::Copied { bytes }, now);
}

#[test]
fn overall_progress_rounds_and_waits_for_finalization() {
    let keys = keys(3_000);
    let error = SyncError::new(ErrorCode::Unexpected, "x");
    let mut t = TransferTracker::new("j".into(), 1_950, 1_050, 1_950, 0);
    let status =
        |t: &TransferTracker| -> Vec<_> { t.snapshot(0).stages.iter().map(|s| s.status).collect() };
    use StageStatus::{Current, Finished, Pending, Stopped};
    for (i, key) in keys.iter().enumerate() {
        match i {
            // Failures and skips move overall progress too.
            10 => finish(&mut t, key, ActionOutcome::Failed(&error), 0),
            11 => finish(&mut t, key, ActionOutcome::Skipped, 0),
            0..1_950 => copy(&mut t, key, 1, 0),
            _ => finish(&mut t, key, ActionOutcome::Recycled, 0),
        }
        let snap = t.snapshot(0);
        match i + 1 {
            14 => assert_eq!(snap.percent, 0),
            15 => assert_eq!(snap.percent, 1),
            1_284 => assert_eq!((snap.percent, snap.remaining_items), (43, 1_716)),
            1_950 => {
                assert_eq!(status(&t), [Current, Pending, Pending]);
                t.set_stage(TransferStage::Deleting, 0);
            }
            2_664 => {
                assert_eq!((snap.percent, snap.remaining_items), (89, 336));
                assert_eq!(snap.totals.recycled, 714);
                assert_eq!(snap.bytes_completed, 1_948);
                assert_eq!(status(&t), [Finished, Current, Pending]);
            }
            _ => {}
        }
    }
    assert_eq!(
        (t.snapshot(0).percent, t.snapshot(0).completed),
        (99, false)
    );
    t.set_stage(TransferStage::Finalizing, 0);
    assert_eq!(t.snapshot(0).percent, 99);
    assert_eq!(status(&t), [Finished, Finished, Current]);
    t.complete();
    let done = t.snapshot(0);
    assert_eq!((done.percent, done.completed), (100, true));
    assert_eq!((done.error_count, done.skipped_items), (1, 1));
    assert_eq!(done.recent_activity.len(), 200);
    assert_eq!(done.recent_activity[0].path, "f2999");

    // Empty stages are left out.
    use TransferStage::{Copying, Deleting, Finalizing};
    for (copies, deletions, expected) in [
        (1, 0, vec![Copying, Finalizing]),
        (0, 1, vec![Deleting, Finalizing]),
        (0, 0, vec![Finalizing]),
    ] {
        let snap = TransferTracker::new("j".into(), copies, deletions, 0, 0).snapshot(0);
        let stages: Vec<_> = snap.stages.iter().map(|s| s.stage).collect();
        assert_eq!((stages, snap.percent), (expected.clone(), 0));
        assert_eq!(snap.stage, expected[0]);
    }

    // A cancelled run never reaches 100, even once it is saved.
    let mut t = TransferTracker::new("j".into(), 2, 1, 2, 0);
    copy(&mut t, &keys[0], 1, 0);
    t.set_stage(TransferStage::Finalizing, 0);
    t.complete();
    assert!(!t.snapshot(0).completed && t.snapshot(0).percent == 33);
    assert_eq!(status(&t), [Stopped, Stopped, Current]);
}

#[test]
fn rates_and_estimates_follow_the_current_stage() {
    let keys = keys(400);

    // Zero-byte files are estimated by file, once there is enough to go on.
    let mut t = TransferTracker::new("j".into(), 100, 300, 0, 0);
    for (i, key) in keys[..40].iter().enumerate() {
        copy(&mut t, key, 0, i as u64 * 100);
        if i == 10 {
            assert_eq!(t.snapshot(1_000).stage_eta_seconds, None);
        }
    }
    let snap = t.snapshot(4_000);
    assert_eq!((snap.files_per_sec, snap.entries_per_sec), (10., 0.));
    assert_eq!(snap.stage_eta_seconds, Some(6));
    assert_eq!((snap.current_bytes_per_sec, snap.eta_seconds), (0, None));

    // A pause freezes everything and leaves no gap.
    assert!(t.set_paused(true, 4_000) && !t.set_paused(true, 5_000));
    let paused = t.snapshot(60_000);
    assert_eq!(
        (paused.phase, paused.elapsed_active_ms),
        (Phase::Paused, 4_000)
    );
    assert_eq!((paused.files_per_sec, paused.stage_eta_seconds), (0., None));
    assert_eq!(paused.entry_samples_60s, snap.entry_samples_60s);
    assert!(t.set_paused(false, 104_000));
    assert_eq!(t.snapshot(104_000).files_per_sec, 10.);

    // A stall plots zero and drops the estimate.
    let stalled = t.snapshot(104_000 + 11_000);
    assert_eq!(
        (stalled.files_per_sec, stalled.stage_eta_seconds),
        (0., None)
    );
    assert_eq!(stalled.entry_samples_60s[59], 0);

    // A new stage starts from nothing. A burst does not become a wild estimate.
    let start = 120_000;
    t.set_stage(TransferStage::Deleting, start);
    let reset = t.snapshot(start);
    assert_eq!(reset.entry_samples_60s, vec![0; 60]);
    assert_eq!((reset.files_per_sec, reset.stage_eta_seconds), (0., None));
    for key in &keys[100..200] {
        finish(&mut t, key, ActionOutcome::Recycled, start + 10);
    }
    let burst = t.snapshot(start + 20);
    assert_eq!(
        (burst.entries_per_sec, burst.stage_eta_seconds),
        (100., None)
    );
    let later = t.snapshot(start + 4_000);
    assert_eq!(
        (later.entries_per_sec, later.stage_eta_seconds),
        (25., Some(8))
    );
    assert_eq!(later.samples_60s, vec![0; 60]);

    // Small files move few bytes. That must not make the large ones look slow.
    // 300 files take 10 ms each, then 100 files of 100 MB run at 1 GB/s: 13 s.
    let mut t = TransferTracker::new("j".into(), 400, 0, 10_000_000_000, 0);
    for (i, key) in keys[..300].iter().enumerate() {
        copy(&mut t, key, 1_000, i as u64 * 10);
    }
    let small = t.snapshot(2_999);
    assert!(small.eta_seconds.unwrap() > 10_000);
    let estimate = small.stage_eta_seconds.unwrap();
    assert!(estimate < 60, "{estimate}");
    for (i, key) in keys[300..350].iter().enumerate() {
        copy(&mut t, key, 100_000_000, 3_000 + i as u64 * 100);
    }
    let estimate = t.snapshot(8_000).stage_eta_seconds.unwrap();
    assert!((4..=7).contains(&estimate), "{estimate}");

    // Large files are estimated by bytes. Each reports its own speed.
    let mut t = TransferTracker::new("j".into(), 2, 0, 40_000_000, 0);
    for key in &keys[..2] {
        t.apply(ActionEvent::Started { key, side: SIDE }, 0);
    }
    assert_eq!(t.snapshot(100).active_files[0].bytes_per_second, None);
    for sec in 0..4 {
        for (key, bytes) in [(&keys[0], 3_000_000), (&keys[1], 1_000_000)] {
            t.apply(ActionEvent::Bytes { key, bytes }, sec * 1_000);
        }
    }
    let snap = t.snapshot(3_999);
    assert_eq!(snap.stage_eta_seconds, Some(6));
    assert_eq!(snap.eta_seconds, snap.stage_eta_seconds);
    let speeds: Vec<_> = snap
        .active_files
        .iter()
        .map(|a| a.bytes_per_second)
        .collect();
    assert_eq!(speeds.len(), 2);
    assert!(speeds[0].unwrap() > 2 * speeds[1].unwrap(), "{speeds:?}");

    // A failed copy takes its bytes back. A saved group is not an active file.
    let error = SyncError::new(ErrorCode::Unexpected, "x");
    finish(&mut t, &keys[0], ActionOutcome::Failed(&error), 4_000);
    assert_eq!(t.snapshot(4_000).bytes_completed, 4_000_000);
    t.apply(ActionEvent::Written { key: &keys[1] }, 4_000);
    t.apply(ActionEvent::Saving { files: 1 }, 4_000);
    let saving = t.snapshot(4_000);
    assert!(saving.active_files.is_empty());
    let current = saving.current.unwrap();
    assert_eq!(
        (current.kind, current.files),
        (OperationKind::Saving, Some(1))
    );
    // Cancelled before it replaced its target, so it never counted.
    t.set_stage(TransferStage::Finalizing, 4_000);
    assert_eq!(t.snapshot(4_000).bytes_completed, 0);
}

#[test]
fn older_snapshots_still_load_and_live_status_counts_confirmed_results() {
    let keys = keys(3);
    let mut t = TransferTracker::new("live".into(), 3, 1, 3, 0);
    copy(&mut t, &keys[0], 1, 0);
    finish(&mut t, &keys[1], ActionOutcome::CreatedFolder, 0);
    t.set_stage(TransferStage::Deleting, 0);
    finish(&mut t, &keys[2], ActionOutcome::Recycled, 0);
    let snap = t.snapshot(0);

    let mut json = serde_json::to_value(&snap).unwrap();
    assert_eq!(
        serde_json::from_value::<TransferSnapshot>(json.clone()).unwrap(),
        snap
    );
    for field in [
        "stage",
        "stages",
        "entries_processed",
        "percent",
        "completed",
        "totals",
        "files_per_sec",
        "entries_per_sec",
        "entry_samples_60s",
        "stage_eta_seconds",
        "current",
    ] {
        json.as_object_mut().unwrap().remove(field);
    }
    let old: TransferSnapshot = serde_json::from_value(json).unwrap();
    assert_eq!(old.bytes_completed, snap.bytes_completed);

    let registry = ActiveJobRegistry::default();
    registry.register("live".into(), "plan".into(), 1, Default::default(), snap);
    let status = JobStatusInput {
        job_id: "live".into(),
    }
    .execute(Path::new("unused"), Some(&registry))
    .unwrap();
    assert_eq!(status.state, JobState::Running);
    assert_eq!((status.copied_files, status.created_dirs), (1, 1));
    assert_eq!((status.trashed, status.permanently_deleted), (1, 0));
}

struct StepClock(AtomicU64, u64);
impl MonotonicClock for StepClock {
    fn now_ms(&self) -> u64 {
        self.0.fetch_add(self.1, Ordering::AcqRel)
    }
}

fn mixed_fixture() -> Fixture {
    let f = Fixture::new(1);
    for i in 0..60 {
        write_at(&f.pairs[0].left.join(format!("new/{i}")), b"data", 2_000);
    }
    write_at(&f.pairs[0].left.join("zero"), b"", 2_000);
    write_at(&f.pairs[0].left.join("upd"), b"newer", 2_000);
    write_at(&f.pairs[0].right.join("upd"), b"old", 1_000);
    for i in 0..20 {
        write_at(&f.pairs[0].right.join(format!("gone/{i}")), b"old", 1_000);
    }
    f
}

#[test]
fn live_snapshots_agree_with_the_final_record() {
    // One step per clock reading makes ordinary updates cross the limit often.
    for (workers, step) in [(1, 1), (4, 7)] {
        let f = mixed_fixture();
        let backend = TestBackend::default();
        backend
            .failures
            .lock()
            .unwrap()
            .push(("7", io::ErrorKind::PermissionDenied, usize::MAX));
        let plan = f.plan(SyncMode::Mirror, DeletionPolicy::Trash, false);
        let clock = StepClock(AtomicU64::new(0), step);
        let snaps = Mutex::new(Vec::new());
        let cancel = CancellationToken::default();
        let run = f
            .run(&plan, workers, &backend, &clock, &cancel, |s| {
                snaps.lock().unwrap().push(s)
            })
            .unwrap();
        let snaps = snaps.into_inner().unwrap();

        // Ordinary updates are limited. Everything else is a change of stage,
        // step or completion, plus the first snapshot.
        let ordinary = clock.0.load(Ordering::Acquire) as usize / 100 + 1;
        assert!(snaps.len() <= ordinary + 5, "{} {ordinary}", snaps.len());
        for pair in snaps.windows(2) {
            assert!(pair[0].entries_processed <= pair[1].entries_processed);
            assert!(pair[0].percent <= pair[1].percent);
            assert!(pair[0].stage <= pair[1].stage);
        }
        for stage in [
            TransferStage::Copying,
            TransferStage::Deleting,
            TransferStage::Finalizing,
        ] {
            assert!(snaps.iter().any(|s| s.stage == stage), "{stage:?}");
        }
        assert!(snaps.iter().any(|s| {
            let kind = s.current.as_ref().map(|c| c.kind);
            kind == Some(OperationKind::SavingHistory) && s.percent == 99
        }));

        let last = snaps.last().unwrap();
        assert!(last.completed && last.percent == 100);
        assert_eq!(snaps.iter().filter(|s| s.percent == 100).count(), 1);
        assert_eq!(last.items_total as usize, plan.counts().total_changes());
        let totals = last.totals;
        assert_eq!(totals.files_created as usize, run.created_files_count);
        assert_eq!(totals.files_updated as usize, run.updated_files_count);
        assert_eq!(totals.folders_created as usize, run.created_dirs.len());
        assert_eq!(totals.recycled as usize, run.trashed.len());
        assert_eq!(last.bytes_completed, run.bytes_copied);
        assert_eq!(last.error_count as usize, run.failed.len());
        assert_eq!(run.failed.len(), 1);
        assert_eq!(last.skipped_items as usize, run.skipped.len());
    }
}

#[test]
fn a_failed_finalization_never_looks_complete() {
    // Block the folder that the last step writes to, just before it does.
    for (mode, folder) in [
        (SyncMode::Mirror, "history"),
        (SyncMode::TwoWay, "baselines"),
    ] {
        let f = Fixture::new(1);
        write_at(&f.pairs[0].left.join("a.txt"), b"a", 2_000);
        let plan = f.plan(mode, DeletionPolicy::Trash, false);
        let target = f.data().join(folder);
        let snaps = Mutex::new(Vec::new());
        let result = f.run(
            &plan,
            1,
            &TestBackend::default(),
            &SystemClock::default(),
            &CancellationToken::default(),
            |s| {
                let kind = s.current.as_ref().map(|c| c.kind);
                if kind == Some(OperationKind::SavingHistory) && !target.is_file() {
                    let _ = fs::remove_dir_all(&target);
                    fs::write(&target, b"in the way").unwrap();
                }
                snaps.lock().unwrap().push(s);
            },
        );
        assert!(result.is_err(), "{folder}");
        let snaps = snaps.into_inner().unwrap();
        assert!(snaps.iter().all(|s| !s.completed && s.percent < 100));
        let last = snaps.last().unwrap();
        assert_eq!((last.percent, last.remaining_items), (99, 0));
        assert_eq!(last.stage, TransferStage::Finalizing);
    }
}

#[test]
fn a_pause_is_shown_once_every_worker_has_stopped() {
    for (workers, resume) in [(1, true), (4, true), (4, false)] {
        let f = mixed_fixture();
        let plan = f.plan(SyncMode::Mirror, DeletionPolicy::Trash, false);
        let backend = TestBackend {
            delay: Duration::from_millis(15),
            ..Default::default()
        };
        let cancel = CancellationToken::default();
        let snaps = Mutex::new(Vec::<TransferSnapshot>::new());
        let run = std::thread::scope(|scope| {
            let worker = scope.spawn(|| {
                let clock = SystemClock::default();
                f.run(&plan, workers, &backend, &clock, &cancel, |s| {
                    if s.bytes_completed > 0 && snaps.lock().unwrap().iter().all(|s| !s.paused) {
                        cancel.set_paused(true);
                    }
                    snaps.lock().unwrap().push(s);
                })
                .unwrap()
            });
            let started = std::time::Instant::now();
            while !snaps.lock().unwrap().last().is_some_and(|s| s.paused) {
                assert!(started.elapsed() < Duration::from_secs(20), "never paused");
                std::thread::yield_now();
            }
            let (changes, seen) = (
                backend.changes.load(Ordering::Acquire),
                snaps.lock().unwrap().len(),
            );
            std::thread::sleep(Duration::from_millis(250));
            assert_eq!(backend.changes.load(Ordering::Acquire), changes);
            // Nothing moves, so there is nothing to publish.
            assert_eq!(snaps.lock().unwrap().len(), seen);
            if resume {
                cancel.set_paused(false);
            } else {
                cancel.cancel();
            }
            worker.join().unwrap()
        });
        let snaps = snaps.into_inner().unwrap();
        let at = snaps.iter().position(|s| s.paused).unwrap();
        let (paused, last) = (&snaps[at], snaps.last().unwrap());
        assert_eq!(paused.phase, Phase::Paused);
        assert_eq!(paused.stage_eta_seconds, None);
        assert!(!last.paused);
        // The quarter second of waiting is not active time.
        let gap = snaps[at + 1].elapsed_active_ms - paused.elapsed_active_ms;
        assert!(gap < 200, "{gap}");
        assert_eq!(last.completed, resume);
        let state = if resume {
            JobState::Completed
        } else {
            JobState::Cancelled
        };
        assert_eq!(run.state, state);
        let copied = last.totals.files_created + last.totals.files_updated;
        assert_eq!(copied as usize, run.copied_files.len());
        assert_eq!(last.bytes_completed, run.bytes_copied);
        assert_eq!(last.totals.recycled as usize, run.trashed.len());
        // The record matches the disk, whether or not the run was cut short.
        let pair = &f.pairs[0];
        let files = |path: &str| fs::read_dir(pair.right.join(path)).map_or(0, |d| d.count());
        let updated = fs::read(pair.right.join("upd")).unwrap() == b"newer";
        let zero = pair.right.join("zero").exists();
        let on_disk = files("new") + usize::from(updated) + usize::from(zero);
        assert_eq!(run.copied_files.len(), on_disk);
        if resume {
            assert_eq!((on_disk, files("gone")), (62, 0));
        } else {
            assert!(on_disk < 62 && run.trashed.is_empty());
            assert_eq!(files("gone"), 20);
        }
    }
}
