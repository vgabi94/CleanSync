//! The desktop executable, without opening a window.

use std::process::{Command, Output};

fn run(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_cleansync"))
        .args(args)
        .output()
        .unwrap()
}

#[test]
fn reports_its_version_and_points_commands_to_the_cli() {
    // The updater relies on this to check a new executable.
    let version = run(&["--version"]);
    assert!(version.status.success());
    assert_eq!(
        String::from_utf8_lossy(&version.stdout).trim(),
        concat!("CleanSync ", env!("CARGO_PKG_VERSION"))
    );
    for args in [&["sync", "a", "b"][..], &["mcp", "serve"], &["--json"]] {
        let output = run(args);
        assert_eq!(output.status.code(), Some(2), "{output:?}");
        assert!(output.stdout.is_empty());
        assert!(String::from_utf8_lossy(&output.stderr).contains("use cleansync-cli"));
    }
}
