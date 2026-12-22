use std::{
    collections::BTreeSet,
    fs,
    io::{BufRead, BufReader, Write},
    path::Path,
    process::{Command, Stdio},
    time::{Duration, UNIX_EPOCH},
};

use cleansync_api::{
    Action, ApprovalActor, CancellationToken, CompareOptions, Comparison, DeletionPolicy,
    ErrorCode, FilterOptions, Filters, FolderPair, Performance, PlanOptions, PlanStore, Profile,
    RunRequest, Safety, Side, SyncMode,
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

fn mirror_profile(left: &Path, right: &Path) -> Profile {
    Profile {
        name: "backup".into(),
        folders: vec![FolderPair::new(left, right)],
        mode: SyncMode::Mirror,
        comparison: Comparison::TimeAndSize,
        filters: Filters::default(),
        safety: Safety::default(),
        performance: Performance::default(),
        custom_rules: None,
    }
}

fn make_plan(base: &Path, profile: Profile, now: i64, lifetime: i64) -> cleansync_api::Plan {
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
            lifetime_s: lifetime,
            large_delete_threshold: 100,
        })
        .unwrap()
}

#[test]
fn plans_are_immutable_bind_approvals_and_reject_overrides_without_new_plan() {
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("data");
    let left = dir.path().join("src");
    let right = dir.path().join("dst");
    write_at(&left.join(".gitignore"), b"*.tmp\n", 1_700_000_000);
    write_at(&right.join(".gitignore"), b"*.tmp\n", 1_700_000_000);
    write_at(&left.join("keep.txt"), b"hello", 1_700_000_000);
    write_at(&right.join("old.txt"), b"remove-me", 1_700_000_000);
    write_at(&right.join("secret.tmp"), b"protected", 1_700_000_000);

    let store = PlanStore::open(&data).unwrap();
    let plan = make_plan(dir.path(), mirror_profile(&left, &right), 1_000, 300);
    assert!(plan.requires_approval);
    let stored = store.save(&plan).unwrap();

    // Saving the same plan ID again is rejected (immutability).
    assert_eq!(
        store.save(&plan).unwrap_err().code,
        ErrorCode::SafetyCheckFailed
    );
    assert_eq!(store.load(&plan.plan_id).unwrap(), stored);

    // Revalidating without approval fails with SafetyCheckFailed.
    let cancel = CancellationToken::default();
    let err = store
        .revalidate(
            &plan.plan_id,
            &FilterOptions::default(),
            1_100,
            false,
            &cancel,
        )
        .unwrap_err();
    assert_eq!(err.code, ErrorCode::SafetyCheckFailed);

    // Approving with wrong digest fails with StalePlan.
    assert_eq!(
        store
            .approve(&plan.plan_id, "wrong-digest", ApprovalActor::CliUser, 1_100)
            .unwrap_err()
            .code,
        ErrorCode::StalePlan
    );

    // Approving with exact digest succeeds and revalidates cleanly.
    let approval = store
        .approve(
            &plan.plan_id,
            &stored.action_digest,
            ApprovalActor::DesktopUser,
            1_100,
        )
        .unwrap();
    assert_eq!(approval.action_digest, stored.action_digest);
    let validated = store
        .revalidate(
            &plan.plan_id,
            &FilterOptions::default(),
            1_200,
            false,
            &cancel,
        )
        .unwrap();
    assert_eq!(validated.plan.plan_id, plan.plan_id);
    drop(validated);

    // Deriving an overridden plan produces a NEW plan_id with a new digest and NO carried approval.
    let old_key = plan
        .items
        .iter()
        .find(|i| i.expected.key.relative_path.as_path() == Path::new("old.txt"))
        .unwrap()
        .expected
        .key
        .clone();
    let overridden = plan
        .with_overrides(
            &[(old_key, Action::Skip)],
            PlanOptions {
                now_unix_s: 1_150,
                lifetime_s: 300,
                large_delete_threshold: 100,
            },
        )
        .unwrap();
    assert_ne!(overridden.plan_id, plan.plan_id);
    assert_ne!(overridden.action_digest(), stored.action_digest);
    assert!(!overridden.requires_approval);
    store.save(&overridden).unwrap();
    assert!(store.load_approval(&overridden.plan_id).unwrap().is_none());

    // Cannot override a protected/ignored entry into a deletion.
    let ignored_key = plan
        .items
        .iter()
        .find(|i| i.expected.key.relative_path.as_path() == Path::new("secret.tmp"))
        .unwrap()
        .expected
        .key
        .clone();
    assert_eq!(
        plan.with_overrides(
            &[(
                ignored_key,
                Action::Delete {
                    target: Side::Right,
                    method: DeletionPolicy::Trash,
                },
            )],
            PlanOptions::default(),
        )
        .unwrap_err()
        .code,
        ErrorCode::SafetyCheckFailed
    );
}

