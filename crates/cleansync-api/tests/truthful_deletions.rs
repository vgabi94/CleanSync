//! Reports must describe what happened to deleted files, not what was planned.

use std::{
    fs,
    path::{Path, PathBuf},
    sync::atomic::{AtomicUsize, Ordering},
};

use cleansync_api::{
    ApprovalActor, CancellationToken, CompareOptions, DeletionPolicy, ErrorCode, ExecuteOptions,
    FilterOptions, FolderPair, HistoryStore, JobState, OsCopyBackend, Plan, PlanOptions, PlanStore,
    Profile, RunOutcome, RunRecord, RunRequest, SyncError, SyncMode, SystemClock, TransferSnapshot,
    TrashAdapter, TrashOutcome, execute_plan, inspection::JobStatusInput,
};

/// Sandboxed bin. The first removal always succeeds normally.
struct Bin {
    dir: PathBuf,
    supported: bool,
    done: AtomicUsize,
    after_first: Option<TrashOutcome>,
    cancel_after_first: Option<CancellationToken>,
}

impl Bin {
    fn new(dir: &Path) -> Self {
        let dir = dir.join("bin");
        fs::create_dir_all(&dir).unwrap();
        Self {
            dir,
            supported: true,
            done: AtomicUsize::new(0),
            after_first: None,
            cancel_after_first: None,
        }
    }
}

impl TrashAdapter for Bin {
    fn check_root(&self, _: &Path) -> Result<(), SyncError> {
        if self.supported {
            Ok(())
        } else {
            Err(SyncError::new(
                ErrorCode::SafetyCheckFailed,
                "Removable drive",
            ))
        }
    }

    fn move_to_trash(&self, path: &Path) -> Result<TrashOutcome, SyncError> {
        assert!(self.supported, "deleted on a drive without a bin");
        let n = self.done.fetch_add(1, Ordering::AcqRel);
        if n > 0
            && let Some(outcome) = self.after_first
        {
            fs::remove_file(path).unwrap();
            return Ok(outcome);
        }
        fs::rename(path, self.dir.join(n.to_string())).unwrap();
        if let Some(token) = &self.cancel_after_first {
            token.cancel();
        }
        Ok(TrashOutcome::Recycled)
    }
}

struct Fixture {
    dir: tempfile::TempDir,
    data: PathBuf,
    left: PathBuf,
    right: PathBuf,
}

impl Fixture {
    /// One file to copy and three to delete.
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let (left, right) = (dir.path().join("src"), dir.path().join("dst"));
        fs::create_dir_all(&left).unwrap();
        fs::create_dir_all(&right).unwrap();
        fs::write(left.join("new.txt"), b"new").unwrap();
        for name in ["a.txt", "b.txt", "c.txt"] {
            fs::write(right.join(name), b"old").unwrap();
        }
        Self {
            data: dir.path().join("data"),
            left,
            right,
            dir,
        }
    }

    fn plan(&self, mode: SyncMode, policy: DeletionPolicy) -> Plan {
        let mut profile = Profile {
            name: "Truth".into(),
            folders: vec![FolderPair::new(&self.left, &self.right)],
            mode,
            comparison: Default::default(),
            filters: Default::default(),
            safety: Default::default(),
            performance: Default::default(),
            custom_rules: None,
        };
        profile.safety.deletion_policy = policy;
        let cancel = CancellationToken::default();
        let plan = RunRequest {
            profile,
            excluded_pairs: Default::default(),
        }
        .scan(self.dir.path(), &FilterOptions::default(), &cancel, |_| {})
        .unwrap()
        .compare(CompareOptions::default(), &cancel, |_| {})
        .unwrap()
        .plan(PlanOptions::default())
        .unwrap();
        let store = PlanStore::open(&self.data).unwrap();
        let digest = store.save(&plan).unwrap().action_digest;
        store
            .approve(
                &plan.plan_id,
                &digest,
                ApprovalActor::CliUser,
                cleansync_api::plan_store::now_unix_s(),
            )
            .unwrap();
        plan
    }

    fn run(
        &self,
        plan: &Plan,
        bin: &Bin,
        dry_run: bool,
        cancel: &CancellationToken,
        on_progress: impl Fn(TransferSnapshot) + Send + Sync,
    ) -> Result<RunRecord, SyncError> {
        execute_plan(
            &self.data,
            &plan.plan_id,
            &ExecuteOptions {
                profile_id: Some("truth".into()),
                dry_run,
                ..Default::default()
            },
            &OsCopyBackend,
            bin,
            &SystemClock::default(),
            cancel,
            on_progress,
        )
    }

    fn left_over(&self) -> usize {
        ["a.txt", "b.txt", "c.txt"]
            .iter()
            .filter(|n| self.right.join(n).exists())
            .count()
    }
}

