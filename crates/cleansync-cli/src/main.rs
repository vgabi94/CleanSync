//! Single entry point for the desktop, command-line and MCP interfaces.
#![cfg_attr(windows, windows_subsystem = "windows")]

use std::{io, path::PathBuf, process::ExitCode};

use clap::{Parser, Subcommand};
use cleansync_api::PortableState;
use tracing_subscriber::{filter::Targets, layer::SubscriberExt, util::SubscriberInitExt};

#[derive(Parser)]
#[command(
    name = "CleanSync",
    version,
    about = "Launch the CleanSync desktop app or run a headless command."
)]
struct Args {
    /// Absolute path for settings and logs (default: .usrdata beside the executable).
    #[arg(long, global = true, value_name = "DIRECTORY")]
    data_dir: Option<PathBuf>,
    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(Subcommand)]
enum Command {
    /// Connect an AI client using the Model Context Protocol.
    #[command(subcommand)]
    Mcp(Mcp),
}

#[derive(Subcommand)]
enum Mcp {
    /// Serve MCP over standard input and output until the client disconnects.
    Serve,
}

fn main() -> ExitCode {
    #[cfg(windows)]
    if std::env::args_os().len() > 1 {
        attach_console();
    }

    // clap handles help, version and syntax errors before any disk access.
    let args = Args::parse();
    let root = match PortableState::resolve(args.data_dir) {
        Ok(root) => root,
        Err(e) => {
            eprintln!("CleanSync: {e}");
            return ExitCode::from(if e.kind() == io::ErrorKind::InvalidInput {
                2
            } else {
                4
            });
        }
    };
    let startup = PortableState::open(root.clone()).map_err(|error| {
        let code = match error.kind() {
            io::ErrorKind::PermissionDenied | io::ErrorKind::ReadOnlyFilesystem => 3,
            io::ErrorKind::InvalidData => 7,
            _ => 4,
        };
        let advice = if code == 7 {
            "Check settings.toml before restarting."
        } else {
            "Use --data-dir with a writable absolute path."
        };
        (
            code,
            format!(
                "Cannot open portable data in {}. {error}. {advice}",
                root.display()
            ),
        )
    });
    let (state, log) = match startup {
        Ok(opened) => opened,
        Err((code, message)) => {
            eprintln!("CleanSync: {message}");
            if args.command.is_none() {
                let _ = cleansync_gui::run(Err(message));
            }
            return ExitCode::from(code);
        }
    };
    // Keep client-supplied MCP initialization metadata out of the startup log.
    tracing_subscriber::registry()
        .with(Targets::new().with_target("cleansync", tracing::Level::INFO))
        .with(
            tracing_subscriber::fmt::layer()
                .with_writer(log)
                .with_target(false),
        )
        .init();

    let result: Result<(), Box<dyn std::error::Error>> = match args.command {
        None => {
            tracing::info!("Starting desktop");
            cleansync_gui::run(Ok(state)).map_err(Into::into)
        }
        Some(Command::Mcp(Mcp::Serve)) => {
            tracing::info!("Starting MCP stdio");
            cleansync_mcp::serve()
        }
    };
    if let Err(error) = result {
        tracing::error!("{error}");
        eprintln!("CleanSync: {error}");
        return ExitCode::FAILURE;
    }
    tracing::info!("Shutdown complete");
    ExitCode::SUCCESS
}

#[cfg(windows)]
fn attach_console() {
    use windows_sys::Win32::System::Console::{
        ATTACH_PARENT_PROCESS, AttachConsole, GetStdHandle, STD_ERROR_HANDLE, STD_OUTPUT_HANDLE,
    };
    // SAFETY: These calls take only predefined constants. The GUI subsystem
    // avoids a console on double-click. Leave redirected CLI and MCP pipes intact.
    unsafe {
        if GetStdHandle(STD_OUTPUT_HANDLE).is_null() && GetStdHandle(STD_ERROR_HANDLE).is_null() {
            AttachConsole(ATTACH_PARENT_PROCESS);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn desktop_is_the_default_and_mcp_requires_serve() {
        assert!(
            Args::try_parse_from(["cleansync"])
                .unwrap()
                .command
                .is_none()
        );
        assert!(Args::try_parse_from(["cleansync", "mcp"]).is_err());
        assert!(matches!(
            Args::try_parse_from(["cleansync", "mcp", "serve"])
                .unwrap()
                .command,
            Some(Command::Mcp(Mcp::Serve))
        ));
    }
}
