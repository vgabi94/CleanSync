//! Shared read-only requests for the CLI and the stdio server.
mod compare;
mod execute;
mod page;
mod plan;
mod profiles;
pub use compare::{
    CompareFilter, CompareInput, CompareItem, CompareResult, CompareRootSummary, ComparisonCounts,
    VerifyInput, VerifyMethod, VerifyResult,
};
pub use execute::{
    ApplyPlanInput, CancelJobInput, CancelJobResult, ExecutionResult, FailedItem, JobStatusInput,
    JobStatusResult, JobSummaryItem, JobsListInput, JobsListResult, SyncInput,
};
pub use page::{Item, Observation, ScanResult};
pub use plan::{
    ActionFilter, ActionOverride, CreatePlanInput, GetPlanInput, ListChangesInput, PlanChangeItem,
    PlanChangesResult, PlanSummary, ResolutionChoice, approve_plan_cli, resolve_plan_cli,
};
pub use profiles::{
    ConfigResult, GetProfileInput, GetSyncHistoryInput, HistoryRunItem, ListProfilesInput,
    ProfileDeletedResult, ProfileDetailResult, ProfileListItem, ProfileListResult,
    SaveProfileInput, SyncHistoryResult, create_profile_cli,
};

use std::{
    collections::BTreeSet,
    fs, io,
    path::{Path, PathBuf},
    time::Duration,
};

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::{
    BypassScope, CancellationToken, ErrorCode, Exclusion, FileBypass, FilterOptions, Filters,
    FolderPair, PairId, Profile, RelativePath, RunRequest, SCHEMA_VERSION, Side, SyncError,
};

fn default_bypass_side() -> Side {
    Side::Left
}

#[derive(Clone, Debug, Eq, PartialEq, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct BypassInput {
    /// Pair UUID (required for multi-pair profiles; optional for single-pair requests).
    pub pair_id: Option<PairId>,
    /// Normalized slash-separated relative path to one file or folder.
    pub path: RelativePath,
    /// Rule origin identifier (e.g. ".gitignore", "sub/.gitignore", or "filters.exclude").
    pub rule_source: String,
    /// Which side's rule matched (defaults to left).
    #[serde(default = "default_bypass_side")]
    pub side: Side,
    /// Exact matching pattern text from the rule (e.g. "*.log").
    pub pattern: String,
    /// Bypass scope: "path" (default, this file or folder) or "rule" (all matching paths in the pair).
    #[serde(default, skip_serializing_if = "BypassScope::is_default")]
    pub scope: BypassScope,
}

