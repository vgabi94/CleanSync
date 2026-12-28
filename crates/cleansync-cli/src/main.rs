//! Entry point for the command-line and MCP interfaces. The desktop app is a
//! separate executable in cleansync-gui.

mod inspection;
mod output;

use std::{path::PathBuf, process::ExitCode};

use clap::{Parser, Subcommand, error::ErrorKind};
use cleansync_api::{ErrorCode, PortableState, SyncError};
use output::{Body, Format};
use tracing_subscriber::{filter::Targets, layer::SubscriberExt, util::SubscriberInitExt};

#[derive(Parser)]
#[command(
    name = "CleanSync",
    version,
    color = clap::ColorChoice::Never,
    about = "Run CleanSync commands and the MCP server. The desktop app is cleansync."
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
    /// Never prompt. Commands already run without a window.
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
        None => {
            return format.finish(Err(SyncError::new(
                ErrorCode::InvalidArguments,
                "A command is required. See cleansync-cli --help.",
            )));
        }
        _ => {}
    }

    let startup = if matches!(args.command, Some(Command::Config(_))) {
        PortableState::start_for_config
    } else {
        PortableState::start
    };
    let (state, log) = match startup(args.data_dir) {
        Ok(opened) => opened,
        Err(error) => return format.finish(Err(error)),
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

    let options = state.filter_options();
    let result: Result<(), Box<dyn std::error::Error>> = match args.command {
        Some(Command::Mcp(Mcp::Serve)) => {
            tracing::info!("Starting MCP stdio");
            cleansync_mcp::serve(state.root, options)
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
            return format.finish(inspection::run(command, state, options));
        }
        Some(Command::Doctor) => {
            tracing::info!("Checked portable startup");
            return format.finish(Body::doctor(&state));
        }
        None | Some(Command::Version | Command::Schema) => unreachable!("handled before startup"),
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mcp_requires_serve() {
        assert!(Args::try_parse_from(["cleansync-cli", "mcp"]).is_err());
        assert!(matches!(
            Args::try_parse_from(["cleansync-cli", "mcp", "serve"])
                .unwrap()
                .command,
            Some(Command::Mcp(Mcp::Serve))
        ));
    }
}
