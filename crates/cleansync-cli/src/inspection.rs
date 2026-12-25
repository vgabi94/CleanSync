use std::{
    io::{self, Write},
    path::PathBuf,
};

use clap::{Args, Subcommand, ValueEnum};
use cleansync_api::{
    Action, BypassScope, Comparison, ConflictReason, CopyConcurrency, DeletionPolicy, Difference,
    EntryKind, ErrorCode, Exclusion, FileBypass, FilterOptions, PairId, PortableState,
    ProfileStore, RelativePath, SCHEMA_VERSION, Side, SyncError, SyncMode,
    inspection::{
        self, ActionFilter, ActionOverride, ApplyPlanInput, BypassInput, CancelJobInput,
        CompareFilter, CompareInput, CompareItem, CompareResult, ComparisonCounts, ConfigResult,
        CreatePlanInput, ExecutionResult, ExplainInput, GetPlanInput, GetProfileInput,
        GetSyncHistoryInput, JobStatusInput, JobStatusResult, JobsListInput, JobsListResult,
        ListChangesInput, ListProfilesInput, Observation, Overrides, PlanChangesResult,
        PlanSummary, ProfileDeletedResult, ProfileDetailResult, ProfileListResult,
        ResolutionChoice, SaveProfileInput, ScanInput, ScanResult, SyncHistoryResult, SyncInput,
        VerifyInput, VerifyMethod, VerifyResult, approve_plan_cli, create_profile_cli,
        resolve_plan_cli,
    },
    validate_copy_concurrency,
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
    /// Bypass one matched ignore rule for a single file (JSON object or PATH::RULE_SOURCE::PATTERN).
    #[arg(long, value_name = "SPEC")]
    bypass: Vec<String>,
    /// Cancel after this many seconds. Zero cancels immediately.
    #[arg(long, value_name = "SECONDS")]
    timeout: Option<u32>,
}

fn parse_bypass_spec(raw: &str) -> Result<BypassInput, SyncError> {
    let trimmed = raw.trim();
    if trimmed.starts_with('{') {
        return serde_json::from_str::<BypassInput>(trimmed).map_err(|e| {
            SyncError::new(
                ErrorCode::InvalidArguments,
                format!("Invalid --bypass JSON specification: {e}"),
            )
        });
    }
    let parts: Vec<&str> = trimmed.split("::").collect();
    match parts.as_slice() {
        [path, rule_source, pattern] => Ok(BypassInput {
            pair_id: None,
            path: RelativePath::try_from((*path).to_owned())
                .map_err(|e| SyncError::new(ErrorCode::InvalidArguments, e))?,
            rule_source: (*rule_source).to_owned(),
            side: Side::Left,
            pattern: (*pattern).to_owned(),
            scope: BypassScope::Path,
        }),
        [path, rule_source, pattern, "rule"] => Ok(BypassInput {
            pair_id: None,
            path: RelativePath::try_from((*path).to_owned())
                .map_err(|e| SyncError::new(ErrorCode::InvalidArguments, e))?,
            rule_source: (*rule_source).to_owned(),
            side: Side::Left,
            pattern: (*pattern).to_owned(),
            scope: BypassScope::Rule,
        }),
        [pair, path, rule_source, pattern] => {
            let pair_id = pair.parse::<PairId>().map_err(|e| {
                SyncError::new(
                    ErrorCode::InvalidArguments,
                    format!("Invalid pair UUID in --bypass: {e}"),
                )
            })?;
            Ok(BypassInput {
                pair_id: Some(pair_id),
                path: RelativePath::try_from((*path).to_owned())
                    .map_err(|e| SyncError::new(ErrorCode::InvalidArguments, e))?,
                rule_source: (*rule_source).to_owned(),
                side: Side::Left,
                pattern: (*pattern).to_owned(),
                scope: BypassScope::Path,
            })
        }
        [pair, side, path, rule_source, pattern] => {
            let pair_id = pair.parse::<PairId>().map_err(|e| {
                SyncError::new(
                    ErrorCode::InvalidArguments,
                    format!("Invalid pair UUID in --bypass: {e}"),
                )
            })?;
            let side = match *side {
                "left" => Side::Left,
                "right" => Side::Right,
                other => {
                    return Err(SyncError::new(
                        ErrorCode::InvalidArguments,
                        format!("Invalid side \"{other}\" in --bypass (expected left or right)"),
                    ));
                }
            };
            Ok(BypassInput {
                pair_id: Some(pair_id),
                path: RelativePath::try_from((*path).to_owned())
                    .map_err(|e| SyncError::new(ErrorCode::InvalidArguments, e))?,
                rule_source: (*rule_source).to_owned(),
                side,
                pattern: (*pattern).to_owned(),
                scope: BypassScope::Path,
            })
        }
        _ => Err(SyncError::new(
            ErrorCode::InvalidArguments,
            "Invalid --bypass syntax. Expected JSON or PATH::RULE_SOURCE::PATTERN (optionally prefixed with PAIR_ID:: or PAIR_ID::SIDE::).",
        )),
    }
}

impl TryFrom<Options> for Overrides {
    type Error = SyncError;

