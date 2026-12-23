#[path = "support/mcp.rs"]
mod mcp;
mod support;

use std::fs;

use cleansync_api::{McpAccess, McpPolicy, PortableState};
use mcp::mcp_session;
use serde_json::{Value, json};
use support::Sandbox;

fn json_output(mut cmd: std::process::Command) -> (i32, Value) {
    let out = cmd.output().unwrap();
    let code = out.status.code().unwrap_or(-1);
    let body: Value = serde_json::from_slice(&out.stdout).unwrap_or_else(|e| {
        panic!(
            "invalid JSON stdout ({e}): {}",
            String::from_utf8_lossy(&out.stdout)
        )
    });
    (code, body)
}

#[test]
fn cli_and_mcp_bypasses_enforce_policy_and_preserve_untouched_siblings() {
    let box_ = Sandbox::new().unwrap();
    let src = &box_.source;
    let dst = &box_.destination;
    fs::write(src.join(".gitignore"), "*.log\n").unwrap();
    fs::write(src.join("preview.log"), "allow-me").unwrap();
    fs::write(src.join("server.log"), "stay-ignored").unwrap();

    // 1. CLI explain without bypass -> ignored; with --bypass -> included + applied_bypasses populated!
    let mut cmd = box_.command().unwrap();
    cmd.args(["explain", "--root"])
        .arg(src)
        .arg("preview.log")
        .arg("--json");
    let (code, body) = json_output(cmd);
    assert_eq!(code, 0);
    assert_eq!(body["result"]["ignored"], true);

    let mut cmd = box_.command().unwrap();
    cmd.args(["explain", "--root"])
        .arg(src)
        .arg("preview.log")
        .args(["--bypass", "preview.log::.gitignore::*.log", "--json"]);
    let (code, body) = json_output(cmd);
    assert_eq!(code, 0, "{body}");
    assert_eq!(body["result"]["ignored"], false);
    assert_eq!(body["result"]["applied_bypasses"][0]["pattern"], "*.log");

    // 2. CLI profile create + profile bypass add -> persists exact pair/file bypass!
    let mut cmd = box_.command().unwrap();
    cmd.args(["profile", "create", "Logs", "--json"])
        .arg(src)
        .arg(dst);
    let (code, created) = json_output(cmd);
    assert_eq!(code, 0, "{created}");
    let pair_id = created["result"]["profile"]["folders"][0]["id"]
        .as_str()
        .unwrap()
        .to_owned();

    let mut cmd = box_.command().unwrap();
    cmd.args([
        "profile",
        "bypass",
        "add",
        "Logs",
        "--pair-id",
        &pair_id,
        "--path",
        "preview.log",
        "--rule-source",
        ".gitignore",
        "--pattern",
        "*.log",
        "--json",
    ]);
    let (code, added) = json_output(cmd);
    assert_eq!(code, 0, "{added}");
    assert_eq!(
        added["result"]["profile"]["filters"]["bypasses"]
            .as_array()
            .unwrap()
            .len(),
        1
    );

    // 3. Live MCP stdio: default policy (allow_disable_gitignore = false) DENIES create_sync_plan
    //    both for temporary bypasses AND for the human-saved "Logs" profile!
    let call = |name: &'static str, args: Value| {
        ("tools/call", json!({ "name": name, "arguments": args }))
    };
    let run_mcp = |requests: &[(&str, Value)]| {
        let mut cmd = box_.command().unwrap();
        mcp_session(&mut cmd, requests).unwrap()
    };
    let replies = run_mcp(&[
        call("create_sync_plan", json!({ "profile": "Logs" })),
        call(
            "create_sync_plan",
            json!({
                "left": src,
                "right": dst,
                "bypass": [{
                    "path": "preview.log",
                    "rule_source": ".gitignore",
                    "pattern": "*.log"
                }]
            }),
        ),
    ]);
    assert_eq!(replies[0]["result"]["isError"], true, "{}", replies[0]);
    assert_eq!(replies[1]["result"]["isError"], true, "{}", replies[1]);

    // 4. Grant MCP update + allow_disable_gitignore = true -> create_sync_plan succeeds!
    let (state, _) = PortableState::open(box_.data.clone()).unwrap();
    state
        .save_mcp_policy(McpPolicy {
            access: McpAccess::Update,
            allow_disable_gitignore: true,
            ..McpPolicy::default()
        })
        .unwrap();
    let created_plan = run_mcp(&[call("create_sync_plan", json!({ "profile": "Logs" }))]);
    assert_ne!(
        created_plan[0]["result"]["isError"],
        Value::Bool(true),
        "{}",
        created_plan[0]
    );
    let sc = &created_plan[0]["result"]["structuredContent"];
    assert_eq!(sc["applied_bypasses"].as_array().unwrap().len(), 1);
    let plan_id = sc["plan_id"].as_str().unwrap().to_owned();

    // Revoke allow_disable_gitignore BEFORE apply -> apply_sync_plan fails closed (both dry_run and real)!
    state
        .save_mcp_policy(McpPolicy {
            access: McpAccess::Update,
            allow_disable_gitignore: false,
            ..McpPolicy::default()
        })
        .unwrap();
    let denied = run_mcp(&[
        call(
            "apply_sync_plan",
            json!({ "plan_id": plan_id, "dry_run": true }),
        ),
        call("apply_sync_plan", json!({ "plan_id": plan_id })),
    ]);
    assert_eq!(denied[0]["result"]["isError"], true, "{}", denied[0]);
    assert_eq!(denied[1]["result"]["isError"], true, "{}", denied[1]);

    // Restore allow_disable_gitignore -> apply_sync_plan executes cleanly!
    state
        .save_mcp_policy(McpPolicy {
            access: McpAccess::Update,
            allow_disable_gitignore: true,
            ..McpPolicy::default()
        })
        .unwrap();
    let applied = run_mcp(&[call("apply_sync_plan", json!({ "plan_id": plan_id }))]);
    assert_ne!(
        applied[0]["result"]["isError"],
        Value::Bool(true),
        "{}",
        applied[0]
    );

    assert_eq!(
        fs::read_to_string(dst.join("preview.log")).unwrap(),
        "allow-me"
    );
    assert!(
        !dst.join("server.log").exists(),
        "untouched sibling must stay ignored"
    );
    assert_eq!(
        fs::read_to_string(src.join(".gitignore")).unwrap(),
        "*.log\n",
        ".gitignore must remain byte-identical"
    );

    // 5. CLI profile bypass remove cleans up the saved bypass!
    let mut cmd = box_.command().unwrap();
    cmd.args([
        "profile",
        "bypass",
        "remove",
        "Logs",
        "--pair-id",
        &pair_id,
        "--path",
        "preview.log",
        "--json",
    ]);
    let (code, removed) = json_output(cmd);
    assert_eq!(code, 0, "{removed}");
    assert!(
        removed["result"]["profile"]["filters"]
            .get("bypasses")
            .is_none()
    );

    box_.assert_sentinel_intact();
}
