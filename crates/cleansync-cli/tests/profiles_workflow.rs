#[path = "support/mcp.rs"]
mod mcp;
mod support;

use std::{
    fs, io,
    path::Path,
    process::Stdio,
    time::{Duration, UNIX_EPOCH},
};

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
fn cli_profile_lifecycle_config_copy_concurrency_and_history() -> io::Result<()> {
    let s = Sandbox::new()?;
    write_at(&s.source.join("doc.txt"), b"hello-profile", 1_700_000_200)?;

    // 1. Config get/set copy_concurrency persists across invocations and rejects invalid values.
    let def = cli(&s, &["config", "get", "copy_concurrency"], 0)?;
    assert_eq!(def["value"], "auto");
    let set4 = cli(&s, &["config", "set", "copy_concurrency", "4"], 0)?;
    assert_eq!(set4["value"], "4");
    let after = cli(&s, &["config", "get", "copy_concurrency"], 0)?;
    assert_eq!(after["value"], "4");
    let bad = cli(&s, &["config", "set", "copy_concurrency", "999"], 2)?;
    assert_eq!(bad["code"], "invalid_arguments");
    let back_auto = cli(&s, &["config", "set", "copy_concurrency", "auto"], 0)?;
    assert_eq!(back_auto["value"], "auto");
    assert_eq!(
        cli(&s, &["config", "get", "batch_files"], 0)?["value"],
        "32"
    );
    cli(&s, &["config", "set", "batch_files", "128"], 0)?;
    for bad in ["0", "1025", "many"] {
        let err = cli(&s, &["config", "set", "batch_files", bad], 2)?;
        assert_eq!(err["code"], "invalid_arguments");
    }
    assert_eq!(
        cli(&s, &["config", "get", "batch_files"], 0)?["value"],
        "128"
    );

    // 2. Profile create -> sync by saved name -> rename preserves profile_id & history!
    let created = cli(
        &s,
        &[
            "profile",
            "create",
            "Projects",
            s.source.to_str().unwrap(),
            s.destination.to_str().unwrap(),
            "--mode",
            "update",
            "--copy-concurrency",
            "2",
        ],
        0,
    )?;
    let prof_id = created["profile_id"].as_str().unwrap().to_owned();
    let orig_pair_id = created["profile"]["folders"][0]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    assert_eq!(created["profile"]["performance"]["copy_concurrency"], 2);

    // Run sync using the saved profile NAME (not a path!).
    let run = cli(&s, &["sync", "--profile", "Projects"], 0)?;
    let job_id = run["job_id"].as_str().unwrap().to_owned();
    assert_eq!(run["copied_files"], 1);
    assert_eq!(fs::read(s.destination.join("doc.txt"))?, b"hello-profile");

    // Rename preserves stable profile_id and history summary!
    let renamed = cli(
        &s,
        &[
            "profile",
            "update",
            "Projects",
            "--rename",
            "Projects Renamed",
        ],
        0,
    )?;
    assert_eq!(renamed["profile_id"], prof_id);
    assert_eq!(renamed["summary"]["latest_log_job_id"], job_id);
    assert_eq!(renamed["summary"]["latest_log_outcome"], "success");

    // Duplicate gets fresh profile_id, fresh pair UUID and ZERO history!
    let dup = cli(
        &s,
        &["profile", "duplicate", "Projects Renamed", "Projects Copy"],
        0,
    )?;
    assert_ne!(dup["profile_id"], prof_id);
    assert_ne!(dup["profile"]["folders"][0]["id"], orig_pair_id);
    assert!(dup["summary"]["last_sync_unix_s"].is_null());
    assert!(dup["summary"]["latest_log_job_id"].is_null());

    // Export -> Delete -> Import restores clean portable TOML.
    let exported_path = s.working_dir().join("exported.toml");
    let _ = cli(
        &s,
        &[
            "profile",
            "export",
            "Projects Copy",
            exported_path.to_str().unwrap(),
        ],
        0,
    )?;
    let toml_text = fs::read_to_string(&exported_path)?;
    assert!(toml_text.contains("Projects Copy"));
    assert!(!toml_text.contains("latest_log"));

    let deleted = cli(&s, &["profile", "delete", "Projects Copy"], 0)?;
    assert_eq!(deleted["deleted"], true);
    let imported = cli(
        &s,
        &["profile", "import", exported_path.to_str().unwrap()],
        0,
    )?;
    assert_eq!(imported["profile"]["name"], "Projects Copy");

    // History list and show report the completed run.
    let hist = cli(&s, &["history", "list", "--profile", "Projects Renamed"], 0)?;
    assert_eq!(hist["runs"][0]["job_id"], job_id);
    let show = cli(&s, &["history", "show", &job_id], 0)?;
    assert_eq!(show["copied_files"], 1);

    s.assert_sentinel_intact();
    Ok(())
}

