//! Conflict resolution, move/duplicate copy behavior without rename detection,
//! edit-vs-delete conflicts, disconnected shares, explicit resolution overrides,
//! and proof that unresolved conflicts never overwrite data.

use std::{
    collections::BTreeSet,
    fs,
    path::{Path, PathBuf},
    time::{Duration, UNIX_EPOCH},
};

use cleansync_api::{
    Action, ApprovalActor, BaselineStore, CancellationToken, CompareOptions, Comparison,
    DeletionPolicy, ErrorCode, ExecuteOptions, FilterOptions, Filters, FolderPair, OsCopyBackend,
    Performance, PlanOptions, PlanStore, Profile, RelativePath, RunOutcome, RunRequest, Safety,
    Side, SyncError, SyncMode, SystemClock, TrashAdapter, execute_plan,
    inspection::{ActionOverride, ResolutionChoice, resolve_plan_cli},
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
fn two_way_conflicts_stay_untouched_until_explicitly_resolved() {
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("data");
    let left = dir.path().join("left");
    let right = dir.path().join("right");
    let trash = SandboxTrash(dir.path().join("trash"));
    let clock = SystemClock::default();
    let cancel = CancellationToken::default();

    write_at(&left.join("left_edit.txt"), b"v1", 1_700_000_000);
    write_at(&left.join("right_edit.txt"), b"v1", 1_700_000_000);
    write_at(&left.join("tie.txt"), b"v1", 1_700_000_000);
    write_at(&left.join("edit_del.txt"), b"v1", 1_700_000_000);

    let profile = Profile {
        name: "TwoWayResolve".into(),
        folders: vec![FolderPair::new(&left, &right)],
        mode: SyncMode::TwoWay,
        comparison: Comparison::TimeAndSize,
        filters: Filters::default(),
        safety: Safety::default(),
        performance: Performance::default(),
    };

    let plan_now = |now_s: i64| {
        let scan = RunRequest {
            profile: profile.clone(),
            excluded_pairs: BTreeSet::new(),
        }
        .scan(dir.path(), &FilterOptions::default(), &cancel, |_| {})
        .unwrap();
        let cmp = scan
            .compare(CompareOptions::default(), &cancel, |_| {})
            .unwrap();
        let bases = BaselineStore::open(&data)
            .unwrap()
            .load_for_profile(&profile)
            .unwrap();
        cmp.plan_with_baselines(
            PlanOptions {
                now_unix_s: now_s,
                lifetime_s: 600,
                large_delete_threshold: 100,
            },
            &bases,
        )
        .unwrap()
    };

    // Initial sync establishes baseline parity.
    let store = PlanStore::open(&data).unwrap();
    let plan0 = plan_now(1_700_000_500);
    let saved0 = store.save(&plan0).unwrap();
    execute_plan(
        &data,
        &saved0.plan.plan_id,
        &ExecuteOptions {
            now_unix_s: Some(1_700_000_500),
            ..ExecuteOptions::default()
        },
        &OsCopyBackend,
        &trash,
        &clock,
        &cancel,
        |_| {},
    )
    .unwrap();

    // Mutate: clean left edit, clean right edit, simultaneous edit, and edit-vs-delete.
    write_at(&left.join("left_edit.txt"), b"left-new", 1_700_000_800);
    write_at(&right.join("right_edit.txt"), b"right-new", 1_700_000_800);
    write_at(&left.join("tie.txt"), b"left-tie", 1_700_000_850);
    write_at(&right.join("tie.txt"), b"right-tie-diff", 1_700_000_850);
    write_at(&left.join("edit_del.txt"), b"left-edited", 1_700_000_850);
    fs::remove_file(right.join("edit_del.txt")).unwrap();

    let plan = plan_now(1_700_001_000);
    assert_eq!(plan.counts().update, 2);
    assert_eq!(plan.counts().conflict, 2);
    assert_eq!(plan.counts().delete, 0);

    // Execute without resolving conflicts: unresolved conflicts MUST NOT overwrite or delete data!
    let saved = store.save(&plan).unwrap();
    let rec = execute_plan(
        &data,
        &saved.plan.plan_id,
        &ExecuteOptions {
            now_unix_s: Some(1_700_001_000),
            ..ExecuteOptions::default()
        },
        &OsCopyBackend,
        &trash,
        &clock,
        &cancel,
        |_| {},
    )
    .unwrap();
    assert_eq!(rec.outcome, RunOutcome::Warning);
    assert_eq!(fs::read(right.join("left_edit.txt")).unwrap(), b"left-new");
    assert_eq!(fs::read(left.join("right_edit.txt")).unwrap(), b"right-new");
    // Unresolved conflicts preserved intact.
    assert_eq!(fs::read(left.join("tie.txt")).unwrap(), b"left-tie");
    assert_eq!(fs::read(right.join("tie.txt")).unwrap(), b"right-tie-diff");
    assert_eq!(fs::read(left.join("edit_del.txt")).unwrap(), b"left-edited");
    assert!(!right.join("edit_del.txt").exists());

    // Re-plan fresh after first execution so only the two conflicts remain, then resolve & apply.
    let plan2 = plan_now(1_700_001_100);
    assert_eq!(plan2.counts().conflict, 2);
    let saved2 = store.save(&plan2).unwrap();
    let resolved2 = resolve_plan_cli(
        &data,
        &saved2.plan.plan_id,
        &[
            ActionOverride {
                pair_id: None,
                path: RelativePath::try_from("tie.txt".to_owned()).unwrap(),
                action: ResolutionChoice::ReplaceSource,
            },
            ActionOverride {
                pair_id: None,
                path: RelativePath::try_from("edit_del.txt".to_owned()).unwrap(),
                action: ResolutionChoice::ReplaceDestination,
            },
        ],
    )
    .unwrap();
    assert_ne!(resolved2.plan_id, saved2.plan.plan_id);
    assert_eq!(resolved2.operations.conflict, 0);

    let rec2 = execute_plan(
        &data,
        &resolved2.plan_id,
        &ExecuteOptions {
            now_unix_s: Some(1_700_001_100),
            ..ExecuteOptions::default()
        },
        &OsCopyBackend,
        &trash,
        &clock,
        &cancel,
        |_| {},
    )
    .unwrap();
    assert_eq!(rec2.outcome, RunOutcome::Success);
    assert_eq!(fs::read(left.join("tie.txt")).unwrap(), b"right-tie-diff");
    assert_eq!(
        fs::read(right.join("edit_del.txt")).unwrap(),
        b"left-edited"
    );
}

#[test]
fn mirror_copies_duplicate_moves_and_removes_only_the_old_paths() {
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("data");
    let left = dir.path().join("left");
    let right = dir.path().join("right");
    let trash = SandboxTrash(dir.path().join("trash"));
    let cancel = CancellationToken::default();
    let files = [("a.txt", "same"), ("b.txt", "same"), ("c.txt", "diff")];
    for (name, contents) in files {
        write_at(
            &left.join("new").join(name),
            contents.as_bytes(),
            1_700_000_000,
        );
        write_at(
            &right.join("old").join(name),
            contents.as_bytes(),
            1_700_000_000,
        );
    }
    write_at(&right.join("old/keep.tmp"), b"same", 1_700_000_000);
    let profile = Profile {
        name: "Duplicate moves".into(),
        folders: vec![FolderPair::new(&left, &right)],
        mode: SyncMode::Mirror,
        comparison: Comparison::TimeAndSize,
        filters: Filters {
            exclude: vec!["*.tmp".into()],
            ..Default::default()
        },
        safety: Safety::default(),
        performance: Performance::default(),
    };
    let compare = || {
        RunRequest {
            profile: profile.clone(),
            excluded_pairs: BTreeSet::new(),
        }
        .scan(dir.path(), &FilterOptions::default(), &cancel, |_| {})
        .unwrap()
        .compare(CompareOptions::default(), &cancel, |_| {})
        .unwrap()
    };
    let report = compare();
    let options = PlanOptions::default();
    let plan = report.plan(options).unwrap();
    let reviewed = report.review(&Default::default(), &cancel).unwrap();
    let desktop = reviewed.plan(options).unwrap();
    assert_eq!(desktop.items, plan.items);
    assert_eq!(desktop.warnings, plan.warnings);
    assert_eq!(plan.counts().conflict, 0);
    assert_eq!(plan.counts().delete, 3);
    assert_eq!(plan.transfer_bytes, 12);
    assert!(plan.requires_approval);
    assert!(plan.warnings.iter().all(|w| w.code != ErrorCode::Conflict));
    let store = PlanStore::open(&data).unwrap();
    let saved = store.save(&plan).unwrap();
    store
        .approve(
            &plan.plan_id,
            &saved.action_digest,
            ApprovalActor::CliUser,
            options.now_unix_s,
        )
        .unwrap();
    let result = execute_plan(
        &data,
        &plan.plan_id,
        &ExecuteOptions::default(),
        &OsCopyBackend,
        &trash,
        &SystemClock::default(),
        &cancel,
        |_| {},
    )
    .unwrap();
    assert_eq!(result.outcome, RunOutcome::Success);
    assert_eq!(result.trashed.len(), 3);
    for (name, contents) in files {
        assert_eq!(
            fs::read_to_string(right.join("new").join(name)).unwrap(),
            contents
        );
        assert!(!right.join("old").join(name).exists());
    }
    assert_eq!(fs::read(right.join("old/keep.tmp")).unwrap(), b"same");
    assert_eq!(compare().plan(options).unwrap().counts().total_changes(), 0);
}

#[test]
fn two_way_moves_and_duplicate_copies_plan_normal_changes_without_ambiguous_rename_conflicts() {
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("data");
    let left = dir.path().join("left");
    let right = dir.path().join("right");
    let trash = SandboxTrash(dir.path().join("trash"));
    let clock = SystemClock::default();
    let cancel = CancellationToken::default();

    // Establish two-way baseline with unique.txt, dup.txt, and edit_del.txt.
    write_at(
        &left.join("unique.txt"),
        b"unique content 12345",
        1_700_000_000,
    );
    write_at(
        &left.join("dup.txt"),
        b"duplicate payload ABC",
        1_700_000_000,
    );
    write_at(
        &left.join("edit_del.txt"),
        b"baseline content",
        1_700_000_000,
    );
    let profile = Profile {
        name: "TwoWayMovesAndEditDelete".into(),
        folders: vec![FolderPair::new(&left, &right)],
        mode: SyncMode::TwoWay,
        comparison: Comparison::TimeAndSize,
        filters: Filters::default(),
        safety: Safety {
            deletion_policy: DeletionPolicy::Trash,
            confirm_deletions: true,
            verify_after_copy: false,
        },
        performance: Performance::default(),
    };

    let run_once = |now_s: i64| {
        let scan = RunRequest {
            profile: profile.clone(),
            excluded_pairs: BTreeSet::new(),
        }
        .scan(dir.path(), &FilterOptions::default(), &cancel, |_| {})
        .unwrap();
        let cmp = scan
            .compare(CompareOptions::default(), &cancel, |_| {})
            .unwrap();
        let bases = BaselineStore::open(&data)
            .unwrap()
            .load_for_profile(&profile)
            .unwrap();
        cmp.plan_with_baselines(
            PlanOptions {
                now_unix_s: now_s,
                lifetime_s: 600,
                large_delete_threshold: 100,
            },
            &bases,
        )
        .unwrap()
    };

    let plan1 = run_once(1_700_000_500);
    let store = PlanStore::open(&data).unwrap();
    let s1 = store.save(&plan1).unwrap();
    execute_plan(
        &data,
        &s1.plan.plan_id,
        &ExecuteOptions {
            now_unix_s: Some(1_700_000_500),
            ..ExecuteOptions::default()
        },
        &OsCopyBackend,
        &trash,
        &clock,
        &cancel,
        |_| {},
    )
    .unwrap();

    // 1. Move unique.txt -> moved/unique.txt on left.
    // 2. Delete dup.txt on left and create TWO identical copies dup_a.txt & dup_b.txt.
    // 3. Delete edit_del.txt on left while editing edit_del.txt on right (edit-vs-delete conflict).
    fs::remove_file(left.join("unique.txt")).unwrap();
    write_at(
        &left.join("moved/unique.txt"),
        b"unique content 12345",
        1_700_000_000,
    );
    fs::remove_file(left.join("dup.txt")).unwrap();
    write_at(
        &left.join("dup_a.txt"),
        b"duplicate payload ABC",
        1_700_000_000,
    );
    write_at(
        &left.join("dup_b.txt"),
        b"duplicate payload ABC",
        1_700_000_000,
    );
    fs::remove_file(left.join("edit_del.txt")).unwrap();
    write_at(
        &right.join("edit_del.txt"),
        b"right edited after left deleted",
        1_700_000_800,
    );

    let plan2 = run_once(1_700_001_000);
    let action_of = |name: &str| {
        plan2
            .items
            .iter()
            .find(|i| i.expected.key.relative_path.as_path() == Path::new(name))
            .expect(name)
            .action
    };

    // Without rename detection, unique and duplicate moves plan normal creates + deletes (no ambiguous rename conflicts).
    assert_eq!(
        action_of("unique.txt"),
        Action::Delete {
            target: Side::Right,
            method: DeletionPolicy::Trash,
        }
    );
    assert_eq!(
        action_of("moved/unique.txt"),
        Action::Create {
            target: Side::Right
        }
    );
    assert_eq!(
        action_of("dup.txt"),
        Action::Delete {
            target: Side::Right,
            method: DeletionPolicy::Trash,
        }
    );
    assert_eq!(
        action_of("dup_a.txt"),
        Action::Create {
            target: Side::Right
        }
    );
    assert_eq!(
        action_of("dup_b.txt"),
        Action::Create {
            target: Side::Right
        }
    );
    // Genuine two-way edit-vs-delete conflict is still caught!
    assert_eq!(action_of("edit_del.txt"), Action::Conflict);
    assert_eq!(plan2.counts().conflict, 1);
    assert!(
        plan2
            .warnings
            .iter()
            .all(|w| !w.message.to_lowercase().contains("rename")),
        "unexpected rename warning: {:?}",
        plan2.warnings
    );

    // Approve & execute plan2: creates and deletes apply cleanly, while edit_del.txt stays intact!
    let s2 = store.save(&plan2).unwrap();
    store
        .approve(
            &s2.plan.plan_id,
            &s2.action_digest,
            ApprovalActor::CliUser,
            1_700_001_000,
        )
        .unwrap();
    let rec2 = execute_plan(
        &data,
        &s2.plan.plan_id,
        &ExecuteOptions {
            now_unix_s: Some(1_700_001_000),
            ..ExecuteOptions::default()
        },
        &OsCopyBackend,
        &trash,
        &clock,
        &cancel,
        |_| {},
    )
    .unwrap();
    assert_eq!(rec2.outcome, RunOutcome::Warning);
    assert!(!right.join("unique.txt").exists());
    assert_eq!(
        fs::read(right.join("moved/unique.txt")).unwrap(),
        b"unique content 12345"
    );
    assert!(!right.join("dup.txt").exists());
    assert_eq!(
        fs::read(right.join("dup_a.txt")).unwrap(),
        b"duplicate payload ABC"
    );
    assert_eq!(
        fs::read(right.join("dup_b.txt")).unwrap(),
        b"duplicate payload ABC"
    );
    assert_eq!(
        fs::read(right.join("edit_del.txt")).unwrap(),
        b"right edited after left deleted",
        "two-way edit-vs-delete conflict must never delete the edited file"
    );
}

#[test]
fn disconnected_share_in_two_way_fails_safely_without_planning_deletions() {
    let dir = tempfile::tempdir().unwrap();
    let offline_left = dir.path().join("offline_share");
    let right = dir.path().join("local_copy");
    write_at(&right.join("important.txt"), b"keep me", 1_700_000_000);

    let profile = Profile {
        name: "OfflineShare".into(),
        folders: vec![FolderPair::new(&offline_left, &right)],
        mode: SyncMode::TwoWay,
        comparison: Comparison::TimeAndSize,
        filters: Filters::default(),
        safety: Safety::default(),
        performance: Performance::default(),
    };
    let cancel = CancellationToken::default();
    let err = RunRequest {
        profile,
        excluded_pairs: BTreeSet::new(),
    }
    .scan(dir.path(), &FilterOptions::default(), &cancel, |_| {})
    .unwrap_err();
    assert_eq!(err.code, ErrorCode::PathUnavailable);
    assert_eq!(fs::read(right.join("important.txt")).unwrap(), b"keep me");
}
