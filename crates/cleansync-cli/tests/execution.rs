#[path = "support/mcp.rs"]
mod mcp;
mod support;

use std::{
    fs, io,
    path::Path,
    process::Stdio,
    time::{Duration, UNIX_EPOCH},
};

use cleansync_api::{FolderPair, PlanStore, Profile};
use mcp::mcp_session;
use serde_json::{Value, json};
use support::Sandbox;

fn cli(sandbox: &Sandbox, args: &[&str], code: i32) -> io::Result<Value> {
    let output = sandbox
        .command()?
        .args(args)
        .args(["--non-interactive", "--jsonl"])
        .stdin(Stdio::null())
        .output()?;
    assert_eq!(output.status.code(), Some(code), "{args:?} {output:?}");
    assert!(output.stderr.is_empty(), "{output:?}");
    assert_eq!(output.stdout.iter().filter(|&&b| b == b'\n').count(), 1);
    let response: Value = serde_json::from_slice(&output.stdout)?;
    assert_eq!(response["success"], code == 0);
    if code == 0 {
        Ok(response["result"].clone())
    } else {
        Ok(response["errors"][0].clone())
    }
}

fn call(name: &str, arguments: Value) -> (&'static str, Value) {
    ("tools/call", json!({"name": name, "arguments": arguments}))
}

