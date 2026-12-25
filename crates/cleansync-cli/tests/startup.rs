mod support;

#[path = "support/mcp.rs"]
mod mcp;
use mcp::mcp_session;
use std::{fs, io};

use serde_json::{Value, json};
use support::Sandbox;

#[test]
fn sandbox_isolates_runs_and_cleans_up() -> io::Result<()> {
    let first = Sandbox::new()?;
    let second = Sandbox::new()?;
    fs::write(first.source.join("file.txt"), b"one")?;
    assert!(!second.source.join("file.txt").try_exists()?);
    assert!(first.data.join("logs").is_dir());
    assert!(first.destination.read_dir()?.next().is_none());
    first.assert_sentinel_intact();
    let source = first.source.clone();
    drop(first);
    assert!(!source.try_exists()?);
    second.assert_sentinel_intact();
    Ok(())
}

#[test]
fn version_runs_from_an_unrelated_directory() -> io::Result<()> {
    let sandbox = Sandbox::new()?;
    let output = sandbox.command()?.arg("--version").output()?;
    assert!(output.status.success(), "{output:?}");
    assert_eq!(
        String::from_utf8_lossy(&output.stdout).trim(),
        concat!("CleanSync ", env!("CARGO_PKG_VERSION"))
    );
    assert!(output.stderr.is_empty());
    sandbox.assert_sentinel_intact();
    Ok(())
}

#[test]
fn a_command_is_required_and_nothing_is_created_without_one() -> io::Result<()> {
    let sandbox = Sandbox::new()?;
    let output = sandbox.command()?.output()?;
    assert_eq!(output.status.code(), Some(2), "{output:?}");
    assert!(output.stdout.is_empty());
    assert!(String::from_utf8_lossy(&output.stderr).contains("cleansync-cli --help"));
    assert!(!sandbox.data.join("settings.toml").exists());
    Ok(())
}

#[test]
fn invalid_command_fails_without_modifying_files() -> io::Result<()> {
    let sandbox = Sandbox::new()?;
    let existing = sandbox.destination.join("keep.txt");
    fs::write(&existing, b"original")?;
    let output = sandbox
        .command()?
        .arg("unknown-command")
        .arg(&sandbox.source)
        .arg(&sandbox.destination)
        .output()?;
    assert_eq!(output.status.code(), Some(2));
    assert!(output.stdout.is_empty());
    assert!(!output.stderr.is_empty());
    assert_eq!(fs::read(existing)?, b"original");
    sandbox.assert_sentinel_intact();
    Ok(())
}

#[test]
fn help_works_without_writable_state() -> io::Result<()> {
    let sandbox = Sandbox::new()?;
    let blocked = sandbox.source.join("file");
    fs::write(&blocked, "untouched")?;
    for (args, expected) in [
        (vec!["--help"], "mcp"),
        (vec!["mcp", "serve", "--help"], "standard input"),
        (vec!["--version"], "CleanSync"),
    ] {
        let output = sandbox
            .command()?
            .arg("--data-dir")
            .arg(&blocked)
            .args(args)
            .output()?;
        assert!(output.status.success(), "{output:?}");
        assert!(String::from_utf8_lossy(&output.stdout).contains(expected));
        assert!(output.stderr.is_empty());
    }
    assert_eq!(fs::read_to_string(blocked)?, "untouched");
    assert!(!sandbox.data.join("settings.toml").exists());
    sandbox.assert_sentinel_intact();
    Ok(())
}

#[test]
fn bad_data_directories_do_not_fall_back() -> io::Result<()> {
    let sandbox = Sandbox::new()?;
    let blocked = sandbox.source.join("file");
    fs::write(&blocked, "untouched")?;
    for (path, code) in [(std::path::Path::new("relative"), 2), (&blocked, 4)] {
        let output = sandbox
            .command()?
            .args(["mcp", "serve", "--data-dir"])
            .arg(path)
            .output()?;
        assert_eq!(output.status.code(), Some(code), "{output:?}");
        assert!(output.stdout.is_empty());
        assert!(String::from_utf8_lossy(&output.stderr).contains("--data-dir"));
    }
    assert!(!sandbox.data.join("settings.toml").exists());
    assert!(!sandbox.working_dir().join("relative").exists());
    assert_eq!(fs::read_to_string(blocked)?, "untouched");
    sandbox.assert_sentinel_intact();
    Ok(())
}

