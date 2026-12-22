mod support;

use std::{
    fs, io,
    process::{Command, Stdio},
};

use serde_json::{Value, json};
use support::Sandbox;

fn machine(command: &mut Command, status: i32) -> io::Result<Value> {
    let output = command.stdin(Stdio::null()).output()?;
    assert_eq!(output.status.code(), Some(status), "{command:?} {output:?}");
    assert!(output.stderr.is_empty(), "{output:?}");
    assert!(output.stdout.ends_with(b"\n"));
    assert!(!output.stdout.contains(&0x1b));
    if command.get_args().any(|arg| arg == "--jsonl") {
        assert_eq!(output.stdout.iter().filter(|&&b| b == b'\n').count(), 1);
    }
    let report: Value = serde_json::from_slice(&output.stdout)?;
    assert_eq!(report["schema_version"], 1);
    assert_eq!(report["success"], status == 0);
    assert_eq!(report["warnings"], json!([]));
    if status == 0 {
        assert_eq!(report["errors"], json!([]));
    } else {
        assert_eq!(report["kind"], "error");
        let errors = report["errors"].as_array().unwrap();
        assert_eq!(errors.len(), 1);
        assert!(errors[0]["message"].as_str().is_some_and(|s| !s.is_empty()));
        assert_eq!(errors[0]["location"], Value::Null);
    }
    Ok(report)
}

#[test]
fn cli_schema_snapshot_and_version_work_without_storage() -> io::Result<()> {
    let sandbox = Sandbox::new()?;
    let blocked = sandbox.source.join("file");
    fs::write(&blocked, "untouched")?;
    let command = || -> io::Result<Command> {
        let mut cmd = sandbox.command()?;
        cmd.arg("--data-dir").arg(&blocked);
        Ok(cmd)
    };
    let schema: Value = serde_json::from_str(include_str!("../../../schemas/cli-v1.json"))?;
    let codes = schema["x-cleansync-exit-codes"].as_object().unwrap();
    assert_eq!(codes["success"], 0);
    let errors = schema["$defs"]["ErrorCode"]["enum"].as_array().unwrap();
    assert_eq!(codes.len(), errors.len() + 1);
    for (index, error) in errors.iter().enumerate() {
        assert_eq!(codes[error.as_str().unwrap()], index + 1);
    }
    let raw = command()?.arg("schema").output()?;
    assert!(raw.status.success() && raw.stderr.is_empty());
    assert_eq!(serde_json::from_slice::<Value>(&raw.stdout)?, schema);
    for flag in ["--json", "--jsonl"] {
        let report = machine(command()?.args(["schema", flag]), 0)?;
        assert_eq!(report["kind"], "schema");
        assert_eq!(report["schema"], schema);
        let version = machine(command()?.args([flag, "version"]), 0)?;
        assert_eq!(version["kind"], "version");
        assert_eq!(version["version"], env!("CARGO_PKG_VERSION"));
        assert_eq!(machine(command()?.args(["--version", flag]), 0)?, version);
    }
    let help = machine(command()?.args(["--help", "--jsonl"]), 0)?;
    assert_eq!(help["kind"], "help");
    assert!(help["text"].as_str().unwrap().contains("doctor"));
    let quiet = command()?.args(["version", "--quiet"]).output()?;
    assert!(quiet.status.success() && quiet.stdout.is_empty() && quiet.stderr.is_empty());
    assert_eq!(fs::read_to_string(blocked)?, "untouched");
    assert!(!sandbox.data.join("settings.toml").exists());
    sandbox.assert_sentinel_intact();
    Ok(())
}

