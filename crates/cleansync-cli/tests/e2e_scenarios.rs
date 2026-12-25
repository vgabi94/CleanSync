//! N28a whole-application end-to-end validation covering all five Section 10
//! reference scenarios across shared API/GUI engine, compiled CLI, and live MCP stdio.

mod support;

use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    fs,
    io::{BufRead, BufReader, Write},
    path::{Path, PathBuf},
    process::Stdio,
    sync::atomic::{AtomicBool, Ordering},
    time::{Duration, UNIX_EPOCH},
};

use cleansync_api::{
    AnchoredKeyVerifier, CancellationToken, CompareOptions, Comparison, ErrorCode, ExecuteOptions,
    FilterOptions, Filters, FolderPair, GitHubRelease, HistoryStore, JobState, ManifestAsset,
    OsCopyBackend, Performance, PlanOptions, PlanStore, PortableState, Profile, ProfileStore,
    ReleaseAsset, ReleaseOffer, ReleaseTarget, ReleaseTransport, RestartRunner, RunOutcome,
    RunRecord, RunRequest, Safety, SyncError, SyncMode, SystemClock, TrashAdapter, UpdateConsent,
    UpdateError, cli_beside, execute_plan, install_verified_release,
};
use serde_json::{Value, json};
use support::Sandbox;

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

fn snapshot_tree(root: &Path) -> BTreeMap<String, Vec<u8>> {
    fn walk(base: &Path, cur: &Path, out: &mut BTreeMap<String, Vec<u8>>) {
        let Ok(rd) = fs::read_dir(cur) else { return };
        for entry in rd.flatten() {
            let p = entry.path();
            if p.is_dir() {
                walk(base, &p, out);
            } else if p.is_file() {
                let rel = p
                    .strip_prefix(base)
                    .unwrap()
                    .to_string_lossy()
                    .replace('\\', "/");
                out.insert(rel, fs::read(&p).unwrap());
            }
        }
    }
    let mut out = BTreeMap::new();
    walk(root, root, &mut out);
    out
}