#[test]
fn mcp_uses_executable_relative_storage_and_clean_pipes() -> io::Result<()> {
    let sandbox = Sandbox::new()?;
    let mut command = sandbox.command()?;
    // Exercise a first launch with no pre-existing .usrdata.
    fs::remove_dir(sandbox.data.join("logs"))?;
    fs::remove_dir(&sandbox.data)?;
    mcp_session(&mut command, &[])?;
    let settings = fs::read_to_string(sandbox.data.join("settings.toml"))?;
    assert!(settings.contains("schema_version = 1"));
    assert!(settings.contains("check_for_updates_on_startup = true"));
    let log = fs::read_to_string(sandbox.data.join("logs/cleansync.log"))?;
    assert!(log.contains("Starting MCP stdio") && log.contains("Shutdown complete"));
    assert!(!log.contains("Starting desktop"));
    assert!(!log.contains("startup-test"));
    assert!(!sandbox.working_dir().join(".usrdata").exists());
    sandbox.assert_sentinel_intact();
    Ok(())
}

#[test]
fn read_only_migration_stops_and_absolute_override_works() -> io::Result<()> {
    let sandbox = Sandbox::new()?;
    let path = sandbox.data.join("settings.toml");
    let original = "check_for_updates_on_startup = false";
    fs::write(&path, original)?;
    let writable = fs::metadata(&path)?.permissions();
    let mut readonly = writable.clone();
    readonly.set_readonly(true);
    fs::set_permissions(&path, readonly)?;
    let output = sandbox.command()?.args(["mcp", "serve"]).output()?;
    assert_eq!(output.status.code(), Some(3), "{output:?}");
    assert!(output.stdout.is_empty());
    assert!(String::from_utf8_lossy(&output.stderr).contains("--data-dir"));
    let alternate = sandbox.working_dir().join("alternate data");
    mcp_session(sandbox.command()?.arg("--data-dir").arg(&alternate), &[])?;
    fs::set_permissions(&path, writable)?;
    assert_eq!(fs::read_to_string(path)?, original);
    assert!(alternate.join("settings.toml").is_file());
    assert!(alternate.join("logs/cleansync.log").is_file());
    sandbox.assert_sentinel_intact();
    Ok(())
}

#[test]
fn invalid_settings_stop_before_mcp_initialization() -> io::Result<()> {
    let sandbox = Sandbox::new()?;
    let path = sandbox.data.join("settings.toml");
    for text in [
        "[invalid",
        "schema_version = 77",
        "check_for_updates_on_startup = 0",
    ] {
        fs::write(&path, text)?;
        let output = sandbox.command()?.args(["mcp", "serve"]).output()?;
        assert_eq!(output.status.code(), Some(7), "{output:?}");
        assert!(output.stdout.is_empty());
        assert!(String::from_utf8_lossy(&output.stderr).contains("settings.toml"));
        assert_eq!(fs::read_to_string(&path)?, text);
    }
    sandbox.assert_sentinel_intact();
    Ok(())
}

