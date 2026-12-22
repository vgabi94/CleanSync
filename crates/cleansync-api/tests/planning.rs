use std::{
    collections::BTreeSet,
    fs,
    path::Path,
    time::{Duration, UNIX_EPOCH},
};

use cleansync_api::{
    Action, CancellationToken, CompareOptions, Comparison, DeletionPolicy, ErrorCode,
    FilterOptions, Filters, FolderPair, Performance, PlanOptions, Profile, RunRequest, Safety,
    Side, SyncMode,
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

fn build_plan(
    base: &Path,
    profile: Profile,
    plan_options: PlanOptions,
) -> Result<cleansync_api::Plan, cleansync_api::SyncError> {
    let request = RunRequest {
        profile,
        excluded_pairs: BTreeSet::new(),
    };
    let cancel = CancellationToken::default();
    let scan = request.scan(base, &FilterOptions::default(), &cancel, |_| {})?;
    let report = scan.compare(CompareOptions::default(), &cancel, |_| {})?;
    report.plan(plan_options)
}

fn basic_profile(mode: SyncMode, left: &Path, right: &Path) -> Profile {
    Profile {
        name: "test".into(),
        folders: vec![FolderPair::new(left, right)],
        mode,
        comparison: Comparison::TimeAndSize,
        filters: Filters::default(),
        safety: Safety::default(),
        performance: Performance::default(),
        custom_rules: None,
    }
}

#[test]
fn update_defaults_preserve_destination_only_and_flag_ambiguous_changes() {
    let dir = tempfile::tempdir().unwrap();
    let left = dir.path().join("src");
    let right = dir.path().join("dst");
    write_at(&left.join("new.txt"), b"1234", 1_700_000_000);
    write_at(&left.join("newer_left.txt"), b"123456", 1_700_000_200);
    write_at(&right.join("newer_left.txt"), b"old", 1_700_000_100);
    write_at(&left.join("newer_right.txt"), b"old", 1_700_000_100);
    write_at(&right.join("newer_right.txt"), b"newer", 1_700_000_200);
    write_at(&left.join("equal_time.txt"), b"abcd", 1_700_000_100);
    write_at(&right.join("equal_time.txt"), b"ab", 1_700_000_100);
    write_at(&left.join("same.txt"), b"same", 1_700_000_100);
    write_at(&right.join("same.txt"), b"same", 1_700_000_100);
    write_at(&right.join("dest_only.txt"), b"keep", 1_700_000_100);

    let profile = basic_profile(SyncMode::default(), &left, &right);
    assert_eq!(profile.mode, SyncMode::Update);
    let plan = build_plan(
        dir.path(),
        profile,
        PlanOptions {
            now_unix_s: 1_700_000_500,
            lifetime_s: 600,
            large_delete_threshold: 100,
        },
    )
    .unwrap();

    assert_eq!(plan.expires_at_unix_s, 1_700_001_100);
    assert!(!plan.is_expired(1_700_001_099));
    assert!(plan.is_expired(1_700_001_100));
    assert!(!plan.requires_approval);
    assert_eq!(plan.transfer_bytes, 4 + 6);

    let action = |p: &str| {
        plan.items
            .iter()
            .find(|item| item.expected.key.relative_path.as_path() == Path::new(p))
            .unwrap()
            .action
    };
    assert_eq!(
        action("new.txt"),
        Action::Create {
            target: Side::Right
        }
    );
    assert_eq!(
        action("newer_left.txt"),
        Action::Update {
            target: Side::Right
        }
    );
    assert_eq!(action("newer_right.txt"), Action::Skip);
    assert_eq!(action("dest_only.txt"), Action::Skip);
    assert_eq!(action("equal_time.txt"), Action::Conflict);
    assert_eq!(action("same.txt"), Action::Unchanged);
    assert!(plan.warnings.iter().any(|w| w.code == ErrorCode::Conflict));

    // In Mirror mode, source is authoritative: equal_time and newer_right update, dest_only deletes.
    let mut mirror_profile = basic_profile(SyncMode::Mirror, &left, &right);
    mirror_profile.comparison = Comparison::Blake3;
    let mirror = build_plan(dir.path(), mirror_profile, PlanOptions::default()).unwrap();
    let mirror_action = |p: &str| {
        mirror
            .items
            .iter()
            .find(|item| item.expected.key.relative_path.as_path() == Path::new(p))
            .unwrap()
            .action
    };
    assert_eq!(
        mirror_action("equal_time.txt"),
        Action::Update {
            target: Side::Right
        }
    );
    assert_eq!(
        mirror_action("newer_right.txt"),
        Action::Update {
            target: Side::Right
        }
    );
    assert_eq!(
        mirror_action("dest_only.txt"),
        Action::Delete {
            target: Side::Right,
            method: DeletionPolicy::Trash,
        }
    );
    assert!(mirror.requires_approval);
    assert_eq!(mirror.transfer_bytes, 4 + 6 + 3 + 4);
}

#[test]
fn mirror_never_deletes_directories_with_protected_descendants_and_orders_safely() {
    let dir = tempfile::tempdir().unwrap();
    let left = dir.path().join("src");
    let right = dir.path().join("dst");
    write_at(
        &left.join(".gitignore"),
        b"node_modules/\n*.tmp\n",
        1_700_000_000,
    );
    write_at(
        &right.join(".gitignore"),
        b"node_modules/\n*.tmp\n",
        1_700_000_000,
    );
    write_at(&left.join("app/sub/new.rs"), b"fn main() {}", 1_700_000_000);

    // Destination-only tree with a deeply nested ignored file must NOT delete ancestor dirs.
    write_at(&right.join("legacy/sub/keep.tmp"), b"secret", 1_700_000_000);
    write_at(&right.join("legacy/sub/remove.txt"), b"old", 1_700_000_000);
    // Destination-only subtree with NO protected descendants deletes bottom-up.
    write_at(&right.join("legacy/empty/gone.txt"), b"bye", 1_700_000_000);
    // Destination-only ignored directory must be skipped completely.
    write_at(
        &right.join("node_modules/pkg/index.js"),
        b"x",
        1_700_000_000,
    );

    let profile = basic_profile(SyncMode::Mirror, &left, &right);
    let plan = build_plan(dir.path(), profile, PlanOptions::default()).unwrap();

    let action = |p: &str| {
        plan.items
            .iter()
            .find(|item| item.expected.key.relative_path.as_path() == Path::new(p))
            .unwrap()
            .action
    };
    let pos = |p: &str| {
        plan.items
            .iter()
            .position(|item| item.expected.key.relative_path.as_path() == Path::new(p))
            .unwrap()
    };

    // Ignored paths and every ancestor containing them stay untouched.
    assert_eq!(action("node_modules"), Action::Skip);
    assert_eq!(action("legacy/sub/keep.tmp"), Action::Skip);
    assert_eq!(action("legacy/sub"), Action::Skip);
    assert_eq!(action("legacy"), Action::Skip);

    // Non-protected files and completely removable subtrees ARE deleted.
    assert_eq!(
        action("legacy/sub/remove.txt"),
        Action::Delete {
            target: Side::Right,
            method: DeletionPolicy::Trash,
        }
    );
    assert_eq!(
        action("legacy/empty/gone.txt"),
        Action::Delete {
            target: Side::Right,
            method: DeletionPolicy::Trash,
        }
    );
    assert_eq!(
        action("legacy/empty"),
        Action::Delete {
            target: Side::Right,
            method: DeletionPolicy::Trash,
        }
    );

    // Top-down ordering for creates (parents before children).
    assert!(pos("app") < pos("app/sub"));
    assert!(pos("app/sub") < pos("app/sub/new.rs"));
    // Bottom-up ordering for deletes (children before parent directory).
    assert!(pos("legacy/empty/gone.txt") < pos("legacy/empty"));
}

#[test]
fn conflicts_protect_descendants_from_mirror_deletes_and_writes() {
    let dir = tempfile::tempdir().unwrap();
    let left = dir.path().join("src");
    let right = dir.path().join("dst");
    write_at(&left.join("docs"), b"file-on-left", 1_700_000_000);
    write_at(
        &right.join("docs/nested/notes.txt"),
        b"dir-on-right",
        1_700_000_000,
    );
    write_at(&left.join("assets/logo.png"), b"dir-on-left", 1_700_000_000);
    write_at(&right.join("assets"), b"file-on-right", 1_700_000_000);
    // Case-colliding directories across sides enumerate separate children that must all stay protected.
    write_at(&left.join("CaseDir/child_l.txt"), b"left", 1_700_000_000);
    write_at(&right.join("casedir/child_r.txt"), b"right", 1_700_000_000);

    let profile = basic_profile(SyncMode::Mirror, &left, &right);
    let plan = build_plan(dir.path(), profile, PlanOptions::default()).unwrap();

    for path in [
        "docs",
        "assets",
        "CaseDir",
        "CaseDir/child_l.txt",
        "casedir",
        "casedir/child_r.txt",
    ] {
        let item = plan
            .items
            .iter()
            .find(|i| i.expected.key.relative_path.as_path() == Path::new(path))
            .unwrap();
        assert_eq!(item.action, Action::Conflict, "{path}");
    }
    assert!(plan.items.iter().all(|i| i.action == Action::Conflict));
    assert_eq!(plan.counts().delete, 0);
    assert_eq!(plan.counts().create, 0);
    assert_eq!(plan.transfer_bytes, 0);
}

#[test]
fn empty_source_large_deletes_and_permanent_policy_emit_warnings_and_require_approval() {
    let dir = tempfile::tempdir().unwrap();
    let left = dir.path().join("src");
    let right = dir.path().join("dst");
    fs::create_dir(&left).unwrap();
    for i in 0..5 {
        write_at(&right.join(format!("file-{i}.txt")), b"data", 1_700_000_000);
    }

    let mut profile = basic_profile(SyncMode::Mirror, &left, &right);
    profile.safety.confirm_deletions = false;
    profile.safety.deletion_policy = DeletionPolicy::Permanent;

    let plan = build_plan(
        dir.path(),
        profile,
        PlanOptions {
            now_unix_s: 1_700_000_000,
            lifetime_s: 900,
            large_delete_threshold: 5,
        },
    )
    .unwrap();

    assert!(plan.requires_approval);
    assert_eq!(plan.counts().delete, 5);
    let messages: Vec<_> = plan.warnings.iter().map(|w| w.message.as_str()).collect();
    assert!(
        messages
            .iter()
            .any(|m| m.contains("Source folder is empty"))
    );
    assert!(messages.iter().any(|m| m.contains("warning threshold: 5")));
    assert!(messages.iter().any(|m| m.contains("Permanent deletion")));
    assert!(plan.items.iter().all(|i| i.action
        == Action::Delete {
            target: Side::Right,
            method: DeletionPolicy::Permanent,
        }));
}

#[test]
fn incomplete_scans_unsupported_modes_and_protected_roots_fail_safely() {
    let dir = tempfile::tempdir().unwrap();
    let left = dir.path().join("src");
    let right = dir.path().join("dst");
    write_at(&left.join("sub/.gitignore"), &[0xff], 1_700_000_000);
    write_at(&right.join("keep.txt"), b"valuable", 1_700_000_000);

    let err = build_plan(
        dir.path(),
        basic_profile(SyncMode::Mirror, &left, &right),
        PlanOptions::default(),
    )
    .unwrap_err();
    assert_eq!(err.code, ErrorCode::PartialCompletion);

    // Invalid custom rules are rejected before planning.
    let clean_left = dir.path().join("clean_src");
    fs::create_dir(&clean_left).unwrap();
    let mut bad_custom = basic_profile(SyncMode::Custom, &clean_left, &right);
    bad_custom.custom_rules = Some(cleansync_api::CustomRules {
        source_only: cleansync_api::CustomAction::CopyToLeft,
        ..cleansync_api::CustomRules::default()
    });
    let err = build_plan(dir.path(), bad_custom, PlanOptions::default()).unwrap_err();
    assert_eq!(err.code, ErrorCode::InvalidArguments);

    // Protected root produces zero actions and a warning.
    write_at(
        &dir.path().join(".gitignore"),
        b"ignored_root/\n",
        1_700_000_000,
    );
    let ignored_root = dir.path().join("ignored_root");
    write_at(&ignored_root.join("a.txt"), b"x", 1_700_000_000);
    let ignored_dst = dir.path().join("ignored_dst");
    write_at(&ignored_dst.join("b.txt"), b"y", 1_700_000_000);
    let mut profile = basic_profile(SyncMode::Mirror, &ignored_root, &ignored_dst);
    profile.filters.inherit_parent_rules = true;
    // Put a .git marker so parent inheritance stops at dir.path().
    fs::create_dir(dir.path().join(".git")).unwrap();
    let plan = build_plan(dir.path(), profile, PlanOptions::default()).unwrap();
    assert!(plan.items.is_empty());
    assert!(!plan.requires_approval);
    assert!(
        plan.warnings
            .iter()
            .any(|w| w.code == ErrorCode::SafetyCheckFailed)
    );
}

#[test]
fn multi_pair_plans_are_deterministic_and_preserve_pair_identity() {
    let dir = tempfile::tempdir().unwrap();
    let s1 = dir.path().join("s1");
    let d1 = dir.path().join("d1");
    let s2 = dir.path().join("s2");
    let d2 = dir.path().join("d2");
    write_at(&s1.join("shared.txt"), b"one", 1_700_000_000);
    fs::create_dir(&d1).unwrap();
    write_at(&s2.join("shared.txt"), b"two-bytes", 1_700_000_000);
    fs::create_dir(&d2).unwrap();

    let pair1 = FolderPair::new(&s1, &d1);
    let pair2 = FolderPair::new(&s2, &d2);
    let profile = Profile {
        name: "two-pairs".into(),
        folders: vec![pair1.clone(), pair2.clone()],
        mode: SyncMode::Update,
        comparison: Comparison::TimeAndSize,
        filters: Filters::default(),
        safety: Safety::default(),
        performance: Performance::default(),
        custom_rules: None,
    };
    let opts = PlanOptions {
        now_unix_s: 1_700_000_000,
        lifetime_s: 900,
        large_delete_threshold: 100,
    };
    let first = build_plan(dir.path(), profile.clone(), opts).unwrap();
    let second = build_plan(dir.path(), profile, opts).unwrap();
    assert_ne!(first.plan_id, second.plan_id);
    assert_eq!(first.items, second.items);
    assert_eq!(first.action_digest(), second.action_digest());
    assert_eq!(first.transfer_bytes, 3 + 9);
    assert_eq!(first.items[0].expected.key.pair_id, pair1.id);
    assert_eq!(first.items[1].expected.key.pair_id, pair2.id);
}
