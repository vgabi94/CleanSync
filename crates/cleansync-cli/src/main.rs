//! Single entry point for the desktop, command-line and MCP interfaces.
#![cfg_attr(windows, windows_subsystem = "windows")]

mod inspection;
mod output;

use std::{fs::File, io, path::PathBuf, process::ExitCode};

use clap::{Parser, Subcommand, error::ErrorKind};
use cleansync_api::{ErrorCode, PortableState, SyncError};
use output::{Body, Format};
use tracing_subscriber::{filter::Targets, layer::SubscriberExt, util::SubscriberInitExt};

#[derive(Parser)]
#[command(
    name = "CleanSync",
    version,
    color = clap::ColorChoice::Never,
    about = "Launch the CleanSync desktop app or run a headless command."
)]
struct Args {
    /// Absolute path for settings and logs (default: .usrdata beside the executable).
    #[arg(long, global = true, value_name = "DIRECTORY")]
    data_dir: Option<PathBuf>,
    /// Emit one versioned JSON result, including on failure.
    #[arg(long, global = true)]
    json: bool,
    /// Emit one compact JSON record per line.
    #[arg(long, global = true)]
    jsonl: bool,
    /// Suppress normal text output. Machine results and errors remain available.
    #[arg(long, global = true)]
    quiet: bool,
    /// Disable color (plain text is already the default).
    #[arg(long, global = true)]
    no_color: bool,
    /// Run without a window or prompts. Requires a command.
    #[arg(long, global = true)]
    non_interactive: bool,
    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(Subcommand)]
enum Command {
    /// Show the CleanSync version without opening portable storage.
    Version,
    /// Print the JSON Schema for CLI results and the exit code mapping.
    Schema,
    /// Check portable startup, creating or migrating settings and opening the log.
    Doctor,
    /// Inspect a folder or TOML profile without modifying its contents.
    Scan(inspection::Scan),
    /// Compare two folders or a TOML profile without modifying either side.
    Compare(inspection::Compare),
    /// Verify content integrity between two folders or a TOML profile.
    Verify(inspection::Verify),
    /// Explain why a path is included or ignored.
    Explain(inspection::Explain),
    /// Build, inspect or approve an immutable sync plan without modifying folders.
    Plan(inspection::PlanCmd),
    /// Execute a stored sync plan after revalidation and approval checks.
    Apply(inspection::ApplyCmd),
    /// Plan and execute a synchronization in one command (uses the same safety checks).
    Sync(inspection::SyncCmd),
    /// List, inspect or cancel synchronization jobs.
    Jobs(inspection::JobsCmd),
    /// Manage saved portable TOML profiles.
    Profile(inspection::ProfileCmd),
    /// Inspect persisted synchronization history.
    History(inspection::HistoryCmd),
    /// Get or set portable application settings.
    Config(inspection::ConfigCmd),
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

    let args = match Args::try_parse() {
        Ok(args) => args,
        Err(error) => return parse_result(error),
    };
    let format = match output_format(
        args.json,
        args.jsonl,
        args.quiet,
        matches!(args.command, Some(Command::Mcp(_))),
    ) {
        Ok(format) => format,
        Err(status) => return status,
    };

    match args.command {
        Some(Command::Version) => return format.finish(Ok(Body::version())),
        Some(Command::Schema) => return format.finish(Ok(Body::schema())),
        None if args.json || args.jsonl || args.non_interactive || args.quiet || args.no_color => {
            return format.finish(Err(SyncError::new(
                ErrorCode::InvalidArguments,
                "A headless command is required. See cleansync --help.",
            )));
        }
        _ => {}
    }

