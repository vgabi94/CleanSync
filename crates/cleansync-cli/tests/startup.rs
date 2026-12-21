mod support;

use std::{
    fs,
    io::{self, BufRead, BufReader, Write},
    process::{Command, Stdio},
    sync::mpsc,
    thread,
    time::{Duration, Instant},
};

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
    handshake(&mut command)?;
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
    handshake(sandbox.command()?.arg("--data-dir").arg(&alternate))?;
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

// Keep stdin open until each response arrives, so buffering until EOF fails this test.
fn handshake(command: &mut Command) -> io::Result<()> {
    let mut child = command
        .args(["mcp", "serve"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    let mut input = child.stdin.take().unwrap();
    let stdout = child.stdout.take().unwrap();
    let (send, receive) = mpsc::channel();
    let reader = thread::spawn(move || {
        for line in BufReader::new(stdout).lines() {
            if send.send(line).is_err() {
                break;
            }
        }
    });
    let deadline = Instant::now() + Duration::from_secs(15);
    let response = || -> io::Result<Value> {
        let line = receive
            .recv_timeout(deadline.saturating_duration_since(Instant::now()))
            .map_err(io::Error::other)??;
        Ok(serde_json::from_str(&line)?)
    };
    let exchange = (|| -> io::Result<_> {
        writeln!(
            input,
            "{}",
            json!({
                "jsonrpc":"2.0", "id":1, "method":"initialize",
                "params":{"protocolVersion":"2025-11-25","capabilities":{},
                          "clientInfo":{"name":"startup-test","version":"1"}}
            })
        )?;
        let init = response()?;
        writeln!(
            input,
            "{}",
            json!({"jsonrpc":"2.0","method":"notifications/initialized"})
        )?;
        writeln!(input, "{}", json!({"jsonrpc":"2.0","id":2,"method":"ping"}))?;
        Ok((init, response()?))
    })();
    drop(input);
    while child.try_wait()?.is_none() {
        if Instant::now() >= deadline {
            child.kill()?;
            child.wait()?;
            panic!("MCP process failed to exit on EOF");
        }
        thread::sleep(Duration::from_millis(10));
    }
    let output = child.wait_with_output()?;
    reader.join().unwrap();
    assert!(
        output.status.success() && output.stderr.is_empty(),
        "{output:?}"
    );
    let (init, ping) = exchange?;
    assert_eq!(init["id"], 1);
    assert_eq!(init["jsonrpc"], "2.0");
    assert_eq!(init["result"]["protocolVersion"], "2025-11-25");
    assert_eq!(init["result"]["serverInfo"]["name"], "cleansync");
    assert_eq!(
        init["result"]["serverInfo"]["version"],
        env!("CARGO_PKG_VERSION")
    );
    assert_eq!(init["result"]["capabilities"], json!({}));
    assert_eq!(ping, json!({"jsonrpc":"2.0","id":2,"result":{}}));
    assert!(receive.try_recv().is_err(), "unexpected stdout after ping");
    Ok(())
}
