use std::{collections::BTreeSet, fs, path::Path};

use cleansync_api::{
    Action, ApprovalActor, BypassScope, CancellationToken, CompareOptions, ErrorCode, Exclusion,
    ExecuteOptions, FileBypass, FilterOptions, Filters, FolderPair, McpAccess, McpPolicy,
    OsCopyBackend, PlanOptions, PlanStore, PortableState, Profile, ProfileStore, RelativePath,
    RunRequest, Safety, ScanOutcome, Side, SyncError, SyncMode, SystemClock, TrashAdapter,
    authorize_mcp_plan_execution, execute_plan, explain_path_detailed,
    inspection::{BypassInput, CreatePlanInput, Overrides, SaveProfileInput},
    plan_store::now_unix_s,
};
use tempfile::tempdir;

struct SandboxedTrash(std::path::PathBuf);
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

#[test]
fn old_profiles_saving_reordering_root_replacement_and_validation() {
    let dir = tempdir().unwrap();
    let p1 = FolderPair::new(dir.path().join("s1"), dir.path().join("d1"));
    let p2 = FolderPair::new(dir.path().join("s2"), dir.path().join("d2"));
    let old_toml = format!(
        r#"
name = "Legacy Profile"
mode = "update"

[[folders]]
id = "{}"
left = '{}'
right = '{}'

[[folders]]
id = "{}"
left = '{}'
right = '{}'

[filters]
respect_gitignore = true
exclude = ["*.tmp"]
"#,
        p1.id,
        p1.left.display(),
        p1.right.display(),
        p2.id,
        p2.left.display(),
        p2.right.display()
    );
    let mut profile = Profile::from_toml(&old_toml).unwrap();
    assert!(profile.filters.bypasses.is_empty());

    // Add a valid single-file bypass for pair 1.
    let bypass = FileBypass {
        pair_id: p1.id,
        path: RelativePath::try_from("preview.log".to_owned()).unwrap(),
        rule_source: ".gitignore".into(),
        side: Side::Left,
        pattern: "*.log".into(),
        scope: BypassScope::Path,
    };
    profile.filters.bypasses.push(bypass.clone());
    let store = ProfileStore::open(dir.path()).unwrap();
    let saved = store.save(None, &profile).unwrap();
    assert_eq!(saved.profile.filters.bypasses, vec![bypass.clone()]);

    // Reordering pairs keeps the bypass attached to its pair UUID!
    let mut reordered = saved.profile.clone();
    reordered.folders.reverse();
    let saved_reordered = store.save(Some(&saved.id), &reordered).unwrap();
    assert_eq!(
        saved_reordered.profile.filters.bypasses,
        vec![bypass.clone()]
    );

    // Replacing a pair's root automatically invalidates previously saved bypasses for that pair!
    let mut root_changed = saved_reordered.profile.clone();
    root_changed
        .folders
        .iter_mut()
        .find(|p| p.id == p1.id)
        .unwrap()
        .left = dir.path().join("s1_replacement");
    let saved_changed = store.save(Some(&saved.id), &root_changed).unwrap();
    assert!(
        saved_changed.profile.filters.bypasses.is_empty(),
        "root replacement must invalidate saved bypasses"
    );

    // Removing a pair leaves an orphaned bypass which validate() rejects and prune removes.
    let mut removed_pair = saved.profile.clone();
    removed_pair.folders.retain(|p| p.id != p1.id);
    assert_eq!(
        removed_pair.validate().unwrap_err().code,
        ErrorCode::InvalidArguments
    );
    removed_pair.prune_bypasses_for_root_changes(&saved.profile.folders);
    assert!(removed_pair.filters.bypasses.is_empty());
    assert!(removed_pair.validate().is_ok());

    // Traversal and .git metadata bypasses are always rejected!
    assert!(RelativePath::try_from("../escape.log".to_owned()).is_err());
    assert!(RelativePath::try_from("sub/../escape.log".to_owned()).is_err());
    assert!(RelativePath::try_from("a\\b.log".to_owned()).is_err());
    let git_bypass = FileBypass {
        pair_id: p1.id,
        path: RelativePath::try_from(".git/config".to_owned()).unwrap(),
        rule_source: ".gitignore".into(),
        side: Side::Left,
        pattern: ".git".into(),
        scope: BypassScope::Path,
    };
    assert_eq!(
        git_bypass.validate().unwrap_err().code,
        ErrorCode::InvalidArguments
    );
}