    let (state, log) = match startup(args.data_dir) {
        Ok(opened) => opened,
        Err(error) => {
            if args.command.is_none() {
                let _ = cleansync_gui::run(Err(error.to_string()));
            }
            return format.finish(Err(error));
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
            cleansync_mcp::serve(state.root, state.settings.filter_options(None))
        }
        Some(
            command @ (Command::Scan(_)
            | Command::Compare(_)
            | Command::Verify(_)
            | Command::Explain(_)
            | Command::Plan(_)
            | Command::Apply(_)
            | Command::Sync(_)
            | Command::Jobs(_)
            | Command::Profile(_)
            | Command::History(_)
            | Command::Config(_)),
        ) => {
            return format.finish(inspection::run(
                command,
                state.root,
                state.settings.filter_options(None),
            ));
        }
        Some(Command::Doctor) => {
            tracing::info!("Checked portable startup");
            return format.finish(Body::doctor(&state));
        }
        Some(Command::Version | Command::Schema) => unreachable!("handled before startup"),
    };
    if let Err(error) = result {
        tracing::error!("{error}");
        return format.finish(Err(SyncError::new(
            ErrorCode::Unexpected,
            error.to_string(),
        )));
    }
    tracing::info!("Shutdown complete");
    ExitCode::SUCCESS
}

fn startup(data_dir: Option<PathBuf>) -> Result<(PortableState, File), SyncError> {
    let root = PortableState::resolve(data_dir).map_err(|error| {
        let code = if error.kind() == io::ErrorKind::InvalidInput {
            ErrorCode::InvalidArguments
        } else {
            ErrorCode::PathUnavailable
        };
        SyncError::new(code, error.to_string())
    })?;
    PortableState::open(root.clone()).map_err(|error| {
        let code = match error.kind() {
            io::ErrorKind::PermissionDenied | io::ErrorKind::ReadOnlyFilesystem => {
                ErrorCode::PermissionDenied
            }
            io::ErrorKind::InvalidData => ErrorCode::SafetyCheckFailed,
            _ => ErrorCode::PathUnavailable,
        };
        let advice = if code == ErrorCode::SafetyCheckFailed {
            "Check settings.toml before restarting."
        } else {
            "Use --data-dir with a writable absolute path."
        };
        SyncError::new(
            code,
            format!(
                "Cannot open portable data in {}. {error}. {advice}",
                root.display()
            ),
        )
    })
}

// Global flags may appear on opposite sides of the subcommand. Validate the
// combined selection before touching storage or starting a protocol session.
fn output_format(json: bool, jsonl: bool, quiet: bool, mcp: bool) -> Result<Format, ExitCode> {
    let invalid = |format: Format, message| {
        format.finish(Err(SyncError::new(ErrorCode::InvalidArguments, message)))
    };
    match (json, jsonl) {
        (true, _) | (_, true) if mcp => Err(invalid(
            Format::Text,
            "MCP reserves stdout for JSON-RPC. Remove --json or --jsonl.",
        )),
        (true, true) => Err(invalid(Format::Jsonl, "Choose either --json or --jsonl.")),
        (true, false) => Ok(Format::Json),
        (false, true) => Ok(Format::Jsonl),
        _ if quiet => Ok(Format::Quiet),
        _ => Ok(Format::Text),
    }
}

// Clap can stop before it reaches the format option (e.g. unknown-command --json).
// Honor that option for early help, version and syntax errors as well.
fn parse_result(error: clap::Error) -> ExitCode {
    let mut json = false;
    let mut jsonl = false;
    let mut quiet = false;
    let mut command = None;
    let mut args = std::env::args_os()
        .skip(1)
        .take_while(|arg| arg != "--")
        .peekable();
    while let Some(arg) = args.next() {
        match arg.to_str() {
            Some("--json") => json = true,
            Some("--jsonl") => jsonl = true,
            Some("--quiet") => quiet = true,
            Some("--data-dir") => {
                args.next_if(|path| !path.as_encoded_bytes().starts_with(b"-"));
            }
            Some(name) if !name.starts_with('-') && command.is_none() => command = Some(arg),
            _ => {}
        }
    }
    let format = match output_format(json, jsonl, quiet, command.is_some_and(|c| c == "mcp")) {
        Ok(format) => format,
        Err(status) => return status,
    };
    if matches!(format, Format::Text) {
        let _ = error.print();
        return ExitCode::from(error.exit_code() as u8);
    }
    format.finish(match error.kind() {
        ErrorKind::DisplayVersion => Ok(Body::version()),
        ErrorKind::DisplayHelp => Ok(Body::Help {
            text: error.to_string(),
        }),
        _ => Err(SyncError::new(
            ErrorCode::InvalidArguments,
            error.to_string().trim().to_owned(),
        )),
    })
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
