//! The CleanSync desktop app. Commands and the MCP server are in cleansync-cli.
#![cfg_attr(windows, windows_subsystem = "windows")]

use std::{path::PathBuf, process::ExitCode};

use clap::Parser;
use cleansync_api::PortableState;
use tracing_subscriber::{filter::Targets, layer::SubscriberExt, util::SubscriberInitExt};

#[derive(Parser)]
#[command(
    name = "CleanSync",
    version,
    color = clap::ColorChoice::Never,
    about = "Open the CleanSync desktop app.",
    after_help = "For commands and the MCP server, use cleansync-cli."
)]
struct Args {
    /// Absolute path for settings and logs (default: .usrdata beside the executable).
    #[arg(long, value_name = "DIRECTORY")]
    data_dir: Option<PathBuf>,
}

fn main() -> ExitCode {
    #[cfg(windows)]
    if std::env::args_os().len() > 1 {
        attach_console();
    }
    let args = match Args::try_parse() {
        Ok(args) => args,
        Err(error) => {
            let _ = error.print();
            if error.use_stderr() {
                eprintln!("\nFor commands and the MCP server, use cleansync-cli.");
            }
            return ExitCode::from(error.exit_code() as u8);
        }
    };
    let (state, log) = match PortableState::start(args.data_dir) {
        Ok(opened) => opened,
        Err(error) => {
            let _ = cleansync_gui::run(Err(error.to_string()));
            eprintln!("CleanSync: {error}");
            return ExitCode::FAILURE;
        }
    };
    tracing_subscriber::registry()
        .with(Targets::new().with_target("cleansync", tracing::Level::INFO))
        .with(
            tracing_subscriber::fmt::layer()
                .with_writer(log)
                .with_target(false),
        )
        .init();
    tracing::info!("Starting desktop");
    if let Err(error) = cleansync_gui::run(Ok(state)) {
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
    // avoids a console on double-click. Leave redirected output intact.
    unsafe {
        if GetStdHandle(STD_OUTPUT_HANDLE).is_null() && GetStdHandle(STD_ERROR_HANDLE).is_null() {
            AttachConsole(ATTACH_PARENT_PROCESS);
        }
    }
}