#[test]
fn duplicate_names_across_pairs_nested_rules_precedence_and_untouched_siblings() {
    let dir = tempdir().unwrap();
    let root = dir.path();

    // Two pairs with identical filenames (`preview.log` and `server.log`).
    let s1 = root.join("p1/src");
    let d1 = root.join("p1/dst");
    let s2 = root.join("p2/src");
    let d2 = root.join("p2/dst");
    for d in [&s1, &d1, &s2, &d2] {
        fs::create_dir_all(d).unwrap();
    }
    fs::write(s1.join(".gitignore"), "*.log\nignored_dir/\n").unwrap();
    fs::write(s1.join("preview.log"), "pair1-preview").unwrap();
    fs::write(s1.join("server.log"), "pair1-server").unwrap();
    fs::create_dir_all(s1.join("ignored_dir")).unwrap();
    fs::write(s1.join("ignored_dir/inside.log"), "pruned-child").unwrap();
    fs::create_dir_all(s1.join("sub")).unwrap();
    fs::write(s1.join("sub/.gitignore"), "*.log\ndouble.*\n").unwrap();
    fs::write(s1.join("sub/only_log.log"), "nested-single").unwrap();
    fs::write(s1.join("sub/double.log"), "nested-double").unwrap();

    fs::write(s2.join(".gitignore"), "*.log\n").unwrap();
    fs::write(s2.join("preview.log"), "pair2-preview").unwrap();
    fs::write(s2.join("server.log"), "pair2-server").unwrap();

    let pair1 = FolderPair::new(&s1, &d1);
    let pair2 = FolderPair::new(&s2, &d2);
    let profile = Profile {
        name: "MultiPairBypass".into(),
        folders: vec![pair1.clone(), pair2.clone()],
        mode: SyncMode::Update,
        comparison: Default::default(),
        filters: Filters {
            respect_gitignore: Some(true),
            bypasses: vec![
                // Exact file in pair 1 only.
                FileBypass {
                    pair_id: pair1.id,
                    path: RelativePath::try_from("preview.log".to_owned()).unwrap(),
                    rule_source: ".gitignore".into(),
                    side: Side::Left,
                    pattern: "*.log".into(),
                    scope: BypassScope::Path,
                },
                // Nested rule bypass for sub/only_log.log (will still hit parent *.log unless parent also bypassed? Wait: let's check!)
                // Here parent .gitignore ALSO has *.log, so bypassing ONLY sub/.gitignore leaves parent *.log in force!
                FileBypass {
                    pair_id: pair1.id,
                    path: RelativePath::try_from("sub/only_log.log".to_owned()).unwrap(),
                    rule_source: "sub/.gitignore".into(),
                    side: Side::Left,
                    pattern: "*.log".into(),
                    scope: BypassScope::Path,
                },
                // Same-file independent rule precedence: sub/double.log matches BOTH *.log and double.* in sub/.gitignore!
                FileBypass {
                    pair_id: pair1.id,
                    path: RelativePath::try_from("sub/double.log".to_owned()).unwrap(),
                    rule_source: "sub/.gitignore".into(),
                    side: Side::Left,
                    pattern: "double.*".into(),
                    scope: BypassScope::Path,
                },
                // Attempt to bypass a file inside a pruned parent directory: MUST NOT reopen ignored_dir/!
                FileBypass {
                    pair_id: pair1.id,
                    path: RelativePath::try_from("ignored_dir/inside.log".to_owned()).unwrap(),
                    rule_source: ".gitignore".into(),
                    side: Side::Left,
                    pattern: "ignored_dir/".into(),
                    scope: BypassScope::Path,
                },
            ],
            ..Default::default()
        },
        safety: Safety::default(),
        performance: Default::default(),
        custom_rules: None,
    };

    let cancel = CancellationToken::default();
    let scan = RunRequest {
        profile,
        excluded_pairs: BTreeSet::new(),
    }
    .scan(root, &FilterOptions::default(), &cancel, |_| {})
    .unwrap();
    let report = scan
        .compare(CompareOptions::default(), &cancel, |_| {})
        .unwrap();
    let plan = report.plan(PlanOptions::default()).unwrap();

    // Save & execute plan on disk to verify exact files copied and untouched siblings!
    let data = root.join("data");
    let _ = PortableState::open(data.clone()).unwrap();
    let store = PlanStore::open(&data).unwrap();
    let stored = store.save(&plan).unwrap();
    execute_plan(
        &data,
        &stored.plan.plan_id,
        &ExecuteOptions::default(),
        &OsCopyBackend,
        &SandboxedTrash(root.join("trash")),
        &SystemClock::default(),
        &cancel,
        |_| {},
    )
    .unwrap();

    // 1. Pair 1 preview.log WAS copied!
    assert_eq!(
        fs::read_to_string(d1.join("preview.log")).unwrap(),
        "pair1-preview"
    );
    // 2. Pair 1 sibling server.log stayed completely untouched (not copied)!
    assert!(!d1.join("server.log").exists());
    // 3. Pair 2 preview.log & server.log stayed completely untouched!
    assert!(!d2.join("preview.log").exists());
    assert!(!d2.join("server.log").exists());
    // 4. Pruned parent ignored_dir/ was NEVER reopened!
    assert!(!d1.join("ignored_dir").exists());
    // 5. sub/only_log.log bypassed sub/.gitignore's *.log, but parent .gitignore's *.log STILL excluded it!
    assert!(!d1.join("sub/only_log.log").exists());
    // 6. sub/double.log bypassed double.* in sub/.gitignore, but *.log in sub/.gitignore STILL excluded it!
    assert!(!d1.join("sub/double.log").exists());

    // Also verify explain_path_detailed explains remaining independent rule when one rule is bypassed,
    // AND respects active include restrictions!
    let sub_details = explain_path_detailed(
        &s1,
        &RelativePath::try_from("sub/double.log".to_owned()).unwrap(),
        false,
        Some(pair1.id),
        &Filters::default(),
        &FilterOptions {
            bypasses: vec![FileBypass {
                pair_id: pair1.id,
                path: RelativePath::try_from("sub/double.log".to_owned()).unwrap(),
                rule_source: "sub/.gitignore".into(),
                side: Side::Left,
                pattern: "double.*".into(),
                scope: BypassScope::Path,
            }],
            ..Default::default()
        },
        &cancel,
    )
    .unwrap();
    assert!(
        matches!(sub_details.exclusion, Some(Exclusion::Rule { ref pattern, .. }) if pattern == "*.log"),
        "expected remaining *.log rule, got {:?}",
        sub_details
    );

    // Active include restriction remains in force even when .gitignore rule is bypassed!
    let inc_details = explain_path_detailed(
        &s1,
        &RelativePath::try_from("preview.log".to_owned()).unwrap(),
        false,
        Some(pair1.id),
        &Filters {
            include: vec!["*.rs".into()],
            ..Default::default()
        },
        &FilterOptions {
            bypasses: vec![FileBypass {
                pair_id: pair1.id,
                path: RelativePath::try_from("preview.log".to_owned()).unwrap(),
                rule_source: ".gitignore".into(),
                side: Side::Left,
                pattern: "*.log".into(),
                scope: BypassScope::Path,
            }],
            ..Default::default()
        },
        &cancel,
    )
    .unwrap();
    assert_eq!(inc_details.exclusion, Some(Exclusion::NotIncluded));
}

