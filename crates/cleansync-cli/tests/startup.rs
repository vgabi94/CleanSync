mod support;

use std::fs;
use std::io;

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
