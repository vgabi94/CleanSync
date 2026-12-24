use std::{
    collections::{BTreeSet, HashMap},
    fs, io,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::SystemTime,
};

use cleansync_api::{
    CancellationToken, CompareOptions, CopyBackend, ErrorCode, ExecuteOptions, FilterOptions,
    Filters, FolderPair, HistoryStore, IssueSeverity, JobState, OsCopyBackend, PlanOptions,
    PlanStore, PortableState, Profile, ProfileStore, RelativePath, RunOutcome, RunRequest, Safety,
    Side, StagedFile, SyncError, SyncMode, SystemClock, TrashAdapter, VolumeIdentity, execute_plan,
    inspection::{ExecutionResult, JobStatusInput},
};
use tempfile::tempdir;

struct SandboxedTrash(PathBuf);
impl TrashAdapter for SandboxedTrash {
    fn move_to_trash(&self, path: &Path) -> Result<cleansync_api::TrashOutcome, SyncError> {
        fs::create_dir_all(&self.0).unwrap();
        let n = fs::read_dir(&self.0).unwrap().count();
        let dst = self.0.join(format!(
            "{n}_{}",
            path.file_name().unwrap().to_string_lossy()
        ));
        fs::rename(path, dst).map_err(|e| SyncError::new(ErrorCode::Unexpected, e.to_string()))?;
        Ok(cleansync_api::TrashOutcome::Recycled)
    }
}

/// Fault-injecting CopyBackend that can fail `set_modified` (metadata warning)
/// and/or `replace_target` (failed write with intact original) for selected filenames.
struct IssueInjectingBackend {
    inner: OsCopyBackend,
    fail_mtime_contains: Vec<String>,
    fail_replace_contains: Vec<String>,
}

struct WarnStagedFile {
    inner: Box<dyn StagedFile>,
    fail_mtime: bool,
}

impl StagedFile for WarnStagedFile {
    fn path(&self) -> &Path {
        self.inner.path()
    }
    fn write_all(&mut self, buf: &[u8]) -> io::Result<()> {
        self.inner.write_all(buf)
    }
    fn flush_and_sync(&mut self) -> io::Result<()> {
        self.inner.flush_and_sync()
    }
    fn set_modified(&mut self, mtime: SystemTime) -> io::Result<()> {
        if self.fail_mtime {
            Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "timestamp update unsupported",
            ))
        } else {
            self.inner.set_modified(mtime)
        }
    }
}

impl CopyBackend for IssueInjectingBackend {
    fn volume_identity(&self, path: &Path) -> Result<VolumeIdentity, SyncError> {
        self.inner.volume_identity(path)
    }
    fn available_space(&self, path: &Path) -> Result<Option<u64>, SyncError> {
        self.inner.available_space(path)
    }
    fn create_dir_all(&self, path: &Path) -> io::Result<()> {
        self.inner.create_dir_all(path)
    }
    fn open_read(&self, path: &Path) -> io::Result<Box<dyn io::Read + Send>> {
        self.inner.open_read(path)
    }
    fn read_modified(&self, path: &Path) -> io::Result<Option<SystemTime>> {
        self.inner.read_modified(path)
    }
    fn create_staged(&self, dir: &Path) -> io::Result<Box<dyn StagedFile>> {
        let inner = self.inner.create_staged(dir)?;
        let dir_str = dir.to_string_lossy();
        let fail_mtime = self
            .fail_mtime_contains
            .iter()
            .any(|needle| dir_str.contains(needle));
        Ok(Box::new(WarnStagedFile { inner, fail_mtime }))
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
        let s = target_path.to_string_lossy();
        if self
            .fail_replace_contains
            .iter()
            .any(|needle| s.contains(needle))
        {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "file in use",
            ));
        }
        self.inner.replace_target(staged_path, target_path)
    }
    fn remove_staged(&self, staged_path: &Path) -> io::Result<()> {
        self.inner.remove_staged(staged_path)
    }

    fn sync_names(&self, dir: &Path, entries: &[&Path]) -> std::io::Result<()> {
        self.inner.sync_names(dir, entries)
    }
}