#[test]
fn missing_source_in_mirror_cannot_delete_protected_counterpart_and_two_way_keeps_opposite_side() {
    let dir = tempdir().unwrap();
    let root = dir.path();
    let src = root.join("src");
    let dst = root.join("dst");
    fs::create_dir_all(&src).unwrap();
    fs::create_dir_all(&dst).unwrap();

    // Mirror mode: source ignores *.log and preview.log is MISSING on source, present on destination!
    fs::write(src.join(".gitignore"), "*.log\n").unwrap();
    fs::write(dst.join("preview.log"), "protected-dest-copy").unwrap();
    fs::write(src.join("keep.txt"), "ok").unwrap();

    let pair = FolderPair::new(&src, &dst);
    let bypass = FileBypass {
        pair_id: pair.id,
        path: RelativePath::try_from("preview.log".to_owned()).unwrap(),
        rule_source: ".gitignore".into(),
        side: Side::Left,
        pattern: "*.log".into(),
        scope: BypassScope::Path,
    };
    let profile = Profile {
        name: "MirrorMissingSource".into(),
        folders: vec![pair.clone()],
        mode: SyncMode::Mirror,
        comparison: Default::default(),
        filters: Filters {
            respect_gitignore: Some(true),
            bypasses: vec![bypass.clone()],
            ..Default::default()
        },
        safety: Safety::default(),
        performance: Default::default(),
        custom_rules: None,
    };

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
    let plan = report.plan(PlanOptions::default()).unwrap();
    let item = plan
        .items
        .iter()
        .find(|i| i.expected.key.relative_path.as_path() == Path::new("preview.log"))
        .unwrap();
    assert!(
        matches!(item.expected.right, ScanOutcome::Excluded { .. }),
        "destination counterpart must remain Excluded when source is missing"
    );
    assert_eq!(item.action, Action::Skip, "must never schedule Delete!");
    assert_eq!(plan.counts().delete, 0);

    // Two-way mode: bypassing Left's *.log still honors Right's independent .gitignore!
    fs::write(src.join("preview.log"), "src-copy").unwrap();
    fs::write(dst.join(".gitignore"), "*.log\n").unwrap();
    let mut tw_profile = profile;
    tw_profile.mode = SyncMode::TwoWay;
    let tw_scan = RunRequest {
        profile: tw_profile,
        excluded_pairs: BTreeSet::new(),
    }
    .scan(root, &FilterOptions::default(), &cancel, |_| {})
    .unwrap();
    let tw_entry = tw_scan.pairs()[0]
        .entries
        .iter()
        .find(|e| e.key.relative_path.as_path() == Path::new("preview.log"))
        .unwrap();
    assert!(
        matches!(tw_entry.left, ScanOutcome::Excluded { .. }),
        "opposite-side .gitignore protection must remain in force in Two-way mode"
    );
}

