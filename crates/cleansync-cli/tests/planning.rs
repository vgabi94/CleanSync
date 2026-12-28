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

#[cfg(windows)]
#[test]
fn metadata_plans_work_when_file_contents_cannot_be_read() -> io::Result<()> {
    use std::os::windows::fs::OpenOptionsExt;

    let s = Sandbox::new()?;
    // The unmatched pair used to trigger rename detection. The matched pair
    // exercises the selected comparison method under the same sharing limits.
    let mut locks = Vec::new();
    for path in [
        s.source.join("new.bin"),
        s.destination.join("old.bin"),
        s.source.join("same.bin"),
        s.destination.join("same.bin"),
    ] {
        write_at(&path, b"same contents", 1_700_000_000)?;
        locks.push(fs::File::options().read(true).share_mode(0).open(path)?);
    }
    for mode in ["update", "mirror", "two-way"] {
        let plan = |method: &str, code| {
            cli(
                &s,
                &[
                    "plan",
                    "source",
                    "destination",
                    "--mode",
                    mode,
                    "--method",
                    method,
                ],
                code,
            )
        };
        for method in ["time-and-size", "size-only"] {
            let result = plan(method, 0)?;
            assert_eq!(result["operations"]["unchanged"], 1);
            assert_eq!(result["operations"]["conflict"], 0);
        }
        assert_eq!(plan("blake3", 6)?["code"], "partial_completion");
    }
    Ok(())
}