    fn try_from(value: Options) -> Result<Self, Self::Error> {
        let bypass = value
            .bypass
            .iter()
            .map(|spec| parse_bypass_spec(spec))
            .collect::<Result<Vec<_>, _>>()?;
        Ok(Self {
            respect_gitignore: (value.gitignore || value.no_gitignore).then_some(value.gitignore),
            include: value.include,
            exclude: value.exclude,
            bypass,
            timeout: value.timeout,
        })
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

#[derive(Clone, Copy, ValueEnum)]
enum CliComparison {
    #[value(alias = "time_and_size")]
    TimeAndSize,
    #[value(alias = "size_only")]
    SizeOnly,
    Blake3,
    #[value(alias = "byte_by_byte")]
    ByteByByte,
}

impl From<CliComparison> for Comparison {
    fn from(value: CliComparison) -> Self {
        match value {
            CliComparison::TimeAndSize => Self::TimeAndSize,
            CliComparison::SizeOnly => Self::SizeOnly,
            CliComparison::Blake3 => Self::Blake3,
            CliComparison::ByteByByte => Self::ByteByByte,
        }
    }
}

#[derive(Clone, Copy, ValueEnum)]
enum CliVerifyMethod {
    Blake3,
    #[value(alias = "byte_by_byte")]
    ByteByByte,
}

impl From<CliVerifyMethod> for VerifyMethod {
    fn from(value: CliVerifyMethod) -> Self {
        match value {
            CliVerifyMethod::Blake3 => Self::Blake3,
            CliVerifyMethod::ByteByByte => Self::ByteByByte,
        }
    }
}

#[derive(Clone, Copy, ValueEnum)]
enum CliCompareFilter {
    Differences,
    #[value(alias = "source_only")]
    SourceOnly,
    #[value(alias = "destination_only")]
    DestinationOnly,
    Changed,
    Identical,
    Protected,
    Ambiguous,
}

impl From<CliCompareFilter> for CompareFilter {
    fn from(value: CliCompareFilter) -> Self {
        match value {
            CliCompareFilter::Differences => Self::Differences,
            CliCompareFilter::SourceOnly => Self::SourceOnly,
            CliCompareFilter::DestinationOnly => Self::DestinationOnly,
            CliCompareFilter::Changed => Self::Changed,
            CliCompareFilter::Identical => Self::Identical,
            CliCompareFilter::Protected => Self::Protected,
            CliCompareFilter::Ambiguous => Self::Ambiguous,
        }
    }
}

#[derive(Args)]
pub struct Compare {
    /// Source folder to compare.
    #[arg(
        required_unless_present = "profile",
        requires = "right",
        conflicts_with = "profile"
    )]
    left: Option<PathBuf>,
    /// Destination folder to compare.
    #[arg(
        required_unless_present = "profile",
        requires = "left",
        conflicts_with = "profile"
    )]
    right: Option<PathBuf>,
    /// Read pairs and defaults from a TOML profile file.
    #[arg(long, value_name = "FILE")]
    profile: Option<PathBuf>,
    /// Skip one profile pair by UUID. Repeat to skip more.
    #[arg(long, requires = "profile")]
    exclude_pair: Vec<PairId>,
    /// Override comparison method (time-and-size, size-only, blake3, byte-by-byte).
    #[arg(long, value_enum)]
    method: Option<CliComparison>,
    /// Filter returned entries to one category.
    #[arg(long, value_enum)]
    filter: Option<CliCompareFilter>,
    /// Print totals only (default).
    #[arg(long, conflicts_with = "limit")]
    summary: bool,
    /// Return up to 1–200 entries.
    #[arg(long)]
    limit: Option<u16>,
    /// Continue a previous page using its next_cursor.
    #[arg(long, requires = "limit")]
    cursor: Option<String>,
    #[command(flatten)]
    options: Options,
}

#[derive(Args)]
pub struct Verify {
    /// Source folder to verify.
    #[arg(
        required_unless_present = "profile",
        requires = "right",
        conflicts_with = "profile"
    )]
    left: Option<PathBuf>,
    /// Destination folder to verify.
    #[arg(
        required_unless_present = "profile",
        requires = "left",
        conflicts_with = "profile"
    )]
    right: Option<PathBuf>,
    /// Read pairs from a TOML profile file.
    #[arg(long, value_name = "FILE")]
    profile: Option<PathBuf>,
    /// Skip one profile pair by UUID. Repeat to skip more.
    #[arg(long, requires = "profile")]
    exclude_pair: Vec<PairId>,
    /// Content verification method (blake3 or byte-by-byte).
    #[arg(long, value_enum, default_value = "blake3")]
    method: CliVerifyMethod,
    /// Print totals only (default).
    #[arg(long, conflicts_with = "limit")]
    summary: bool,
    /// Return up to 1–200 mismatched entries.
    #[arg(long)]
    limit: Option<u16>,
    /// Continue a previous page using its next_cursor.
    #[arg(long, requires = "limit")]
    cursor: Option<String>,
    #[command(flatten)]
    options: Options,
}

#[derive(Clone, Copy, ValueEnum)]
enum CliSyncMode {
    Update,
    Mirror,
    #[value(alias = "two_way")]
    TwoWay,
    Custom,
}

impl From<CliSyncMode> for SyncMode {
    fn from(value: CliSyncMode) -> Self {
        match value {
            CliSyncMode::Update => Self::Update,
            CliSyncMode::Mirror => Self::Mirror,
            CliSyncMode::TwoWay => Self::TwoWay,
            CliSyncMode::Custom => Self::Custom,
        }
    }
}

#[derive(Clone, Copy, ValueEnum)]
enum CliDeletionPolicy {
    Trash,
    Permanent,
}

impl From<CliDeletionPolicy> for DeletionPolicy {
    fn from(value: CliDeletionPolicy) -> Self {
        match value {
            CliDeletionPolicy::Trash => Self::Trash,
            CliDeletionPolicy::Permanent => Self::Permanent,
        }
    }
}