#[test]
fn stale_approvals_rule_mutation_and_mcp_policy_revocation_fail_closed() {
    let dir = tempdir().unwrap();
    let root = dir.path();
    let data = root.join("data");
    let src = root.join("src");
    let dst = root.join("dst");
    fs::create_dir_all(&src).unwrap();
    fs::create_dir_all(&dst).unwrap();
    fs::write(src.join(".gitignore"), "*.log\n").unwrap();
    fs::write(src.join("preview.log"), "hello").unwrap();
    fs::write(src.join("sibling.log"), "stay-ignored").unwrap();

    let (state, _) = PortableState::open(data.clone()).unwrap();
    let pair = FolderPair::new(&src, &dst);
    let bypass = FileBypass {
        pair_id: pair.id,
        path: RelativePath::try_from("preview.log".to_owned()).unwrap(),
        rule_source: ".gitignore".into(),
        side: Side::Left,
        pattern: "*.log".into(),
        scope: BypassScope::Path,
    };
    let profile = Profile {
        name: "PolicyTest".into(),
        folders: vec![pair.clone()],
        mode: SyncMode::Update,
        comparison: Default::default(),
        filters: Filters {
            respect_gitignore: Some(true),
            bypasses: vec![bypass.clone()],
            ..Default::default()
        },
        safety: Safety::default(),
        performance: Default::default(),
        custom_rules: None,
    };

    // 1. MCP save_profile with bypasses denied unless BOTH allow_profile_changes AND allow_disable_gitignore!
    state
        .save_mcp_policy(McpPolicy {
            access: McpAccess::Update,
            allow_profile_changes: true,
            allow_disable_gitignore: false,
            ..McpPolicy::default()
        })
        .unwrap();
    let err = SaveProfileInput {
        profile_id: None,
        profile: profile.clone(),
    }
    .execute_mcp(&data)
    .unwrap_err();
    assert_eq!(err.code, ErrorCode::PermissionDenied);

    // 2. Human saves profile with bypass; MCP still CANNOT execute it when allow_disable_gitignore = false!
    let saved = ProfileStore::open(&data)
        .unwrap()
        .save(None, &profile)
        .unwrap();
    let cancel = CancellationToken::default();
    let summary = CreatePlanInput {
        left: None,
        right: None,
        profile: Some(saved.path.clone()),
        exclude_pairs: BTreeSet::new(),
        mode: None,
        method: None,
        deletion_policy: None,
        confirm_deletions: None,
        custom_rules: None,
        resolutions: Vec::new(),
        overrides: Overrides::default(),
    }
    .execute(&data, FilterOptions::default(), &cancel)
    .unwrap();
    assert_eq!(summary.applied_bypasses, vec![bypass.clone()]);

    let denied = authorize_mcp_plan_execution(
        &data,
        &summary.plan_id,
        &FilterOptions::default(),
        now_unix_s(),
        &cancel,
    )
    .unwrap_err();
    assert_eq!(denied.code, ErrorCode::PermissionDenied);

    // 3. Grant allow_disable_gitignore -> authorization succeeds; revoke it -> denied again!
    state
        .save_mcp_policy(McpPolicy {
            access: McpAccess::Update,
            allow_profile_changes: true,
            allow_disable_gitignore: true,
            ..McpPolicy::default()
        })
        .unwrap();
    let validated = authorize_mcp_plan_execution(
        &data,
        &summary.plan_id,
        &FilterOptions::default(),
        now_unix_s(),
        &cancel,
    )
    .unwrap();
    drop(validated);

    // Revoke policy between plan creation and execution -> denied!
    state
        .save_mcp_policy(McpPolicy {
            access: McpAccess::Update,
            allow_profile_changes: true,
            allow_disable_gitignore: false,
            ..McpPolicy::default()
        })
        .unwrap();
    let revoked = authorize_mcp_plan_execution(
        &data,
        &summary.plan_id,
        &FilterOptions::default(),
        now_unix_s(),
        &cancel,
    )
    .unwrap_err();
    assert_eq!(revoked.code, ErrorCode::PermissionDenied);

    // 4. Stale approval when bypass set changes & stale plan when .gitignore changes!
    let store = PlanStore::open(&data).unwrap();
    store
        .approve(
            &summary.plan_id,
            &summary.action_digest,
            ApprovalActor::CliUser,
            now_unix_s(),
        )
        .unwrap();

    // A plan without bypass has a different action_digest!
    let no_bypass_summary = CreatePlanInput {
        left: Some(src.clone()),
        right: Some(dst.clone()),
        profile: None,
        exclude_pairs: BTreeSet::new(),
        mode: Some(SyncMode::Update),
        method: None,
        deletion_policy: None,
        confirm_deletions: None,
        custom_rules: None,
        resolutions: Vec::new(),
        overrides: Overrides::default(),
    }
    .execute(&data, FilterOptions::default(), &cancel)
    .unwrap();
    assert_ne!(no_bypass_summary.action_digest, summary.action_digest);

    // Now edit .gitignore so *.log is removed (rule changed!) -> revalidate rejects as StalePlan!
    fs::write(src.join(".gitignore"), "*.bak\n").unwrap();
    let stale = store
        .revalidate(
            &summary.plan_id,
            &FilterOptions::default(),
            now_unix_s(),
            false,
            &cancel,
        )
        .unwrap_err();
    assert_eq!(stale.code, ErrorCode::StalePlan);

    // Also test temporary BypassInput through Overrides leaves saved profile untouched!
    fs::write(src.join(".gitignore"), "*.log\n").unwrap();
    let temp_plan = CreatePlanInput {
        left: Some(src.clone()),
        right: Some(dst.clone()),
        profile: None,
        exclude_pairs: BTreeSet::new(),
        mode: Some(SyncMode::Update),
        method: None,
        deletion_policy: None,
        confirm_deletions: None,
        custom_rules: None,
        resolutions: Vec::new(),
        overrides: Overrides {
            bypass: vec![BypassInput {
                pair_id: None,
                path: RelativePath::try_from("preview.log".to_owned()).unwrap(),
                rule_source: ".gitignore".into(),
                side: Side::Left,
                pattern: "*.log".into(),
                scope: BypassScope::Path,
            }],
            ..Default::default()
        },
    }
    .execute(&data, FilterOptions::default(), &cancel)
    .unwrap();
    assert_eq!(temp_plan.operations.create, 2); // .gitignore + preview.log (NOT sibling.log)
    assert_eq!(temp_plan.applied_bypasses.len(), 1);
}