#[test]
fn mcp_profile_and_history_tools_enforce_policy() -> io::Result<()> {
    let s = Sandbox::new()?;
    write_at(&s.source.join("a.txt"), b"data", 1_700_000_200)?;

    let created = cli(
        &s,
        &[
            "profile",
            "create",
            "Work",
            s.source.to_str().unwrap(),
            s.destination.to_str().unwrap(),
        ],
        0,
    )?;
    let pair_id = created["profile"]["folders"][0]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let _ = cli(&s, &["sync", "--profile", "Work"], 0)?;

    // Under default read_only policy: list_profiles, get_profile and get_sync_history work,
    // while save_profile is DENIED with permission_denied!
    let new_profile = json!({
        "name": "AgentProfile",
        "folders": [{
            "id": pair_id,
            "left": s.source,
            "right": s.destination
        }],
        "mode": "update"
    });
    let replies = mcp_session(
        &mut s.command()?,
        &[
            call("list_profiles", json!({})),
            call("get_profile", json!({"profile": "Work"})),
            call("get_sync_history", json!({"profile": "Work", "limit": 10})),
            call("save_profile", json!({"profile": new_profile})),
        ],
    )?;
    assert_eq!(content(&replies[0], false)["profiles"][0]["name"], "Work");
    assert_eq!(content(&replies[1], false)["profile"]["name"], "Work");
    assert_eq!(
        content(&replies[2], false)["runs"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    assert_eq!(content(&replies[3], true)["code"], "permission_denied");

    // Enable allow_profile_changes = true -> save_profile succeeds and persists for CLI too!
    fs::write(
        s.data.join("settings.toml"),
        "schema_version = 1\n[mcp]\naccess = \"read_only\"\nallow_profile_changes = true\n",
    )?;
    let saved = mcp_session(
        &mut s.command()?,
        &[call("save_profile", json!({"profile": new_profile}))],
    )?;
    assert_eq!(content(&saved[0], false)["profile"]["name"], "AgentProfile");
    let via_cli = cli(&s, &["profile", "show", "AgentProfile"], 0)?;
    assert_eq!(via_cli["profile"]["name"], "AgentProfile");

    s.assert_sentinel_intact();
    Ok(())
}

#[test]
fn legacy_custom_history_is_reported_by_cli_and_mcp() -> io::Result<()> {
    let s = Sandbox::new()?;
    let dir = s.data.join("history");
    fs::create_dir_all(&dir)?;
    fs::write(
        dir.join("job_legacy.json"),
        json!({
            "schema_version": 1, "job_id": "job_legacy", "plan_id": "plan_legacy",
            "profile_id": null, "profile_name": "Legacy", "mode": "custom",
            "started_at_unix_s": 1_700_000_000, "completed_at_unix_s": 1_700_000_010,
            "state": "completed", "outcome": "success", "copied_files": [],
            "created_dirs": [], "trashed": [], "permanently_deleted": [], "skipped": [],
            "failed": [], "warnings": [], "bytes_copied": 5, "dry_run": false
        })
        .to_string(),
    )?;

    let history = cli(&s, &["history", "list", "--profile", "Legacy"], 0)?;
    assert_eq!(history["runs"][0]["job_id"], "job_legacy");
    assert_eq!(history["runs"][0]["mode"], "custom");
    let jobs = cli(&s, &["jobs", "list"], 0)?;
    assert_eq!(jobs["jobs"][0]["mode"], "custom");
    let shown = cli(&s, &["history", "show", "job_legacy"], 0)?;
    assert_eq!(shown["bytes_copied"], 5);

    let replies = mcp_session(
        &mut s.command()?,
        &[
            call("get_sync_history", json!({"profile": "Legacy"})),
            call("get_job_status", json!({"job_id": "job_legacy"})),
        ],
    )?;
    let runs = &content(&replies[0], false)["runs"];
    assert_eq!(runs[0]["job_id"], "job_legacy");
    assert_eq!(runs[0]["mode"], "custom");
    assert_eq!(content(&replies[1], false)["state"], "completed");

    s.assert_sentinel_intact();
    Ok(())
}