#[test]
fn mixed_errors_metadata_warnings_both_directions_duplicate_names_and_profile_edits() {
    let dir = tempdir().unwrap();
    let root = dir.path();
    let data = root.join("data");
    let _ = PortableState::open(data.clone()).unwrap();

    // Two pairs with duplicate filenames ("shared.txt") + Unicode + reverse copy in Two-way!
    let l1 = root.join("pair1_left");
    let r1 = root.join("pair1_right");
    let l2 = root.join("pair2_left_日本語");
    let r2 = root.join("pair2_right_日本語");
    for d in [&l1, &r1, &l2, &r2] {
        fs::create_dir_all(d).unwrap();
    }
    fs::create_dir_all(l1.join("warn_dir")).unwrap();
    fs::write(l1.join("warn_dir/config.rs"), b"new-config").unwrap();
    fs::write(l1.join("locked.rs"), b"new-locked").unwrap();
    fs::write(r1.join("locked.rs"), b"orig-locked").unwrap();
    // Make l1/locked.rs newer than r1/locked.rs so Update/TwoWay copies Left -> Right.
    let newer = SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1_700_000_500);
    let older = SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1_700_000_100);
    fs::File::options()
        .write(true)
        .open(l1.join("locked.rs"))
        .unwrap()
        .set_modified(newer)
        .unwrap();
    fs::File::options()
        .write(true)
        .open(r1.join("locked.rs"))
        .unwrap()
        .set_modified(older)
        .unwrap();
    fs::write(l1.join("shared.txt"), b"pair1-data").unwrap();
    // Reverse copy in pair 2: right-only file copies Right -> Left!
    fs::write(r2.join("shared.txt"), b"pair2-reverse-data").unwrap();

    let pair1 = FolderPair::new(&l1, &r1);
    let pair2 = FolderPair::new(&l2, &r2);
    let profile = Profile {
        name: "MixedOutcome".into(),
        folders: vec![pair1.clone(), pair2.clone()],
        mode: SyncMode::TwoWay,
        comparison: Default::default(),
        filters: Filters::default(),
        safety: Safety::default(),
        performance: Default::default(),
        custom_rules: None,
    };
    let saved_prof = ProfileStore::open(&data)
        .unwrap()
        .save(None, &profile)
        .unwrap();

    let cancel = CancellationToken::default();
    let scan = RunRequest {
        profile: profile.clone(),
        excluded_pairs: BTreeSet::new(),
    }
    .scan(root, &FilterOptions::default(), &cancel, |_| {})
    .unwrap();
    let report = scan
        .compare(CompareOptions::default(), &cancel, |_| {})
        .unwrap();
    let plan = report
        .plan_with_baselines(PlanOptions::default(), &HashMap::new())
        .unwrap();
    // Resolve locked.rs conflict -> Update Right so it exercises Update failed!
    let locked_key = cleansync_api::EntryKey {
        pair_id: pair1.id,
        relative_path: RelativePath::try_from("locked.rs".to_owned()).unwrap(),
    };
    let plan = plan
        .with_overrides(
            &[(
                locked_key,
                cleansync_api::Action::Update {
                    target: Side::Right,
                },
            )],
            PlanOptions::default(),
        )
        .unwrap();
    let store = PlanStore::open(&data).unwrap();
    let stored = store.save(&plan).unwrap();

    let backend = IssueInjectingBackend {
        inner: OsCopyBackend,
        fail_mtime_contains: vec!["warn_dir".into()],
        fail_replace_contains: vec!["locked.rs".into()],
    };
    let snapshots = Arc::new(Mutex::new(Vec::new()));
    let snaps_cb = Arc::clone(&snapshots);
    let record = execute_plan(
        &data,
        &stored.plan.plan_id,
        &ExecuteOptions {
            profile_id: Some(saved_prof.id.clone()),
            ..ExecuteOptions::default()
        },
        &backend,
        &SandboxedTrash(root.join("trash")),
        &SystemClock::default(),
        &cancel,
        move |snap| snaps_cb.lock().unwrap().push(snap),
    )
    .unwrap();

    // 1. Outcome: Error takes precedence over Warning!
    assert_eq!(record.outcome, RunOutcome::Error);
    assert_eq!(record.state, JobState::Completed);
    // Original locked.rs is untouched!
    assert_eq!(fs::read(r1.join("locked.rs")).unwrap(), b"orig-locked");
    // Metadata-warning file DID complete copying!
    assert_eq!(
        fs::read(r1.join("warn_dir/config.rs")).unwrap(),
        b"new-config"
    );
    // Reverse copy in pair 2 succeeded into LEFT!
    assert_eq!(
        fs::read(l2.join("shared.txt")).unwrap(),
        b"pair2-reverse-data"
    );

    // 2. Structured issues: Error first, then Warning, with full resolved paths!
    let issues = record.effective_issues();
    assert!(issues.len() >= 2, "{issues:?}");
    assert_eq!(issues[0].severity, IssueSeverity::Error);
    assert_eq!(issues[0].operation, "Update failed");
    assert!(issues[0].original_intact);
    assert!(
        issues[0]
            .resolved_path
            .as_deref()
            .unwrap()
            .ends_with("locked.rs")
    );
    let warn_issue = issues
        .iter()
        .find(|i| i.severity == IssueSeverity::Warning && i.relative_path.is_some())
        .expect("metadata warning recorded");
    assert_eq!(warn_issue.operation, "Created");
    assert!(
        warn_issue
            .resolved_path
            .as_deref()
            .unwrap()
            .contains("warn_dir")
    );

    // 3. Recent activity captured distinct full absolute paths for BOTH duplicate "shared.txt"
    //    entries (pair 1 right & pair 2 reverse left)!
    let final_snap = snapshots.lock().unwrap().last().cloned().unwrap();
    let shared_paths: Vec<&str> = final_snap
        .recent_activity
        .iter()
        .filter(|a| a.path == "shared.txt")
        .filter_map(|a| a.full_path.as_deref())
        .collect();
    assert_eq!(shared_paths.len(), 2, "{:?}", final_snap.recent_activity);
    assert!(shared_paths.iter().any(|p| p.contains("pair1_right")));
    assert!(shared_paths.iter().any(|p| p.contains("pair2_left_日本語")));

    // 4. Editing profile roots AFTER the run does NOT change the stored report's paths!
    let mut edited = saved_prof.profile.clone();
    edited.folders[0].right = root.join("renamed_pair1_right");
    ProfileStore::open(&data)
        .unwrap()
        .save(Some(&saved_prof.id), &edited)
        .unwrap();
    let reloaded = HistoryStore::open(&data)
        .unwrap()
        .load_run(&record.job_id)
        .unwrap();
    assert_eq!(
        reloaded.effective_issues()[0].resolved_path,
        issues[0].resolved_path
    );

    // 5. CLI/MCP ExecutionResult & JobStatusInput agree on final outcome & structured issues!
    let exec_res: ExecutionResult = reloaded.clone().into();
    let status_res = JobStatusInput {
        job_id: record.job_id.clone(),
    }
    .execute(&data, None)
    .unwrap();
    assert_eq!(exec_res.outcome, RunOutcome::Error);
    assert_eq!(status_res.outcome, RunOutcome::Error);
    assert_eq!(exec_res.issues, status_res.issues);
}

