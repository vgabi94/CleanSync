//! N24 unattended automation tests:
//! - Section 7 external scheduling from an unrelated working directory with stdin closed
//! - Section 8 live stdio client validating all 15 MCP tools and clean disconnect handling

#[path = "support/mcp.rs"]
mod mcp;
mod support;

use std::{
    fs, io,
    io::Write,
    path::Path,
    process::Stdio,
    time::{Duration, Instant, UNIX_EPOCH},
};

use cleansync_api::{FolderPair, PlanStore, Profile, SyncMode};
use mcp::mcp_session;
use serde_json::{Value, json};
use support::Sandbox;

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

fn call(name: &str, arguments: Value) -> (&'static str, Value) {
    ("tools/call", json!({"name": name, "arguments": arguments}))
}

fn content(reply: &Value, error: bool) -> &Value {
    let result = &reply["result"];
    assert_eq!(result["isError"], error, "{reply}");
    &result["structuredContent"]
}

#[test]
fn external_scheduling_from_unrelated_dir_with_closed_stdin() -> io::Result<()> {
    let s = Sandbox::new()?;
    let unrelated = tempfile::tempdir()?;
    write_at(&s.source.join("report.txt"), b"nightly-data", 1_700_000_200)?;
    write_at(
        &s.destination.join("extra.txt"),
        b"keep-until-approved",
        1_700_000_100,
    )?;

    // Save two profiles in executable-relative .usrdata: one Update, one Mirror, one MissingDrive.
    for (name, left, mode) in [
        ("Scheduled", s.source.clone(), "update"),
        ("MirrorJob", s.source.clone(), "mirror"),
        (
            "OfflineDrive",
            s.working_dir().join("missing_drive"),
            "update",
        ),
    ] {
        let out = s
            .command()?
            .current_dir(unrelated.path())
            .stdin(Stdio::null())
            .args([
                "profile",
                "create",
                name,
                left.to_str().unwrap(),
                s.destination.to_str().unwrap(),
                "--mode",
                mode,
                "--non-interactive",
                "--json",
            ])
            .output()?;
        assert_eq!(out.status.code(), Some(0), "{out:?}");
    }

    // 1. Scheduled Update succeeds from unrelated directory with stdin closed, writing nothing to CWD.
    let ok = s
        .command()?
        .current_dir(unrelated.path())
        .stdin(Stdio::null())
        .args([
            "sync",
            "--profile",
            "Scheduled",
            "--non-interactive",
            "--json",
        ])
        .output()?;
    assert_eq!(ok.status.code(), Some(0), "{ok:?}");
    assert!(ok.stderr.is_empty());
    let body: Value = serde_json::from_slice(&ok.stdout)?;
    assert_eq!(body["success"], true);
    assert_eq!(body["result"]["copied_files"], 1);
    assert_eq!(fs::read(s.destination.join("report.txt"))?, b"nightly-data");
    assert!(unrelated.path().read_dir()?.next().is_none());

    // 2. Missing source drive fails with exit 4 (path_unavailable) and clean JSON.
    let missing = s
        .command()?
        .current_dir(unrelated.path())
        .stdin(Stdio::null())
        .args([
            "sync",
            "--profile",
            "OfflineDrive",
            "--non-interactive",
            "--json",
        ])
        .output()?;
    assert_eq!(missing.status.code(), Some(4), "{missing:?}");
    assert!(missing.stderr.is_empty());
    let missing_json: Value = serde_json::from_slice(&missing.stdout)?;
    assert_eq!(missing_json["errors"][0]["code"], "path_unavailable");

    // 3. Blocked unapproved deletion in Mirror fails with exit 7 (safety_check_failed), never infers approval!
    let blocked = s
        .command()?
        .current_dir(unrelated.path())
        .stdin(Stdio::null())
        .args([
            "sync",
            "--profile",
            "MirrorJob",
            "--non-interactive",
            "--json",
        ])
        .output()?;
    assert_eq!(blocked.status.code(), Some(7), "{blocked:?}");
    assert!(blocked.stderr.is_empty());
    let blocked_json: Value = serde_json::from_slice(&blocked.stdout)?;
    assert_eq!(blocked_json["errors"][0]["code"], "safety_check_failed");
    assert!(s.destination.join("extra.txt").exists());

    // 4. Concurrent launch contention fails with exit 7 (safety_check_failed).
    let store = PlanStore::open(&s.data).unwrap();
    let held = store
        .acquire_write_lock(&Profile {
            name: "busy".into(),
            folders: vec![FolderPair::new(&s.source, &s.destination)],
            mode: SyncMode::Update,
            comparison: Default::default(),
            filters: Default::default(),
            safety: Default::default(),
            performance: Default::default(),
            custom_rules: None,
        })
        .unwrap();
    let busy = s
        .command()?
        .current_dir(unrelated.path())
        .stdin(Stdio::null())
        .args([
            "sync",
            "--profile",
            "Scheduled",
            "--non-interactive",
            "--json",
        ])
        .output()?;
    assert_eq!(busy.status.code(), Some(7), "{busy:?}");
    let busy_json: Value = serde_json::from_slice(&busy.stdout)?;
    assert_eq!(busy_json["errors"][0]["code"], "safety_check_failed");
    drop(held);

    s.assert_sentinel_intact();
    Ok(())
}