#[test]
fn cli_and_mcp_agree_on_mirror_and_update_plans_pagination_and_approval() -> io::Result<()> {
    let s = Sandbox::new()?;
    write_at(&s.source.join(".gitignore"), b"*.tmp\n", 1_700_000_000)?;
    write_at(&s.destination.join(".gitignore"), b"*.tmp\n", 1_700_000_000)?;
    write_at(&s.source.join("create.txt"), b"1234", 1_700_000_000)?;
    write_at(&s.source.join("update.txt"), b"updated", 1_700_000_200)?;
    write_at(&s.destination.join("update.txt"), b"old", 1_700_000_100)?;
    write_at(&s.destination.join("delete.txt"), b"remove", 1_700_000_000)?;
    write_at(&s.destination.join("keep.tmp"), b"protected", 1_700_000_000)?;

    // Create Mirror plan via CLI.
    let cli_plan = cli(
        &s,
        &["plan", "source", "destination", "--mode", "mirror"],
        0,
    )?;
    let cli_id = cli_plan["plan_id"].as_str().unwrap().to_owned();
    assert_eq!(cli_plan["mode"], "mirror");
    assert_eq!(cli_plan["deletion_policy"], "trash");
    assert_eq!(cli_plan["operations"]["create"], 1);
    assert_eq!(cli_plan["operations"]["update"], 1);
    assert_eq!(cli_plan["operations"]["delete"], 1);
    assert_eq!(cli_plan["operations"]["skip"], 1);
    assert_eq!(cli_plan["transfer_bytes"], 4 + 7);
    assert_eq!(cli_plan["requires_approval"], true);
    assert_eq!(cli_plan["approved"], false);

    // Create equivalent Mirror plan via MCP and inspect CLI's plan through MCP!
    let replies = mcp_session(
        &mut s.command()?,
        &[
            call(
                "create_sync_plan",
                json!({"left":"source","right":"destination","mode":"mirror"}),
            ),
            call("get_sync_plan", json!({"plan_id": &cli_id})),
            call(
                "list_changes",
                json!({"plan_id": &cli_id, "action": "delete", "limit": 20}),
            ),
            call(
                "list_changes",
                json!({"plan_id": &cli_id, "action": "changes", "limit": 2}),
            ),
        ],
    )?;

    let mcp_plan = content(&replies[0], false);
    assert_ne!(mcp_plan["plan_id"], cli_plan["plan_id"]);
    assert_eq!(mcp_plan["operations"], cli_plan["operations"]);
    assert_eq!(mcp_plan["transfer_bytes"], cli_plan["transfer_bytes"]);
    assert_eq!(mcp_plan["requires_approval"], cli_plan["requires_approval"]);
    assert_eq!(mcp_plan["deletion_policy"], cli_plan["deletion_policy"]);

    // get_sync_plan returns exact match of CLI `plan show <id>`.
    let cli_show = cli(&s, &["plan", "show", &cli_id], 0)?;
    assert_eq!(*content(&replies[1], false), cli_show);

    // Filtered list_changes matches CLI `plan show <id> --action delete --limit 20`.
    let cli_deletes = cli(
        &s,
        &[
            "plan", "show", &cli_id, "--action", "delete", "--limit", "20",
        ],
        0,
    )?;
    assert_eq!(*content(&replies[2], false), cli_deletes);
    assert_eq!(cli_deletes["entries"].as_array().unwrap().len(), 1);
    assert_eq!(cli_deletes["entries"][0]["path"], "delete.txt");
    assert_eq!(
        cli_deletes["entries"][0]["action"],
        json!({"kind": "delete", "target": "right", "method": "trash"})
    );

    // Paginate changes: page 1 from MCP (2 items), page 2 from CLI using MCP's next_cursor!
    let page1 = content(&replies[3], false);
    assert_eq!(page1["matching_items"], 3);
    assert_eq!(page1["entries"].as_array().unwrap().len(), 2);
    let cursor = page1["next_cursor"].as_str().unwrap();
    let page2 = cli(
        &s,
        &[
            "plan", "show", &cli_id, "--action", "changes", "--limit", "2", "--cursor", cursor,
        ],
        0,
    )?;
    assert_eq!(page2["entries"].as_array().unwrap().len(), 1);
    assert_eq!(page2["entries"][0]["path"], "delete.txt");
    assert_eq!(page2["next_cursor"], Value::Null);

    // Explicit CLI approval binds to exact action_digest and is visible via MCP get_sync_plan.
    let approved = cli(
        &s,
        &[
            "plan",
            "approve",
            &cli_id,
            "--digest",
            cli_plan["action_digest"].as_str().unwrap(),
        ],
        0,
    )?;
    assert_eq!(approved["approved"], true);
    let mcp_after = mcp_session(
        &mut s.command()?,
        &[call("get_sync_plan", json!({"plan_id": &cli_id}))],
    )?;
    assert_eq!(content(&mcp_after[0], false)["approved"], true);

    // Planning never modifies either folder.
    assert_eq!(fs::read(s.destination.join("delete.txt"))?, b"remove");
    assert_eq!(fs::read(s.destination.join("keep.tmp"))?, b"protected");
    assert!(!s.destination.join("create.txt").exists());
    s.assert_sentinel_intact();
    Ok(())
}

