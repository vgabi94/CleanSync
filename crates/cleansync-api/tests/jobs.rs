use std::{
    collections::BTreeSet,
    fs,
    path::{Path, PathBuf},
    sync::{
        Mutex,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, UNIX_EPOCH},
};

use cleansync_api::{
    ActionEvent, ActionOutcome, ApprovalActor, CancellationToken, CompareOptions, Comparison,
    EntryKey, ErrorCode, ExecuteOptions, FilterOptions, Filters, FolderPair, HistoryMode,
    HistoryStore, JobState, MonotonicClock, OVERDUE_THRESHOLD_SECS, OsCopyBackend, Performance,
    Phase, PlanOptions, PlanStore, Profile, RelativePath, RunOutcome, RunRecord, RunRequest,
    Safety, Side, SyncError, SyncMode, TransferTracker, TrashAdapter, execute_plan,
    inspection::{
        CancelJobInput, ExecutionResult, GetSyncHistoryInput, JobStatusInput, JobsListInput,
    },
};

struct FakeClock(AtomicU64);
impl MonotonicClock for FakeClock {
    fn now_ms(&self) -> u64 {
        self.0.load(Ordering::Acquire)
    }
}

struct TestTrash {
    dir: PathBuf,
    fail: bool,
}

impl TrashAdapter for TestTrash {
    fn move_to_trash(&self, path: &Path) -> Result<cleansync_api::TrashOutcome, SyncError> {
        if self.fail {
            return Err(SyncError::new(
                ErrorCode::SafetyCheckFailed,
                "Trash unavailable",
            ));
        }
        fs::create_dir_all(&self.dir).unwrap();
        let target = self.dir.join(format!(
            "{}_{}",
            fs::read_dir(&self.dir).unwrap().count(),
            path.file_name().unwrap().to_string_lossy()
        ));
        fs::rename(path, target)
            .map_err(|e| SyncError::new(ErrorCode::Unexpected, e.to_string()))?;
        Ok(cleansync_api::TrashOutcome::Recycled)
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

#[test]
fn transfer_tracker_excludes_paused_time_detects_stalls_and_computes_eta() {
    let pair = FolderPair::new("src", "dst").id;
    let k1 = EntryKey {
        pair_id: pair,
        relative_path: RelativePath::try_from("a.bin".to_owned()).unwrap(),
    };
    let k2 = EntryKey {
        pair_id: pair,
        relative_path: RelativePath::try_from("b.bin".to_owned()).unwrap(),
    };
    let mut tracker = TransferTracker::new("job_1".into(), 2, 0, 1_000_000, 1_000);
    let bytes = |t: &mut TransferTracker, key: &EntryKey, now| {
        t.apply(
            ActionEvent::Bytes {
                key,
                bytes: 100_000,
            },
            now,
        );
    };
    let side = Side::Right;
    tracker.apply(ActionEvent::Started { key: &k1, side }, 1_000);
    tracker.apply(ActionEvent::Started { key: &k2, side }, 1_000);

    // Before enough active time, ETA is None ("Estimating").
    bytes(&mut tracker, &k1, 1_200);
    assert_eq!(tracker.snapshot(1_200).eta_seconds, None);

    // Steady parallel transfer at 100_000 bytes/sec across 2 active seconds.
    bytes(&mut tracker, &k2, 2_000);
    bytes(&mut tracker, &k1, 3_000);
    let snap = tracker.snapshot(3_000);
    assert_eq!(snap.active_files.len(), 2);
    assert_eq!(snap.bytes_completed, 300_000);
    assert_eq!(snap.current_bytes_per_sec, 100_000);
    assert_eq!(
        (snap.eta_seconds, snap.stage_eta_seconds),
        (Some(7), Some(5))
    );
    assert_eq!(snap.samples_60s.len(), 60);

    // Pause for 10 seconds -> paused time is excluded and ETA suppressed while paused.
    tracker.set_paused(true, 3_000);
    let paused = tracker.snapshot(13_000);
    assert!(paused.paused);
    assert_eq!(paused.phase, Phase::Paused);
    assert_eq!(paused.elapsed_active_ms, 2_000);
    assert_eq!(paused.current_bytes_per_sec, 0);
    assert_eq!(paused.eta_seconds, None);

    // Resume at t=13_000 -> active clock continues from 2_000 ms without jumping!
    tracker.set_paused(false, 13_000);
    let resumed = tracker.snapshot(13_000);
    assert_eq!(resumed.elapsed_active_ms, 2_000);

    // Stall for 4 active seconds -> throughput drops to 0 and ETA clears.
    let stalled = tracker.snapshot(17_000);
    assert_eq!(stalled.current_bytes_per_sec, 0);
    assert_eq!(stalled.eta_seconds, None);

    // Completing items clears them from active_files and records newest-first activity.
    for (key, outcome, now) in [
        (&k1, ActionOutcome::Copied { bytes: 200_000 }, 17_100),
        (&k2, ActionOutcome::Skipped, 17_200),
    ] {
        tracker.apply(ActionEvent::Finished { key, side, outcome }, now);
    }
    let done = tracker.snapshot(17_200);
    assert!(done.active_files.is_empty());
    assert_eq!(done.items_completed, 1);
    assert_eq!(done.skipped_items, 1);
    assert_eq!(done.remaining_items, 0);
    assert_eq!(done.recent_activity[0].path, "b.bin");
    assert_eq!(done.recent_activity[1].path, "a.bin");
}

#[test]
fn history_tracks_last_sync_and_log_independently_overdue_boundary_and_recovery() {
    let dir = tempfile::tempdir().unwrap();
    let history = HistoryStore::open(dir.path()).unwrap();
    let profile_id = "prof-1".to_owned();

    // Error > Warning precedence, Cancelled without errors stays Cancelled.
    assert_eq!(RunOutcome::classify(false, 1, 3), RunOutcome::Error);
    assert_eq!(RunOutcome::classify(true, 1, 0), RunOutcome::Error);
    assert_eq!(RunOutcome::classify(true, 0, 2), RunOutcome::Cancelled);
    assert_eq!(RunOutcome::classify(false, 0, 2), RunOutcome::Warning);
    assert_eq!(RunOutcome::classify(false, 0, 0), RunOutcome::Success);

    let base_record =
        |id: &str, ts: i64, state: JobState, outcome: RunOutcome, dry: bool| RunRecord {
            schema_version: 1,
            job_id: id.into(),
            plan_id: "plan_1".into(),
            profile_id: Some(profile_id.clone()),
            profile_name: "Work".into(),
            mode: SyncMode::Update.into(),
            started_at_unix_s: ts - 10,
            completed_at_unix_s: (state != JobState::Running).then_some(ts),
            state,
            outcome,
            copied_files: vec![],
            created_dirs: vec![],
            trashed: vec![],
            recycling_confirmed: true,
            timings: Default::default(),
            permanently_deleted: vec![],
            skipped: vec![],
            failed: vec![],
            warnings: vec![],
            bytes_copied: 0,
            dry_run: dry,
            effective_copy_limit: 1,
            created_files_count: 0,
            updated_files_count: 0,
            pair_roots: vec![],
            issues: vec![],
        };

    // 1. Completed warning run at t=1_000_000 sets both Last sync and Log.
    history
        .save_run(&base_record(
            "job_1",
            1_000_000,
            JobState::Completed,
            RunOutcome::Warning,
            false,
        ))
        .unwrap();
    let summary = history.profile_summary(&profile_id).unwrap();
    assert_eq!(summary.last_sync_unix_s, Some(1_000_000));
    assert_eq!(summary.latest_log_outcome, Some(RunOutcome::Warning));

    // Check 168-hour boundary: 1s before, exactly at, and 1s after!
    assert!(!summary.is_overdue(1_000_000 + OVERDUE_THRESHOLD_SECS - 1));
    assert!(!summary.is_overdue(1_000_000 + OVERDUE_THRESHOLD_SECS));
    assert!(summary.is_overdue(1_000_000 + OVERDUE_THRESHOLD_SECS + 1));

    // 2. Dry run leaves BOTH Last sync and Log completely untouched.
    history
        .save_run(&base_record(
            "job_dry",
            1_000_500,
            JobState::Completed,
            RunOutcome::Success,
            true,
        ))
        .unwrap();
    let after_dry = history.profile_summary(&profile_id).unwrap();
    assert_eq!(after_dry, summary);

    // 3. Cancelled attempt updates Log to Cancelled WITHOUT advancing Last sync!
    history
        .save_run(&base_record(
            "job_cancel",
            1_001_000,
            JobState::Cancelled,
            RunOutcome::Cancelled,
            false,
        ))
        .unwrap();
    let after_cancel = history.profile_summary(&profile_id).unwrap();
    assert_eq!(after_cancel.last_sync_unix_s, Some(1_000_000));
    assert_eq!(after_cancel.latest_log_outcome, Some(RunOutcome::Cancelled));
    assert_eq!(
        after_cancel.latest_log_job_id.as_deref(),
        Some("job_cancel")
    );

    // 4. Crashed Running job recovers to Interrupted/Error and updates Log without advancing Last sync.
    history
        .save_run(&base_record(
            "job_crash",
            1_002_000,
            JobState::Running,
            RunOutcome::Success,
            false,
        ))
        .unwrap();
    let recovered = history.recover_interrupted(1_002_500).unwrap();
    assert_eq!(recovered.len(), 1);
    assert_eq!(recovered[0].state, JobState::Interrupted);
    assert_eq!(recovered[0].outcome, RunOutcome::Error);
    let after_recover = history.profile_summary(&profile_id).unwrap();
    assert_eq!(after_recover.last_sync_unix_s, Some(1_000_000));
    assert_eq!(after_recover.latest_log_outcome, Some(RunOutcome::Error));

    // 5. Newer clean completed run clears old Error and advances Last sync.
    history
        .save_run(&base_record(
            "job_ok",
            1_003_000,
            JobState::Completed,
            RunOutcome::Success,
            false,
        ))
        .unwrap();
    let after_ok = history.profile_summary(&profile_id).unwrap();
    assert_eq!(after_ok.last_sync_unix_s, Some(1_003_000));
    assert_eq!(after_ok.latest_log_outcome, Some(RunOutcome::Success));
}

#[test]
fn execute_plan_handles_dry_run_overlap_rejection_and_partial_failure_reporting() {
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("data");
    let left = dir.path().join("src");
    let right = dir.path().join("dst");
    write_at(&left.join("copied.txt"), b"payload", 1_700_000_200);
    write_at(&right.join("old.txt"), b"remove-me", 1_700_000_100);

    let profile = Profile {
        name: "Mirror".into(),
        folders: vec![FolderPair::new(&left, &right)],
        mode: SyncMode::Mirror,
        comparison: Comparison::TimeAndSize,
        filters: Filters::default(),
        safety: Safety::default(),
        performance: Performance::default(),
    };
    let cancel = CancellationToken::default();
    let scan = RunRequest {
        profile: profile.clone(),
        excluded_pairs: BTreeSet::new(),
    }
    .scan(dir.path(), &FilterOptions::default(), &cancel, |_| {})
    .unwrap();
    let plan = scan
        .compare(CompareOptions::default(), &cancel, |_| {})
        .unwrap()
        .plan(PlanOptions {
            now_unix_s: 2_000_000,
            lifetime_s: 600,
            large_delete_threshold: 1,
        })
        .unwrap();
    let store = PlanStore::open(&data).unwrap();
    let stored = store.save(&plan).unwrap();
    store
        .approve(
            &plan.plan_id,
            &stored.action_digest,
            ApprovalActor::CliUser,
            2_000_010,
        )
        .unwrap();

    let clock = FakeClock(AtomicU64::new(1_000));
    let snapshots = Mutex::new(Vec::new());

    // 1. Dry run leaves files untouched and does not touch profile history.
    let dry = execute_plan(
        &data,
        &plan.plan_id,
        &ExecuteOptions {
            profile_id: Some("p1".into()),
            dry_run: true,
            now_unix_s: Some(2_000_020),
            ..Default::default()
        },
        &OsCopyBackend,
        &TestTrash {
            dir: dir.path().join("trash"),
            fail: false,
        },
        &clock,
        &cancel,
        |_| {},
    )
    .unwrap();
    assert!(dry.dry_run);
    assert!(
        dry.warnings
            .iter()
            .any(|w| w.message.starts_with("Plan schedules "))
    );
    assert!(!right.join("copied.txt").exists());
    assert!(right.join("old.txt").exists());
    assert_eq!(
        HistoryStore::open(&data)
            .unwrap()
            .profile_summary("p1")
            .unwrap()
            .last_sync_unix_s,
        None
    );

    // 2. Overlapping write lock rejects concurrent execution.
    let held = store.acquire_write_lock(&profile).unwrap();
    let overlap = execute_plan(
        &data,
        &plan.plan_id,
        &ExecuteOptions {
            profile_id: Some("p1".into()),
            now_unix_s: Some(2_000_025),
            ..Default::default()
        },
        &OsCopyBackend,
        &TestTrash {
            dir: dir.path().join("trash"),
            fail: false,
        },
        &clock,
        &cancel,
        |_| {},
    )
    .unwrap_err();
    assert_eq!(overlap.code, ErrorCode::SafetyCheckFailed);
    drop(held);

    // 3. Partial failure: copy succeeds, Trash fails -> exact changed & failed files reported!
    let partial = execute_plan(
        &data,
        &plan.plan_id,
        &ExecuteOptions {
            profile_id: Some("p1".into()),
            now_unix_s: Some(2_000_030),
            ..Default::default()
        },
        &OsCopyBackend,
        &TestTrash {
            dir: dir.path().join("trash"),
            fail: true,
        },
        &clock,
        &cancel,
        |s| snapshots.lock().unwrap().push(s),
    )
    .unwrap();
    assert_eq!(partial.state, JobState::Completed);
    assert_eq!(partial.outcome, RunOutcome::Error);
    assert!(partial.warnings.is_empty());
    assert_eq!(partial.warning_issue_count(), 0);
    assert_eq!(partial.error_issue_count(), 1);
    assert_eq!(partial.copied_files.len(), 1);
    assert_eq!(partial.failed.len(), 1);
    assert_eq!(partial.failed[0].1.code, ErrorCode::SafetyCheckFailed);
    assert_eq!(fs::read(right.join("copied.txt")).unwrap(), b"payload");
    assert_eq!(fs::read(right.join("old.txt")).unwrap(), b"remove-me");
    assert!(!snapshots.lock().unwrap().is_empty());

    let summary = HistoryStore::open(&data)
        .unwrap()
        .profile_summary("p1")
        .unwrap();
    assert_eq!(summary.last_sync_unix_s, Some(2_000_030));
    assert_eq!(summary.latest_log_outcome, Some(RunOutcome::Error));
}

#[test]
fn approved_deletion_prompts_do_not_make_a_clean_run_a_warning() {
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("data");
    let left = dir.path().join("empty");
    let right = dir.path().join("dst");
    fs::create_dir(&left).unwrap();
    write_at(&right.join("old.txt"), b"obsolete", 1_700_000_100);
    let cancel = CancellationToken::default();
    let plan = RunRequest {
        profile: Profile {
            name: "Mirror".into(),
            folders: vec![FolderPair::new(&left, &right)],
            mode: SyncMode::Mirror,
            comparison: Comparison::TimeAndSize,
            filters: Filters::default(),
            safety: Safety::default(),
            performance: Performance::default(),
        },
        excluded_pairs: BTreeSet::new(),
    }
    .scan(dir.path(), &FilterOptions::default(), &cancel, |_| {})
    .unwrap()
    .compare(CompareOptions::default(), &cancel, |_| {})
    .unwrap()
    .plan(PlanOptions {
        now_unix_s: 2_000_000,
        lifetime_s: 600,
        large_delete_threshold: 1,
    })
    .unwrap();
    assert!(plan.requires_approval);
    assert_eq!(plan.warnings.len(), 2);
    let store = PlanStore::open(&data).unwrap();
    let stored = store.save(&plan).unwrap();
    store
        .approve(
            &plan.plan_id,
            &stored.action_digest,
            ApprovalActor::CliUser,
            2_000_010,
        )
        .unwrap();
    let mut run = execute_plan(
        &data,
        &plan.plan_id,
        &ExecuteOptions {
            profile_id: Some("p1".into()),
            now_unix_s: Some(2_000_020),
            ..Default::default()
        },
        &OsCopyBackend,
        &TestTrash {
            dir: dir.path().join("trash"),
            fail: false,
        },
        &FakeClock(AtomicU64::new(1_000)),
        &cancel,
        |_| {},
    )
    .unwrap();
    assert_eq!(run.trashed.len(), 1);
    assert_eq!(run.outcome, RunOutcome::Success);
    assert!(run.warnings.is_empty() && run.issues.is_empty());
    let history = HistoryStore::open(&data).unwrap();
    assert_eq!(
        history.profile_summary("p1").unwrap().latest_log_outcome,
        Some(RunOutcome::Success)
    );

    // Simulate older on-disk reports, both with and without structured issues.
    run.outcome = RunOutcome::Warning;
    run.warnings = plan.warnings.clone();
    history.save_run(&run).unwrap();
    assert_eq!(
        history.load_run(&run.job_id).unwrap().outcome,
        RunOutcome::Success
    );
    run.issues = run.effective_issues();
    history.save_run(&run).unwrap();
    let loaded = history.list_runs(1).unwrap().pop().unwrap();
    assert_eq!(loaded.outcome, RunOutcome::Success);
    assert!(loaded.effective_issues().is_empty());

    run.warnings.push(SyncError::new(
        ErrorCode::SafetyCheckFailed,
        "Selected root is protected by ignore rules.",
    ));
    run.issues.clear();
    run.issues = run.effective_issues();
    history.save_run(&run).unwrap();
    let loaded = history.load_run(&run.job_id).unwrap();
    assert_eq!(loaded.outcome, RunOutcome::Warning);
    assert_eq!(loaded.warnings.len(), 1);
    assert_eq!(loaded.warning_issue_count(), 1);
}

/// A run record as written before Custom mode was retired.
fn write_legacy_custom_run(data: &Path, job_id: &str, state: &str, started: i64) {
    let completed = (state != "running").then_some(started + 10);
    let run = serde_json::json!({
        "schema_version": 1,
        "job_id": job_id,
        "plan_id": "plan_legacy",
        "profile_id": "prof-legacy",
        "profile_name": "Legacy",
        "mode": "custom",
        "started_at_unix_s": started,
        "completed_at_unix_s": completed,
        "state": state,
        "outcome": "success",
        "copied_files": [{
            "pair_id": "1276fb05-7834-45e6-bd5b-e628337ba801",
            "relative_path": "a.txt"
        }],
        "created_dirs": [],
        "trashed": [],
        "permanently_deleted": [],
        "skipped": [],
        "failed": [],
        "warnings": [],
        "bytes_copied": 5,
        "dry_run": false
    });
    let dir = data.join("history");
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join(format!("{job_id}.json")), run.to_string()).unwrap();
}

#[test]
fn legacy_custom_runs_stay_listed_reported_and_recoverable() {
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path();
    write_legacy_custom_run(data, "job_done", "completed", 1_000);
    write_legacy_custom_run(data, "job_crash", "running", 2_000);
    write_legacy_custom_run(data, "job_stuck", "running", 3_000);
    let history = HistoryStore::open(data).unwrap();

    // Reading and listing keep the original mode.
    let done = history.load_run("job_done").unwrap();
    assert_eq!(done.mode, HistoryMode::Custom);
    assert_eq!(done.copied_files.len(), 1);
    let ids: Vec<_> = history
        .list_runs(10)
        .unwrap()
        .into_iter()
        .map(|r| r.job_id)
        .collect();
    assert_eq!(ids, ["job_stuck", "job_crash", "job_done"]);

    // Shared CLI and MCP requests report them too.
    let runs = GetSyncHistoryInput {
        profile: Some("Legacy".into()),
        limit: None,
    }
    .execute(data)
    .unwrap()
    .runs;
    assert_eq!(runs.len(), 3);
    assert!(runs.iter().all(|r| r.mode == HistoryMode::Custom));
    let jobs = JobsListInput { limit: None }
        .execute(data, None)
        .unwrap()
        .jobs;
    assert_eq!(jobs.len(), 3);
    assert!(jobs.iter().all(|j| j.mode == HistoryMode::Custom));
    let status = JobStatusInput {
        job_id: "job_done".into(),
    }
    .execute(data, None)
    .unwrap();
    assert_eq!(status.state, JobState::Completed);
    assert_eq!(status.copied_files, 1);
    let report = serde_json::to_value(ExecutionResult::from(done)).unwrap();
    assert_eq!(report["mode"], "custom");

    // Cancelling a leftover run rewrites it without changing its mode.
    let cancelled = CancelJobInput {
        job_id: "job_stuck".into(),
    }
    .execute(data, None)
    .unwrap();
    assert!(cancelled.cancelled);
    let stuck = history.load_run("job_stuck").unwrap();
    assert_eq!(stuck.state, JobState::Cancelled);
    assert_eq!(stuck.mode, HistoryMode::Custom);

    // Crash recovery finds the remaining run and persists it as Custom.
    let recovered = history.recover_interrupted(4_000).unwrap();
    assert_eq!(recovered.len(), 1);
    assert_eq!(recovered[0].job_id, "job_crash");
    let crash = history.load_run("job_crash").unwrap();
    assert_eq!(crash, recovered[0]);
    assert_eq!(crash.state, JobState::Interrupted);
    assert_eq!(crash.mode, HistoryMode::Custom);
    let summary = history.profile_summary("prof-legacy").unwrap();
    assert_eq!(summary.latest_log_job_id.as_deref(), Some("job_crash"));
    assert_eq!(summary.last_sync_unix_s, None);
}

#[test]
fn history_mode_matches_sync_modes_without_making_custom_selectable() {
    for mode in [SyncMode::Update, SyncMode::Mirror, SyncMode::TwoWay] {
        assert_eq!(
            serde_json::to_value(mode).unwrap(),
            serde_json::to_value(HistoryMode::from(mode)).unwrap()
        );
    }
    assert!(serde_json::from_str::<SyncMode>("\"custom\"").is_err());
    assert!(serde_json::from_str::<HistoryMode>("\"unknown\"").is_err());
}