fn content(reply: &Value, error: bool) -> &Value {
    let result = &reply["result"];
    assert_eq!(result["isError"], error, "{reply}");
    let parsed: Value =
        serde_json::from_str(result["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(parsed, result["structuredContent"]);
    &result["structuredContent"]
}

fn write_at(path: &Path, data: &[u8], secs: u64) -> io::Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    fs::write(path, data)?;
    fs::File::options()
        .write(true)
        .open(path)?
        .set_modified(UNIX_EPOCH + Duration::from_secs(secs))
}

#[test]
fn cli_apply_sync_dry_run_non_interactive_approval_and_zero_action_rerun() -> io::Result<()> {
    let s = Sandbox::new()?;
    write_at(&s.source.join(".gitignore"), b"*.ign\n", 1_700_000_000)?;
    write_at(&s.source.join("a.txt"), b"alpha", 1_700_000_200)?;
    write_at(&s.source.join("b.txt"), b"beta-v2", 1_700_000_300)?;
    write_at(&s.destination.join("b.txt"), b"beta-v1", 1_700_000_100)?;
    write_at(
        &s.destination.join("extra.txt"),
        b"remove-me",
        1_700_000_100,
    )?;
    write_at(&s.destination.join("keep.ign"), b"protected", 1_700_000_100)?;

    // 1. Invalid copy concurrency fails BEFORE scanning with exit code 2.
    let bad = cli(
        &s,
        &["sync", "source", "destination", "--copy-concurrency", "999"],
        2,
    )?;
    assert_eq!(bad["code"], "invalid_arguments");

    // 2. Non-interactive Mirror sync fails with exit code 7 when approval is required,
    // leaving destination completely untouched.
    let unapproved = cli(
        &s,
        &["sync", "source", "destination", "--mode", "mirror"],
        7,
    )?;
    assert_eq!(unapproved["code"], "safety_check_failed");
    assert!(!s.destination.join("a.txt").exists());
    assert_eq!(fs::read(s.destination.join("b.txt"))?, b"beta-v1");
    assert!(s.destination.join("extra.txt").exists());

    // 3. Dry run succeeds (exit 0) and modifies ZERO files and records ZERO history jobs!
    let dry = cli(
        &s,
        &[
            "sync",
            "source",
            "destination",
            "--mode",
            "mirror",
            "--dry-run",
            "--copy-concurrency",
            "4",
        ],
        0,
    )?;
    assert_eq!(dry["dry_run"], true);
    assert_eq!(dry["effective_copy_limit"], 4);
    assert!(!s.destination.join("a.txt").exists());
    assert_eq!(fs::read(s.destination.join("b.txt"))?, b"beta-v1");

    // Without a value for the run or the profile, the app setting applies.
    cli(&s, &["config", "set", "copy_concurrency", "3"], 0)?;
    let dry = cli(&s, &["sync", "source", "destination", "--dry-run"], 0)?;
    assert_eq!(dry["effective_copy_limit"], 3);
    let jobs_after_dry = cli(&s, &["jobs", "list"], 0)?;
    assert_eq!(jobs_after_dry["jobs"].as_array().unwrap().len(), 0);

    // 4. Plan + approve + apply in Mirror (permanent inside temp sandbox to avoid host OS Trash).
    let plan = cli(
        &s,
        &[
            "plan",
            "source",
            "destination",
            "--mode",
            "mirror",
            "--deletion-policy",
            "permanent",
        ],
        0,
    )?;
    let plan_id = plan["plan_id"].as_str().unwrap().to_owned();
    let digest = plan["action_digest"].as_str().unwrap().to_owned();
    assert_eq!(plan["requires_approval"], true);

    // Unapproved apply fails with exit code 7!
    let denied = cli(&s, &["apply", &plan_id], 7)?;
    assert_eq!(denied["code"], "safety_check_failed");

    let _approved = cli(&s, &["plan", "approve", &plan_id, "--digest", &digest], 0)?;
    let applied = cli(
        &s,
        &[
            "apply",
            &plan_id,
            "--copy-concurrency",
            "2",
            "--verify",
            "--allow-permanent",
        ],
        0,
    )?;
    let job_id = applied["job_id"].as_str().unwrap().to_owned();
    assert_eq!(applied["state"], "completed");
    assert_eq!(applied["outcome"], "warning"); // Permanent deletion warning preserved
    assert!(
        applied["warnings"][0]["message"]
            .as_str()
            .unwrap()
            .starts_with("Permanent deletion bypassed")
    );
    assert_eq!(
        applied["issues"][0]["message"],
        applied["warnings"][0]["message"]
    );
    assert_eq!(applied["copied_files"], 3); // .gitignore, a.txt, b.txt
    assert_eq!(applied["permanently_deleted"], 1); // extra.txt
    assert_eq!(applied["failed_count"], 0);
    assert_eq!(applied["effective_copy_limit"], 2);
    assert_eq!(fs::read(s.destination.join("a.txt"))?, b"alpha");
    assert_eq!(fs::read(s.destination.join("b.txt"))?, b"beta-v2");
    assert!(!s.destination.join("extra.txt").exists());
    assert_eq!(fs::read(s.destination.join("keep.ign"))?, b"protected");

    // 5. Inspect persisted job through `jobs list` and `jobs status`.
    let listed = cli(&s, &["jobs", "list", "--limit", "5"], 0)?;
    assert_eq!(listed["jobs"][0]["job_id"], job_id);
    let status = cli(&s, &["jobs", "status", &job_id], 0)?;
    assert_eq!(status["state"], "completed");
    assert_eq!(status["copied_files"], 3);

    // 6. Unchanged second run executes with ZERO actions!
    let rerun = cli(
        &s,
        &["sync", "source", "destination", "--mode", "update"],
        0,
    )?;
    assert_eq!(rerun["copied_files"], 0);
    assert_eq!(rerun["created_dirs"], 0);
    assert_eq!(rerun["trashed"], 0);
    assert_eq!(rerun["permanently_deleted"], 0);
    assert_eq!(rerun["bytes_copied"], 0);

    s.assert_sentinel_intact();
    Ok(())
}

#[test]
fn mcp_apply_sync_plan_policy_status_cancel_and_competing_jobs() -> io::Result<()> {
    let s = Sandbox::new()?;
    write_at(&s.source.join("hello.txt"), b"from-mcp", 1_700_000_200)?;
    write_at(&s.destination.join("existing.txt"), b"keep", 1_700_000_100)?;

    // 1. Default read_only MCP denies apply_sync_plan and leaves files untouched.
    let replies = mcp_session(
        &mut s.command()?,
        &[call(
            "create_sync_plan",
            json!({"left":"source","right":"destination","mode":"update"}),
        )],
    )?;
    let plan_id = content(&replies[0], false)["plan_id"]
        .as_str()
        .unwrap()
        .to_owned();

    let denied = mcp_session(
        &mut s.command()?,
        &[call("apply_sync_plan", json!({"plan_id": &plan_id}))],
    )?;
    assert_eq!(content(&denied[0], true)["code"], "permission_denied");
    assert!(!s.destination.join("hello.txt").exists());

    // 2. Enable [mcp] access = "update" in settings.toml -> dry_run leaves files untouched,
    // real apply succeeds with Auto concurrency, and get_job_status / cancel_job respond cleanly.
    fs::write(
        s.data.join("settings.toml"),
        "schema_version = 1\n[mcp]\naccess = \"update\"\n",
    )?;
    let dry = mcp_session(
        &mut s.command()?,
        &[call(
            "apply_sync_plan",
            json!({"plan_id": &plan_id, "dry_run": true, "copy_concurrency": "auto"}),
        )],
    )?;
    assert_eq!(content(&dry[0], false)["dry_run"], true);
    assert!(!s.destination.join("hello.txt").exists());

    // 3. Competing cross-process write lock blocks MCP execution with safety_check_failed!
    let store = PlanStore::open(&s.data).unwrap();
    let lock_profile = Profile {
        name: "lock".into(),
        folders: vec![FolderPair::new(&s.source, &s.destination)],
        mode: cleansync_api::SyncMode::Update,
        comparison: Default::default(),
        filters: Default::default(),
        safety: Default::default(),
        performance: Default::default(),
    };
    let held = store.acquire_write_lock(&lock_profile).unwrap();
    let busy = mcp_session(
        &mut s.command()?,
        &[call("apply_sync_plan", json!({"plan_id": &plan_id}))],
    )?;
    assert_eq!(content(&busy[0], true)["code"], "safety_check_failed");
    assert!(!s.destination.join("hello.txt").exists());
    drop(held);

    // 4. After releasing the competing lock, MCP apply_sync_plan executes cleanly!
    let run = mcp_session(
        &mut s.command()?,
        &[call(
            "apply_sync_plan",
            json!({"plan_id": &plan_id, "copy_concurrency": "auto", "verify_after_copy": true}),
        )],
    )?;
    let exec = content(&run[0], false);
    let job_id = exec["job_id"].as_str().unwrap().to_owned();
    assert_eq!(exec["state"], "completed");
    assert_eq!(exec["copied_files"], 1);
    assert_eq!(fs::read(s.destination.join("hello.txt"))?, b"from-mcp");

    let status_and_cancel = mcp_session(
        &mut s.command()?,
        &[
            call("get_job_status", json!({"job_id": &job_id})),
            call("cancel_job", json!({"job_id": &job_id})),
        ],
    )?;
    assert_eq!(content(&status_and_cancel[0], false)["state"], "completed");
    assert_eq!(content(&status_and_cancel[1], false)["cancelled"], false);

    s.assert_sentinel_intact();
    Ok(())
}

#[test]
fn mcp_can_back_up_its_own_profiles_across_sessions() -> io::Result<()> {
    let s = Sandbox::new()?;
    fs::write(
        s.data.join("settings.toml"),
        "schema_version = 1\n[mcp]\naccess = \"update\"\n",
    )?;
    fs::create_dir_all(s.data.join("profiles"))?;
    fs::write(s.data.join("profiles/saved.toml"), b"keep this profile")?;
    let planned = mcp_session(
        &mut s.command()?,
        &[call(
            "create_sync_plan",
            json!({"left": "portable app", "right": "destination", "mode":"update"}),
        )],
    )?;
    let plan = content(&planned[0], false);
    let applied = mcp_session(
        &mut s.command()?,
        &[call("apply_sync_plan", json!({"plan_id": plan["plan_id"]}))],
    )?;
    assert_eq!(content(&applied[0], false)["failed_count"], 0);
    assert_eq!(
        fs::read(s.destination.join(".usrdata/profiles/saved.toml"))?,
        b"keep this profile"
    );
    assert!(!s.destination.join(".cache").exists());
    assert!(s.data.join("logs/mcp-audit.jsonl").exists());
    Ok(())
}