#[test]
fn revalidation_rejects_expired_plans_stale_files_and_changed_filters() {
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("data");
    let left = dir.path().join("src");
    let right = dir.path().join("dst");
    write_at(&left.join(".gitignore"), b"*.tmp\n", 1_700_000_000);
    write_at(&right.join(".gitignore"), b"*.tmp\n", 1_700_000_000);
    write_at(&left.join("a.txt"), b"one", 1_700_000_000);
    write_at(&right.join("b.txt"), b"two", 1_700_000_000);

    let store = PlanStore::open(&data).unwrap();
    let plan = make_plan(dir.path(), mirror_profile(&left, &right), 1_000, 100);
    let stored = store.save(&plan).unwrap();
    store
        .approve(
            &plan.plan_id,
            &stored.action_digest,
            ApprovalActor::CliUser,
            1_010,
        )
        .unwrap();
    let cancel = CancellationToken::default();

    // 1. Expired plan is rejected with StalePlan (exit 10).
    assert_eq!(
        store
            .revalidate(
                &plan.plan_id,
                &FilterOptions::default(),
                1_100,
                false,
                &cancel
            )
            .unwrap_err()
            .code,
        ErrorCode::StalePlan
    );

    // 2. Modified file after planning is rejected with StalePlan.
    write_at(&left.join("a.txt"), b"changed-content", 1_700_000_500);
    let err = store
        .revalidate(
            &plan.plan_id,
            &FilterOptions::default(),
            1_050,
            false,
            &cancel,
        )
        .unwrap_err();
    assert_eq!(err.code, ErrorCode::StalePlan);
    assert_eq!(
        err.location.unwrap().relative_path.unwrap().as_path(),
        Path::new("a.txt")
    );
    // Restore exact original state -> revalidates again.
    write_at(&left.join("a.txt"), b"one", 1_700_000_000);
    assert!(
        store
            .revalidate(
                &plan.plan_id,
                &FilterOptions::default(),
                1_050,
                false,
                &cancel
            )
            .is_ok()
    );

    // 3. Changing .gitignore rules after planning invalidates the plan with StalePlan.
    write_at(&left.join(".gitignore"), b"*.tmp\na.txt\n", 1_700_000_000);
    let err = store
        .revalidate(
            &plan.plan_id,
            &FilterOptions::default(),
            1_050,
            false,
            &cancel,
        )
        .unwrap_err();
    assert_eq!(err.code, ErrorCode::StalePlan);

    // 4. Tampering with the stored plan JSON fails integrity check.
    let raw_path = data.join("plans").join(format!("{}.json", plan.plan_id));
    let tampered = fs::read_to_string(&raw_path).unwrap().replace(
        "\"requires_approval\": true",
        "\"requires_approval\": false",
    );
    fs::write(&raw_path, tampered).unwrap();
    // Re-check with modified items to verify action_digest check directly.
    let tampered_action = fs::read_to_string(&raw_path)
        .unwrap()
        .replace("\"kind\": \"delete\"", "\"kind\": \"skip\"");
    fs::write(&raw_path, tampered_action).unwrap();
    assert_eq!(
        store.load(&plan.plan_id).unwrap_err().code,
        ErrorCode::SafetyCheckFailed
    );
}

#[test]
fn write_locks_block_overlapping_roots_across_processes_and_recover_after_crash() {
    if let Ok(data_dir) = std::env::var("CLEANSYNC_TEST_HOLD_LOCK_DATA") {
        // Child helper mode: acquire lock on target roots, print READY, wait for stdin EOF.
        let left = std::env::var("CLEANSYNC_TEST_HOLD_LEFT").unwrap();
        let right = std::env::var("CLEANSYNC_TEST_HOLD_RIGHT").unwrap();
        let store = PlanStore::open(Path::new(&data_dir)).unwrap();
        let _guard = store
            .acquire_write_lock(&mirror_profile(Path::new(&left), Path::new(&right)))
            .unwrap();
        println!("LOCK_HELD");
        std::io::stdout().flush().unwrap();
        let mut line = String::new();
        let _ = std::io::stdin().read_line(&mut line);
        return;
    }

    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("data");
    let src = dir.path().join("src");
    let dst = dir.path().join("dst");
    let nested_dst = dst.join("nested");
    let sibling_dst = dir.path().join("dst-sibling");
    fs::create_dir_all(&src).unwrap();
    fs::create_dir_all(&nested_dst).unwrap();
    fs::create_dir_all(&sibling_dst).unwrap();

    let store = PlanStore::open(&data).unwrap();
    let exe = std::env::current_exe().unwrap();

    // Spawn a real separate OS process holding a write lock on (src -> dst).
    let mut child = Command::new(&exe)
        .args([
            "--exact",
            "write_locks_block_overlapping_roots_across_processes_and_recover_after_crash",
            "--nocapture",
        ])
        .env("CLEANSYNC_TEST_HOLD_LOCK_DATA", &data)
        .env("CLEANSYNC_TEST_HOLD_LEFT", &src)
        .env("CLEANSYNC_TEST_HOLD_RIGHT", &dst)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();

    let mut stdout = BufReader::new(child.stdout.take().unwrap());
    let mut ready = String::new();
    loop {
        ready.clear();
        assert!(stdout.read_line(&mut ready).unwrap() > 0);
        if ready.trim() == "LOCK_HELD" {
            break;
        }
    }

    // Exact same destination in another process is blocked.
    assert_eq!(
        store
            .acquire_write_lock(&mirror_profile(&src, &dst))
            .unwrap_err()
            .code,
        ErrorCode::SafetyCheckFailed
    );
    // Nested destination inside the locked destination is ALSO blocked.
    assert_eq!(
        store
            .acquire_write_lock(&mirror_profile(&src, &nested_dst))
            .unwrap_err()
            .code,
        ErrorCode::SafetyCheckFailed
    );
    // Using the locked destination as a SOURCE in another process is ALSO blocked.
    assert_eq!(
        store
            .acquire_write_lock(&mirror_profile(&dst, &sibling_dst))
            .unwrap_err()
            .code,
        ErrorCode::SafetyCheckFailed
    );
    // Independent destination sharing the read-only source IS allowed concurrently!
    let sibling_guard = store
        .acquire_write_lock(&mirror_profile(&src, &sibling_dst))
        .unwrap();
    drop(sibling_guard);

    // Abruptly kill the child without dropping its guard; OS releases the lock and we recover!
    child.kill().unwrap();
    let _ = child.wait();

    let recovered = store
        .acquire_write_lock(&mirror_profile(&src, &dst))
        .unwrap();
    drop(recovered);
}
