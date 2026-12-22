#[path = "support/mcp.rs"]
mod mcp;
mod support;

use std::{fs, io, process::Stdio};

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
        assert_eq!(response["kind"], args[0]);
        assert_eq!(response["result"]["schema_version"], 1);
        Ok(response["result"].clone())
    } else {
        assert_eq!(response["kind"], "error");
        Ok(response["errors"][0].clone())
    }
}

fn call(name: &str, arguments: Value) -> (&'static str, Value) {
    ("tools/call", json!({"name":name, "arguments":arguments}))
}

fn content(reply: &Value, error: bool) -> &Value {
    let result = &reply["result"];
    assert_eq!(result["isError"], error, "{reply}");
    let parsed: Value =
        serde_json::from_str(result["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(parsed, result["structuredContent"]);
    &result["structuredContent"]
}

#[test]
fn cli_and_mcp_share_scan_and_explanation_rules() -> io::Result<()> {
    let s = Sandbox::new()?;
    fs::create_dir(s.source.join("cache"))?;
    fs::create_dir(s.source.join("src"))?;
    fs::write(s.source.join(".gitignore"), "# test\ncache/\n*.tmp\n")?;
    fs::write(s.source.join("cache/private"), "hidden")?;
    fs::write(s.source.join("src/.gitignore"), "!keep.tmp\n")?;
    fs::write(s.source.join("src/keep.tmp"), "keep")?;
    fs::write(s.source.join("src/文書.tmp"), "ignored")?;
    let calls = [
        call("scan_folder", json!({"path":"source"})),
        call("scan_folder", json!({"path":"source","limit":20})),
        call(
            "explain_ignore",
            json!({"root":"source","path":"cache/private"}),
        ),
        call(
            "explain_ignore",
            json!({"root":"source","path":"src/keep.tmp"}),
        ),
        call(
            "explain_ignore",
            json!({"root":"source","path":"src/文書.tmp"}),
        ),
        call(
            "scan_folder",
            json!({"path":"source","respect_gitignore":false,"limit":20,"include":["*.tmp"],"exclude":["# skip","","keep.tmp"]}),
        ),
        call(
            "explain_ignore",
            json!({"root":"source","path":"src/keep.tmp","respect_gitignore":false,"include":["*.tmp"],"exclude":["# skip","","keep.tmp"]}),
        ),
    ];
    let replies = mcp_session(&mut s.command()?, &calls)?;
    let args: &[&[&str]] = &[
        &["scan", "source", "--summary"],
        &["scan", "source", "--limit", "20"],
        &["explain", "cache/private", "--root", "source"],
        &["explain", "src/keep.tmp", "--root", "source"],
        &["explain", "src/文書.tmp", "--root", "source"],
        &[
            "scan",
            "source",
            "--no-gitignore",
            "--limit",
            "20",
            "--include",
            "*.tmp",
            "--exclude",
            "# skip",
            "--exclude",
            "",
            "--exclude",
            "keep.tmp",
        ],
        &[
            "explain",
            "src/keep.tmp",
            "--root",
            "source",
            "--no-gitignore",
            "--include",
            "*.tmp",
            "--exclude",
            "# skip",
            "--exclude",
            "",
            "--exclude",
            "keep.tmp",
        ],
    ];
    for (reply, args) in replies.iter().zip(args) {
        assert_eq!(*content(reply, false), cli(&s, args, 0)?);
    }
    let results: Vec<_> = replies.iter().map(|reply| content(reply, false)).collect();
    assert_eq!(results[0]["entries"], json!([]));
    assert_eq!(results[0]["entries_seen"], 6);
    assert_eq!(results[0]["pruned_directories"], 1);
    assert_eq!(results[0]["ignored_files"], 1);
    assert_eq!(results[1]["entries"][1]["path"], "cache");
    assert_eq!(
        results[1]["entries"][1]["left"]["exclusion"],
        results[2]["exclusion"]
    );
    assert_eq!(results[2]["exclusion"]["line"], 2);
    assert_eq!(results[3]["ignored"], false);
    assert_eq!(results[4]["exclusion"]["pattern"], "*.tmp");
    assert_eq!(results[5]["entries_seen"], 7);
    assert_eq!(
        results[5]["entries"][2]["left"]["exclusion"]["reason"],
        "not_included"
    );
    assert_eq!(
        results[6]["exclusion"],
        json!({"reason":"rule","source":"filters.exclude","pattern":"keep.tmp","line":3})
    );
    let direct = cli(&s, &["explain", "./source/cache/private"], 0)?;
    assert_eq!(direct["exclusion"], results[2]["exclusion"]);
    assert_eq!(fs::read(s.source.join("cache/private"))?, b"hidden");
    s.assert_sentinel_intact();
    Ok(())
}

#[test]
fn profile_scan_keeps_ids_skips_offline_pairs_and_preserves_settings() -> io::Result<()> {
    let s = Sandbox::new()?;
    let settings = "schema_version = 1\nrespect_gitignore = false\n";
    fs::write(s.data.join("settings.toml"), settings)?;
    let first = "1276fb05-7834-45e6-bd5b-e628337ba801";
    let second = "7eb39824-6c47-4b79-9d7d-6a71cb8d0402";
    let offline = "37419a45-d7b8-4988-a722-ac9e9870d7fa";
    let profile = format!(
        r#"
name = "portable"
[[folders]]
id = "{first}"
left = "../source"
right = "../destination"
[[folders]]
id = "{second}"
left = "../source"
right = "../missing"
[[folders]]
id = "{offline}"
left = "../offline"
right = "../backup"
[filters]
respect_gitignore = true
"#
    );
    let configs = s.working_dir().join("profiles");
    fs::create_dir(&configs)?;
    let file = "profiles/test.toml";
    fs::write(s.working_dir().join(file), &profile)?;
    fs::write(s.source.join(".gitignore"), "*.tmp\n")?;
    fs::write(s.source.join("file"), "text")?;
    fs::write(s.destination.join("destination.tmp"), "keep")?;
    let replies = mcp_session(
        &mut s.command()?,
        &[
            call(
                "scan_folder",
                json!({"profile":file,"exclude_pairs":[offline],"limit":10}),
            ),
            call(
                "scan_folder",
                json!({"profile":file,"exclude_pairs":[offline],"limit":10,"respect_gitignore":false}),
            ),
            call("scan_folder", json!({"path":"source"})),
        ],
    )?;
    let args = [
        "scan",
        "--profile",
        file,
        "--exclude-pair",
        offline,
        "--limit",
        "10",
    ];
    let result = cli(&s, &args, 0)?;
    assert_eq!(*content(&replies[0], false), result);
    assert_eq!(result["roots"][1]["destination_exists"], false);
    assert_eq!(result["entries"][1]["right"]["status"], "excluded");
    assert_eq!(result["entries"][2]["path"], "file");
    assert_eq!(result["entries"][2]["pair_id"], first);
    assert_eq!(result["entries"][4]["path"], "file");
    assert_eq!(result["entries"][4]["pair_id"], second);
    let mut args = args.to_vec();
    args.push("--no-gitignore");
    assert_eq!(*content(&replies[1], false), cli(&s, &args, 0)?);
    assert_eq!(content(&replies[1], false)["ignored_files"], 0);
    assert_eq!(content(&replies[2], false)["respect_gitignore"], false);
    assert_eq!(
        cli(&s, &["scan", "source", "--gitignore"], 0)?["respect_gitignore"],
        true
    );
    assert_eq!(fs::read_to_string(s.data.join("settings.toml"))?, settings);
    assert_eq!(fs::read_to_string(s.working_dir().join(file))?, profile);
    assert!(!s.working_dir().join("missing").exists());
    assert_eq!(fs::read(s.destination.join("destination.tmp"))?, b"keep");
    s.assert_sentinel_intact();
    Ok(())
}

#[test]
fn scan_pages_are_bounded_and_can_resume_across_interfaces() -> io::Result<()> {
    let s = Sandbox::new()?;
    for i in 0..205 {
        fs::write(s.source.join(format!("{i:03}.txt")), b"")?;
    }
    let first = cli(&s, &["scan", "source", "--limit", "200"], 0)?;
    assert_eq!(first["entries"].as_array().unwrap().len(), 200);
    let cursor = first["next_cursor"].as_str().unwrap();
    let replies = mcp_session(
        &mut s.command()?,
        &[
            call(
                "scan_folder",
                json!({"path":"source","limit":20,"cursor":cursor}),
            ),
            call("scan_folder", json!({"path":"source","limit":201})),
            call("scan_folder", json!({"path":"source","limit":0})),
            call("scan_folder", json!({"path":"source","cursor":cursor})),
            call(
                "scan_folder",
                json!({"path":"source","limit":20,"cursor":"bogus"}),
            ),
        ],
    )?;
    let last = content(&replies[0], false);
    assert_eq!(last["entries"].as_array().unwrap().len(), 5);
    assert_eq!(last["entries"][0]["path"], "200.txt");
    assert_eq!(last["next_cursor"], Value::Null);
    for reply in &replies[1..] {
        assert_eq!(content(reply, true)["code"], "invalid_arguments");
    }
    fs::write(s.source.join("000.txt"), "changed")?;
    let error = cli(
        &s,
        &["scan", "source", "--limit", "200", "--cursor", cursor],
        2,
    )?;
    assert!(error["message"].as_str().unwrap().contains("stale"));
    s.assert_sentinel_intact();
    Ok(())
}

#[test]
fn protected_roots_and_partial_scans_are_distinct() -> io::Result<()> {
    let s = Sandbox::new()?;
    fs::create_dir(s.source.join(".git"))?;
    fs::create_dir(s.source.join("cache"))?;
    fs::create_dir(s.source.join("src"))?;
    fs::write(s.source.join(".gitignore"), "cache/\nfuture/\n")?;
    fs::write(s.source.join("src/.gitignore"), [0xff])?;
    let replies = mcp_session(
        &mut s.command()?,
        &[
            call("scan_folder", json!({"path":"source/cache"})),
            call(
                "explain_ignore",
                json!({"root":"source","path":"future","directory":true}),
            ),
            call("scan_folder", json!({"path":"source","limit":5})),
        ],
    )?;
    let protected = cli(&s, &["scan", "source/cache"], 0)?;
    assert_eq!(*content(&replies[0], false), protected);
    assert_eq!(protected["roots"][0]["root_exclusion"]["pattern"], "cache/");
    assert_eq!(protected["entries_seen"], 0);
    let future = cli(
        &s,
        &["explain", "future", "--root", "source", "--directory"],
        0,
    )?;
    assert_eq!(*content(&replies[1], false), future);
    assert_eq!(future["exclusion"]["pattern"], "future/");
    let partial = cli(&s, &["scan", "source", "--limit", "5"], 6)?;
    assert_eq!(*content(&replies[2], true), partial);
    assert_eq!(partial["code"], "partial_completion");
    assert_eq!(fs::read(s.source.join("src/.gitignore"))?, [0xff]);
    s.assert_sentinel_intact();
    Ok(())
}

#[test]
fn cancellation_and_invalid_requests_leave_mcp_usable() -> io::Result<()> {
    let s = Sandbox::new()?;
    for i in 0..128 {
        fs::create_dir(s.source.join(format!("dir-{i}")))?;
    }
    let replies = mcp_session(
        &mut s.command()?,
        &[
            call("scan_folder", json!({"path":"source","timeout":0})),
            call(
                "explain_ignore",
                json!({"root":"source","path":"file","timeout":0}),
            ),
            call("scan_folder", json!({"path":"source","bogus":true})),
            call("scan_folder", json!({"path":"source","profile":"bad"})),
            call(
                "explain_ignore",
                json!({"path":"../sentinel","root":"source"}),
            ),
            call("scan_folder", json!({"path":"missing"})),
            call("scan_folder", json!({"path":"source"})),
            (
                "cancel_call",
                json!({"name":"scan_folder","arguments":{"path":"source"}}),
            ),
        ],
    )?;
    assert_eq!(replies[7]["result"], json!({}));
    for reply in &replies[..2] {
        assert_eq!(content(reply, true)["code"], "cancelled");
    }
    for reply in &replies[2..5] {
        assert_eq!(content(reply, true)["code"], "invalid_arguments");
    }
    assert_eq!(content(&replies[5], true)["code"], "path_unavailable");
    assert_eq!(content(&replies[6], false)["total_rows"], 128);
    assert_eq!(
        cli(&s, &["scan", "source", "--timeout", "0"], 8)?,
        *content(&replies[0], true)
    );
    assert_eq!(
        cli(&s, &["explain", "source/file", "--timeout", "0"], 8)?,
        *content(&replies[1], true)
    );
    assert_eq!(
        cli(&s, &["scan", "missing"], 4)?,
        *content(&replies[5], true)
    );
    assert_eq!(
        cli(&s, &["scan", "source", "--limit", "201"], 2)?["code"],
        "invalid_arguments"
    );
    let err = cli(
        &s,
        &[
            "explain",
            "source/file",
            "--exclude",
            "*.tmp",
            "--exclude",
            "[bad",
        ],
        2,
    )?;
    assert!(err["message"].as_str().unwrap().contains("line 2"));
    s.assert_sentinel_intact();
    Ok(())
}