#[derive(Clone, Copy, ValueEnum)]
enum CliActionFilter {
    Changes,
    Create,
    Update,
    Delete,
    Unchanged,
    Skip,
    Conflict,
}

impl From<CliActionFilter> for ActionFilter {
    fn from(value: CliActionFilter) -> Self {
        match value {
            CliActionFilter::Changes => Self::Changes,
            CliActionFilter::Create => Self::Create,
            CliActionFilter::Update => Self::Update,
            CliActionFilter::Delete => Self::Delete,
            CliActionFilter::Unchanged => Self::Unchanged,
            CliActionFilter::Skip => Self::Skip,
            CliActionFilter::Conflict => Self::Conflict,
        }
    }
}

#[derive(Args)]
#[command(args_conflicts_with_subcommands = true)]
pub struct PlanCmd {
    #[command(subcommand)]
    subcommand: Option<PlanSubcommand>,
    /// Source folder to plan.
    #[arg(requires = "right", conflicts_with = "profile")]
    left: Option<PathBuf>,
    /// Destination folder to plan.
    #[arg(requires = "left", conflicts_with = "profile")]
    right: Option<PathBuf>,
    /// Read pairs and defaults from a TOML profile file.
    #[arg(long, value_name = "FILE")]
    profile: Option<PathBuf>,
    /// Skip one profile pair by UUID. Repeat to skip more.
    #[arg(long, requires = "profile")]
    exclude_pair: Vec<PairId>,
    /// Sync mode (update or mirror). Defaults to profile mode or update.
    #[arg(long, value_enum)]
    mode: Option<CliSyncMode>,
    /// Override comparison method.
    #[arg(long, value_enum)]
    method: Option<CliComparison>,
    /// Override deletion policy (trash or permanent).
    #[arg(long, value_enum)]
    deletion_policy: Option<CliDeletionPolicy>,
    #[command(flatten)]
    options: Options,
}

#[derive(Clone, Copy, ValueEnum)]
enum CliResolution {
    Skip,
    #[value(alias = "replace_destination")]
    ReplaceDestination,
    #[value(alias = "replace_source")]
    ReplaceSource,
    #[value(alias = "delete_destination")]
    DeleteDestination,
    #[value(alias = "delete_source")]
    DeleteSource,
}

impl From<CliResolution> for ResolutionChoice {
    fn from(value: CliResolution) -> Self {
        match value {
            CliResolution::Skip => Self::Skip,
            CliResolution::ReplaceDestination => Self::ReplaceDestination,
            CliResolution::ReplaceSource => Self::ReplaceSource,
            CliResolution::DeleteDestination => Self::DeleteDestination,
            CliResolution::DeleteSource => Self::DeleteSource,
        }
    }
}

#[derive(Subcommand)]
enum PlanSubcommand {
    /// Inspect a stored plan summary or paginate its actions.
    Show {
        /// Plan identifier returned by `cleansync-cli plan`.
        plan_id: String,
        /// Filter items by action kind.
        #[arg(long, value_enum)]
        action: Option<CliActionFilter>,
        /// Print summary only (default unless --action or --limit is set).
        #[arg(long, conflicts_with = "limit")]
        summary: bool,
        /// Return up to 1–200 planned actions.
        #[arg(long)]
        limit: Option<u16>,
        /// Continue a previous page using its next_cursor.
        #[arg(long, requires = "limit")]
        cursor: Option<String>,
    },
    /// Explicitly approve a stored plan bound to its exact action digest.
    Approve {
        /// Plan identifier returned by `cleansync-cli plan`.
        plan_id: String,
        /// Optional expected action digest to verify before approving.
        #[arg(long)]
        digest: Option<String>,
    },
    /// Derive a new immutable plan with an explicit conflict or action override.
    Resolve {
        /// Source plan identifier returned by `cleansync-cli plan`.
        plan_id: String,
        /// Optional pair UUID (required for multi-pair plans).
        #[arg(long)]
        pair: Option<PairId>,
        /// Relative path inside the folder pair.
        #[arg(long)]
        path: String,
        /// Explicit resolution action.
        #[arg(long, value_enum)]
        action: CliResolution,
    },
}

#[derive(Args)]
pub struct ApplyCmd {
    /// Plan identifier returned by `cleansync-cli plan`.
    plan_id: String,
    /// Validate and preflight without modifying any files or sync history.
    #[arg(long)]
    dry_run: bool,
    /// Copy concurrency per device: "auto" or an integer 1..=64.
    #[arg(long, value_name = "AUTO|N")]
    copy_concurrency: Option<String>,
    /// Verify copied files with BLAKE3 before replacement.
    #[arg(long)]
    verify: bool,
    /// Explicitly authorize permanent deletion when the plan uses permanent policy.
    #[arg(long)]
    allow_permanent: bool,
    /// Cooperative timeout in seconds. Zero cancels immediately.
    #[arg(long, value_name = "SECONDS")]
    timeout: Option<u32>,
}