#[test]
fn adapters_agree_on_profile_plan_and_reject_invalid_plan_requests() -> io::Result<()> {
    let s = Sandbox::new()?;
    let pair1 = "1276fb05-7834-45e6-bd5b-e628337ba801";
    let offline = "37419a45-d7b8-4988-a722-ac9e9870d7fa";
    let profile_text = format!(
        r#"
name = "backup"
mode = "update"
[[folders]]
id = "{pair1}"
left = "../source"
right = "../destination"
[[folders]]
id = "{offline}"
left = "../missing-offline"
right = "../missing-dst"
"#
    );
    let cfg = s.working_dir().join("profiles");
    fs::create_dir(&cfg)?;
    let file = "profiles/p.toml";
    fs::write(s.working_dir().join(file), &profile_text)?;
    write_at(&s.source.join("a.txt"), b"hello", 1_700_000_000)?;
    write_at(&s.destination.join("extra.txt"), b"keep", 1_700_000_000)?;

    let cli_plan = cli(
        &s,
        &["plan", "--profile", file, "--exclude-pair", offline],
        0,
    )?;
    let replies = mcp_session(
        &mut s.command()?,
        &[
            call(
                "create_sync_plan",
                json!({"profile": file, "exclude_pairs": [offline]}),
            ),
            call("get_sync_plan", json!({"plan_id": "plan_doesnotexist"})),
            call("list_changes", json!({"plan_id": "../escape"})),
            call(
                "create_sync_plan",
                json!({
                    "left":"source",
                    "right":"destination",
                    "mode":"custom"
                }),
            ),
            call(
                "create_sync_plan",
                json!({
                    "left":"source",
                    "right":"destination",
                    "custom_rules": {"source_only":"copy_to_right"}
                }),
            ),
        ],
    )?;

    let mcp_plan = content(&replies[0], false);
    // Same resolved profile + same pair UUID -> identical action_digest across CLI and MCP!
    assert_eq!(mcp_plan["action_digest"], cli_plan["action_digest"]);
    assert_eq!(mcp_plan["operations"], cli_plan["operations"]);
    assert_eq!(mcp_plan["operations"]["create"], 1);
    assert_eq!(mcp_plan["operations"]["delete"], 0);
    assert_eq!(mcp_plan["requires_approval"], false);

    assert_eq!(content(&replies[1], true)["code"], "path_unavailable");
    assert_eq!(content(&replies[2], true)["code"], "invalid_arguments");
    assert_eq!(content(&replies[3], true)["code"], "invalid_arguments");
    assert!(
        content(&replies[3], true)["message"]
            .as_str()
            .unwrap()
            .contains("no longer supported"),
        "{}",
        replies[3]
    );
    assert_eq!(content(&replies[4], true)["code"], "invalid_arguments");

    // CLI rejects --mode custom as an invalid argument.
    let cli_custom_err = cli(
        &s,
        &["plan", "source", "destination", "--mode", "custom"],
        2,
    )?;
    assert_eq!(cli_custom_err["code"], "invalid_arguments");

    // A legacy Custom profile in <data-dir>/profiles/ never breaks `profile list`
    // and is rejected with an unsupported-mode message without mutating the file.
    cli(
        &s,
        &[
            "profile",
            "create",
            "GoodProfile",
            "source",
            "destination",
            "--mode",
            "update",
        ],
        0,
    )?;
    let legacy_path = s.data.join("profiles").join("legacy-custom.toml");
    let legacy_text = format!(
        "name = \"LegacyCustom\"\nmode = \"custom\"\n[[folders]]\nid = \"{pair1}\"\nleft = \"{}\"\nright = \"{}\"\n[custom_rules]\nsource_only = \"copy_to_right\"\n",
        s.source.display().to_string().replace('\\', "\\\\"),
        s.destination.display().to_string().replace('\\', "\\\\"),
    );
    fs::write(&legacy_path, &legacy_text)?;

    let listed = cli(&s, &["profile", "list"], 0)?;
    let profiles = listed["profiles"].as_array().unwrap();
    assert_eq!(profiles.len(), 1);
    assert_eq!(profiles[0]["name"], "GoodProfile");

    let show_err = cli(&s, &["profile", "show", "LegacyCustom"], 2)?;
    assert_eq!(show_err["code"], "invalid_arguments");
    assert!(
        show_err["message"]
            .as_str()
            .unwrap()
            .contains("no longer supported"),
        "{show_err}"
    );

    let plan_err = cli(&s, &["plan", "--profile", "LegacyCustom"], 2)?;
    assert_eq!(plan_err["code"], "invalid_arguments");
    assert!(
        plan_err["message"]
            .as_str()
            .unwrap()
            .contains("no longer supported"),
        "{plan_err}"
    );
    assert_eq!(fs::read_to_string(&legacy_path)?, legacy_text);
    s.assert_sentinel_intact();
    Ok(())
}