fn run_cli_json(s: &Sandbox, args: &[&str], expected_exit: i32) -> Value {
    let out = s
        .command()
        .unwrap()
        .stdin(Stdio::null())
        .args(args)
        .arg("--json")
        .output()
        .unwrap();
    let code = out.status.code().unwrap_or(-1);
    assert_eq!(
        code,
        expected_exit,
        "cli {:?} exited {code}, stdout={}, stderr={}",
        args,
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    serde_json::from_slice(&out.stdout).expect("valid CLI JSON")
}

fn run_mcp_calls(s: &Sandbox, calls: &[(&str, Value)]) -> Vec<Value> {
    let mut child = s
        .command()
        .unwrap()
        .args(["mcp", "serve"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    let mut stdout = BufReader::new(child.stdout.take().unwrap());

    let mut send = |v: Value| {
        writeln!(stdin, "{v}").unwrap();
        stdin.flush().unwrap();
    };
    let mut recv = || -> Value {
        let mut line = String::new();
        stdout.read_line(&mut line).unwrap();
        serde_json::from_str(&line).expect("JSON-RPC line")
    };

    send(json!({
        "jsonrpc":"2.0","id":1,"method":"initialize",
        "params":{"protocolVersion":"2025-03-26","capabilities":{},"clientInfo":{"name":"e2e","version":"1"}}
    }));
    let _ = recv();
    send(json!({"jsonrpc":"2.0","method":"notifications/initialized"}));

    let mut out = Vec::with_capacity(calls.len());
    for (idx, (tool, args)) in calls.iter().enumerate() {
        let id = idx + 2;
        send(json!({
            "jsonrpc":"2.0","id":id,"method":"tools/call",
            "params":{"name":tool,"arguments":args}
        }));
        out.push(recv());
    }
    drop(stdin);
    let status = child.wait().unwrap();
    assert!(status.success(), "MCP server did not exit cleanly");
    out
}

/// Scenario 1: Everyday backup (GUI/API two-pair profile with temporary exclusion ->
/// CLI full run after exclusion reset -> MCP verify_sync & get_sync_history).
#[test]
fn scenario_1_everyday_backup_across_gui_cli_and_mcp() {
    let s = Sandbox::new().unwrap();
    let root = s.working_dir();
    let src1 = root.join("proj1_src");
    let dst1 = root.join("proj1_dst");
    let src2 = root.join("proj2_src");
    let dst2 = root.join("proj2_dst");
    fs::create_dir_all(&dst1).unwrap();
    fs::create_dir_all(&dst2).unwrap();

    write_at(&src1.join(".gitignore"), b"*.tmp\n", 1_700_000_000);
    write_at(&src1.join("main.rs"), b"fn main() {}", 1_700_000_000);
    write_at(&src1.join("scratch.tmp"), b"ignored", 1_700_000_000);
    write_at(&src2.join("notes.md"), b"# Notes", 1_700_000_000);

    // 1. Save two-pair profile in portable store (same store GUI uses).
    let pair1 = FolderPair::new(&src1, &dst1);
    let pair2 = FolderPair::new(&src2, &dst2);
    let saved = ProfileStore::open(&s.data)
        .unwrap()
        .save(
            None,
            &Profile {
                name: "EverydayBackup".into(),
                folders: vec![pair1.clone(), pair2.clone()],
                mode: SyncMode::Update,
                comparison: Comparison::TimeAndSize,
                filters: Filters::default(),
                safety: Safety::default(),
                performance: Performance::default(),
                custom_rules: None,
            },
        )
        .unwrap();

    // 2. Run once with Pair 2 temporarily excluded: only Pair 1 syncs, Pair 2 stays empty.
    let cancel = CancellationToken::default();
    let mut excluded = BTreeSet::new();
    excluded.insert(pair2.id);
    let scan = RunRequest {
        profile: saved.profile.clone(),
        excluded_pairs: excluded,
    }
    .scan(root, &FilterOptions::default(), &cancel, |_| {})
    .unwrap();
    let plan = scan
        .compare(CompareOptions::default(), &cancel, |_| {})
        .unwrap()
        .plan(PlanOptions::default())
        .unwrap();
    let store = PlanStore::open(&s.data).unwrap();
    let stored = store.save(&plan).unwrap();
    let rec = execute_plan(
        &s.data,
        &stored.plan.plan_id,
        &ExecuteOptions {
            profile_id: Some(saved.id.clone()),
            ..ExecuteOptions::default()
        },
        &OsCopyBackend,
        &SandboxTrash(root.join("trash")),
        &SystemClock::default(),
        &cancel,
        |_| {},
    )
    .unwrap();
    assert_eq!(rec.outcome, RunOutcome::Success);
    assert!(dst1.join("main.rs").exists());
    assert!(!dst1.join("scratch.tmp").exists(), "ignored file protected");
    assert!(!dst2.join("notes.md").exists(), "excluded pair untouched");

    // 3. Restart / run via compiled CLI with no exclusions: saved profile runs BOTH pairs!
    let cli_sync = run_cli_json(&s, &["sync", "--profile", "EverydayBackup"], 0);
    assert_eq!(cli_sync["result"]["outcome"], "success");
    assert!(dst2.join("notes.md").exists());

    // 4. Verify synced content & history through live MCP stdio (default read-only!).
    let replies = run_mcp_calls(
        &s,
        &[
            (
                "verify_sync",
                json!({"profile": "EverydayBackup", "method": "blake3"}),
            ),
            (
                "get_sync_history",
                json!({"profile": "EverydayBackup", "limit": 10}),
            ),
        ],
    );
    assert_eq!(
        replies[0]["result"]["structuredContent"]["verified"],
        json!(true)
    );
    assert!(
        replies[1]["result"]["structuredContent"]["runs"]
            .as_array()
            .unwrap()
            .len()
            >= 2
    );
    s.assert_sentinel_intact();
}

/// Scenario 2: Interface parity across API (GUI), CLI, and MCP with independent
/// filesystem manifest assertions.
#[test]
fn scenario_2_interface_parity_with_independent_assertions() {
    let build_fixture = |base: &Path| -> (PathBuf, PathBuf) {
        let left = base.join("left");
        let right = base.join("right");
        write_at(&left.join(".gitignore"), b"cache/\n", 1_700_000_000);
        write_at(&right.join(".gitignore"), b"cache/\n", 1_700_000_000);
        write_at(&left.join("create.txt"), b"created-payload", 1_700_000_200);
        write_at(&left.join("update.txt"), b"updated-v2", 1_700_000_300);
        write_at(&right.join("update.txt"), b"old-v1", 1_700_000_100);
        write_at(&left.join("tie.txt"), b"left-tie-aaa", 1_700_000_150);
        write_at(&right.join("tie.txt"), b"right-tie-bbbb", 1_700_000_150);
        write_at(
            &right.join("cache/protected.bin"),
            b"must-survive",
            1_700_000_000,
        );
        write_at(&right.join("extra.txt"), b"keep-in-update", 1_700_000_000);
        (left, right)
    };

    // A. API / GUI engine run
    let s_api = Sandbox::new().unwrap();
    let (api_l, api_r) = build_fixture(&s_api.working_dir().join("api_tree"));
    let profile_api = Profile {
        name: "Parity".into(),
        folders: vec![FolderPair::new(&api_l, &api_r)],
        mode: SyncMode::Update,
        comparison: Comparison::TimeAndSize,
        filters: Filters::default(),
        safety: Safety::default(),
        performance: Performance::default(),
        custom_rules: None,
    };
    let cancel = CancellationToken::default();
    let api_plan = RunRequest {
        profile: profile_api,
        excluded_pairs: BTreeSet::new(),
    }
    .scan(
        s_api.working_dir(),
        &FilterOptions::default(),
        &cancel,
        |_| {},
    )
    .unwrap()
    .compare(CompareOptions::default(), &cancel, |_| {})
    .unwrap()
    .plan(PlanOptions::default())
    .unwrap();
    let saved_api = PlanStore::open(&s_api.data)
        .unwrap()
        .save(&api_plan)
        .unwrap();
    let _ = execute_plan(
        &s_api.data,
        &saved_api.plan.plan_id,
        &ExecuteOptions::default(),
        &OsCopyBackend,
        &SandboxTrash(s_api.working_dir().join("trash")),
        &SystemClock::default(),
        &cancel,
        |_| {},
    )
    .unwrap();
    let snap_api = snapshot_tree(&api_r);

    // B. Compiled CLI run
    let s_cli = Sandbox::new().unwrap();
    let (cli_l, cli_r) = build_fixture(&s_cli.working_dir().join("cli_tree"));
    let cli_plan = run_cli_json(
        &s_cli,
        &[
            "plan",
            cli_l.to_str().unwrap(),
            cli_r.to_str().unwrap(),
            "--mode",
            "update",
        ],
        0,
    );
    let cli_plan_id = cli_plan["result"]["plan_id"].as_str().unwrap().to_owned();
    let _ = run_cli_json(&s_cli, &["apply", &cli_plan_id], 0);
    let snap_cli = snapshot_tree(&cli_r);

    // C. Live MCP run (with update access enabled in settings.toml)
    let s_mcp = Sandbox::new().unwrap();
    let (mcp_l, mcp_r) = build_fixture(&s_mcp.working_dir().join("mcp_tree"));
    let (st, lock) = PortableState::open(s_mcp.data.clone()).unwrap();
    st.save_mcp_policy(cleansync_api::McpPolicy {
        access: cleansync_api::McpAccess::Update,
        ..cleansync_api::McpPolicy::default()
    })
    .unwrap();
    drop(lock);
    let mcp_plan_resp = run_mcp_calls(
        &s_mcp,
        &[(
            "create_sync_plan",
            json!({
                "left": mcp_l.to_str().unwrap(),
                "right": mcp_r.to_str().unwrap(),
                "mode": "update"
            }),
        )],
    );
    let mcp_plan_id = mcp_plan_resp[0]["result"]["structuredContent"]["plan_id"]
        .as_str()
        .unwrap()
        .to_owned();
    let mcp_apply_resp = run_mcp_calls(
        &s_mcp,
        &[("apply_sync_plan", json!({"plan_id": mcp_plan_id}))],
    );
    assert_ne!(mcp_apply_resp[0]["result"]["isError"], json!(true));
    let snap_mcp = snapshot_tree(&mcp_r);

    // Independent expected manifest assertions (so shared bugs cannot pass by agreement!).
    let mut expected = BTreeMap::new();
    expected.insert(".gitignore".to_owned(), b"cache/\n".to_vec());
    expected.insert("create.txt".to_owned(), b"created-payload".to_vec());
    expected.insert("update.txt".to_owned(), b"updated-v2".to_vec());
    // Unresolved equal-time conflict stays untouched!
    expected.insert("tie.txt".to_owned(), b"right-tie-bbbb".to_vec());
    // Protected .gitignore subtree and Update destination-only file both survive!
    expected.insert("cache/protected.bin".to_owned(), b"must-survive".to_vec());
    expected.insert("extra.txt".to_owned(), b"keep-in-update".to_vec());

    assert_eq!(snap_api, expected);
    assert_eq!(snap_cli, expected);
    assert_eq!(snap_mcp, expected);
    assert_eq!(
        api_plan.counts().create,
        cli_plan["result"]["operations"]["create"].as_u64().unwrap() as usize
    );
    assert_eq!(
        cli_plan["result"]["operations"],
        mcp_plan_resp[0]["result"]["structuredContent"]["operations"]
    );
}

/// Scenario 3: Unsafe Mirror guards (offline source, post-preview mutation,
/// missing approval, and revoked MCP deletion policy between plan and apply).
#[test]
fn scenario_3_unsafe_mirror_blocks_unauthorized_deletions() {
    let s = Sandbox::new().unwrap();
    write_at(&s.source.join("keep.txt"), b"v1", 1_700_000_000);
    write_at(&s.destination.join("keep.txt"), b"v1", 1_700_000_000);
    write_at(
        &s.destination.join("victim.txt"),
        b"important",
        1_700_000_000,
    );

    // 1. Disconnected source -> exit 4 (path_unavailable), victim untouched.
    let missing_src = s.working_dir().join("unmounted_drive");
    let _ = run_cli_json(
        &s,
        &[
            "plan",
            missing_src.to_str().unwrap(),
            s.destination.to_str().unwrap(),
            "--mode",
            "mirror",
        ],
        4,
    );
    assert!(s.destination.join("victim.txt").exists());

    // 2. Unapproved Mirror apply -> exit 7 (safety_check_failed), victim untouched.
    let p1 = run_cli_json(
        &s,
        &[
            "plan",
            s.source.to_str().unwrap(),
            s.destination.to_str().unwrap(),
            "--mode",
            "mirror",
        ],
        0,
    );
    let pid1 = p1["result"]["plan_id"].as_str().unwrap().to_owned();
    let _ = run_cli_json(&s, &["apply", &pid1], 7);
    assert!(s.destination.join("victim.txt").exists());

    // 3. Approve plan, then mutate file after preview -> exit 10 (stale_plan), victim untouched!
    let _ = run_cli_json(&s, &["plan", "approve", &pid1], 0);
    write_at(
        &s.source.join("keep.txt"),
        b"mutated-after-plan",
        1_700_000_500,
    );
    let _ = run_cli_json(&s, &["apply", &pid1], 10);
    assert!(s.destination.join("victim.txt").exists());

    // 4. Revoke MCP allow_delete after planning & approving -> MCP apply denied, victim untouched!
    let (st, lock) = PortableState::open(s.data.clone()).unwrap();
    st.save_mcp_policy(cleansync_api::McpPolicy {
        access: cleansync_api::McpAccess::FullSync,
        allow_delete: true,
        ..cleansync_api::McpPolicy::default()
    })
    .unwrap();
    let p2 = run_cli_json(
        &s,
        &[
            "plan",
            s.source.to_str().unwrap(),
            s.destination.to_str().unwrap(),
            "--mode",
            "mirror",
        ],
        0,
    );
    let pid2 = p2["result"]["plan_id"].as_str().unwrap().to_owned();
    let _ = run_cli_json(&s, &["plan", "approve", &pid2], 0);
    // Human revokes allow_delete before agent executes!
    st.save_mcp_policy(cleansync_api::McpPolicy {
        access: cleansync_api::McpAccess::FullSync,
        allow_delete: false,
        ..cleansync_api::McpPolicy::default()
    })
    .unwrap();
    drop(lock);
    let denied = run_mcp_calls(&s, &[("apply_sync_plan", json!({"plan_id": pid2}))]);
    assert_eq!(denied[0]["result"]["isError"], json!(true));
    assert_eq!(
        denied[0]["result"]["structuredContent"]["code"],
        "permission_denied"
    );
    assert!(s.destination.join("victim.txt").exists());
    s.assert_sentinel_intact();
}

/// Scenario 4: Interrupted transfer recovery (simulated killed-process Running
/// record -> recover_interrupted_runs -> clean reconciliation -> zero-write rerun).
#[test]
fn scenario_4_interrupted_transfer_recovery_and_reconciliation() {
    let s = Sandbox::new().unwrap();
    for i in 0..8 {
        write_at(
            &s.source.join(format!("file_{i}.dat")),
            format!("content-{i}").as_bytes(),
            1_700_000_000,
        );
    }

    // Record a simulated crashed Running job in HistoryStore (as if killed mid-transfer).
    let history = HistoryStore::open(&s.data).unwrap();
    let crashed = RunRecord {
        schema_version: cleansync_api::SCHEMA_VERSION,
        job_id: "job_crashed_e2e".into(),
        plan_id: "plan_crashed".into(),
        profile_id: None,
        profile_name: "InterruptedTest".into(),
        mode: SyncMode::Update,
        started_at_unix_s: 1_700_000_000,
        completed_at_unix_s: None,
        state: JobState::Running,
        outcome: RunOutcome::Error,
        copied_files: Vec::new(),
        created_dirs: Vec::new(),
        trashed: Vec::new(),
        recycling_confirmed: true,
        timings: Default::default(),
        permanently_deleted: Vec::new(),
        skipped: Vec::new(),
        failed: Vec::new(),
        warnings: Vec::new(),
        bytes_copied: 0,
        dry_run: false,
        effective_copy_limit: 1,
        created_files_count: 0,
        updated_files_count: 0,
        pair_roots: Vec::new(),
        issues: Vec::new(),
    };
    history.save_run(&crashed).unwrap();

    // Reopening recovers the crashed job into JobState::Interrupted.
    let recovered = history.recover_interrupted(1_700_000_100).unwrap();
    assert_eq!(recovered.len(), 1);
    assert_eq!(
        history.load_run("job_crashed_e2e").unwrap().state,
        JobState::Interrupted
    );

    // Pre-commit 2 files as if copied before crash, then reconcile cleanly via CLI sync.
    write_at(
        &s.destination.join("file_0.dat"),
        b"content-0",
        1_700_000_000,
    );
    write_at(
        &s.destination.join("file_1.dat"),
        b"content-1",
        1_700_000_000,
    );
    let sync_res = run_cli_json(
        &s,
        &[
            "sync",
            s.source.to_str().unwrap(),
            s.destination.to_str().unwrap(),
            "--copy-concurrency",
            "auto",
        ],
        0,
    );
    assert_eq!(sync_res["result"]["copied_files"], 6);
    assert_eq!(sync_res["result"]["outcome"], "success");

    // Subsequent plan schedules ZERO writes!
    let noop = run_cli_json(
        &s,
        &[
            "plan",
            s.source.to_str().unwrap(),
            s.destination.to_str().unwrap(),
        ],
        0,
    );
    assert_eq!(noop["result"]["operations"]["create"], 0);
    assert_eq!(noop["result"]["operations"]["update"], 0);
    assert_eq!(noop["result"]["operations"]["delete"], 0);
    s.assert_sentinel_intact();
}

/// Scenario 5: Upgrade and recovery (install signed local release into disposable
/// executable directory preserving profile & history, run no-op sync, then fail
/// restart and verify rollback restores exact binary and state).
#[test]
fn scenario_5_upgrade_and_rollback_preserve_state() {
    struct LocalMemTransport(HashMap<String, Vec<u8>>);
    impl ReleaseTransport for LocalMemTransport {
        fn fetch_latest_release(&self, _: &str) -> Result<GitHubRelease, UpdateError> {
            Err(UpdateError::Offline("unused".into()))
        }
        fn download_bytes(
            &self,
            url: &str,
            _: &CancellationToken,
            on_progress: &mut dyn FnMut(u64, Option<u64>),
        ) -> Result<Vec<u8>, UpdateError> {
            let b = self.0.get(url).unwrap();
            on_progress(b.len() as u64, Some(b.len() as u64));
            Ok(b.clone())
        }
    }
    struct ToggleRestart(AtomicBool);
    impl RestartRunner for ToggleRestart {
        fn verify_and_restart(&self, exe: &Path, _: &str) -> Result<(), String> {
            if self.0.load(Ordering::SeqCst) {
                return Err("injected restart crash".into());
            }
            // Verify the swapped real binary actually launches `--version` cleanly!
            let out = std::process::Command::new(exe)
                .arg("--version")
                .output()
                .map_err(|e| e.to_string())?;
            if !out.status.success() {
                return Err("new exe --version failed".into());
            }
            Ok(())
        }
    }

    let s = Sandbox::new().unwrap();
    write_at(&s.source.join("doc.txt"), b"hello", 1_700_000_000);
    let saved = ProfileStore::open(&s.data)
        .unwrap()
        .save(
            None,
            &Profile {
                name: "UpgradeProfile".into(),
                folders: vec![FolderPair::new(&s.source, &s.destination)],
                mode: SyncMode::Update,
                comparison: Comparison::TimeAndSize,
                filters: Filters::default(),
                safety: Safety::default(),
                performance: Performance::default(),
                custom_rules: None,
            },
        )
        .unwrap();
    let _ = run_cli_json(&s, &["sync", "--profile", "UpgradeProfile"], 0);

    // Disposable executable directory with real executables! The CLI also stands in
    // for the desktop app, which belongs to another crate.
    let bin_dir = s.working_dir().join("disposable_install");
    fs::create_dir_all(&bin_dir).unwrap();
    let exe_copy = bin_dir.join(if cfg!(windows) {
        "cleansync.exe"
    } else {
        "cleansync"
    });
    let real_bin_bytes = fs::read(env!("CARGO_BIN_EXE_cleansync-cli")).unwrap();
    fs::copy(env!("CARGO_BIN_EXE_cleansync-cli"), &exe_copy).unwrap();
    let cli_copy = cli_beside(&exe_copy);
    fs::copy(&exe_copy, &cli_copy).unwrap();

    let verifier = AnchoredKeyVerifier {
        key_id: "e2e-key".into(),
        key: [0x11; 32],
    };
    let target = ReleaseTarget::current();
    let asset_name = format!("cleansync-1.1.0-{}", target.expected_asset_suffix());
    let cli_name = format!("cleansync-cli-1.1.0-{}", target.expected_asset_suffix());
    let asset = |name: &str, url: &str, bytes: &[u8]| ReleaseAsset {
        name: name.into(),
        url: url.into(),
        size: bytes.len() as u64,
    };
    let manifest_bytes = verifier.sign_payload_json(
        "1.1.0",
        target,
        ManifestAsset::new(&asset_name, &real_bin_bytes),
        ManifestAsset::new(&cli_name, &real_bin_bytes),
        1_700_000_000,
        i64::MAX / 2,
    );
    let offer = ReleaseOffer {
        version: "1.1.0".into(),
        current_version: "0.1.0-dev".into(),
        release_notes_url: "https://example.invalid/1.1.0".into(),
        desktop: asset(&asset_name, "mem://bin", &real_bin_bytes),
        cli: asset(&cli_name, "mem://bin", &real_bin_bytes),
        manifest_url: Some("mem://manifest".into()),
    };
    let consent = UpdateConsent::to(&offer);
    let mut map = HashMap::new();
    map.insert("mem://manifest".into(), manifest_bytes);
    map.insert("mem://bin".into(), real_bin_bytes.clone());
    let transport = LocalMemTransport(map);
    let cancel = CancellationToken::default();

    // Two AI clients are connected: one to this install, one to a copy elsewhere.
    let serve = |exe: &Path| {
        std::process::Command::new(exe)
            .args(["mcp", "serve", "--data-dir"])
            .arg(&s.data)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap()
    };
    let mut connected = serve(&cli_copy);
    let mut elsewhere = s.command().unwrap();
    let mut elsewhere = serve(Path::new(elsewhere.arg("mcp").get_program()));

    // 1. Successful verified upgrade using real compiled binary & `--version` check!
    let outcome = install_verified_release(
        &s.data,
        &exe_copy,
        &offer,
        &consent,
        target,
        &transport,
        &verifier,
        &ToggleRestart(AtomicBool::new(false)),
        None,
        Some(1_700_001_000),
        &cancel,
        |_| {},
    )
    .unwrap();
    assert_eq!(outcome.installed_version, "1.1.0");
    assert_eq!(outcome.stopped_commands, 1);
    assert!(!connected.wait().unwrap().success());
    assert!(
        elsewhere.try_wait().unwrap().is_none(),
        "only commands from the updated folder stop"
    );
    drop(elsewhere.stdin.take());
    elsewhere.wait().unwrap();

    // Re-run no-op sync with the upgraded binary against the preserved portable data!
    let noop = std::process::Command::new(&cli_copy)
        .args([
            "--data-dir",
            s.data.to_str().unwrap(),
            "plan",
            "--profile",
            "UpgradeProfile",
            "--json",
        ])
        .output()
        .unwrap();
    assert!(noop.status.success());
    let noop_json: Value = serde_json::from_slice(&noop.stdout).unwrap();
    assert_eq!(noop_json["result"]["operations"]["create"], 0);
    assert_eq!(noop_json["result"]["operations"]["update"], 0);

    // 2. Failed restart on next upgrade rolls back cleanly and preserves profile & history!
    let bad_payload = b"CORRUPT-NEW-BINARY-THAT-CRASHES".to_vec();
    let asset2 = format!("cleansync-1.2.0-{}", target.expected_asset_suffix());
    let cli2 = format!("cleansync-cli-1.2.0-{}", target.expected_asset_suffix());
    let m2 = verifier.sign_payload_json(
        "1.2.0",
        target,
        ManifestAsset::new(&asset2, &bad_payload),
        ManifestAsset::new(&cli2, &bad_payload),
        1_700_000_000,
        i64::MAX / 2,
    );
    let offer2 = ReleaseOffer {
        version: "1.2.0".into(),
        current_version: "1.1.0".into(),
        release_notes_url: "https://example.invalid/1.2.0".into(),
        desktop: asset(&asset2, "mem://badbin", &bad_payload),
        cli: asset(&cli2, "mem://badbin", &bad_payload),
        manifest_url: Some("mem://manifest2".into()),
    };
    let mut map2 = HashMap::new();
    map2.insert("mem://manifest2".into(), m2);
    map2.insert("mem://badbin".into(), bad_payload);
    let err = install_verified_release(
        &s.data,
        &exe_copy,
        &offer2,
        &UpdateConsent::to(&offer2),
        target,
        &LocalMemTransport(map2),
        &verifier,
        &ToggleRestart(AtomicBool::new(true)),
        None,
        Some(1_700_001_000),
        &cancel,
        |_| {},
    )
    .unwrap_err();
    assert!(matches!(
        err,
        cleansync_api::InstallError::RestartFailedRolledBack { .. }
    ));
    assert_eq!(fs::read(&exe_copy).unwrap(), real_bin_bytes);
    assert_eq!(fs::read(&cli_copy).unwrap(), real_bin_bytes);
    assert_eq!(
        ProfileStore::open(&s.data)
            .unwrap()
            .get(&saved.id)
            .unwrap()
            .profile
            .name,
        "UpgradeProfile"
    );
    s.assert_sentinel_intact();
}