#[derive(Default, Deserialize, JsonSchema)]
pub struct Overrides {
    /// Override the portable or profile setting for this request only.
    pub respect_gitignore: Option<bool>,
    /// Additional ordered include patterns, one per element.
    #[serde(default)]
    pub include: Vec<String>,
    /// Additional ordered exclude patterns, one per element.
    #[serde(default)]
    pub exclude: Vec<String>,
    /// Temporary one-run file-scoped ignore-rule bypasses (never persisted).
    #[serde(default)]
    pub bypass: Vec<BypassInput>,
    /// Cooperative timeout in seconds. Zero cancels immediately.
    pub timeout: Option<u32>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ScanInput {
    /// Inspect a single folder. Supply exactly one of path or profile.
    pub path: Option<PathBuf>,
    /// TOML profile file. Relative pairs resolve beside the file.
    pub profile: Option<PathBuf>,
    /// Skip these profile pair IDs before accessing their folders.
    #[serde(default)]
    pub exclude_pairs: BTreeSet<PairId>,
    /// Omit for totals only. Supply 1 to 200 for a page of entries.
    #[schemars(range(min = 1, max = 200))]
    pub limit: Option<u16>,
    /// Resume with next_cursor and the same inputs, including a limit.
    pub cursor: Option<String>,
    #[serde(flatten)]
    pub overrides: Overrides,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ExplainInput {
    /// File or directory to explain. Relative paths start at root.
    pub path: PathBuf,
    /// Selection root. Defaults to the working directory for relative paths.
    pub root: Option<PathBuf>,
    /// Treat a missing final component as a directory.
    #[serde(default)]
    pub directory: bool,
    #[serde(flatten)]
    pub overrides: Overrides,
}

#[derive(Serialize, JsonSchema)]
pub struct Explanation {
    #[schemars(extend("const" = SCHEMA_VERSION))]
    pub schema_version: u8,
    pub root: PathBuf,
    pub path: RelativePath,
    pub respect_gitignore: bool,
    pub ignored: bool,
    pub exclusion: Option<Exclusion>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub applied_bypasses: Vec<FileBypass>,
}

fn invalid(message: impl Into<String>) -> SyncError {
    SyncError::new(ErrorCode::InvalidArguments, message)
}

fn unavailable(e: io::Error) -> SyncError {
    let code = if e.kind() == io::ErrorKind::PermissionDenied {
        ErrorCode::PermissionDenied
    } else {
        ErrorCode::PathUnavailable
    };
    SyncError::new(code, e.to_string())
}

fn absolute(path: &Path) -> Result<PathBuf, SyncError> {
    if path
        .to_str()
        .is_none_or(|s| s.trim().is_empty() || s.contains('\0'))
    {
        return Err(invalid("Expected a nonblank UTF-8 path without NUL"));
    }
    // A trailing separator can make symlink_metadata follow a link on Unix.
    std::path::absolute(path)
        .map(|p| p.components().collect())
        .map_err(unavailable)
}

impl Overrides {
    pub(crate) fn apply_for_pairs(
        self,
        pairs: &[FolderPair],
        options: &mut FilterOptions,
        filters: &mut Filters,
    ) -> Result<(), SyncError> {
        options.respect_gitignore = self.respect_gitignore.or(options.respect_gitignore);
        filters.include.extend(self.include);
        filters.exclude.extend(self.exclude);
        for item in self.bypass {
            let pair_id = match item.pair_id {
                Some(id) => {
                    if !pairs.is_empty() && !pairs.iter().any(|p| p.id == id) {
                        return Err(invalid(format!(
                            "File bypass references unknown folder pair {id}"
                        )));
                    }
                    id
                }
                None if pairs.len() == 1 => pairs[0].id,
                None if pairs.is_empty() => FolderPair::new("", "").id,
                None => {
                    return Err(invalid(
                        "pair_id is required when specifying a file bypass on a multi-pair profile",
                    ));
                }
            };
            let bypass = FileBypass {
                pair_id,
                path: item.path,
                rule_source: item.rule_source,
                side: item.side,
                pattern: item.pattern,
                scope: item.scope,
            };
            bypass.validate()?;
            options.bypasses.push(bypass);
        }
        Ok(())
    }
}

/// Check whether a saved/external TOML profile file contains saved file bypasses.
pub fn profile_has_bypasses(data_dir: Option<&Path>, profile_arg: Option<&Path>) -> bool {
    let Some(file) = profile_arg else {
        return false;
    };
    let resolved = match data_dir {
        Some(dir) => crate::ProfileStore::resolve_arg(dir, file)
            .map(|(p, _)| p)
            .ok(),
        None => absolute(file).ok(),
    };
    let Some(path) = resolved else {
        return false;
    };
    fs::read_to_string(path)
        .ok()
        .and_then(|text| Profile::from_toml(&text).ok())
        .is_some_and(|p| !p.filters.bypasses.is_empty())
}

impl ScanInput {
    pub fn execute(
        self,
        options: FilterOptions,
        cancel: &CancellationToken,
    ) -> Result<ScanResult, SyncError> {
        self.execute_in(None, options, cancel)
    }

    pub fn execute_in(
        self,
        data_dir: Option<&Path>,
        mut options: FilterOptions,
        cancel: &CancellationToken,
    ) -> Result<ScanResult, SyncError> {
        cancel.check()?;
        if let Some(dir) = data_dir {
            options.data_dir = Some(dir.to_owned());
        }
        let page = page::Page::new(self.limit, self.cursor)?;
        match (self.path, self.profile) {
            (Some(path), None) if self.exclude_pairs.is_empty() => {
                let root = absolute(&path)?;
                let mut filters = Filters::default();
                let single = FolderPair::new(&root, &root);
                self.overrides
                    .apply_for_pairs(&[single], &mut options, &mut filters)?;
                let (pair, progress) =
                    cleansync_core::scan_folder(&root, &filters, &options, cancel)
                        .map_err(single_error)?;
                if let Some(first) = pair.errors.first() {
                    return Err(SyncError::new(
                        ErrorCode::PartialCompletion,
                        format!("Incomplete scan: {first}"),
                    ));
                }
                page.render(
                    &root,
                    None,
                    &[pair],
                    filters.respects_gitignore(&options),
                    progress,
                    cancel,
                )
            }
            (None, Some(file)) => {
                let file = match data_dir {
                    Some(dir) => crate::ProfileStore::resolve_arg(dir, &file)?.0,
                    None => absolute(&file)?,
                };
                let base = file
                    .parent()
                    .ok_or_else(|| invalid("Expected a profile file"))?;
                if !fs::metadata(&file).map_err(unavailable)?.is_file() {
                    return Err(invalid("Expected a regular TOML profile file"));
                }
                let mut profile =
                    Profile::from_toml(&fs::read_to_string(&file).map_err(unavailable)?)?;
                self.overrides.apply_for_pairs(
                    &profile.folders,
                    &mut options,
                    &mut profile.filters,
                )?;
                let request = RunRequest {
                    profile,
                    excluded_pairs: self.exclude_pairs,
                };
                let report = request.scan(base, &options, cancel, |_| {})?;
                report.require_complete()?;
                page.render(
                    &file,
                    Some(report.profile()),
                    report.pairs(),
                    report.profile().filters.respects_gitignore(&options),
                    report.progress(),
                    cancel,
                )
            }
            (Some(_), None) => Err(invalid("Pair exclusions require a profile")),
            _ => Err(invalid("Supply exactly one folder path or TOML profile")),
        }
    }
}

// Single-root requests have no persistent pair ID.
fn single_error(mut error: SyncError) -> SyncError {
    error.location = None;
    error
}

impl ExplainInput {
    pub fn execute(
        self,
        mut options: FilterOptions,
        cancel: &CancellationToken,
    ) -> Result<Explanation, SyncError> {
        cancel.check()?;
        let root = match self.root {
            Some(root) => absolute(&root)?,
            None => {
                let cwd = std::env::current_dir().map_err(unavailable)?;
                if self.path.is_relative() || self.path.starts_with(&cwd) {
                    cwd
                } else {
                    let parent = self
                        .path
                        .parent()
                        .ok_or_else(|| invalid("Expected a path below a folder"))?;
                    absolute(parent)?
                }
            }
        };
        let relative = if self.path.is_absolute() {
            self.path
                .strip_prefix(&root)
                .map_err(|_| invalid("Path must be inside root"))?
        } else {
            &self.path
        };
        let normalized: PathBuf = relative.iter().filter(|part| *part != ".").collect();
        let path = RelativePath::from_native(&normalized).map_err(invalid)?;
        let mut filters = Filters::default();
        let single = FolderPair::new(&root, &root);
        let pair_id = single.id;
        self.overrides
            .apply_for_pairs(&[single], &mut options, &mut filters)?;
        let details = cleansync_core::explain_path_detailed(
            &root,
            &path,
            self.directory,
            Some(pair_id),
            &filters,
            &options,
            cancel,
        )
        .map_err(single_error)?;
        cancel.check()?;
        bounded(Explanation {
            schema_version: SCHEMA_VERSION,
            root,
            path,
            respect_gitignore: filters.respects_gitignore(&options),
            ignored: details.exclusion.is_some(),
            exclusion: details.exclusion,
            applied_bypasses: details.applied_bypasses,
        })
    }
}

const MAX_BYTES: usize = 128 * 1024;

fn bounded<T: Serialize>(value: T) -> Result<T, SyncError> {
    let bytes = serde_json::to_vec(&value).map_err(|e| invalid(e.to_string()))?;
    if bytes.len() > MAX_BYTES {
        return Err(invalid(
            "Result exceeds 128 KiB. Request a smaller page or shorter rules.",
        ));
    }
    Ok(value)
}

/// Wait for workers on cancellation. Dropping the request also signals them.
/// An individual filesystem call may still take time to return.
pub async fn run<T: Send + 'static>(
    timeout: Option<u32>,
    stop: impl Future<Output = ()>,
    work: impl FnOnce(&CancellationToken) -> Result<T, SyncError> + Send + 'static,
) -> Result<T, SyncError> {
    struct Guard(CancellationToken);
    impl Drop for Guard {
        fn drop(&mut self) {
            self.0.cancel();
        }
    }
    let guard = Guard(CancellationToken::default());
    let token = guard.0.clone();
    if timeout == Some(0) {
        return Err(SyncError::new(ErrorCode::Cancelled, "Job cancelled"));
    }
    let mut task = tokio::task::spawn_blocking(move || work(&token));
    let deadline = async {
        match timeout {
            Some(secs) => tokio::time::sleep(Duration::from_secs(secs.into())).await,
            None => std::future::pending().await,
        }
    };
    tokio::select! {
        biased;
        _ = stop => {},
        _ = deadline => {},
        result = &mut task => return result.map_err(|e| SyncError::new(ErrorCode::Unexpected, e.to_string()))?,
    }
    guard.0.cancel();
    let _ = task.await;
    Err(SyncError::new(ErrorCode::Cancelled, "Job cancelled"))
}

#[tokio::test]
async fn cancellation_joins_an_active_worker() {
    let (started, ready) = tokio::sync::oneshot::channel();
    let (finished, mut done) = tokio::sync::oneshot::channel();
    let result = run(None, async { ready.await.unwrap() }, move |cancel| {
        started.send(()).unwrap();
        let start = std::time::Instant::now();
        while !cancel.is_cancelled() && start.elapsed() < Duration::from_secs(5) {
            std::thread::sleep(Duration::from_millis(1));
        }
        finished.send(cancel.is_cancelled()).unwrap();
        Ok(())
    })
    .await;
    assert_eq!(result.unwrap_err().code, ErrorCode::Cancelled);
    assert!(done.try_recv().unwrap());
}
