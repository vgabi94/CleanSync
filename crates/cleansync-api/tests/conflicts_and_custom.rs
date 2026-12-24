//! N26 tests: Custom mode rules, deterministic rename/move detection, ambiguous
//! rename conflict escalation, edit-vs-delete conflicts, disconnected shares,
//! explicit resolution overrides, and proof that unresolved conflicts never overwrite data.

use std::{
    collections::BTreeSet,
    fs,
    path::{Path, PathBuf},
    time::{Duration, UNIX_EPOCH},
};

use cleansync_api::{
    Action, ApprovalActor, BaselineStore, CancellationToken, CompareOptions, Comparison,
    CustomAction, CustomRules, DeletionPolicy, ErrorCode, ExecuteOptions, FilterOptions, Filters,
    FolderPair, OsCopyBackend, Performance, PlanOptions, PlanStore, Profile, RelativePath,
    RunOutcome, RunRequest, Safety, Side, SyncError, SyncMode, SystemClock, TrashAdapter,
    execute_plan,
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
fn custom_rules_respect_configured_directions_and_leave_unresolved_conflicts_untouched() {
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("data");
    let left = dir.path().join("left");
    let right = dir.path().join("right");
    let trash = SandboxTrash(dir.path().join("trash"));

    write_at(&left.join("src_only.txt"), b"from-left", 1_700_000_000);
    write_at(&right.join("dst_only.txt"), b"from-right", 1_700_000_000);
    write_at(&left.join("newer_left.txt"), b"left-new", 1_700_000_200);
    write_at(&right.join("newer_left.txt"), b"old", 1_700_000_100);
    write_at(&left.join("newer_right.txt"), b"old", 1_700_000_100);
    write_at(&right.join("newer_right.txt"), b"right-new", 1_700_000_200);
    write_at(&left.join("tie.txt"), b"left-tie", 1_700_000_150);
    write_at(&right.join("tie.txt"), b"right-tie-diff", 1_700_000_150);

    let rules = CustomRules {
        source_only: CustomAction::CopyToRight,
        destination_only: CustomAction::CopyToLeft,
        left_newer: CustomAction::CopyToRight,
        right_newer: CustomAction::CopyToLeft,
        equal_time_different: CustomAction::Conflict,
    };
    let profile = Profile {
        name: "CustomSync".into(),
        folders: vec![FolderPair::new(&left, &right)],
        mode: SyncMode::Custom,
        comparison: Comparison::TimeAndSize,
        filters: Filters::default(),
        safety: Safety::default(),
        performance: Performance::default(),
        custom_rules: Some(rules),
    };

    // Round-trip TOML preserves custom_rules.
    let toml_text = profile.to_toml().unwrap();
    let parsed = Profile::from_toml(&toml_text).unwrap();
    assert_eq!(parsed.custom_rules, Some(rules));

    let cancel = CancellationToken::default();
    let scan = RunRequest {
        profile: profile.clone(),
        excluded_pairs: BTreeSet::new(),
    }
    .scan(dir.path(), &FilterOptions::default(), &cancel, |_| {})
    .unwrap();
    let cmp = scan
        .compare(CompareOptions::default(), &cancel, |_| {})
        .unwrap();
    let plan = cmp
        .plan(PlanOptions {
            now_unix_s: 1_700_001_000,
            lifetime_s: 600,
            large_delete_threshold: 100,
        })
        .unwrap();
    assert_eq!(plan.counts().create, 2);
    assert_eq!(plan.counts().update, 2);
    assert_eq!(plan.counts().conflict, 1);

    // Execute without resolving tie.txt: unresolved conflict MUST NOT overwrite either copy!
    let store = PlanStore::open(&data).unwrap();
    let saved = store.save(&plan).unwrap();
    let clock = SystemClock::default();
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
    assert_eq!(fs::read(right.join("src_only.txt")).unwrap(), b"from-left");
    assert_eq!(fs::read(left.join("dst_only.txt")).unwrap(), b"from-right");
    assert_eq!(fs::read(right.join("newer_left.txt")).unwrap(), b"left-new");
    assert_eq!(
        fs::read(left.join("newer_right.txt")).unwrap(),
        b"right-new"
    );
    // Unresolved conflict preserved intact on BOTH sides.
    assert_eq!(fs::read(left.join("tie.txt")).unwrap(), b"left-tie");
    assert_eq!(fs::read(right.join("tie.txt")).unwrap(), b"right-tie-diff");

    // Now explicitly resolve tie.txt -> ReplaceSource via resolve_plan_cli and execute.
    let resolved_summary = resolve_plan_cli(
        &data,
        &saved.plan.plan_id,
        &[ActionOverride {
            pair_id: None,
            path: RelativePath::try_from("tie.txt".to_owned()).unwrap(),
            action: ResolutionChoice::ReplaceSource,
        }],
    )
    .unwrap();
    assert_ne!(resolved_summary.plan_id, saved.plan.plan_id);
    assert_eq!(resolved_summary.operations.conflict, 0);

    // Re-plan fresh after first execution so only tie.txt remains, then resolve & apply.
    let scan2 = RunRequest {
        profile,
        excluded_pairs: BTreeSet::new(),
    }
    .scan(dir.path(), &FilterOptions::default(), &cancel, |_| {})
    .unwrap();
    let plan2 = scan2
        .compare(CompareOptions::default(), &cancel, |_| {})
        .unwrap()
        .plan(PlanOptions {
            now_unix_s: 1_700_001_100,
            lifetime_s: 600,
            large_delete_threshold: 100,
        })
        .unwrap();
    let saved2 = store.save(&plan2).unwrap();
    let resolved2 = resolve_plan_cli(
        &data,
        &saved2.plan.plan_id,
        &[ActionOverride {
            pair_id: None,
            path: RelativePath::try_from("tie.txt".to_owned()).unwrap(),
            action: ResolutionChoice::ReplaceSource,
        }],
    )
    .unwrap();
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
}

#[test]
fn mirror_copies_duplicate_moves_and_removes_only_the_old_paths() {
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("data");
    let left = dir.path().join("left");
    let right = dir.path().join("right");
    let trash = SandboxTrash(dir.path().join("trash"));
    let cancel = CancellationToken::default();
    // Two old and two new paths have identical contents. A unique move in
    // the same size bucket must still be detected independently.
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
        custom_rules: None,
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
    assert_eq!(plan.detected_renames.len(), 1);
    assert_eq!(
        plan.detected_renames[0].from.as_path(),
        Path::new("old/c.txt")
    );
    assert_eq!(
        plan.detected_renames[0].to.as_path(),
        Path::new("new/c.txt")
    );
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
fn rename_detection_identifies_unique_moves_and_conflicts_ambiguous_renames() {
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("data");
    let left = dir.path().join("left");
    let right = dir.path().join("right");
    let trash = SandboxTrash(dir.path().join("trash"));
    let clock = SystemClock::default();
    let cancel = CancellationToken::default();

    // Establish two-way baseline with unique.txt and dup.txt.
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
    let profile = Profile {
        name: "RenameTest".into(),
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
        custom_rules: None,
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

    // 1. Clean 1:1 rename on left: unique.txt -> moved/unique.txt.
    // 2. Ambiguous rename on left: remove dup.txt and create TWO identical copies dup_a.txt & dup_b.txt!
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

    let plan2 = run_once(1_700_001_000);
    assert_eq!(plan2.detected_renames.len(), 1);
    assert_eq!(plan2.detected_renames[0].target, Side::Right);
    assert_eq!(
        plan2.detected_renames[0].from.as_path(),
        Path::new("unique.txt")
    );
    assert_eq!(
        plan2.detected_renames[0].to.as_path(),
        Path::new("moved/unique.txt")
    );

    // Ambiguous rename candidates (dup.txt, dup_a.txt, dup_b.txt) MUST be escalated to Conflict!
    for name in ["dup.txt", "dup_a.txt", "dup_b.txt"] {
        let item = plan2
            .items
            .iter()
            .find(|i| i.expected.key.relative_path.as_path() == Path::new(name))
            .expect(name);
        assert_eq!(
            item.action,
            Action::Conflict,
            "{name} should be Conflict on ambiguous rename"
        );
    }

    // Approve & execute plan2: unique.txt moves cleanly, while right/dup.txt stays untouched!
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
    assert!(
        right.join("dup.txt").exists(),
        "ambiguous rename must never silently delete destination file"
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
        custom_rules: None,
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
