use std::{
    collections::{BTreeSet, HashSet},
    fs,
    path::{Path, PathBuf},
    sync::Mutex,
    time::{Duration, UNIX_EPOCH},
};

use cleansync_api::{
    CancellationToken, CompareOptions, Comparison, DeletionPolicy, ErrorCode, FilterOptions,
    Filters, FolderPair, OsCopyBackend, Performance, PlanOptions, Profile, RecycleItem,
    RecycleStep, RemoveOptions, RunRequest, Safety, SyncError, SyncMode, TrashAdapter,
    execute_deletions,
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
    fn move_to_trash(&self, path: &Path) -> Result<cleansync_api::TrashOutcome, SyncError> {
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
        Ok(cleansync_api::TrashOutcome::Recycled)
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
        |_| {},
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
        |_| {},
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
        |_| {},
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
        |_| {},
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
        |_| {},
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

/// Records batch sizes. Can stop at one entry or cancel after a batch.
struct BatchTrash {
    inner: SandboxTrash,
    batches: Mutex<Vec<Vec<PathBuf>>>,
    refuse: Option<&'static str>,
    cancel_after_first: bool,
}

impl BatchTrash {
    fn new(dir: PathBuf) -> Self {
        Self {
            inner: SandboxTrash::new(dir),
            batches: Mutex::new(Vec::new()),
            refuse: None,
            cancel_after_first: false,
        }
    }
}

impl TrashAdapter for BatchTrash {
    fn move_to_trash(&self, path: &Path) -> Result<cleansync_api::TrashOutcome, SyncError> {
        if self.refuse.is_some_and(|name| path.ends_with(name)) {
            return Err(SyncError::new(ErrorCode::SafetyCheckFailed, "refused"));
        }
        self.inner.move_to_trash(path)
    }

    fn recycle_batch(
        &self,
        items: &[RecycleItem],
        cancel: &CancellationToken,
        report: &mut dyn FnMut(usize, RecycleStep),
    ) {
        let paths: Vec<_> = items.iter().map(|i| i.path().to_owned()).collect();
        self.batches.lock().unwrap().push(paths.clone());
        for (index, path) in paths.iter().enumerate() {
            let outcome = self.move_to_trash(path);
            let stop = outcome.is_err();
            report(index, RecycleStep::Finished(outcome));
            if stop {
                break;
            }
        }
        if self.cancel_after_first {
            cancel.cancel();
        }
    }
}

#[test]
fn recycling_works_in_batches_and_accounts_for_every_entry() {
    let dir = tempfile::tempdir().unwrap();
    let left = dir.path().join("src");
    let right = dir.path().join("dst");
    fs::create_dir(&left).unwrap();
    let fill = || {
        for i in 0..230 {
            write_at(&right.join(format!("old/sub/f{i:03}.txt")), b"old", 1_000);
        }
    };
    let run = |trash: &BatchTrash, cancel: &CancellationToken| {
        let plan = mirror_plan(dir.path(), &left, &right, DeletionPolicy::Trash);
        execute_deletions(
            &plan,
            &OsCopyBackend,
            trash,
            &RemoveOptions::default(),
            cancel,
            |_| {},
        )
        .unwrap()
    };

    // Files first, then each folder level alone, deepest first.
    fill();
    let trash = BatchTrash::new(dir.path().join("trash1"));
    let report = run(&trash, &CancellationToken::default());
    assert_eq!(report.trashed.len(), 232);
    assert!(report.failed.is_empty() && report.skipped.is_empty());
    assert!(!right.join("old").exists());
    let batches = trash.batches.lock().unwrap();
    let sizes: Vec<_> = batches.iter().map(Vec::len).collect();
    assert_eq!(sizes, [100, 100, 30, 1, 1]);
    assert_eq!(batches[3], [right.join("old/sub")]);
    assert_eq!(batches[4], [right.join("old")]);

    // The first refusal stops the pair, and the rest are reported as skipped.
    fill();
    let mut trash = BatchTrash::new(dir.path().join("trash2"));
    trash.refuse = Some("f100.txt");
    let report = run(&trash, &CancellationToken::default());
    assert_eq!(report.trashed.len(), 129);
    assert_eq!(report.failed.len(), 1);
    assert_eq!(report.skipped.len(), 102);
    assert_eq!(trash.batches.lock().unwrap().len(), 2);
    assert_eq!(fs::read_dir(right.join("old/sub")).unwrap().count(), 101);

    // Cancelling reports what was already recycled.
    let mut trash = BatchTrash::new(dir.path().join("trash3"));
    trash.cancel_after_first = true;
    fill();
    let report = run(&trash, &CancellationToken::default());
    assert!(report.cancelled && report.failed.is_empty());
    assert_eq!(report.trashed.len(), 100);
    assert_eq!(fs::read_dir(right.join("old/sub")).unwrap().count(), 130);
}

type Before = Box<dyn Fn(&Path) -> Result<(), SyncError> + Send + Sync>;

/// A bin that takes whole folders. `before` runs ahead of each move.
struct FolderBin {
    inner: SandboxTrash,
    limit: u64,
    before: Before,
}

impl TrashAdapter for FolderBin {
    fn whole_folder_limit(&self, _: &Path) -> Option<u64> {
        Some(self.limit)
    }
    fn move_to_trash(&self, path: &Path) -> Result<cleansync_api::TrashOutcome, SyncError> {
        (self.before)(path)?;
        self.inner.move_to_trash(path)
    }
}

#[test]
fn folders_go_whole_only_when_everything_inside_is_approved_and_unchanged() {
    // Returns the report and what was moved.
    let run = |limit: u64, change: &dyn Fn(&Path), before: &dyn Fn(PathBuf) -> Before| {
        let dir = tempfile::tempdir().unwrap();
        let (left, right) = (dir.path().join("src"), dir.path().join("dst"));
        write_at(&left.join(".gitignore"), b"*.tmp\n", 1_000);
        write_at(&right.join(".gitignore"), b"*.tmp\n", 1_000);
        for name in [
            "old/a.txt",
            "old/one/b.txt",
            "old/one/deep/c.txt",
            "old/two/d.txt",
        ] {
            write_at(&right.join(name), b"1234", 1_000);
        }
        let plan = mirror_plan(dir.path(), &left, &right, DeletionPolicy::Trash);
        assert_eq!(plan.counts().delete, 8);
        change(&right);
        let bin = FolderBin {
            inner: SandboxTrash::new(dir.path().join("bin")),
            limit,
            before: before(right.clone()),
        };
        let report = execute_deletions(
            &plan,
            &OsCopyBackend,
            &bin,
            &RemoveOptions::default(),
            &CancellationToken::default(),
            |_| {},
        )
        .unwrap();
        let moved = bin.inner.moved.lock().unwrap();
        let mut moved: Vec<String> = moved
            .iter()
            .map(|p| p.file_name().unwrap().to_str().unwrap()[2..].into())
            .collect();
        moved.sort_unstable();
        let left_over = [
            "old/keep.tmp",
            "old/new.txt",
            "old/one/new.txt",
            "old/a.txt",
        ]
        .into_iter()
        .filter(|name| right.join(name).exists())
        .collect::<Vec<_>>();
        (report, moved, left_over, right.join("old").exists())
    };
    let fine = |_: PathBuf| -> Before { Box::new(|_| Ok(())) };

    // One move, and every entry is accounted for.
    let (report, moved, _, exists) = run(u64::MAX, &|_| {}, &fine);
    assert_eq!(moved, ["old"]);
    assert_eq!(report.trashed.len(), 8);
    assert!(report.failed.is_empty() && !exists);

    // An ignored file stays, and only the folders beside it go whole.
    let ignored = |right: &Path| write_at(&right.join("old/keep.tmp"), b"mine", 1_000);
    let (report, moved, left_over, _) = run(u64::MAX, &ignored, &fine);
    assert_eq!(moved, ["a.txt", "one", "two"]);
    assert_eq!(left_over, ["old/keep.tmp"]);
    assert_eq!((report.trashed.len(), report.failed.len()), (7, 1));

    // So does a file edited since the plan, however deep.
    let edited = |right: &Path| write_at(&right.join("old/one/b.txt"), b"9876", 2_000);
    let (report, moved, ..) = run(u64::MAX, &edited, &fine);
    assert_eq!(moved, ["a.txt", "deep", "two"]);
    assert_eq!(report.trashed.len(), 5);
    assert_eq!(report.failed.len(), 3); // The file and both folders above it.

    // Too large for the bin as one item, so smaller parts go instead.
    let (report, moved, ..) = run(8, &|_| {}, &fine);
    assert_eq!(moved, ["a.txt", "old", "one", "two"]);
    assert_eq!((report.trashed.len(), report.failed.len()), (8, 0));

    // A file that appears while an earlier folder moves is noticed in time.
    let arrives = |right: PathBuf| -> Before {
        Box::new(move |path| {
            if path.ends_with("two") {
                write_at(&right.join("old/one/late.txt"), b"late", 3_000);
            }
            Ok(())
        })
    };
    let (report, moved, ..) = run(u64::MAX, &ignored, &arrives);
    assert_eq!(moved, ["a.txt", "b.txt", "c.txt", "deep", "two"]);
    assert_eq!(report.failed.len(), 2); // Both folders still hold something.

    // A folder in use is refused as a whole, so its entries go one by one.
    let busy = |_: PathBuf| -> Before {
        let refused = std::sync::atomic::AtomicBool::new(false);
        Box::new(move |path| {
            if path.ends_with("old") && !refused.swap(true, std::sync::atomic::Ordering::AcqRel) {
                return Err(SyncError::new(ErrorCode::SafetyCheckFailed, "in use"));
            }
            Ok(())
        })
    };
    let (report, moved, ..) = run(u64::MAX, &|_| {}, &busy);
    assert_eq!(moved.len(), 8);
    assert_eq!((report.trashed.len(), report.failed.len()), (8, 0));
}