#[test]
fn drives_without_a_bin_block_the_run_before_any_file_changes() {
    let f = Fixture::new();
    let mut bin = Bin::new(f.dir.path());
    bin.supported = false;
    let cancel = CancellationToken::default();

    let plan = f.plan(SyncMode::Mirror, DeletionPolicy::Trash);
    for dry_run in [true, false] {
        let err = f.run(&plan, &bin, dry_run, &cancel, |_| {}).unwrap_err();
        assert_eq!(err.code, ErrorCode::SafetyCheckFailed);
        assert_eq!(err.location.unwrap().pair_id, plan.profile.folders[0].id);
    }
    assert!(!f.right.join("new.txt").exists(), "copied before blocking");
    assert_eq!(f.left_over(), 3);
    let history = HistoryStore::open(&f.data).unwrap();
    assert!(history.list_runs(10).unwrap().is_empty());

    // Explicit permanent deletion still works and is reported as permanent.
    let plan = f.plan(SyncMode::Mirror, DeletionPolicy::Permanent);
    let run = f.run(&plan, &bin, false, &cancel, |_| {}).unwrap();
    assert_eq!((run.trashed.len(), run.permanently_deleted.len()), (0, 3));

    // Nothing to delete means nothing to block.
    let f = Fixture::new();
    let plan = f.plan(SyncMode::Update, DeletionPolicy::Trash);
    let run = f.run(&plan, &bin, false, &cancel, |_| {}).unwrap();
    assert_eq!(run.outcome, RunOutcome::Success);
    assert!(f.right.join("new.txt").exists());
}

#[test]
fn cancelled_runs_still_report_finished_copies_and_removals() {
    let f = Fixture::new();
    let cancel = CancellationToken::default();
    let mut bin = Bin::new(f.dir.path());
    bin.cancel_after_first = Some(cancel.clone());
    let plan = f.plan(SyncMode::Mirror, DeletionPolicy::Trash);
    let run = f.run(&plan, &bin, false, &cancel, |_| {}).unwrap();
    assert_eq!(run.state, JobState::Cancelled);
    assert_eq!(run.copied_files.len(), 1);
    assert_eq!(run.trashed.len(), 1);
    assert_eq!(f.left_over(), 2);

    // `live_progress.rs` covers cancelling while files are still being copied.
}

#[test]
fn an_unexpected_permanent_deletion_is_reported_and_stops_the_pair() {
    let f = Fixture::new();
    let mut bin = Bin::new(f.dir.path());
    bin.after_first = Some(TrashOutcome::UnexpectedPermanentDeletion);
    let plan = f.plan(SyncMode::Mirror, DeletionPolicy::Trash);
    let last = std::sync::Mutex::new(None);
    let run = f
        .run(&plan, &bin, false, &CancellationToken::default(), |s| {
            *last.lock().unwrap() = Some(s);
        })
        .unwrap();
    assert_eq!(run.outcome, RunOutcome::Error);
    assert_eq!((run.trashed.len(), run.permanently_deleted.len()), (1, 1));
    assert_eq!((run.failed.len(), run.skipped.len()), (1, 1));
    assert_eq!(f.left_over(), 1);
    assert_eq!(run.issues[0].operation, "Permanently deleted");
    assert!(!run.issues[0].original_intact);
    // The lost file counts once: copy + recycle completed, one error, one skip.
    let snap = last.into_inner().unwrap().unwrap();
    assert_eq!(
        (snap.items_completed, snap.error_count, snap.skipped_items),
        (2, 1, 1)
    );
    assert_eq!(snap.remaining_items, 0);
}