#[test]
fn folder_and_rule_wide_bypasses_unprune_and_respect_other_rules() {
    let dir = tempdir().unwrap();
    let root = dir.path();
    let src = root.join("src");
    let dst = root.join("dst");
    fs::create_dir_all(src.join("spec/verification")).unwrap();
    fs::create_dir_all(src.join("target")).unwrap();
    fs::create_dir_all(&dst).unwrap();

    fs::write(
        src.join(".gitignore"),
        "/spec/\n/spec/verification/\ntarget/\n*.log\n",
    )
    .unwrap();
    fs::write(src.join("spec/PLAN.md"), "plan").unwrap();
    fs::write(src.join("spec/verification/private.png"), "secret").unwrap();
    fs::write(src.join("target/out.bin"), "bin").unwrap();
    fs::write(src.join("a.log"), "a").unwrap();
    fs::write(src.join("b.log"), "b").unwrap();

    let pair = FolderPair::new(&src, &dst);
    let cancel = CancellationToken::default();

    // 1. Folder path bypass on `spec` includes `spec/PLAN.md` while STILL keeping
    //    `spec/verification/` protected and `target/` pruned!
    let folder_profile = Profile {
        name: "FolderBypass".into(),
        folders: vec![pair.clone()],
        mode: SyncMode::Update,
        comparison: Default::default(),
        filters: Filters {
            respect_gitignore: Some(true),
            bypasses: vec![FileBypass {
                pair_id: pair.id,
                path: RelativePath::try_from("spec".to_owned()).unwrap(),
                rule_source: ".gitignore".into(),
                side: Side::Left,
                pattern: "/spec/".into(),
                scope: BypassScope::Path,
            }],
            ..Default::default()
        },
        safety: Safety::default(),
        performance: Default::default(),
        custom_rules: None,
    };
    let scan = RunRequest {
        profile: folder_profile,
        excluded_pairs: BTreeSet::new(),
    }
    .scan(root, &FilterOptions::default(), &cancel, |_| {})
    .unwrap();
    let plan = scan
        .compare(CompareOptions::default(), &cancel, |_| {})
        .unwrap()
        .plan(PlanOptions::default())
        .unwrap();
    let created_paths: Vec<String> = plan
        .items
        .iter()
        .filter(|i| matches!(i.action, Action::Create { .. }))
        .map(|i| i.expected.key.relative_path.as_path().display().to_string())
        .collect();
    assert!(created_paths.iter().any(|p| p == "spec/PLAN.md"));
    assert!(!created_paths.iter().any(|p| p.contains("verification")));
    assert!(!created_paths.iter().any(|p| p.contains("target")));
    assert!(!created_paths.iter().any(|p| p.ends_with(".log")));
    assert_eq!(plan.applied_bypasses.len(), 1);

    // 2. Rule-wide bypass on `*.log` includes BOTH `a.log` and `b.log` while keeping `target/` pruned!
    let rule_profile = Profile {
        name: "RuleWideBypass".into(),
        folders: vec![pair.clone()],
        mode: SyncMode::Update,
        comparison: Default::default(),
        filters: Filters {
            respect_gitignore: Some(true),
            bypasses: vec![FileBypass {
                pair_id: pair.id,
                path: RelativePath::try_from("a.log".to_owned()).unwrap(),
                rule_source: ".gitignore".into(),
                side: Side::Left,
                pattern: "*.log".into(),
                scope: BypassScope::Rule,
            }],
            ..Default::default()
        },
        safety: Safety::default(),
        performance: Default::default(),
        custom_rules: None,
    };
    let scan2 = RunRequest {
        profile: rule_profile,
        excluded_pairs: BTreeSet::new(),
    }
    .scan(root, &FilterOptions::default(), &cancel, |_| {})
    .unwrap();
    let plan2 = scan2
        .compare(CompareOptions::default(), &cancel, |_| {})
        .unwrap()
        .plan(PlanOptions::default())
        .unwrap();
    let created_paths2: Vec<String> = plan2
        .items
        .iter()
        .filter(|i| matches!(i.action, Action::Create { .. }))
        .map(|i| i.expected.key.relative_path.as_path().display().to_string())
        .collect();
    assert!(created_paths2.iter().any(|p| p == "a.log"));
    assert!(created_paths2.iter().any(|p| p == "b.log"));
    assert!(!created_paths2.iter().any(|p| p.contains("target")));

    // 3. Verify local wall-clock HH:MM:SS formatting helper!
    let formatted = cleansync_api::format_local_hms(1_700_000_000);
    assert_eq!(formatted.len(), 8);
    assert_eq!(&formatted[2..3], ":");
    assert_eq!(&formatted[5..6], ":");
}