#[test]
fn doctor_checks_the_selected_portable_directory_with_closed_stdin() -> io::Result<()> {
    let sandbox = Sandbox::new()?;
    let alternate = sandbox.working_dir().join("Portable 文書");
    fs::create_dir(&alternate)?;
    fs::write(
        alternate.join("settings.toml"),
        "check_for_updates_on_startup = false\n",
    )?;
    let report = machine(
        sandbox
            .command()?
            .args([
                "--no-color",
                "doctor",
                "--jsonl",
                "--non-interactive",
                "--quiet",
                "--data-dir",
            ])
            .arg(&alternate),
        0,
    )?;
    assert_eq!(report["kind"], "doctor");
    assert_eq!(report["data_dir"], json!(alternate));
    assert_eq!(report["settings_schema_version"], 1);
    assert_eq!(report["check_for_updates_on_startup"], false);
    assert_eq!(report["os"], std::env::consts::OS);
    assert_eq!(report["arch"], std::env::consts::ARCH);
    assert!(alternate.join("logs/cleansync.log").is_file());
    assert!(!sandbox.data.join("settings.toml").exists());
    assert!(!sandbox.working_dir().join(".usrdata").exists());
    for path in [&sandbox.source, &sandbox.destination] {
        assert!(path.read_dir()?.next().is_none());
    }
    sandbox.assert_sentinel_intact();
    Ok(())
}

#[test]
fn structured_errors_match_exit_codes_and_preserve_invalid_settings() -> io::Result<()> {
    let sandbox = Sandbox::new()?;
    for args in [
        &["bad-command", "--json"][..],
        &["--jsonl", "doctor", "--bad-option"],
        &["--json", "doctor", "--jsonl"],
        &["--jsonl", "--non-interactive"],
        &["doctor", "--json", "--data-dir", "relative"],
        &["--json", "--data-dir"],
    ] {
        let report = machine(sandbox.command()?.args(args), 2)?;
        assert_eq!(report["errors"][0]["code"], "invalid_arguments");
    }
    assert!(!sandbox.data.join("settings.toml").exists());
    let blocked = sandbox.destination.join("keep.txt");
    fs::write(&blocked, "original")?;
    let report = machine(
        sandbox
            .command()?
            .args(["doctor", "--jsonl", "--data-dir"])
            .arg(&blocked),
        4,
    )?;
    assert_eq!(report["errors"][0]["code"], "path_unavailable");
    assert_eq!(fs::read_to_string(&blocked)?, "original");

    let settings = sandbox.data.join("settings.toml");
    let malformed = "note = \"private test text\" ???";
    fs::write(&settings, malformed)?;
    let report = machine(sandbox.command()?.args(["doctor", "--jsonl"]), 7)?;
    assert!(!report.to_string().contains("private test text"));
    assert_eq!(fs::read_to_string(&settings)?, malformed);
    fs::write(&settings, "schema_version = 99")?;
    let report = machine(sandbox.command()?.args(["doctor", "--json"]), 7)?;
    assert_eq!(report["errors"][0]["code"], "safety_check_failed");
    assert_eq!(fs::read_to_string(&settings)?, "schema_version = 99");

    fs::write(&settings, "schema_version = 0")?;
    let original = fs::metadata(&settings)?.permissions();
    let mut readonly = original.clone();
    readonly.set_readonly(true);
    fs::set_permissions(&settings, readonly)?;
    let report = machine(sandbox.command()?.args(["doctor", "--jsonl"]), 3);
    fs::set_permissions(&settings, original)?;
    assert_eq!(report?["errors"][0]["code"], "permission_denied");
    assert_eq!(fs::read_to_string(settings)?, "schema_version = 0");
    sandbox.assert_sentinel_intact();
    Ok(())
}

#[test]
fn mcp_rejects_cli_format_flags_without_writing_stdout() -> io::Result<()> {
    let sandbox = Sandbox::new()?;
    for args in [["--json", "mcp", "serve"], ["mcp", "serve", "--jsonl"]] {
        let output = sandbox.command()?.args(args).output()?;
        assert_eq!(output.status.code(), Some(2));
        assert!(output.stdout.is_empty());
        assert!(String::from_utf8_lossy(&output.stderr).contains("JSON-RPC"));
    }
    assert!(!sandbox.data.join("settings.toml").exists());
    sandbox.assert_sentinel_intact();
    Ok(())
}
