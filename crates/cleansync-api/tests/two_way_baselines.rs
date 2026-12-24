//! N25 tests: persistent two-way baselines, safe first-run behavior, bidirectional
//! edits and deletions, conflict detection, partial failure handling, and Git protection.

use std::{
    collections::BTreeSet,
    fs,
    io::{self, Read},
    num::NonZeroUsize,
    path::{Path, PathBuf},
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use cleansync_api::{
    Action, ApprovalActor, BaselineStore, CancellationToken, CompareOptions, Comparison,
    CopyBackend, CopyConcurrency, DeletionPolicy, ErrorCode, ExecuteOptions, FilterOptions,
    Filters, FolderPair, OsCopyBackend, PairId, Performance, PlanOptions, PlanStore, Profile,
    RelativePath, RunOutcome, RunRequest, Safety, Side, StagedFile, SyncError, SyncMode,
    SystemClock, TrashAdapter, VolumeIdentity, execute_plan,
};

struct SandboxTrash(PathBuf);

impl TrashAdapter for SandboxTrash {
    fn move_to_trash(&self, path: &Path) -> Result<cleansync_api::TrashOutcome, SyncError> {
        fs::create_dir_all(&self.0).unwrap();
        let n = fs::read_dir(&self.0).unwrap().count();
        let dest = self.0.join(format!(
            "{n}_{}",
            path.file_name().unwrap().to_string_lossy()
        ));
        fs::rename(path, dest).map_err(|e| SyncError::new(ErrorCode::Unexpected, e.to_string()))?;
        Ok(cleansync_api::TrashOutcome::Recycled)
    }
}

struct FailOneCopyBackend {
    fail_name: String,
    inner: OsCopyBackend,
}

impl CopyBackend for FailOneCopyBackend {
    fn volume_identity(&self, path: &Path) -> Result<VolumeIdentity, SyncError> {
        self.inner.volume_identity(path)
    }
    fn available_space(&self, path: &Path) -> Result<Option<u64>, SyncError> {
        self.inner.available_space(path)
    }
    fn create_dir_all(&self, path: &Path) -> io::Result<()> {
        self.inner.create_dir_all(path)
    }
    fn open_read(&self, path: &Path) -> io::Result<Box<dyn Read + Send>> {
        if path.file_name().and_then(|n| n.to_str()) == Some(self.fail_name.as_str()) {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                format!("injected copy failure for {}", self.fail_name),
            ));
        }
        self.inner.open_read(path)
    }
    fn read_modified(&self, path: &Path) -> io::Result<Option<SystemTime>> {
        self.inner.read_modified(path)
    }
    fn create_staged(&self, staged: &Path) -> io::Result<Box<dyn StagedFile>> {
        self.inner.create_staged(staged)
    }
    fn verify_staged(
        &self,
        staged: &Path,
        expected: &[u8; 32],
        cancel: &CancellationToken,
    ) -> Result<(), SyncError> {
        self.inner.verify_staged(staged, expected, cancel)
    }
    fn replace_target(&self, staged: &Path, target: &Path) -> io::Result<()> {
        self.inner.replace_target(staged, target)
    }
    fn remove_staged(&self, staged: &Path) -> io::Result<()> {
        self.inner.remove_staged(staged)
    }

    fn sync_names(&self, dir: &Path, entries: &[&Path]) -> std::io::Result<()> {
        self.inner.sync_names(dir, entries)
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

fn two_way_profile(pair_id: PairId, left: &Path, right: &Path) -> Profile {
    let mut pair = FolderPair::new(left, right);
    pair.id = pair_id;
    Profile {
        name: "TwoWayTest".to_owned(),
        mode: SyncMode::TwoWay,
        comparison: Comparison::TimeAndSize,
        folders: vec![pair],
        filters: Filters {
            respect_gitignore: Some(true),
            read_nested_rules: true,
            inherit_parent_rules: false,
            ..Filters::default()
        },
        safety: Safety {
            deletion_policy: DeletionPolicy::Trash,
            verify_after_copy: false,
            ..Safety::default()
        },
        performance: Performance {
            copy_concurrency: CopyConcurrency::Fixed(NonZeroUsize::new(1).unwrap()),
            ..Performance::default()
        },
        custom_rules: None,
    }
}

fn plan_and_run_two_way(
    data_dir: &Path,
    base: &Path,
    profile: Profile,
    now_s: i64,
    execute: bool,
    trash: &dyn TrashAdapter,
    backend: &(dyn CopyBackend + Sync),
) -> (cleansync_api::Plan, Option<cleansync_api::RunRecord>) {
    let cancel = CancellationToken::default();
    let scan = RunRequest {
        profile: profile.clone(),
        excluded_pairs: BTreeSet::new(),
    }
    .scan(base, &FilterOptions::default(), &cancel, |_| {})
    .unwrap();
    let cmp = scan
        .compare(CompareOptions::default(), &cancel, |_| {})
        .unwrap();
    let baselines = BaselineStore::open(data_dir)
        .unwrap()
        .load_for_profile(&profile)
        .unwrap();
    let plan = cmp
        .plan_with_baselines(
            PlanOptions {
                now_unix_s: now_s,
                lifetime_s: 600,
                large_delete_threshold: 100,
            },
            &baselines,
        )
        .unwrap();
    let store = PlanStore::open(data_dir).unwrap();
    let stored = store.save(&plan).unwrap();
    if !execute {
        return (plan, None);
    }
    if plan.requires_approval {
        store
            .approve(
                &stored.plan.plan_id,
                &stored.action_digest,
                ApprovalActor::CliUser,
                now_s,
            )
            .unwrap();
    }
    let opts = ExecuteOptions {
        now_unix_s: Some(now_s),
        ..ExecuteOptions::default()
    };
    let clock = SystemClock::default();
    let record = execute_plan(
        data_dir,
        &stored.plan.plan_id,
        &opts,
        backend,
        trash,
        &clock,
        &cancel,
        |_| {},
    )
    .unwrap();
    (plan, Some(record))
}

#[test]
fn first_run_never_infers_deletion_and_flags_differing_files_as_conflicts() {
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("data");
    let left = dir.path().join("left");
    let right = dir.path().join("right");
    let trash = SandboxTrash(dir.path().join("trash"));

    write_at(&left.join("left_only.txt"), b"from left", 1_700_000_000);
    write_at(&right.join("right_only.txt"), b"from right", 1_700_000_000);
    write_at(&left.join("same.txt"), b"identical", 1_700_000_000);
    write_at(&right.join("same.txt"), b"identical", 1_700_000_000);
    write_at(&left.join("diverged.txt"), b"left version", 1_700_000_000);
    write_at(&right.join("diverged.txt"), b"right newer", 1_700_000_500);

    let pair_id = FolderPair::new(&left, &right).id;
    let profile = two_way_profile(pair_id, &left, &right);
    let (plan, _) = plan_and_run_two_way(
        &data,
        dir.path(),
        profile,
        1_700_001_000,
        false,
        &trash,
        &OsCopyBackend,
    );

    let counts = plan.counts();
    assert_eq!(counts.create, 2);
    assert_eq!(counts.delete, 0);
    assert_eq!(counts.conflict, 1);

    let find = |p: &str| {
        plan.items
            .iter()
            .find(|i| i.expected.key.relative_path.as_path() == Path::new(p))
            .expect(p)
    };
    assert_eq!(
        find("left_only.txt").action,
        Action::Create {
            target: Side::Right
        }
    );
    assert_eq!(
        find("right_only.txt").action,
        Action::Create { target: Side::Left }
    );
    assert_eq!(find("diverged.txt").action, Action::Conflict);
    // No execution happened so no baseline was fabricated.
    assert!(
        BaselineStore::open(&data)
            .unwrap()
            .load_pair(pair_id)
            .unwrap()
            .is_none()
    );
}

#[test]
fn baseline_propagates_one_sided_edits_and_deletions_in_both_directions() {
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("data");
    let left = dir.path().join("left");
    let right = dir.path().join("right");
    let trash = SandboxTrash(dir.path().join("trash"));

    write_at(&left.join("a.txt"), b"v1", 1_700_000_000);
    write_at(&left.join("b.txt"), b"v1", 1_700_000_000);
    write_at(&right.join("c.txt"), b"v1", 1_700_000_000);
    write_at(&right.join("d.txt"), b"v1", 1_700_000_000);

    let pair_id = FolderPair::new(&left, &right).id;
    let profile = two_way_profile(pair_id, &left, &right);

    // Run 1: establish initial parity and persist baseline.
    let (plan1, rec1) = plan_and_run_two_way(
        &data,
        dir.path(),
        profile.clone(),
        1_700_000_500,
        true,
        &trash,
        &OsCopyBackend,
    );
    assert_eq!(plan1.counts().create, 4);
    assert_eq!(rec1.unwrap().outcome, RunOutcome::Success);
    assert_eq!(fs::read(right.join("a.txt")).unwrap(), b"v1");
    assert_eq!(fs::read(left.join("c.txt")).unwrap(), b"v1");

    // Re-run with no changes: zero writes planned.
    let (plan_noop, _) = plan_and_run_two_way(
        &data,
        dir.path(),
        profile.clone(),
        1_700_000_600,
        false,
        &trash,
        &OsCopyBackend,
    );
    assert_eq!(plan_noop.counts().total_changes(), 0);

    // Mutate: edit a.txt on left, delete b.txt on left, edit c.txt on right, delete d.txt on right.
    write_at(&left.join("a.txt"), b"v2-left", 1_700_001_000);
    fs::remove_file(left.join("b.txt")).unwrap();
    write_at(&right.join("c.txt"), b"v2-right", 1_700_001_000);
    fs::remove_file(right.join("d.txt")).unwrap();

    let (plan2, rec2) = plan_and_run_two_way(
        &data,
        dir.path(),
        profile.clone(),
        1_700_001_500,
        true,
        &trash,
        &OsCopyBackend,
    );
    assert_eq!(plan2.counts().update, 2);
    assert_eq!(plan2.counts().delete, 2);
    assert_eq!(plan2.counts().conflict, 0);
    assert!(plan2.requires_approval);
    assert_eq!(rec2.unwrap().outcome, RunOutcome::Success);

    assert_eq!(fs::read(right.join("a.txt")).unwrap(), b"v2-left");
    assert!(!right.join("b.txt").exists());
    assert_eq!(fs::read(left.join("c.txt")).unwrap(), b"v2-right");
    assert!(!left.join("d.txt").exists());

    // Re-run again: zero writes planned because baseline recorded updates & deletions.
    let (plan3, _) = plan_and_run_two_way(
        &data,
        dir.path(),
        profile,
        1_700_002_000,
        false,
        &trash,
        &OsCopyBackend,
    );
    assert_eq!(plan3.counts().total_changes(), 0);
}

#[test]
fn edit_vs_delete_and_simultaneous_edits_conflict_and_gitignore_protects_both_sides() {
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("data");
    let left = dir.path().join("left");
    let right = dir.path().join("right");
    let trash = SandboxTrash(dir.path().join("trash"));

    write_at(
        &left.join(".gitignore"),
        b"*.local\n*.secret\n",
        1_700_000_000,
    );
    write_at(
        &right.join(".gitignore"),
        b"*.local\n*.secret\n",
        1_700_000_000,
    );
    write_at(&left.join("both.txt"), b"base", 1_700_000_000);
    write_at(&left.join("edit_del.txt"), b"base", 1_700_000_000);
    write_at(&left.join("keep.local"), b"left ignored", 1_700_000_000);
    write_at(&right.join("stay.secret"), b"right ignored", 1_700_000_000);

    let pair_id = FolderPair::new(&left, &right).id;
    let profile = two_way_profile(pair_id, &left, &right);

    let (_, rec1) = plan_and_run_two_way(
        &data,
        dir.path(),
        profile.clone(),
        1_700_000_500,
        true,
        &trash,
        &OsCopyBackend,
    );
    assert_eq!(rec1.unwrap().outcome, RunOutcome::Success);
    assert!(left.join("keep.local").exists());
    assert!(!right.join("keep.local").exists());
    assert!(right.join("stay.secret").exists());
    assert!(!left.join("stay.secret").exists());

    // Simultaneous edit on both.txt; edit left + delete right on edit_del.txt.
    write_at(&left.join("both.txt"), b"left edit", 1_700_001_000);
    write_at(&right.join("both.txt"), b"right edit", 1_700_002_000);
    write_at(&left.join("edit_del.txt"), b"left edited", 1_700_001_000);
    fs::remove_file(right.join("edit_del.txt")).unwrap();

    let (plan2, _) = plan_and_run_two_way(
        &data,
        dir.path(),
        profile,
        1_700_002_500,
        false,
        &trash,
        &OsCopyBackend,
    );
    assert_eq!(plan2.counts().conflict, 2);
    assert_eq!(plan2.counts().delete, 0);
    let conflicts: Vec<_> = plan2
        .items
        .iter()
        .filter(|i| i.action == Action::Conflict)
        .collect();
    assert_eq!(conflicts.len(), 2);
}

#[test]
fn partial_failure_advances_baseline_only_for_succeeded_items() {
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("data");
    let left = dir.path().join("left");
    let right = dir.path().join("right");
    let trash = SandboxTrash(dir.path().join("trash"));

    write_at(&left.join("good.txt"), b"ok-v1", 1_700_000_000);
    write_at(&left.join("flaky.txt"), b"flaky-v1", 1_700_000_000);

    let pair_id = FolderPair::new(&left, &right).id;
    let profile = two_way_profile(pair_id, &left, &right);
    let backend = FailOneCopyBackend {
        fail_name: "flaky.txt".to_owned(),
        inner: OsCopyBackend,
    };

    let (_, rec) = plan_and_run_two_way(
        &data,
        dir.path(),
        profile.clone(),
        1_700_000_500,
        true,
        &trash,
        &backend,
    );
    assert_eq!(rec.unwrap().outcome, RunOutcome::Error);

    let baseline = BaselineStore::open(&data)
        .unwrap()
        .load_pair(pair_id)
        .unwrap()
        .unwrap();
    assert!(
        baseline
            .entries
            .contains_key(&RelativePath::try_from("good.txt".to_owned()).unwrap())
    );
    assert!(
        !baseline
            .entries
            .contains_key(&RelativePath::try_from("flaky.txt".to_owned()).unwrap()),
        "failed item must not enter baseline"
    );

    // Retry with working backend: only flaky.txt needs copying; good.txt is already settled.
    let (plan2, rec2) = plan_and_run_two_way(
        &data,
        dir.path(),
        profile,
        1_700_001_000,
        true,
        &trash,
        &OsCopyBackend,
    );
    assert_eq!(plan2.counts().create, 1);
    assert_eq!(plan2.counts().total_changes(), 1);
    assert!(
        plan2
            .items
            .iter()
            .any(
                |i| i.expected.key.relative_path.as_path() == Path::new("flaky.txt")
                    && i.action
                        == Action::Create {
                            target: Side::Right
                        }
            )
    );
    assert_eq!(rec2.unwrap().outcome, RunOutcome::Success);
}