#[test]
fn all_fifteen_mcp_tools_validated_through_live_stdio_and_disconnect() -> io::Result<()> {
    let s = Sandbox::new()?;
    write_at(&s.source.join(".gitignore"), b"*.ign\n", 1_700_000_000)?;
    write_at(&s.source.join("main.txt"), b"content", 1_700_000_200)?;
    write_at(&s.source.join("skip.ign"), b"ignored", 1_700_000_200)?;

    // Enable update + profile changes for full 15-tool live walkthrough.
    fs::write(
        s.data.join("settings.toml"),
        "schema_version = 1\n[mcp]\naccess = \"update\"\nallow_profile_changes = true\n",
    )?;

    let new_profile = json!({
        "name": "McpLive",
        "folders": [{
            "id": "1276fb05-7834-45e6-bd5b-e628337ba801",
            "left": s.source,
            "right": s.destination
        }],
        "mode": "update"
    });

    // Exercise first 12 tools in one live stdio session.
    let r1 = mcp_session(
        &mut s.command()?,
        &[
            call("get_capabilities", json!({})),
            call("save_profile", json!({"profile": new_profile})),
            call("list_profiles", json!({})),
            call("get_profile", json!({"profile": "McpLive"})),
            call("scan_folder", json!({"path": &s.source, "limit": 20})),
            call(
                "explain_ignore",
                json!({"root": &s.source, "path": "skip.ign"}),
            ),
            call(
                "compare_folders",
                json!({"left": &s.source, "right": &s.destination, "limit": 20}),
            ),
            call(
                "create_sync_plan",
                json!({"left": &s.source, "right": &s.destination, "mode": "update"}),
            ),
        ],
    )?;
    assert_eq!(
        content(&r1[0], false)["tools"].as_array().unwrap().len(),
        15
    );
    assert_eq!(content(&r1[1], false)["profile"]["name"], "McpLive");
    assert_eq!(
        content(&r1[2], false)["profiles"].as_array().unwrap().len(),
        1
    );
    assert_eq!(content(&r1[3], false)["profile"]["name"], "McpLive");
    assert!(content(&r1[4], false)["entries_seen"].as_u64().unwrap() >= 2);
    assert_eq!(content(&r1[5], false)["ignored"], true);
    assert_eq!(content(&r1[6], false)["counts"]["source_only"], 2);
    let plan_id = content(&r1[7], false)["plan_id"]
        .as_str()
        .unwrap()
        .to_owned();

    // Exercise remaining 7 tools (get_sync_plan, list_changes, apply_sync_plan,
    // get_job_status, cancel_job, get_sync_history, verify_sync).
    let r2 = mcp_session(
        &mut s.command()?,
        &[
            call("get_sync_plan", json!({"plan_id": &plan_id})),
            call("list_changes", json!({"plan_id": &plan_id, "limit": 20})),
            call(
                "apply_sync_plan",
                json!({"plan_id": &plan_id, "copy_concurrency": "auto"}),
            ),
        ],
    )?;
    assert_eq!(content(&r2[0], false)["plan_id"], plan_id);
    assert_eq!(content(&r2[1], false)["matching_items"], 3);
    let job_id = content(&r2[2], false)["job_id"]
        .as_str()
        .unwrap()
        .to_owned();
    assert_eq!(content(&r2[2], false)["copied_files"], 2);

    let r3 = mcp_session(
        &mut s.command()?,
        &[
            call("get_job_status", json!({"job_id": &job_id})),
            call("cancel_job", json!({"job_id": &job_id})),
            call("get_sync_history", json!({"limit": 10})),
            call(
                "verify_sync",
                json!({"left": &s.source, "right": &s.destination}),
            ),
        ],
    )?;
    assert_eq!(content(&r3[0], false)["state"], "completed");
    assert_eq!(content(&r3[1], false)["cancelled"], false);
    assert!(
        !content(&r3[2], false)["runs"]
            .as_array()
            .unwrap()
            .is_empty()
    );
    assert_eq!(content(&r3[3], false)["verified"], true);

    // Abrupt client disconnect: send initialize + close stdin immediately -> server exits cleanly!
    let mut child = s
        .command()?
        .args(["mcp", "serve"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    {
        let mut stdin = child.stdin.take().unwrap();
        writeln!(
            stdin,
            "{}",
            json!({
                "jsonrpc":"2.0","id":1,"method":"initialize",
                "params":{"protocolVersion":"2025-11-25","capabilities":{},"clientInfo":{"name":"disconnect-test","version":"1"}}
            })
        )?;
        stdin.flush()?;
        // Drop stdin abruptly without waiting or sending shutdown.
    }
    let start = Instant::now();
    let status = loop {
        if let Some(st) = child.try_wait()? {
            break st;
        }
        assert!(
            start.elapsed() < Duration::from_secs(5),
            "MCP server hung after client disconnect"
        );
        std::thread::sleep(Duration::from_millis(10));
    };
    assert!(status.success(), "unexpected exit on disconnect: {status}");
    s.assert_sentinel_intact();
    Ok(())
}