#[test]
fn older_windows_records_are_not_presented_as_recycled() {
    let f = Fixture::new();
    let plan = f.plan(SyncMode::Mirror, DeletionPolicy::Trash);
    let run = f
        .run(
            &plan,
            &Bin::new(f.dir.path()),
            false,
            &CancellationToken::default(),
            |_| {},
        )
        .unwrap();
    let status = || {
        JobStatusInput {
            job_id: run.job_id.clone(),
        }
        .execute(&f.data, None)
        .unwrap()
    };
    let now = status();
    assert_eq!((now.trashed, now.removed_unverified), (3, 0));

    // Records written before confirmation existed have no such field.
    let path = f.data.join("history").join(format!("{}.json", run.job_id));
    let mut json: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
    json.as_object_mut()
        .unwrap()
        .remove("recycling_confirmed")
        .unwrap();
    let old = json.to_string();
    fs::write(&path, &old).unwrap();
    let legacy = status();
    let expected = if cfg!(target_os = "windows") {
        (0, 3)
    } else {
        (3, 0)
    };
    assert_eq!((legacy.trashed, legacy.removed_unverified), expected);
    assert_eq!(fs::read_to_string(&path).unwrap(), old, "log was rewritten");
}

#[test]
fn each_run_keeps_a_log_of_what_really_happened() {
    let log = |f: &Fixture, id: &str| cleansync_api::run_log_path(&f.data, id);
    let run = |f: &Fixture, dry: bool, cancel_early: bool| {
        fs::write(f.right.join("new.txt"), b"older").unwrap();
        fs::write(f.left.join("extra.txt"), b"x").unwrap();
        let plan = f.plan(SyncMode::Mirror, DeletionPolicy::Trash);
        let cancel = CancellationToken::default();
        let mut bin = Bin::new(f.dir.path());
        bin.cancel_after_first = cancel_early.then(|| cancel.clone());
        f.run(&plan, &bin, dry, &cancel, |_| {}).unwrap()
    };
    let count = |text: &str, label: &str| {
        text.lines()
            .filter(|l| l.split("  ").next() == Some(label))
            .count()
    };

    let f = Fixture::new();
    let done = run(&f, false, false);
    let text = fs::read_to_string(log(&f, &done.job_id).unwrap()).unwrap();
    assert!(text.contains("Mode:      Mirror"), "{text}");
    for (label, n) in [("Created", 1), ("Updated", 1), ("Recycled", 3)] {
        assert_eq!(count(&text, label), n, "{label}\n{text}");
    }
    assert!(text.contains(&f.right.join("extra.txt").display().to_string()));
    assert_eq!(count(&text, "Not deleted"), 0);

    // Work that a cancelled run left behind is listed too.
    let f = Fixture::new();
    let stopped = run(&f, false, true);
    assert_eq!(stopped.state, JobState::Cancelled);
    let text = fs::read_to_string(log(&f, &stopped.job_id).unwrap()).unwrap();
    assert!(text.contains("Result:    Cancelled"), "{text}");
    assert_eq!(count(&text, "Recycled"), 1, "{text}");
    assert_eq!(count(&text, "Not deleted"), 2, "{text}");

    // Dry runs change nothing, and the setting turns logs off.
    let f = Fixture::new();
    let dry = run(&f, true, false);
    assert!(log(&f, &dry.job_id).is_none());
    let (state, _) = cleansync_api::PortableState::open(f.data.clone()).unwrap();
    state.config_set("keep_sync_logs", "false").unwrap();
    let off = run(&f, false, false);
    assert!(log(&f, &off.job_id).is_none());
}