#[derive(Args)]
pub struct SyncCmd {
    /// Source folder to synchronize.
    #[arg(
        required_unless_present = "profile",
        requires = "right",
        conflicts_with = "profile"
    )]
    left: Option<PathBuf>,
    /// Destination folder to synchronize.
    #[arg(
        required_unless_present = "profile",
        requires = "left",
        conflicts_with = "profile"
    )]
    right: Option<PathBuf>,
    /// Read pairs and defaults from a TOML profile file.
    #[arg(long, value_name = "FILE")]
    profile: Option<PathBuf>,
    /// Skip one profile pair by UUID. Repeat to skip more.
    #[arg(long, requires = "profile")]
    exclude_pair: Vec<PairId>,
    /// Sync mode (update or mirror). Defaults to profile mode or update.
    #[arg(long, value_enum)]
    mode: Option<CliSyncMode>,
    /// Override comparison method.
    #[arg(long, value_enum)]
    method: Option<CliComparison>,
    /// Override deletion policy (trash or permanent).
    #[arg(long, value_enum)]
    deletion_policy: Option<CliDeletionPolicy>,
    /// Validate and preflight without modifying any files or sync history.
    #[arg(long)]
    dry_run: bool,
    /// Copy concurrency per device: "auto" or an integer 1..=64.
    #[arg(long, value_name = "AUTO|N")]
    copy_concurrency: Option<String>,
    /// Verify copied files with BLAKE3 before replacement.
    #[arg(long)]
    verify: bool,
    /// Explicitly authorize permanent deletion when using permanent policy.
    #[arg(long)]
    allow_permanent: bool,
    #[command(flatten)]
    options: Options,
}

#[derive(Args)]
pub struct JobsCmd {
    #[command(subcommand)]
    subcommand: JobsSubcommand,
}

#[derive(Subcommand)]
enum JobsSubcommand {
    /// List recent synchronization jobs.
    List {
        /// Maximum number of jobs to return (1..=200, default 20).
        #[arg(long)]
        limit: Option<u16>,
    },
    /// Show status and counts for one synchronization job.
    Status {
        /// Job identifier returned by `apply` or `sync`.
        job_id: String,
    },
    /// Cancel a running synchronization job.
    Cancel {
        /// Job identifier to cancel.
        job_id: String,
    },
}

fn parse_copy_concurrency(raw: Option<String>) -> Result<Option<CopyConcurrency>, SyncError> {
    let Some(text) = raw else {
        return Ok(None);
    };
    let trimmed = text.trim();
    let parsed = if trimmed.eq_ignore_ascii_case("auto") {
        CopyConcurrency::Auto
    } else if let Ok(n) = trimmed.parse::<usize>()
        && let Some(nz) = std::num::NonZeroUsize::new(n)
    {
        CopyConcurrency::Fixed(nz)
    } else {
        return Err(SyncError::new(
            ErrorCode::InvalidArguments,
            format!(
                "Invalid copy concurrency \"{trimmed}\" (supported: \"auto\" or 1..={})",
                cleansync_api::MAX_FIXED_COPY_CONCURRENCY
            ),
        ));
    };
    validate_copy_concurrency(parsed).map(Some)
}

#[derive(Args)]
pub struct ProfileCmd {
    #[command(subcommand)]
    subcommand: ProfileSubcommand,
}

#[derive(Subcommand)]
enum ProfileSubcommand {
    /// List saved portable profiles.
    List,
    /// Show one saved profile by name or ID.
    Show { profile: String },
    /// Create a new saved portable profile.
    Create {
        name: String,
        left: PathBuf,
        right: PathBuf,
        #[arg(long, value_enum)]
        mode: Option<CliSyncMode>,
        #[arg(long, value_enum)]
        method: Option<CliComparison>,
        #[arg(long, value_enum)]
        deletion_policy: Option<CliDeletionPolicy>,
        #[arg(long, value_name = "AUTO|N")]
        copy_concurrency: Option<String>,
    },
    /// Update a saved profile's name, mode, comparison method or copy concurrency.
    Update {
        profile: String,
        #[arg(long)]
        rename: Option<String>,
        #[arg(long, value_enum)]
        mode: Option<CliSyncMode>,
        #[arg(long, value_enum)]
        method: Option<CliComparison>,
        #[arg(long, value_enum)]
        deletion_policy: Option<CliDeletionPolicy>,
        #[arg(long, value_name = "AUTO|N")]
        copy_concurrency: Option<String>,
    },
    /// Duplicate a saved profile with fresh pair IDs and clean history.
    Duplicate { profile: String, new_name: String },
    /// Delete a saved profile.
    Delete { profile: String },
    /// Import an external TOML profile file into portable storage.
    Import { file: PathBuf },
    /// Export a saved profile to a standalone portable TOML file.
    Export {
        profile: String,
        destination: PathBuf,
    },
    /// Manage saved single-file ignore-rule bypasses on a profile.
    Bypass {
        #[command(subcommand)]
        action: BypassSubcommand,
    },
}

#[derive(Clone, Copy, ValueEnum)]
enum CliSide {
    Left,
    Right,
}

impl From<CliSide> for Side {
    fn from(value: CliSide) -> Self {
        match value {
            CliSide::Left => Self::Left,
            CliSide::Right => Self::Right,
        }
    }
}

#[derive(Clone, Copy, ValueEnum)]
enum CliBypassScope {
    Path,
    Rule,
}

impl From<CliBypassScope> for BypassScope {
    fn from(value: CliBypassScope) -> Self {
        match value {
            CliBypassScope::Path => Self::Path,
            CliBypassScope::Rule => Self::Rule,
        }
    }
}

#[derive(Subcommand)]
enum BypassSubcommand {
    /// Save an ignore-rule bypass in a profile's filters.
    Add {
        profile: String,
        #[arg(long)]
        pair_id: Option<PairId>,
        #[arg(long)]
        path: String,
        #[arg(long)]
        rule_source: String,
        #[arg(long)]
        pattern: String,
        #[arg(long, value_enum, default_value = "left")]
        side: CliSide,
        #[arg(long, value_enum, default_value = "path")]
        scope: CliBypassScope,
    },
    /// Remove a saved file-scoped ignore-rule bypass from a profile's filters.
    Remove {
        profile: String,
        #[arg(long)]
        pair_id: Option<PairId>,
        #[arg(long)]
        path: String,
        #[arg(long)]
        pattern: Option<String>,
    },
}

