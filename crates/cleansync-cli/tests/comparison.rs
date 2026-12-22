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

fn cli_report(sandbox: &Sandbox, args: &[&str], code: i32) -> io::Result<Value> {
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
    assert_eq!(response["schema_version"], 1);
    assert_eq!(response["success"], code == 0);
    if code == 0 {
        assert_eq!(response["kind"], args[0]);
        assert_eq!(response["errors"], json!([]));
    } else if code == 9 && args[0] == "verify" {
        assert_eq!(response["kind"], "verify");
        assert_eq!(response["errors"][0]["code"], "verification_failed");
    } else {
        assert_eq!(response["kind"], "error");
    }
    Ok(response)
}

fn cli(sandbox: &Sandbox, args: &[&str], code: i32) -> io::Result<Value> {
    let report = cli_report(sandbox, args, code)?;
    if code == 0 || (code == 9 && args[0] == "verify") {
        assert_eq!(report["result"]["schema_version"], 1);
        Ok(report["result"].clone())
    } else {
        Ok(report["errors"][0].clone())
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

fn create_gui_review_fixture(left: &Path, right: &Path) -> io::Result<()> {
    // Mirrors crates/cleansync-gui/src/tests.rs::review_fixture exactly.
    for (name, l_kb, r_kb) in [
        ("src/main.rs", 12, 10),
        ("src/config.rs", 4, 0),
        ("src/scan.rs", 11, 9),
        ("src/ui/components/table.rs", 8, 0),
        ("tests/ignore.rs", 7, 0),
        ("Cargo.toml", 3, 1),
        ("legacy/cache.db", 0, 66),
        ("old-notes.txt", 0, 7),
        ("src/lib.rs", 6, 6),
        ("src/types.rs", 3, 3),
        ("src/api.rs", 17, 17),
        ("README.md", 2, 2),
        ("assets", -1, 6),
        ("docs", 9, -1),
        ("target.tmp", 1, 0),
        ("build.tmp", 1, 0),
        ("cache.tmp", 1, 0),
        ("log.tmp", 1, 0),
        ("Thumbs.db", 1, 0),
        ("desktop.ini", 1, 0),
    ] {
        for (root, kb) in [(left, l_kb), (right, r_kb)] {
            if kb == 0 {
                continue;
            }
            let path = root.join(name);
            if kb < 0 {
                fs::create_dir_all(path)?;
                continue;
            }
            fs::create_dir_all(path.parent().unwrap())?;
            let f = fs::File::create(path)?;
            f.set_len(kb as u64 * 1024)?;
            f.set_modified(UNIX_EPOCH + Duration::from_secs(1_700_000_000))?;
        }
    }
    Ok(())
}

#[test]
fn cli_and_mcp_compare_match_gui_fixture_and_all_four_methods() -> io::Result<()> {
    let s = Sandbox::new()?;
    create_gui_review_fixture(&s.source, &s.destination)?;
    let exclude = ["*.tmp", "Thumbs.db", "desktop.ini"];
    let replies = mcp_session(
        &mut s.command()?,
        &[
            call(
                "compare_folders",
                json!({"left":"source","right":"destination","exclude":exclude}),
            ),
            call(
                "compare_folders",
                json!({"left":"source","right":"destination","exclude":exclude,"limit":50}),
            ),
            call(
                "compare_folders",
                json!({"left":"source","right":"destination","exclude":exclude,"filter":"ambiguous","limit":20}),
            ),
            call(
                "compare_folders",
                json!({"left":"source","right":"destination","exclude":exclude,"filter":"protected","limit":20}),
            ),
        ],
    )?;
    let summary = cli(
        &s,
        &[
            "compare",
            "source",
            "destination",
            "--summary",
            "--exclude",
            "*.tmp",
            "--exclude",
            "Thumbs.db",
            "--exclude",
            "desktop.ini",
        ],
        0,
    )?;
    assert_eq!(*content(&replies[0], false), summary);
    assert_eq!(summary["entries"], json!([]));
    assert_eq!(summary["next_cursor"], Value::Null);
    assert_eq!(summary["method"], "time_and_size");

    let all = cli(
        &s,
        &[
            "compare",
            "source",
            "destination",
            "--limit",
            "50",
            "--exclude",
            "*.tmp",
            "--exclude",
            "Thumbs.db",
            "--exclude",
            "desktop.ini",
        ],
        0,
    )?;
    assert_eq!(*content(&replies[1], false), all);

    // Match the GUI review fixture counts (structural directories excluded from file totals):
    // 3 source-only files, 3 changed files, 2 destination-only files (= 8 Mirror changes),
    // 4 identical files, 2 conflicts (= 14 All files), 6 ignored.
    let entries = all["entries"].as_array().unwrap();
    let count_files = |kind: &str| {
        entries
            .iter()
            .filter(|e| {
                e["difference"]["kind"] == kind
                    && (e["left"]["kind"] == "file" || e["right"]["kind"] == "file")
            })
            .count()
    };
    assert_eq!(count_files("source_only"), 3);
    assert_eq!(count_files("changed"), 3);
    assert_eq!(count_files("destination_only"), 2);
    assert_eq!(count_files("identical"), 4);
    assert_eq!(summary["counts"]["ambiguous"], 2);
    assert_eq!(summary["counts"]["protected"], 6);

    let conflicts = cli(
        &s,
        &[
            "compare",
            "source",
            "destination",
            "--filter",
            "ambiguous",
            "--limit",
            "20",
            "--exclude",
            "*.tmp",
            "--exclude",
            "Thumbs.db",
            "--exclude",
            "desktop.ini",
        ],
        0,
    )?;
    assert_eq!(*content(&replies[2], false), conflicts);
    let conflict_paths: Vec<_> = conflicts["entries"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["path"].as_str().unwrap())
        .collect();
    assert_eq!(conflict_paths, ["assets", "docs"]);
    assert_eq!(
        conflicts["entries"][0]["difference"],
        json!({"kind": "ambiguous", "reason": "type_mismatch"})
    );

    let ignored = cli(
        &s,
        &[
            "compare",
            "source",
            "destination",
            "--filter",
            "protected",
            "--limit",
            "20",
            "--exclude",
            "*.tmp",
            "--exclude",
            "Thumbs.db",
            "--exclude",
            "desktop.ini",
        ],
        0,
    )?;
    assert_eq!(*content(&replies[3], false), ignored);
    assert_eq!(ignored["matching_rows"], 6);

    // Exercise all four comparison methods on same-size, same-mtime files with different bytes.
    let s2 = Sandbox::new()?;
    write_at(&s2.source.join("same.txt"), b"abc", 1_700_000_000)?;
    write_at(&s2.destination.join("same.txt"), b"xyz", 1_700_000_000)?;
    for (cli_method, mcp_method, expected_changed) in [
        ("time-and-size", "time_and_size", 0),
        ("size-only", "size_only", 0),
        ("blake3", "blake3", 1),
        ("byte-by-byte", "byte_by_byte", 1),
    ] {
        let cli_res = cli(
            &s2,
            &["compare", "source", "destination", "--method", cli_method],
            0,
        )?;
        let mcp_res = mcp_session(
            &mut s2.command()?,
            &[call(
                "compare_folders",
                json!({"left":"source","right":"destination","method":mcp_method}),
            )],
        )?;
        assert_eq!(*content(&mcp_res[0], false), cli_res);
        assert_eq!(cli_res["counts"]["changed"], expected_changed);
        assert_eq!(cli_res["method"], mcp_method);
    }
    assert_eq!(fs::read(s2.source.join("same.txt"))?, b"abc");
    assert_eq!(fs::read(s2.destination.join("same.txt"))?, b"xyz");
    s.assert_sentinel_intact();
    s2.assert_sentinel_intact();
    Ok(())
}

#[test]
fn verify_detects_mismatched_contents_missing_destination_and_preserves_ignored() -> io::Result<()>
{
    let s = Sandbox::new()?;
    fs::write(s.source.join(".gitignore"), "*.tmp\n")?;
    fs::write(s.destination.join(".gitignore"), "*.tmp\n")?;
    write_at(&s.source.join("data.bin"), b"payload-1", 1_700_000_000)?;
    write_at(&s.destination.join("data.bin"), b"payload-1", 1_700_000_000)?;
    fs::write(s.destination.join("ignored.tmp"), b"keep")?;

    // Matching contents plus an ignored destination-only file verifies cleanly (exit 0).
    let ok_cli = cli(&s, &["verify", "source", "destination"], 0)?;
    let ok_mcp = mcp_session(
        &mut s.command()?,
        &[call(
            "verify_sync",
            json!({"left":"source","right":"destination"}),
        )],
    )?;
    assert_eq!(*content(&ok_mcp[0], false), ok_cli);
    assert_eq!(ok_cli["verified"], true);
    assert_eq!(ok_cli["mismatches"], 0);
    assert_eq!(ok_cli["counts"]["protected"], 1);
    assert!(ok_cli["bytes_read"].as_u64().unwrap() > 0);

    // Corrupt destination content while preserving exact size and timestamp.
    write_at(&s.destination.join("data.bin"), b"payload-2", 1_700_000_000)?;
    for (cli_method, mcp_method) in [("blake3", "blake3"), ("byte-by-byte", "byte_by_byte")] {
        let fail_cli = cli(
            &s,
            &[
                "verify",
                "source",
                "destination",
                "--method",
                cli_method,
                "--limit",
                "10",
            ],
            9,
        )?;
        let fail_mcp = mcp_session(
            &mut s.command()?,
            &[call(
                "verify_sync",
                json!({"left":"source","right":"destination","method":mcp_method,"limit":10}),
            )],
        )?;
        assert_eq!(*content(&fail_mcp[0], false), fail_cli);
        assert_eq!(fail_cli["verified"], false);
        assert_eq!(fail_cli["mismatches"], 1);
        assert_eq!(fail_cli["entries"][0]["path"], "data.bin");
        assert_eq!(
            fail_cli["entries"][0]["difference"],
            json!({"kind": "changed", "newer": null})
        );
    }

    // Text mode prints mismatch summary on stdout and error on stderr with exit 9;
    // quiet mode suppresses stdout and reports only on stderr with exit 9.
    let text = s
        .command()?
        .args(["verify", "source", "destination", "--limit", "10"])
        .stdin(Stdio::null())
        .output()?;
    assert_eq!(text.status.code(), Some(9));
    assert!(String::from_utf8_lossy(&text.stdout).contains("data.bin"));
    assert!(String::from_utf8_lossy(&text.stderr).contains("Verification failed"));

    let quiet = s
        .command()?
        .args(["verify", "source", "destination", "--quiet"])
        .stdin(Stdio::null())
        .output()?;
    assert_eq!(quiet.status.code(), Some(9));
    assert!(quiet.stdout.is_empty());
    assert!(String::from_utf8_lossy(&quiet.stderr).contains("Verification failed"));

    // Missing destination fails verification (exit 9) without creating the folder.
    let missing_dst = cli(&s, &["verify", "source", "absent-target"], 9)?;
    assert_eq!(missing_dst["verified"], false);
    assert_eq!(missing_dst["roots"][0]["destination_exists"], false);
    assert!(!s.working_dir().join("absent-target").exists());

    // Even an empty source against a missing destination fails verification.
    let empty_src = s.working_dir().join("empty-src");
    fs::create_dir(&empty_src)?;
    let empty_res = cli(&s, &["verify", "empty-src", "absent-target"], 9)?;
    assert_eq!(empty_res["verified"], false);
    assert_eq!(empty_res["mismatches"], 0);
    assert!(!s.working_dir().join("absent-target").exists());

    assert_eq!(fs::read(s.destination.join("ignored.tmp"))?, b"keep");
    s.assert_sentinel_intact();
    Ok(())
}

#[test]
fn compare_and_verify_pagination_and_cursor_invalidation_work_across_interfaces() -> io::Result<()>
{
    let s = Sandbox::new()?;
    for i in 0..205 {
        let name = format!("diff-{i:03}.txt");
        write_at(&s.source.join(&name), b"aaaa", 1_700_000_000)?;
        write_at(&s.destination.join(&name), b"bbbb", 1_700_000_000)?;
    }
    for i in 0..10 {
        let name = format!("same-{i:02}.txt");
        write_at(&s.source.join(&name), b"same", 1_700_000_000)?;
        write_at(&s.destination.join(&name), b"same", 1_700_000_000)?;
    }

    // Start compare in CLI, finish page 2 in MCP.
    let cmp_first = cli(
        &s,
        &[
            "compare",
            "source",
            "destination",
            "--method",
            "blake3",
            "--filter",
            "differences",
            "--limit",
            "200",
        ],
        0,
    )?;
    assert_eq!(cmp_first["total_rows"], 215);
    assert_eq!(cmp_first["matching_rows"], 205);
    assert_eq!(cmp_first["entries"].as_array().unwrap().len(), 200);
    let cmp_cursor = cmp_first["next_cursor"].as_str().unwrap();

    // Start verify in CLI (exit 9), finish page 2 in MCP.
    let ver_first = cli(
        &s,
        &["verify", "source", "destination", "--limit", "200"],
        9,
    )?;
    assert_eq!(ver_first["verified"], false);
    assert_eq!(ver_first["mismatches"], 205);
    assert_eq!(ver_first["entries"].as_array().unwrap().len(), 200);
    let ver_cursor = ver_first["next_cursor"].as_str().unwrap();

    let scan_first = cli(&s, &["scan", "source", "--limit", "200"], 0)?;
    let scan_cursor = scan_first["next_cursor"].as_str().unwrap();

    let replies = mcp_session(
        &mut s.command()?,
        &[
            call(
                "compare_folders",
                json!({"left":"source","right":"destination","method":"blake3","filter":"differences","limit":20,"cursor":cmp_cursor}),
            ),
            call(
                "verify_sync",
                json!({"left":"source","right":"destination","limit":20,"cursor":ver_cursor}),
            ),
            // Changing filter, method, or reusing cursors across commands invalidates the cursor.
            call(
                "compare_folders",
                json!({"left":"source","right":"destination","method":"blake3","filter":"changed","limit":20,"cursor":cmp_cursor}),
            ),
            call(
                "compare_folders",
                json!({"left":"source","right":"destination","method":"byte_by_byte","filter":"differences","limit":20,"cursor":cmp_cursor}),
            ),
            call(
                "verify_sync",
                json!({"left":"source","right":"destination","limit":20,"cursor":cmp_cursor}),
            ),
            call(
                "compare_folders",
                json!({"left":"source","right":"destination","method":"blake3","limit":20,"cursor":scan_cursor}),
            ),
            // Invalid limits and malformed cursors.
            call(
                "compare_folders",
                json!({"left":"source","right":"destination","limit":201}),
            ),
            call(
                "verify_sync",
                json!({"left":"source","right":"destination","limit":0}),
            ),
            call(
                "verify_sync",
                json!({"left":"source","right":"destination","cursor":ver_cursor}),
            ),
            call(
                "compare_folders",
                json!({"left":"source","right":"destination","limit":10,"cursor":"bogus"}),
            ),
        ],
    )?;

    let cmp_last = content(&replies[0], false);
    assert_eq!(cmp_last["entries"].as_array().unwrap().len(), 5);
    assert_eq!(cmp_last["entries"][0]["path"], "diff-200.txt");
    assert_eq!(cmp_last["next_cursor"], Value::Null);

    let ver_last = content(&replies[1], false);
    assert_eq!(ver_last["verified"], false);
    assert_eq!(ver_last["entries"].as_array().unwrap().len(), 5);
    assert_eq!(ver_last["entries"][0]["path"], "diff-200.txt");
    assert_eq!(ver_last["next_cursor"], Value::Null);

    for reply in &replies[2..6] {
        let err = content(reply, true);
        assert_eq!(err["code"], "invalid_arguments");
        assert!(err["message"].as_str().unwrap().contains("stale"));
    }
    for reply in &replies[6..] {
        assert_eq!(content(reply, true)["code"], "invalid_arguments");
    }

    // Same-size, same-mtime content change invalidates both blake3 compare and verify cursors.
    write_at(&s.destination.join("diff-000.txt"), b"cccc", 1_700_000_000)?;
    let stale_cmp = cli(
        &s,
        &[
            "compare",
            "source",
            "destination",
            "--method",
            "blake3",
            "--filter",
            "differences",
            "--limit",
            "200",
            "--cursor",
            cmp_cursor,
        ],
        2,
    )?;
    assert!(stale_cmp["message"].as_str().unwrap().contains("stale"));
    let stale_ver = cli(
        &s,
        &[
            "verify",
            "source",
            "destination",
            "--limit",
            "200",
            "--cursor",
            ver_cursor,
        ],
        2,
    )?;
    assert!(stale_ver["message"].as_str().unwrap().contains("stale"));

    // Timestamp change invalidates time_and_size cursor.
    let ts_first = cli(
        &s,
        &["compare", "source", "destination", "--limit", "200"],
        0,
    )?;
    let ts_cursor = ts_first["next_cursor"].as_str().unwrap();
    write_at(&s.source.join("same-00.txt"), b"same", 1_700_000_123)?;
    let stale_ts = cli(
        &s,
        &[
            "compare",
            "source",
            "destination",
            "--limit",
            "200",
            "--cursor",
            ts_cursor,
        ],
        2,
    )?;
    assert!(stale_ts["message"].as_str().unwrap().contains("stale"));

    s.assert_sentinel_intact();
    Ok(())
}

#[test]
fn profile_compare_and_verify_keep_pair_ids_skip_offline_and_respect_overrides() -> io::Result<()> {
    let s = Sandbox::new()?;
    let settings = "schema_version = 1\nrespect_gitignore = false\n";
    fs::write(s.data.join("settings.toml"), settings)?;
    let p2_src = s.working_dir().join("second-src");
    let p2_dst = s.working_dir().join("second-dst");
    fs::create_dir_all(&p2_src)?;
    fs::create_dir_all(&p2_dst)?;

    let first = "1276fb05-7834-45e6-bd5b-e628337ba801";
    let second = "7eb39824-6c47-4b79-9d7d-6a71cb8d0402";
    let offline = "37419a45-d7b8-4988-a722-ac9e9870d7fa";
    let profile = format!(
        r#"
name = "multi-pair"
comparison = "time_and_size"
[[folders]]
id = "{first}"
left = "../source"
right = "../destination"
[[folders]]
id = "{second}"
left = "../second-src"
right = "../second-dst"
[[folders]]
id = "{offline}"
left = "../offline-missing"
right = "../offline-target"
[filters]
respect_gitignore = true
"#
    );
    let configs = s.working_dir().join("profiles");
    fs::create_dir(&configs)?;
    let file = "profiles/multi.toml";
    fs::write(s.working_dir().join(file), &profile)?;

    fs::write(s.source.join(".gitignore"), "*.tmp\n")?;
    fs::write(s.destination.join(".gitignore"), "*.tmp\n")?;
    write_at(&s.source.join("shared.txt"), b"alpha", 1_700_000_000)?;
    write_at(&s.destination.join("shared.txt"), b"alpha", 1_700_000_000)?;
    fs::write(s.destination.join("keep.tmp"), b"ignored")?;

    // Pair 2 has same size and timestamp but different content!
    write_at(&p2_src.join("shared.txt"), b"hello", 1_700_000_000)?;
    write_at(&p2_dst.join("shared.txt"), b"world", 1_700_000_000)?;

    let replies = mcp_session(
        &mut s.command()?,
        &[
            call(
                "compare_folders",
                json!({"profile":file,"exclude_pairs":[offline],"limit":20}),
            ),
            call(
                "compare_folders",
                json!({"profile":file,"exclude_pairs":[offline],"method":"blake3","respect_gitignore":false,"limit":20}),
            ),
            call(
                "verify_sync",
                json!({"profile":file,"exclude_pairs":[offline],"limit":20}),
            ),
        ],
    )?;

    // Profile default time_and_size sees shared.txt identical on both pairs and keep.tmp protected.
    let cmp_default = cli(
        &s,
        &[
            "compare",
            "--profile",
            file,
            "--exclude-pair",
            offline,
            "--limit",
            "20",
        ],
        0,
    )?;
    assert_eq!(*content(&replies[0], false), cmp_default);
    assert_eq!(cmp_default["roots"][0]["pair_id"], first);
    assert_eq!(cmp_default["roots"][0]["counts"]["protected"], 1);
    assert_eq!(cmp_default["roots"][1]["pair_id"], second);
    assert_eq!(cmp_default["roots"][1]["counts"]["identical"], 1);

    // Overriding method + no-gitignore catches pair 2's content change and exposes keep.tmp.
    let cmp_override = cli(
        &s,
        &[
            "compare",
            "--profile",
            file,
            "--exclude-pair",
            offline,
            "--method",
            "blake3",
            "--no-gitignore",
            "--limit",
            "20",
        ],
        0,
    )?;
    assert_eq!(*content(&replies[1], false), cmp_override);
    assert_eq!(cmp_override["counts"]["protected"], 0);
    assert_eq!(cmp_override["counts"]["destination_only"], 1);
    assert_eq!(cmp_override["counts"]["changed"], 1);

    // Verify ignores profile's time_and_size setting and catches pair 2's content mismatch with pair_id!
    let verify = cli(
        &s,
        &[
            "verify",
            "--profile",
            file,
            "--exclude-pair",
            offline,
            "--limit",
            "20",
        ],
        9,
    )?;
    assert_eq!(*content(&replies[2], false), verify);
    assert_eq!(verify["verified"], false);
    assert_eq!(verify["mismatches"], 1);
    assert_eq!(verify["entries"][0]["pair_id"], second);
    assert_eq!(verify["entries"][0]["path"], "shared.txt");
    assert_eq!(verify["roots"][0]["counts"]["protected"], 1);

    assert_eq!(fs::read_to_string(s.data.join("settings.toml"))?, settings);
    assert_eq!(fs::read_to_string(s.working_dir().join(file))?, profile);
    s.assert_sentinel_intact();
    Ok(())
}

#[test]
fn compare_and_verify_errors_and_cancellation_match_exit_codes() -> io::Result<()> {
    let s = Sandbox::new()?;
    for i in 0..64 {
        fs::create_dir(s.source.join(format!("dir-{i}")))?;
    }
    let bad_dir = s.working_dir().join("bad-source");
    fs::create_dir_all(bad_dir.join("sub"))?;
    fs::write(bad_dir.join("sub/.gitignore"), [0xff])?;

    let replies = mcp_session(
        &mut s.command()?,
        &[
            call(
                "compare_folders",
                json!({"left":"source","right":"destination","timeout":0}),
            ),
            call(
                "verify_sync",
                json!({"left":"source","right":"destination","timeout":0}),
            ),
            call("compare_folders", json!({"left":"source"})),
            call(
                "verify_sync",
                json!({"left":"source","right":"destination","bogus":true}),
            ),
            call(
                "compare_folders",
                json!({"left":"missing-src","right":"destination"}),
            ),
            call("compare_folders", json!({"left":"source","right":"source"})),
            call(
                "verify_sync",
                json!({"left":"bad-source","right":"destination"}),
            ),
            (
                "cancel_call",
                json!({"name":"compare_folders","arguments":{"left":"source","right":"destination"}}),
            ),
            call(
                "compare_folders",
                json!({"left":"source","right":"destination"}),
            ),
        ],
    )?;

    assert_eq!(content(&replies[0], true)["code"], "cancelled");
    assert_eq!(content(&replies[1], true)["code"], "cancelled");
    assert_eq!(content(&replies[2], true)["code"], "invalid_arguments");
    assert_eq!(content(&replies[3], true)["code"], "invalid_arguments");
    assert_eq!(content(&replies[4], true)["code"], "path_unavailable");
    assert_eq!(content(&replies[5], true)["code"], "safety_check_failed");
    assert_eq!(content(&replies[6], true)["code"], "partial_completion");
    assert_eq!(replies[7]["result"], json!({}));
    assert_eq!(content(&replies[8], false)["total_rows"], 64);

    assert_eq!(
        cli(
            &s,
            &["compare", "source", "destination", "--timeout", "0"],
            8
        )?,
        *content(&replies[0], true)
    );
    assert_eq!(
        cli(
            &s,
            &["verify", "source", "destination", "--timeout", "0"],
            8
        )?,
        *content(&replies[1], true)
    );
    assert_eq!(
        cli(&s, &["compare", "missing-src", "destination"], 4)?,
        *content(&replies[4], true)
    );
    assert_eq!(
        cli(&s, &["compare", "source", "source"], 7)?,
        *content(&replies[5], true)
    );
    assert_eq!(
        cli(&s, &["verify", "bad-source", "destination"], 6)?,
        *content(&replies[6], true)
    );
    assert_eq!(
        cli(&s, &["compare", "source"], 2)?["code"],
        "invalid_arguments"
    );
    s.assert_sentinel_intact();
    Ok(())
}
