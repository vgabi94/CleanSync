use std::{
    collections::BTreeSet,
    fs,
    path::Path,
    time::{Duration, UNIX_EPOCH},
};

use cleansync_api::{
    ApprovalActor, AuditLog, AuditOutcome, CancellationToken, CompareOptions, Comparison,
    ErrorCode, FilterOptions, Filters, FolderPair, McpAccess, McpPolicy, Performance, PlanOptions,
    PlanStore, PortableState, Profile, RunRequest, Safety, SyncMode, authorize_mcp_plan_execution,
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

fn make_plan(base: &Path, profile: Profile, now: i64) -> cleansync_api::Plan {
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
    report
        .plan(PlanOptions {
            now_unix_s: now,
            lifetime_s: 600,
            large_delete_threshold: 100,
        })
        .unwrap()
}

#[test]
fn default_mcp_policy_is_read_only_and_enforces_each_access_level_and_limit() {
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("data");
    let (state, _) = PortableState::open(data.clone()).unwrap();
    assert_eq!(state.settings.mcp, McpPolicy::default());
    assert_eq!(state.settings.mcp.access, McpAccess::ReadOnly);
    assert!(!state.settings.mcp.allow_delete);
    assert!(!state.settings.mcp.allow_profile_changes);
    assert!(!state.settings.mcp.allow_disable_gitignore);
    assert!(state.settings.mcp.require_approval_for_deletes);
    assert_eq!(
        state.settings.mcp.check_profile_change().unwrap_err().code,
        ErrorCode::PermissionDenied
    );

    let left = dir.path().join("src");
    let right = dir.path().join("dst");
    write_at(&left.join("create.txt"), b"new-file", 1_700_000_200);
    fs::create_dir(&right).unwrap();
    let create_plan = make_plan(
        dir.path(),
        Profile {
            name: "p".into(),
            folders: vec![FolderPair::new(&left, &right)],
            mode: SyncMode::Update,
            comparison: Comparison::TimeAndSize,
            filters: Filters::default(),
            safety: Safety::default(),
            performance: Performance::default(),
            custom_rules: None,
        },
        1_000,
    );

    let opts = FilterOptions::default();
    // ReadOnly denies creates.
    assert_eq!(
        McpPolicy::default()
            .check_plan_execution(&create_plan, None, &opts)
            .unwrap_err()
            .code,
        ErrorCode::PermissionDenied
    );
    // Additive permits creates.
    let additive = McpPolicy {
        access: McpAccess::Additive,
        ..McpPolicy::default()
    };
    assert!(
        additive
            .check_plan_execution(&create_plan, None, &opts)
            .is_ok()
    );

    // Add an update: Additive denies it, Update permits it.
    write_at(&left.join("update.txt"), b"newer-bytes", 1_700_000_300);
    write_at(&right.join("update.txt"), b"old", 1_700_000_100);
    let update_plan = make_plan(
        dir.path(),
        Profile {
            name: "p".into(),
            folders: vec![FolderPair::new(&left, &right)],
            mode: SyncMode::Update,
            comparison: Comparison::TimeAndSize,
            filters: Filters::default(),
            safety: Safety::default(),
            performance: Performance::default(),
            custom_rules: None,
        },
        1_000,
    );
    assert_eq!(
        additive
            .check_plan_execution(&update_plan, None, &opts)
            .unwrap_err()
            .code,
        ErrorCode::PermissionDenied
    );
    let update_policy = McpPolicy {
        access: McpAccess::Update,
        ..McpPolicy::default()
    };
    assert!(
        update_policy
            .check_plan_execution(&update_plan, None, &opts)
            .is_ok()
    );

    // File count and transfer MB caps are enforced.
    let tight_files = McpPolicy {
        max_files_per_operation: 1,
        ..update_policy
    };
    assert_eq!(
        tight_files
            .check_plan_execution(&update_plan, None, &opts)
            .unwrap_err()
            .code,
        ErrorCode::PermissionDenied
    );
    let tight_mb = McpPolicy {
        max_transfer_mb: 0,
        ..update_policy
    };
    assert_eq!(
        tight_mb
            .check_plan_execution(&update_plan, None, &opts)
            .unwrap_err()
            .code,
        ErrorCode::PermissionDenied
    );

    // Disabling .gitignore is blocked unless allow_disable_gitignore = true.
    let mut no_git_profile = update_plan.profile.clone();
    no_git_profile.filters.respect_gitignore = Some(false);
    let no_git_plan = make_plan(dir.path(), no_git_profile, 1_000);
    assert_eq!(
        update_policy
            .check_plan_execution(&no_git_plan, None, &opts)
            .unwrap_err()
            .code,
        ErrorCode::PermissionDenied
    );
    let allow_no_git = McpPolicy {
        allow_disable_gitignore: true,
        ..update_policy
    };
    assert!(
        allow_no_git
            .check_plan_execution(&no_git_plan, None, &opts)
            .is_ok()
    );
}

#[test]
fn permission_change_between_planning_and_execution_is_rechecked_and_audited() {
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("data");
    let (state, _) = PortableState::open(data.clone()).unwrap();

    // Start with full_sync + allow_delete = true.
    let full = McpPolicy {
        access: McpAccess::FullSync,
        allow_delete: true,
        allow_profile_changes: true,
        allow_disable_gitignore: false,
        max_files_per_operation: 100,
        max_transfer_mb: 50,
        require_approval_for_deletes: true,
    };
    state.save_mcp_policy(full).unwrap();
    assert_eq!(PortableState::load_mcp_policy(&data).unwrap(), full);

    let left = dir.path().join("src");
    let right = dir.path().join("dst");
    write_at(&left.join("keep.txt"), b"same", 1_700_000_000);
    write_at(&right.join("keep.txt"), b"same", 1_700_000_000);
    write_at(&right.join("delete_me.txt"), b"bye", 1_700_000_000);

    let plan = make_plan(
        dir.path(),
        Profile {
            name: "mirror".into(),
            folders: vec![FolderPair::new(&left, &right)],
            mode: SyncMode::Mirror,
            comparison: Comparison::TimeAndSize,
            filters: Filters::default(),
            safety: Safety {
                confirm_deletions: false,
                ..Safety::default()
            },
            performance: Performance::default(),
            custom_rules: None,
        },
        1_000,
    );
    let store = PlanStore::open(&data).unwrap();
    let stored = store.save(&plan).unwrap();
    let cancel = CancellationToken::default();
    let opts = FilterOptions::default();

    // Even with profile confirm_deletions = false, MCP require_approval_for_deletes blocks execution!
    let err =
        authorize_mcp_plan_execution(&data, &plan.plan_id, &opts, 1_050, &cancel).unwrap_err();
    assert_eq!(err.code, ErrorCode::SafetyCheckFailed);

    // Human approves the exact plan -> execution authorization succeeds!
    store
        .approve(
            &plan.plan_id,
            &stored.action_digest,
            ApprovalActor::DesktopUser,
            1_060,
        )
        .unwrap();
    let validated =
        authorize_mcp_plan_execution(&data, &plan.plan_id, &opts, 1_070, &cancel).unwrap();
    assert_eq!(validated.plan.plan_id, plan.plan_id);
    drop(validated);

    // Now the user tightens MCP policy BEFORE execution (revokes allow_delete).
    state
        .save_mcp_policy(McpPolicy {
            allow_delete: false,
            ..full
        })
        .unwrap();
    let denied =
        authorize_mcp_plan_execution(&data, &plan.plan_id, &opts, 1_080, &cancel).unwrap_err();
    assert_eq!(denied.code, ErrorCode::PermissionDenied);

    // Verify all three attempts were persisted in the append-only audit log.
    let audit = AuditLog::open(&data).unwrap().read_all().unwrap();
    assert_eq!(audit.len(), 3);
    assert_eq!(audit[0].outcome, AuditOutcome::Denied);
    assert_eq!(audit[0].error_code, Some(ErrorCode::SafetyCheckFailed));
    assert_eq!(audit[1].outcome, AuditOutcome::Allowed);
    assert_eq!(
        audit[1].action_digest.as_deref(),
        Some(stored.action_digest.as_str())
    );
    assert_eq!(audit[2].outcome, AuditOutcome::Denied);
    assert_eq!(audit[2].error_code, Some(ErrorCode::PermissionDenied));
}

#[test]
fn invalid_mcp_policy_in_settings_stops_startup() {
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("data");
    fs::create_dir_all(&data).unwrap();
    fs::write(
        data.join("settings.toml"),
        "schema_version = 1\n[mcp]\naccess = \"admin\"\n",
    )
    .unwrap();
    let err = PortableState::open(data).unwrap_err();
    assert_eq!(err.kind(), std::io::ErrorKind::InvalidData);
}