#[derive(Args)]
pub struct HistoryCmd {
    #[command(subcommand)]
    subcommand: HistorySubcommand,
}

#[derive(Subcommand)]
enum HistorySubcommand {
    /// List persisted synchronization runs.
    List {
        #[arg(long)]
        profile: Option<String>,
        #[arg(long)]
        limit: Option<u16>,
    },
    /// Show one persisted synchronization run report by job ID.
    Show { job_id: String },
}

#[derive(Args)]
pub struct ConfigCmd {
    #[command(subcommand)]
    subcommand: ConfigSubcommand,
}

#[derive(Subcommand)]
enum ConfigSubcommand {
    /// Read one portable setting key.
    Get { key: String },
    /// Update one portable setting key.
    Set { key: String, value: String },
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

pub fn run(command: Command, data_dir: PathBuf, options: FilterOptions) -> Result<Body, SyncError> {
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
                overrides: scan.options.try_into()?,
            };
            runtime.block_on(inspection::run(
                input.overrides.timeout,
                stop,
                move |cancel| {
                    input
                        .execute_in(Some(&data_dir), options, cancel)
                        .map(|result| Body::Scan { result })
                },
            ))
        }
        Command::Compare(compare) => {
            let input = CompareInput {
                left: compare.left,
                right: compare.right,
                profile: compare.profile,
                exclude_pairs: compare.exclude_pair.into_iter().collect(),
                method: compare.method.map(Into::into),
                filter: compare.filter.map(Into::into),
                limit: compare.limit,
                cursor: compare.cursor,
                overrides: compare.options.try_into()?,
            };
            runtime.block_on(inspection::run(
                input.overrides.timeout,
                stop,
                move |cancel| {
                    input
                        .execute_in(Some(&data_dir), options, cancel)
                        .map(|result| Body::Compare { result })
                },
            ))
        }
        Command::Verify(verify) => {
            let input = VerifyInput {
                left: verify.left,
                right: verify.right,
                profile: verify.profile,
                exclude_pairs: verify.exclude_pair.into_iter().collect(),
                method: verify.method.into(),
                limit: verify.limit,
                cursor: verify.cursor,
                overrides: verify.options.try_into()?,
            };
            runtime.block_on(inspection::run(
                input.overrides.timeout,
                stop,
                move |cancel| {
                    input
                        .execute_in(Some(&data_dir), options, cancel)
                        .map(|result| Body::Verify { result })
                },
            ))
        }
        Command::Explain(explain) => {
            let input = ExplainInput {
                path: explain.path,
                root: explain.root,
                directory: explain.directory,
                overrides: explain.options.try_into()?,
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
        Command::Plan(plan) => match plan.subcommand {
            None => {
                let input = CreatePlanInput {
                    left: plan.left,
                    right: plan.right,
                    profile: plan.profile,
                    exclude_pairs: plan.exclude_pair.into_iter().collect(),
                    mode: plan.mode.map(Into::into),
                    method: plan.method.map(Into::into),
                    deletion_policy: plan.deletion_policy.map(Into::into),
                    confirm_deletions: None,
                    custom_rules: None,
                    resolutions: Vec::new(),
                    overrides: plan.options.try_into()?,
                };
                runtime.block_on(inspection::run(
                    input.overrides.timeout,
                    stop,
                    move |cancel| {
                        input
                            .execute(&data_dir, options, cancel)
                            .map(|result| Body::Plan { result })
                    },
                ))
            }
            Some(PlanSubcommand::Show {
                plan_id,
                action,
                summary,
                limit,
                cursor,
            }) => {
                if summary || (action.is_none() && limit.is_none() && cursor.is_none()) {
                    GetPlanInput { plan_id }
                        .execute(&data_dir)
                        .map(|result| Body::Plan { result })
                } else {
                    ListChangesInput {
                        plan_id,
                        action: action.map(Into::into),
                        limit,
                        cursor,
                    }
                    .execute(&data_dir)
                    .map(|result| Body::PlanChanges { result })
                }
            }
            Some(PlanSubcommand::Approve { plan_id, digest }) => {
                approve_plan_cli(&data_dir, &plan_id, digest.as_deref())
                    .map(|result| Body::Plan { result })
            }
            Some(PlanSubcommand::Resolve {
                plan_id,
                pair,
                path,
                action,
            }) => {
                let rel = cleansync_api::RelativePath::try_from(path)
                    .map_err(|e| SyncError::new(ErrorCode::InvalidArguments, e))?;
                resolve_plan_cli(
                    &data_dir,
                    &plan_id,
                    &[ActionOverride {
                        pair_id: pair,
                        path: rel,
                        action: action.into(),
                    }],
                )
                .map(|result| Body::Plan { result })
            }
        },
        Command::Apply(apply) => {
            let copy_concurrency = parse_copy_concurrency(apply.copy_concurrency)?;
            let input = ApplyPlanInput {
                plan_id: apply.plan_id,
                dry_run: apply.dry_run,
                copy_concurrency,
                verify_after_copy: apply.verify.then_some(true),
                allow_permanent: apply.allow_permanent,
                timeout: apply.timeout,
            };
            runtime.block_on(inspection::run(input.timeout, stop, move |cancel| {
                input
                    .execute_cli(&data_dir, options, cancel, |_| {})
                    .map(|result| Body::Execute { result })
            }))
        }
        Command::Sync(sync) => {
            let copy_concurrency = parse_copy_concurrency(sync.copy_concurrency)?;
            let input = SyncInput {
                left: sync.left,
                right: sync.right,
                profile: sync.profile,
                exclude_pairs: sync.exclude_pair.into_iter().collect(),
                mode: sync.mode.map(Into::into),
                method: sync.method.map(Into::into),
                deletion_policy: sync.deletion_policy.map(Into::into),
                confirm_deletions: None,
                dry_run: sync.dry_run,
                copy_concurrency,
                verify_after_copy: sync.verify.then_some(true),
                allow_permanent: sync.allow_permanent,
                overrides: sync.options.try_into()?,
            };
            runtime.block_on(inspection::run(
                input.overrides.timeout,
                stop,
                move |cancel| {
                    input
                        .execute_cli(&data_dir, options, cancel, |_| {})
                        .map(|result| Body::Execute { result })
                },
            ))
        }
        Command::Jobs(jobs) => match jobs.subcommand {
            JobsSubcommand::List { limit } => JobsListInput { limit }
                .execute(&data_dir, None)
                .map(|result| Body::JobsList { result }),
            JobsSubcommand::Status { job_id } => JobStatusInput { job_id }
                .execute(&data_dir, None)
                .map(|result| Body::JobStatus {
                    result: Box::new(result),
                }),
            JobsSubcommand::Cancel { job_id } => CancelJobInput { job_id }
                .execute(&data_dir, None)
                .map(|result| Body::CancelJob { result }),
        },
        Command::Profile(cmd) => match cmd.subcommand {
            ProfileSubcommand::List => ListProfilesInput {}
                .execute(&data_dir)
                .map(|result| Body::ProfileList { result }),
            ProfileSubcommand::Show { profile } => GetProfileInput { profile }
                .execute(&data_dir)
                .map(|result| Body::ProfileDetail { result }),
            ProfileSubcommand::Create {
                name,
                left,
                right,
                mode,
                method,
                deletion_policy,
                copy_concurrency,
            } => {
                let conc = parse_copy_concurrency(copy_concurrency)?;
                create_profile_cli(
                    &data_dir,
                    name,
                    left,
                    right,
                    mode.map(Into::into),
                    method.map(Into::into),
                    deletion_policy.map(Into::into),
                    conc,
                )
                .map(|result| Body::ProfileDetail { result })
            }
            ProfileSubcommand::Update {
                profile,
                rename,
                mode,
                method,
                deletion_policy,
                copy_concurrency,
            } => {
                let conc = parse_copy_concurrency(copy_concurrency)?;
                let store = ProfileStore::open(&data_dir)?;
                let mut saved = store.get(&profile)?;
                if let Some(new_name) = rename {
                    saved.profile.name = new_name;
                }
                if let Some(m) = mode {
                    saved.profile.mode = m.into();
                }
                if let Some(c) = method {
                    saved.profile.comparison = c.into();
                }
                if let Some(p) = deletion_policy {
                    saved.profile.safety.deletion_policy = p.into();
                }
                if let Some(k) = conc {
                    saved.profile.performance.copy_concurrency = k;
                }
                SaveProfileInput {
                    profile_id: Some(saved.id),
                    profile: saved.profile,
                }
                .execute_cli(&data_dir)
                .map(|result| Body::ProfileDetail { result })
            }
            ProfileSubcommand::Duplicate { profile, new_name } => {
                let store = ProfileStore::open(&data_dir)?;
                let saved = store.duplicate(&profile, &new_name)?;
                GetProfileInput { profile: saved.id }
                    .execute(&data_dir)
                    .map(|result| Body::ProfileDetail { result })
            }
            ProfileSubcommand::Delete { profile } => {
                let id = ProfileStore::open(&data_dir)?.delete(&profile)?;
                Ok(Body::ProfileDeleted {
                    result: ProfileDeletedResult {
                        schema_version: SCHEMA_VERSION,
                        profile_id: id,
                        deleted: true,
                    },
                })
            }
            ProfileSubcommand::Import { file } => {
                let saved = ProfileStore::open(&data_dir)?.import(&file)?;
                GetProfileInput { profile: saved.id }
                    .execute(&data_dir)
                    .map(|result| Body::ProfileDetail { result })
            }
            ProfileSubcommand::Export {
                profile,
                destination,
            } => {
                ProfileStore::open(&data_dir)?.export(&profile, &destination)?;
                GetProfileInput { profile }
                    .execute(&data_dir)
                    .map(|result| Body::ProfileDetail { result })
            }
            ProfileSubcommand::Bypass { action } => match action {
                BypassSubcommand::Add {
                    profile,
                    pair_id,
                    path,
                    rule_source,
                    pattern,
                    side,
                    scope,
                } => {
                    let store = ProfileStore::open(&data_dir)?;
                    let mut saved = store.get(&profile)?;
                    let pair_id = match pair_id {
                        Some(id) => id,
                        None if saved.profile.folders.len() == 1 => saved.profile.folders[0].id,
                        None => {
                            return Err(SyncError::new(
                                ErrorCode::InvalidArguments,
                                "--pair-id is required for a multi-pair profile",
                            ));
                        }
                    };
                    let rel = RelativePath::try_from(path)
                        .map_err(|e| SyncError::new(ErrorCode::InvalidArguments, e))?;
                    let bypass = FileBypass {
                        pair_id,
                        path: rel,
                        rule_source,
                        side: side.into(),
                        pattern,
                        scope: scope.into(),
                    };
                    bypass.validate()?;
                    if !saved
                        .profile
                        .filters
                        .bypasses
                        .iter()
                        .any(|existing| existing.same_target(&bypass))
                    {
                        saved.profile.filters.bypasses.push(bypass);
                    }
                    SaveProfileInput {
                        profile_id: Some(saved.id),
                        profile: saved.profile,
                    }
                    .execute_cli(&data_dir)
                    .map(|result| Body::ProfileDetail { result })
                }
                BypassSubcommand::Remove {
                    profile,
                    pair_id,
                    path,
                    pattern,
                } => {
                    let store = ProfileStore::open(&data_dir)?;
                    let mut saved = store.get(&profile)?;
                    let rel = RelativePath::try_from(path)
                        .map_err(|e| SyncError::new(ErrorCode::InvalidArguments, e))?;
                    saved.profile.filters.bypasses.retain(|b| {
                        let pair_match = pair_id.is_none_or(|id| b.pair_id == id);
                        let path_match = b.path == rel;
                        let pat_match = pattern.as_ref().is_none_or(|p| &b.pattern == p);
                        !(pair_match && path_match && pat_match)
                    });
                    SaveProfileInput {
                        profile_id: Some(saved.id),
                        profile: saved.profile,
                    }
                    .execute_cli(&data_dir)
                    .map(|result| Body::ProfileDetail { result })
                }
            },
        },
        Command::History(cmd) => match cmd.subcommand {
            HistorySubcommand::List { profile, limit } => GetSyncHistoryInput { profile, limit }
                .execute(&data_dir)
                .map(|result| Body::HistoryList { result }),
            HistorySubcommand::Show { job_id } => JobStatusInput { job_id }
                .execute(&data_dir, None)
                .map(|result| Body::JobStatus {
                    result: Box::new(result),
                }),
        },
        Command::Config(cmd) => {
            let (state, _) = PortableState::open(data_dir)
                .map_err(|e| SyncError::new(ErrorCode::PathUnavailable, e.to_string()))?;
            match cmd.subcommand {
                ConfigSubcommand::Get { key } => {
                    let value = state.config_get(&key)?;
                    Ok(Body::Config {
                        result: ConfigResult {
                            schema_version: SCHEMA_VERSION,
                            key,
                            value,
                        },
                    })
                }
                ConfigSubcommand::Set { key, value } => {
                    let saved = state.config_set(&key, &value)?;
                    Ok(Body::Config {
                        result: ConfigResult {
                            schema_version: SCHEMA_VERSION,
                            key,
                            value: saved,
                        },
                    })
                }
            }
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

fn describe_action(action: Action) -> String {
    match action {
        Action::Create { .. } => "create".into(),
        Action::Update { .. } => "update".into(),
        Action::Delete {
            method: DeletionPolicy::Trash,
            ..
        } => "delete (trash)".into(),
        Action::Delete {
            method: DeletionPolicy::Permanent,
            ..
        } => "delete (permanent)".into(),
        Action::Unchanged => "unchanged".into(),
        Action::Skip => "skip".into(),
        Action::Conflict => "conflict".into(),
    }
}

pub fn print_plan_summary(out: &mut impl Write, result: &PlanSummary) -> io::Result<()> {
    writeln!(
        out,
        "Plan {} ({} create, {} update, {} delete, {} conflict, {} bytes)",
        result.plan_id,
        result.operations.create,
        result.operations.update,
        result.operations.delete,
        result.operations.conflict,
        result.transfer_bytes
    )?;
    if result.requires_approval {
        writeln!(
            out,
            "Approval: {}",
            if result.approved {
                "approved"
            } else {
                "required"
            }
        )?;
    }
    for warning in &result.warnings {
        writeln!(out, "Warning: {warning}")?;
    }
    Ok(())
}

pub fn print_plan_changes(out: &mut impl Write, result: &PlanChangesResult) -> io::Result<()> {
    writeln!(
        out,
        "Plan {} ({} matching of {} items)",
        result.plan_id, result.matching_items, result.total_items
    )?;
    for item in &result.entries {
        writeln!(
            out,
            "{}  {}  {}  {}  {}",
            item.pair_id,
            item.path.as_path().display(),
            describe_action(item.action),
            describe(&item.left),
            describe(&item.right),
        )?;
    }
    if let Some(cursor) = &result.next_cursor {
        writeln!(out, "Next cursor: {cursor}")?;
    }
    Ok(())
}

fn describe_difference(diff: Difference) -> &'static str {
    match diff {
        Difference::SourceOnly => "source_only",
        Difference::DestinationOnly => "destination_only",
        Difference::Identical => "identical",
        Difference::Changed {
            newer: Some(Side::Left),
        } => "changed (left newer)",
        Difference::Changed {
            newer: Some(Side::Right),
        } => "changed (right newer)",
        Difference::Changed { newer: None } => "changed",
        Difference::Protected => "protected",
        Difference::Ambiguous {
            reason: ConflictReason::NameCollision,
        } => "ambiguous (name collision)",
        Difference::Ambiguous {
            reason: ConflictReason::TypeMismatch,
        } => "ambiguous (type mismatch)",
        Difference::Ambiguous {
            reason: ConflictReason::MissingTimestamp,
        } => "ambiguous (missing timestamp)",
        Difference::Inaccessible => "inaccessible",
        Difference::Unknown => "unknown",
    }
}

fn print_counts(out: &mut impl Write, counts: ComparisonCounts) -> io::Result<()> {
    writeln!(
        out,
        "{} source-only, {} destination-only, {} changed, {} identical, {} protected, {} ambiguous",
        counts.source_only,
        counts.destination_only,
        counts.changed,
        counts.identical,
        counts.protected,
        counts.ambiguous
    )
}

fn print_compare_items(out: &mut impl Write, entries: &[CompareItem]) -> io::Result<()> {
    for item in entries {
        if let Some(id) = item.pair_id {
            write!(out, "{id}  ")?;
        }
        writeln!(
            out,
            "{}  {}  {}  {}",
            item.path.as_path().display(),
            describe_difference(item.difference),
            describe(&item.left),
            describe(&item.right),
        )?;
    }
    Ok(())
}

pub fn print_compare(out: &mut impl Write, result: &CompareResult) -> io::Result<()> {
    print_counts(out, result.counts)?;
    for root in &result.roots {
        if let Some(id) = root.pair_id {
            writeln!(out, "Pair {id} ({} rows)", root.rows)?;
        }
        if let Some(exclusion) = &root.root_exclusion {
            writeln!(out, "Root ignored ({})", reason(exclusion))?;
        }
    }
    print_compare_items(out, &result.entries)?;
    if let Some(cursor) = &result.next_cursor {
        writeln!(out, "Next cursor: {cursor}")?;
    }
    Ok(())
}

pub fn print_verify(out: &mut impl Write, result: &VerifyResult) -> io::Result<()> {
    writeln!(
        out,
        "{} ({} mismatches, {} identical, {} protected)",
        if result.verified {
            "Verified"
        } else {
            "Verification failed"
        },
        result.mismatches,
        result.counts.identical,
        result.counts.protected
    )?;
    for root in &result.roots {
        if let Some(id) = root.pair_id {
            writeln!(out, "Pair {id} ({} rows)", root.rows)?;
        }
        if let Some(exclusion) = &root.root_exclusion {
            writeln!(out, "Root ignored ({})", reason(exclusion))?;
        }
    }
    print_compare_items(out, &result.entries)?;
    if let Some(cursor) = &result.next_cursor {
        writeln!(out, "Next cursor: {cursor}")?;
    }
    Ok(())
}

pub fn print_execution(out: &mut impl Write, result: &ExecutionResult) -> io::Result<()> {
    let prefix = if result.dry_run { "Dry run " } else { "" };
    writeln!(
        out,
        "{prefix}Job {} ({:?}, {:?}): {} copied, {} dirs, {} recycled, {} permanently deleted, {} skipped, {} failed ({} bytes, limit {})",
        result.job_id,
        result.state,
        result.outcome,
        result.copied_files,
        result.created_dirs,
        result.trashed,
        result.permanently_deleted,
        result.skipped,
        result.failed_count,
        result.bytes_copied,
        result.effective_copy_limit
    )?;
    for f in &result.failed {
        writeln!(out, "Failed: {} ({})", f.path, f.error)?;
    }
    for w in &result.warnings {
        writeln!(out, "Warning: {w}")?;
    }
    Ok(())
}

pub fn print_job_status(out: &mut impl Write, result: &JobStatusResult) -> io::Result<()> {
    writeln!(
        out,
        "Job {} (plan {}): {:?}, {:?} — {} copied, {} recycled, {} permanently deleted, {} failed, {} bytes",
        result.job_id,
        result.plan_id,
        result.state,
        result.outcome,
        result.copied_files,
        result.trashed,
        result.permanently_deleted,
        result.failed_count,
        result.bytes_copied
    )?;
    if result.removed_unverified > 0 {
        writeln!(
            out,
            "{} entries were removed without confirming they reached the Recycle Bin",
            result.removed_unverified
        )?;
    }
    Ok(())
}

pub fn print_jobs_list(out: &mut impl Write, result: &JobsListResult) -> io::Result<()> {
    if result.jobs.is_empty() {
        return writeln!(out, "No jobs recorded.");
    }
    for j in &result.jobs {
        writeln!(
            out,
            "{}  {}  {:?}  {:?}  {} copied  {} deleted  {} failed",
            j.job_id,
            j.profile_name,
            j.state,
            j.outcome,
            j.copied_files,
            j.deleted_files,
            j.failed_count
        )?;
    }
    Ok(())
}

pub fn print_profile_list(out: &mut impl Write, result: &ProfileListResult) -> io::Result<()> {
    if result.profiles.is_empty() {
        return writeln!(out, "No saved profiles.");
    }
    for p in &result.profiles {
        writeln!(
            out,
            "{}  {}  ({:?}, {} pairs)",
            p.profile_id, p.name, p.mode, p.pair_count
        )?;
    }
    Ok(())
}

pub fn print_profile_detail(out: &mut impl Write, result: &ProfileDetailResult) -> io::Result<()> {
    writeln!(
        out,
        "Profile {} ({}): {:?}, {} pairs, {}",
        result.profile.name,
        result.profile_id,
        result.profile.mode,
        result.profile.folders.len(),
        result.path.display()
    )
}

pub fn print_history_list(out: &mut impl Write, result: &SyncHistoryResult) -> io::Result<()> {
    if result.runs.is_empty() {
        return writeln!(out, "No synchronization history.");
    }
    for r in &result.runs {
        writeln!(
            out,
            "{}  {}  {:?}  {:?}  {} copied  {} deleted  {} failed",
            r.job_id,
            r.profile_name,
            r.state,
            r.outcome,
            r.copied_files,
            r.deleted_files,
            r.failed_count
        )?;
    }
    Ok(())
}
