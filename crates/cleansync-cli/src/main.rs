//! Single entry point for the desktop, command-line and MCP interfaces.

use std::{env, process::ExitCode};

fn main() -> ExitCode {
    let mut args = env::args_os().skip(1);
    if args.next().is_some_and(|arg| arg == "--version") && args.next().is_none() {
        println!("CleanSync {}", env!("CARGO_PKG_VERSION"));
        return ExitCode::SUCCESS;
    }

    eprintln!("This development build only supports cleansync --version.");
    ExitCode::from(2)
}