#[test]
fn legacy_history_records_and_issue_counts_exceeding_activity_buffer() {
    let dir = tempdir().unwrap();
    let data = dir.path();
    let history = HistoryStore::open(data).unwrap();

    // 1. Legacy v1 JSON without `issues`, `created_files_count`, `updated_files_count`, `pair_roots`
    //    loads gracefully and synthesizes effective_issues()!
    let legacy_json = r#"{
        "schema_version": 1,
        "job_id": "job_legacy_001",
        "plan_id": "plan_old",
        "profile_id": "prof_1",
        "profile_name": "Old Backup",
        "mode": "mirror",
        "started_at_unix_s": 1700000000,
        "completed_at_unix_s": 1700000010,
        "state": "completed",
        "outcome": "error",
        "copied_files": [],
        "created_dirs": [],
        "trashed": [],
        "permanently_deleted": [],
        "skipped": [],
        "failed": [[
            { "pair_id": "1276fb05-7834-45e6-bd5b-e628337ba801", "relative_path": "old/doc.txt" },
            { "code": "permission_denied", "message": "Access denied", "location": null }
        ]],
        "warnings": [
            { "code": "safety_check_failed", "message": "Legacy warning", "location": null }
        ],
        "bytes_copied": 1024,
        "dry_run": false
    }"#;
    fs::write(data.join("history/job_legacy_001.json"), legacy_json).unwrap();
    let loaded = history.load_run("job_legacy_001").unwrap();
    let legacy_issues = loaded.effective_issues();
    assert_eq!(legacy_issues.len(), 2);
    assert_eq!(legacy_issues[0].severity, IssueSeverity::Error);
    assert_eq!(legacy_issues[1].severity, IssueSeverity::Warning);

    // 2. More than 200 issues (exceeding MAX_ACTIVITY_ENTRIES = 200) are ALL preserved
    //    in the final RunRecord independent of Recent activity!
    let src = dir.path().join("many_src");
    let dst = dir.path().join("many_dst");
    fs::create_dir_all(&src).unwrap();
    fs::create_dir_all(&dst).unwrap();
    let warn_sub = src.join("warn_batch");
    fs::create_dir_all(&warn_sub).unwrap();
    for i in 0..220 {
        fs::write(warn_sub.join(format!("f_{i:03}.txt")), b"x").unwrap();
    }
    let profile = Profile {
        name: "ManyWarnings".into(),
        folders: vec![FolderPair::new(&src, &dst)],
        mode: SyncMode::Update,
        comparison: Default::default(),
        filters: Filters::default(),
        safety: Safety::default(),
        performance: Default::default(),
        custom_rules: None,
    };
    let cancel = CancellationToken::default();
    let scan = RunRequest {
        profile,
        excluded_pairs: BTreeSet::new(),
    }
    .scan(dir.path(), &FilterOptions::default(), &cancel, |_| {})
    .unwrap();
    let plan = scan
        .compare(CompareOptions::default(), &cancel, |_| {})
        .unwrap()
        .plan(PlanOptions::default())
        .unwrap();
    let stored = PlanStore::open(data).unwrap().save(&plan).unwrap();
    let backend = IssueInjectingBackend {
        inner: OsCopyBackend,
        fail_mtime_contains: vec!["warn_batch".into()],
        fail_replace_contains: vec![],
    };
    let record = execute_plan(
        data,
        &stored.plan.plan_id,
        &ExecuteOptions::default(),
        &backend,
        &SandboxedTrash(dir.path().join("trash")),
        &SystemClock::default(),
        &cancel,
        |_| {},
    )
    .unwrap();
    assert_eq!(record.outcome, RunOutcome::Warning);
    assert_eq!(record.copied_files.len(), 220);
    assert_eq!(
        record.warning_issue_count(),
        220,
        "all 220 warnings must be preserved independent of the 200-item activity buffer"
    );
}