#[test]
fn mcp_discovers_only_callable_tools_and_rejects_invalid_requests() -> io::Result<()> {
    let sandbox = Sandbox::new()?;
    let replies = mcp_session(
        &mut sandbox.command()?,
        &[
            ("tools/list", json!({})),
            (
                "tools/call",
                json!({"name":"get_capabilities","arguments":{}}),
            ),
            (
                "tools/call",
                json!({"name":"get_capabilities","arguments":{"access":"full_sync"}}),
            ),
            ("tools/call", json!({"name":"unknown_tool"})),
            ("tools/list", json!({"cursor":"unknown"})),
            ("tools/call", json!({"name":"get_capabilities"})),
        ],
    )?;
    let expected: Value = serde_json::from_str(include_str!(
        "../../../schemas/mcp-get-capabilities-v1.json"
    ))?;
    let scan: Value =
        serde_json::from_str(include_str!("../../../schemas/mcp-scan-folder-v1.json"))?;
    let compare: Value =
        serde_json::from_str(include_str!("../../../schemas/mcp-compare-folders-v1.json"))?;
    let explain: Value =
        serde_json::from_str(include_str!("../../../schemas/mcp-explain-ignore-v1.json"))?;
    let verify: Value =
        serde_json::from_str(include_str!("../../../schemas/mcp-verify-sync-v1.json"))?;
    let create_plan: Value = serde_json::from_str(include_str!(
        "../../../schemas/mcp-create-sync-plan-v1.json"
    ))?;
    let get_plan: Value =
        serde_json::from_str(include_str!("../../../schemas/mcp-get-sync-plan-v1.json"))?;
    let list_changes: Value =
        serde_json::from_str(include_str!("../../../schemas/mcp-list-changes-v1.json"))?;
    let apply_plan: Value =
        serde_json::from_str(include_str!("../../../schemas/mcp-apply-sync-plan-v1.json"))?;
    let job_status: Value =
        serde_json::from_str(include_str!("../../../schemas/mcp-get-job-status-v1.json"))?;
    let cancel_job: Value =
        serde_json::from_str(include_str!("../../../schemas/mcp-cancel-job-v1.json"))?;
    let list_profiles: Value =
        serde_json::from_str(include_str!("../../../schemas/mcp-list-profiles-v1.json"))?;
    let get_profile: Value =
        serde_json::from_str(include_str!("../../../schemas/mcp-get-profile-v1.json"))?;
    let save_profile: Value =
        serde_json::from_str(include_str!("../../../schemas/mcp-save-profile-v1.json"))?;
    let sync_history: Value = serde_json::from_str(include_str!(
        "../../../schemas/mcp-get-sync-history-v1.json"
    ))?;
    assert_eq!(
        replies[0]["result"],
        json!({"tools": [expected, scan, compare, explain, verify, create_plan, get_plan, list_changes, apply_plan, job_status, cancel_job, list_profiles, get_profile, save_profile, sync_history]})
    );
    let result = &replies[1]["result"];
    let capabilities = &result["structuredContent"];
    assert_eq!(result["isError"], false);
    assert_eq!(
        *capabilities,
        json!({
            "schema_version":1, "version":env!("CARGO_PKG_VERSION"),
            "access":"read_only", "tools":["get_capabilities", "scan_folder", "compare_folders", "explain_ignore", "verify_sync", "create_sync_plan", "get_sync_plan", "list_changes", "apply_sync_plan", "get_job_status", "cancel_job", "list_profiles", "get_profile", "save_profile", "get_sync_history"]
        })
    );
    let text: Value = serde_json::from_str(result["content"][0]["text"].as_str().unwrap())?;
    assert_eq!(text, *capabilities);
    assert_eq!(replies[2]["result"]["isError"], true);
    assert_eq!(
        replies[2]["result"]["structuredContent"]["code"],
        "invalid_arguments"
    );
    for reply in &replies[3..5] {
        assert_eq!(reply["error"]["code"], -32602);
        assert_eq!(reply["error"]["data"]["code"], "invalid_arguments");
    }
    assert_eq!(replies[5]["result"], *result);
    let settings = fs::read_to_string(sandbox.data.join("settings.toml"))?;
    assert!(!settings.contains("access"));
    let doctor = sandbox.command()?.args(["doctor", "--json"]).output()?;
    assert_eq!(
        serde_json::from_slice::<Value>(&doctor.stdout)?["mcp"],
        *capabilities
    );
    // Verify MCP tool calls (both allowed and denied) were audited without modifying settings.
    let audit = fs::read_to_string(sandbox.data.join("logs/mcp-audit.jsonl"))?;
    let records: Vec<Value> = audit
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    assert!(
        records
            .iter()
            .any(|r| r["tool"] == "get_capabilities" && r["outcome"] == "allowed")
    );
    assert!(
        records
            .iter()
            .any(|r| r["tool"] == "unknown_tool" && r["outcome"] == "denied")
    );

    // Updating [mcp] in settings.toml updates effective access reported by get_capabilities and doctor.
    fs::write(
        sandbox.data.join("settings.toml"),
        "schema_version = 1\n[mcp]\naccess = \"update\"\n",
    )?;
    let updated = mcp_session(
        &mut sandbox.command()?,
        &[(
            "tools/call",
            json!({"name":"get_capabilities","arguments":{}}),
        )],
    )?;
    assert_eq!(
        updated[0]["result"]["structuredContent"]["access"],
        "update"
    );
    let doctor_updated = sandbox.command()?.args(["doctor", "--json"]).output()?;
    assert_eq!(
        serde_json::from_slice::<Value>(&doctor_updated.stdout)?["mcp"]["access"],
        "update"
    );
    sandbox.assert_sentinel_intact();
    Ok(())
}
