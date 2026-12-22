use std::{
    collections::{BTreeSet, HashSet},
    fs,
    path::{Path, PathBuf},
    sync::Mutex,
    time::{Duration, UNIX_EPOCH},
};

use cleansync_api::{
    CancellationToken, CompareOptions, Comparison, DeletionPolicy, ErrorCode, FilterOptions,
    Filters, FolderPair, OsCopyBackend, Performance, PlanOptions, Profile, RemoveOptions,
    RunRequest, Safety, SyncError, SyncMode, TrashAdapter, execute_deletions,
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

fn mirror_plan(
    base: &Path,
    left: &Path,
    right: &Path,
    policy: DeletionPolicy,
) -> cleansync_api::Plan {
    let profile = Profile {
        name: "remove-test".into(),
        folders: vec![FolderPair::new(left, right)],
        mode: SyncMode::Mirror,
        comparison: Comparison::TimeAndSize,
        filters: Filters::default(),
        safety: Safety {
            deletion_policy: policy,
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

struct SandboxTrash {
    dir: PathBuf,
    moved: Mutex<Vec<PathBuf>>,
    fail: bool,
}

impl SandboxTrash {
    fn new(dir: PathBuf) -> Self {
        fs::create_dir_all(&dir).unwrap();
        Self {
            dir,
            moved: Mutex::new(Vec::new()),
            fail: false,
        }
    }

    fn unavailable(dir: PathBuf) -> Self {
        Self {
            dir,
            moved: Mutex::new(Vec::new()),
            fail: true,
        }
    }
}

impl TrashAdapter for SandboxTrash {
    fn move_to_trash(&self, path: &Path) -> Result<(), SyncError> {
        if self.fail {
            return Err(SyncError::new(
                ErrorCode::SafetyCheckFailed,
                "Trash unsupported on this volume",
            ));
        }
        let mut list = self.moved.lock().unwrap();
        let name = format!(
            "{}_{}",
            list.len(),
            path.file_name().unwrap().to_string_lossy()
        );
        let dst = self.dir.join(name);
        fs::rename(path, &dst).map_err(|e| SyncError::new(ErrorCode::Unexpected, e.to_string()))?;
        list.push(dst);
        Ok(())
    }
}

#[test]
fn trash_removes_bottom_up_preserves_protected_descendants_and_creates_no_archive() {
    let dir = tempfile::tempdir().unwrap();
    let left = dir.path().join("src");
    let right = dir.path().join("dst");
    let trash_dir = dir.path().join("trash");
    write_at(&left.join(".gitignore"), b"*.tmp\n", 1_700_000_000);
    write_at(&right.join(".gitignore"), b"*.tmp\n", 1_700_000_000);
    write_at(&right.join("legacy/keep.tmp"), b"secret", 1_700_000_000);
    write_at(&right.join("legacy/remove.txt"), b"old", 1_700_000_000);
    write_at(&right.join("gone/child.txt"), b"bye", 1_700_000_000);

    let plan = mirror_plan(dir.path(), &left, &right, DeletionPolicy::Trash);
    let trash = SandboxTrash::new(trash_dir);
    let report = execute_deletions(
        &plan,
        &OsCopyBackend,
        &trash,
        &RemoveOptions::default(),
        &CancellationToken::default(),
    )
    .unwrap();

    assert!(report.failed.is_empty());
    assert!(report.permanently_deleted.is_empty());
    assert_eq!(report.trashed.len(), 3); // legacy/remove.txt, gone/child.txt, gone
    assert!(!right.join("legacy/remove.txt").exists());
    assert!(!right.join("gone").exists());
    assert_eq!(fs::read(right.join("legacy/keep.tmp")).unwrap(), b"secret");
    // No archive folder created beside destination.
    assert_eq!(trash.moved.lock().unwrap().len(), 3);
}

#[test]
fn unavailable_trash_blocks_pair_and_never_falls_back_to_permanent_deletion() {
    let dir = tempfile::tempdir().unwrap();
    let left = dir.path().join("src");
    let right = dir.path().join("dst");
    fs::create_dir(&left).unwrap();
    write_at(&right.join("a.txt"), b"keep-a", 1_700_000_000);
    write_at(&right.join("b.txt"), b"keep-b", 1_700_000_000);

    let plan = mirror_plan(dir.path(), &left, &right, DeletionPolicy::Trash);
    let trash = SandboxTrash::unavailable(dir.path().join("trash"));
    let report = execute_deletions(
        &plan,
        &OsCopyBackend,
        &trash,
        &RemoveOptions::default(),
        &CancellationToken::default(),
    )
    .unwrap();

    assert_eq!(report.trashed.len(), 0);
    assert_eq!(report.permanently_deleted.len(), 0);
    assert_eq!(report.failed.len(), 1);
    assert_eq!(report.failed[0].1.code, ErrorCode::SafetyCheckFailed);
    assert_eq!(report.skipped.len(), 1);
    assert!(report.halted_pairs.contains(&plan.profile.folders[0].id));
    // Both original files remain untouched on disk!
    assert_eq!(fs::read(right.join("a.txt")).unwrap(), b"keep-a");
    assert_eq!(fs::read(right.join("b.txt")).unwrap(), b"keep-b");
}

#[test]
fn permanent_deletion_requires_explicit_permission_and_stale_or_nonempty_targets_are_protected() {
    let dir = tempfile::tempdir().unwrap();
    let left = dir.path().join("src");
    let right = dir.path().join("dst");
    fs::create_dir(&left).unwrap();
    write_at(&right.join("perm.txt"), b"delete-me", 1_700_000_000);
    write_at(&right.join("stale.txt"), b"original", 1_700_000_000);
    write_at(&right.join("dir/a.txt"), b"child", 1_700_000_000);

    let plan = mirror_plan(dir.path(), &left, &right, DeletionPolicy::Permanent);
    let trash = SandboxTrash::new(dir.path().join("trash"));

    // 1. Without allow_permanent = true, permanent deletion is denied and files stay intact.
    let denied = execute_deletions(
        &plan,
        &OsCopyBackend,
        &trash,
        &RemoveOptions::default(),
        &CancellationToken::default(),
    )
    .unwrap();
    assert_eq!(denied.permanently_deleted.len(), 0);
    assert_eq!(denied.failed[0].1.code, ErrorCode::PermissionDenied);
    assert!(right.join("perm.txt").exists());

    // 2. Halted pair skips all deletions.
    let mut halted = HashSet::new();
    halted.insert(plan.profile.folders[0].id);
    let skipped = execute_deletions(
        &plan,
        &OsCopyBackend,
        &trash,
        &RemoveOptions {
            halted_pairs: halted,
            allow_permanent: true,
            ..Default::default()
        },
        &CancellationToken::default(),
    )
    .unwrap();
    assert_eq!(skipped.permanently_deleted.len(), 0);
    assert_eq!(skipped.skipped.len(), 4);

    // 3. Mutate `stale.txt` and drop an unexpected new file inside `dir/` before execution.
    write_at(
        &right.join("stale.txt"),
        b"edited-after-plan",
        1_700_000_999,
    );
    write_at(&right.join("dir/new_protected.tmp"), b"keep", 1_700_000_999);

    let report = execute_deletions(
        &plan,
        &OsCopyBackend,
        &trash,
        &RemoveOptions {
            allow_permanent: true,
            ..Default::default()
        },
        &CancellationToken::default(),
    )
    .unwrap();

    // `perm.txt` and `dir/a.txt` are permanently deleted; `stale.txt` and non-empty `dir` survive!
    assert!(!right.join("perm.txt").exists());
    assert!(!right.join("dir/a.txt").exists());
    assert_eq!(
        fs::read(right.join("stale.txt")).unwrap(),
        b"edited-after-plan"
    );
    assert_eq!(
        fs::read(right.join("dir/new_protected.tmp")).unwrap(),
        b"keep"
    );
    assert!(
        report
            .failed
            .iter()
            .any(|(_, e)| e.code == ErrorCode::StalePlan)
    );
    assert!(
        report
            .failed
            .iter()
            .any(|(_, e)| e.code == ErrorCode::SafetyCheckFailed)
    );
    assert!(trash.moved.lock().unwrap().is_empty());
}
