use std::{
    io::{self, Write},
    path::PathBuf,
};

use clap::Args;
use cleansync_api::{
    EntryKind, ErrorCode, Exclusion, FilterOptions, PairId, SyncError,
    inspection::{self, ExplainInput, Observation, Overrides, ScanInput, ScanResult},
};

use crate::{Command, output::Body};

#[derive(Args)]
struct Options {
    /// Ignore .gitignore files for this run. Git metadata stays protected.
    #[arg(long, conflicts_with = "gitignore")]
    no_gitignore: bool,
    /// Use .gitignore files even if disabled in settings or the profile.
    #[arg(long)]
    gitignore: bool,
    /// Add an include pattern. Repeat for more patterns.
    #[arg(long)]
    include: Vec<String>,
    /// Add an exclude pattern. Repeat for more patterns.
    #[arg(long)]
    exclude: Vec<String>,
    /// Cancel after this many seconds. Zero cancels immediately.
    #[arg(long, value_name = "SECONDS")]
    timeout: Option<u32>,
}

impl From<Options> for Overrides {
    fn from(value: Options) -> Self {
        Self {
            respect_gitignore: (value.gitignore || value.no_gitignore).then_some(value.gitignore),
            include: value.include,
            exclude: value.exclude,
            timeout: value.timeout,
        }
    }
}

#[derive(Args)]
pub struct Scan {
    /// Single folder to inspect.
    #[arg(required_unless_present = "profile", conflicts_with = "profile")]
    path: Option<PathBuf>,
    /// Read all pairs from a TOML file.
    #[arg(long, value_name = "FILE")]
    profile: Option<PathBuf>,
    /// Skip one profile pair by UUID. Repeat to skip more.
    #[arg(long, requires = "profile")]
    exclude_pair: Vec<PairId>,
    /// Print totals only (default).
    #[arg(long, conflicts_with = "limit")]
    summary: bool,
    /// Return up to 1–200 entries, including ignored paths.
    #[arg(long)]
    limit: Option<u16>,
    /// Continue a previous page using its next_cursor.
    #[arg(long, requires = "limit")]
    cursor: Option<String>,
    #[command(flatten)]
    options: Options,
}

#[derive(Args)]
pub struct Explain {
    /// Path within the selection. May be hypothetical.
    path: PathBuf,
    /// Selection directory for relative paths and anchored patterns.
    #[arg(long)]
    root: Option<PathBuf>,
    /// Treat a missing last component as a directory.
    #[arg(long)]
    directory: bool,
    #[command(flatten)]
    options: Options,
}

pub fn run(command: Command, options: FilterOptions) -> Result<Body, SyncError> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|e| SyncError::new(ErrorCode::Unexpected, e.to_string()))?;
    let stop = async {
        if tokio::signal::ctrl_c().await.is_err() {
            // A headless invocation may have no console.
            std::future::pending::<()>().await;
        }
    };
    match command {
        Command::Scan(scan) => {
            let input = ScanInput {
                path: scan.path,
                profile: scan.profile,
                exclude_pairs: scan.exclude_pair.into_iter().collect(),
                limit: scan.limit,
                cursor: scan.cursor,
                overrides: scan.options.into(),
            };
            runtime.block_on(inspection::run(
                input.overrides.timeout,
                stop,
                move |cancel| {
                    input
                        .execute(options, cancel)
                        .map(|result| Body::Scan { result })
                },
            ))
        }
        Command::Explain(explain) => {
            let input = ExplainInput {
                path: explain.path,
                root: explain.root,
                directory: explain.directory,
                overrides: explain.options.into(),
            };
            runtime.block_on(inspection::run(
                input.overrides.timeout,
                stop,
                move |cancel| {
                    input
                        .execute(options, cancel)
                        .map(|result| Body::Explain { result })
                },
            ))
        }
        _ => unreachable!("expected an inspection command"),
    }
}

pub fn reason(exclusion: &Exclusion) -> String {
    match exclusion {
        Exclusion::Rule {
            source,
            line,
            pattern,
        } => format!("{}:{line} {pattern}", source.display()),
        Exclusion::GitMetadata => "protected Git metadata".into(),
        Exclusion::Link => "link or junction".into(),
        Exclusion::NotIncluded => "no matching include pattern".into(),
    }
}

fn describe(observation: &Observation) -> String {
    match observation {
        Observation::Present {
            kind: EntryKind::Directory,
            ..
        } => "directory".into(),
        Observation::Present { size_bytes, .. } => format!("file ({size_bytes} bytes)"),
        Observation::Missing => "missing".into(),
        Observation::Excluded { exclusion } => format!("ignored ({})", reason(exclusion)),
    }
}

pub fn print_scan(out: &mut impl Write, result: &ScanResult) -> io::Result<()> {
    writeln!(
        out,
        "{} entries seen, {} ignored files, {} pruned directories, {} skipped links",
        result.entries_seen, result.ignored_files, result.pruned_directories, result.skipped_links
    )?;
    for root in &result.roots {
        if let Some(id) = root.pair_id {
            writeln!(out, "Pair {} ({} rows)", id, root.rows)?;
        }
        if let Some(exclusion) = &root.root_exclusion {
            writeln!(out, "Root ignored ({})", reason(exclusion))?;
        }
    }
    for item in &result.entries {
        if let Some(id) = item.pair_id {
            write!(out, "{}  ", id)?;
        }
        write!(
            out,
            "{}  {}",
            item.path.as_path().display(),
            describe(&item.left)
        )?;
        if let Some(right) = &item.right {
            write!(out, "  {}", describe(right))?;
        }
        writeln!(out)?;
    }
    if let Some(cursor) = &result.next_cursor {
        writeln!(out, "Next cursor: {cursor}")?;
    }
    Ok(())
}
