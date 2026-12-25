//! Shared execution, job-status and cancellation requests for CLI and MCP.

use std::{
    collections::BTreeSet,
    path::{Path, PathBuf},
};

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::{CreatePlanInput, Overrides};
use crate::{
    ActiveJobRegistry, CancellationToken, Comparison, CopyConcurrency, DeletionPolicy, ErrorCode,
    ExecuteOptions, FilterOptions, HistoryStore, JobState, OsCopyBackend, OsTrashAdapter, PairId,
    PlanStore, RunIssue, RunOutcome, RunRecord, SCHEMA_VERSION, SyncError, SyncMode, SystemClock,
    TransferSnapshot, authorize_mcp_plan_execution, execute_plan, execute_validated_plan,
    plan_store::now_unix_s, validate_copy_concurrency,
};

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ApplyPlanInput {
    /// Plan identifier returned by create_sync_plan or `cleansync-cli plan`.
    pub plan_id: String,
    /// Validate and preflight without modifying files or recording sync history.
    #[serde(default)]
    pub dry_run: bool,
    /// Override per-device copy concurrency ("auto" or 1..=64).
    pub copy_concurrency: Option<CopyConcurrency>,
    /// Override post-copy BLAKE3 verification.
    pub verify_after_copy: Option<bool>,
    /// Explicitly authorize permanent deletion when the plan uses permanent policy.
    #[serde(default)]
    pub allow_permanent: bool,
    /// Cooperative timeout in seconds. Zero cancels immediately.
    pub timeout: Option<u32>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SyncInput {
    pub left: Option<PathBuf>,
    pub right: Option<PathBuf>,
    pub profile: Option<PathBuf>,
    #[serde(default)]
    pub exclude_pairs: BTreeSet<PairId>,
    pub mode: Option<SyncMode>,
    pub method: Option<Comparison>,
    pub deletion_policy: Option<DeletionPolicy>,
    pub confirm_deletions: Option<bool>,
    #[serde(default)]
    pub dry_run: bool,
    pub copy_concurrency: Option<CopyConcurrency>,
    pub verify_after_copy: Option<bool>,
    #[serde(default)]
    pub allow_permanent: bool,
    #[serde(flatten)]
    pub overrides: Overrides,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct JobStatusInput {
    /// Job identifier returned by apply_sync_plan or `cleansync-cli apply` / `sync`.
    pub job_id: String,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CancelJobInput {
    /// Active job identifier to cancel.
    pub job_id: String,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct JobsListInput {
    /// Maximum number of recent jobs to return (1..=200, default 20).
    #[schemars(range(min = 1, max = 200))]
    pub limit: Option<u16>,
}

#[derive(Clone, Debug, Serialize, JsonSchema)]
pub struct FailedItem {
    pub pair_id: PairId,
    pub path: String,
    pub error: SyncError,
}

#[derive(Clone, Debug, Serialize, JsonSchema)]
pub struct ExecutionResult {
    #[schemars(extend("const" = SCHEMA_VERSION))]
    pub schema_version: u8,
    pub job_id: String,
    pub plan_id: String,
    pub state: JobState,
    pub outcome: RunOutcome,
    pub dry_run: bool,
    pub mode: SyncMode,
    pub effective_copy_limit: usize,
    pub created_dirs: usize,
    pub copied_files: usize,
    /// Entries confirmed in the Recycle Bin or Trash.
    pub trashed: usize,
    pub permanently_deleted: usize,
    /// Entries an older version removed without confirming they were recycled.
    pub removed_unverified: usize,
    pub skipped: usize,
    pub failed_count: usize,
    pub bytes_copied: u64,
    pub warnings: Vec<SyncError>,
    pub failed: Vec<FailedItem>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub issues: Vec<RunIssue>,
}

impl From<RunRecord> for ExecutionResult {
    fn from(r: RunRecord) -> Self {
        let issues = r.effective_issues();
        let (trashed, removed_unverified) = (r.confirmed_recycled(), r.unverified_removals());
        let failed: Vec<FailedItem> = r
            .failed
            .into_iter()
            .map(|(k, error)| FailedItem {
                pair_id: k.pair_id,
                path: k.relative_path.as_path().display().to_string(),
                error,
            })
            .collect();
        let failed_count = failed.len();
        Self {
            schema_version: SCHEMA_VERSION,
            job_id: r.job_id,
            plan_id: r.plan_id,
            state: r.state,
            outcome: r.outcome,
            dry_run: r.dry_run,
            mode: r.mode,
            effective_copy_limit: r.effective_copy_limit,
            created_dirs: r.created_dirs.len(),
            copied_files: r.copied_files.len(),
            trashed,
            permanently_deleted: r.permanently_deleted.len(),
            removed_unverified,
            skipped: r.skipped.len(),
            failed_count,
            bytes_copied: r.bytes_copied,
            warnings: r.warnings,
            failed,
            issues,
        }
    }
}

#[derive(Clone, Debug, Serialize, JsonSchema)]
pub struct JobStatusResult {
    #[schemars(extend("const" = SCHEMA_VERSION))]
    pub schema_version: u8,
    pub job_id: String,
    pub plan_id: String,
    pub state: JobState,
    pub outcome: RunOutcome,
    pub dry_run: bool,
    pub started_at_unix_s: i64,
    pub completed_at_unix_s: Option<i64>,
    pub effective_copy_limit: usize,
    pub created_dirs: usize,
    pub copied_files: usize,
    /// Entries confirmed in the Recycle Bin or Trash.
    pub trashed: usize,
    pub permanently_deleted: usize,
    /// Entries an older version removed without confirming they were recycled.
    pub removed_unverified: usize,
    pub skipped: usize,
    pub failed_count: usize,
    pub bytes_copied: u64,
    pub warnings: Vec<SyncError>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub issues: Vec<RunIssue>,
    pub progress: Option<TransferSnapshot>,
}

#[derive(Clone, Debug, Serialize, JsonSchema)]
pub struct JobSummaryItem {
    pub job_id: String,
    pub plan_id: String,
    pub profile_name: String,
    pub mode: SyncMode,
    pub state: JobState,
    pub outcome: RunOutcome,
    pub started_at_unix_s: i64,
    pub completed_at_unix_s: Option<i64>,
    pub copied_files: usize,
    pub deleted_files: usize,
    pub failed_count: usize,
    pub bytes_copied: u64,
}

#[derive(Clone, Debug, Serialize, JsonSchema)]
pub struct JobsListResult {
    #[schemars(extend("const" = SCHEMA_VERSION))]
    pub schema_version: u8,
    pub jobs: Vec<JobSummaryItem>,
}

#[derive(Clone, Debug, Serialize, JsonSchema)]
pub struct CancelJobResult {
    #[schemars(extend("const" = SCHEMA_VERSION))]
    pub schema_version: u8,
    pub job_id: String,
    pub state: JobState,
    pub cancelled: bool,
}

impl ApplyPlanInput {
    pub fn execute_cli(
        self,
        data_dir: &Path,
        filter_options: FilterOptions,
        cancel: &CancellationToken,
        on_progress: impl Fn(TransferSnapshot) + Send + Sync,
    ) -> Result<ExecutionResult, SyncError> {
        if let Some(conc) = self.copy_concurrency {
            validate_copy_concurrency(conc)?;
        }
        let record = execute_plan(
            data_dir,
            &self.plan_id,
            &ExecuteOptions {
                dry_run: self.dry_run,
                allow_permanent: self.allow_permanent,
                concurrency: self.copy_concurrency,
                verify_after_copy: self.verify_after_copy,
                filter_options,
                ..ExecuteOptions::default()
            },
            &OsCopyBackend,
            &OsTrashAdapter,
            &SystemClock::default(),
            cancel,
            on_progress,
        )?;
        Ok(record.into())
    }

    pub fn execute_mcp(
        self,
        data_dir: &Path,
        filter_options: FilterOptions,
        registry: &ActiveJobRegistry,
        cancel: &CancellationToken,
    ) -> Result<ExecutionResult, SyncError> {
        if let Some(conc) = self.copy_concurrency {
            validate_copy_concurrency(conc)?;
        }
        let now_s = now_unix_s();
        if self.dry_run {
            let policy = crate::PortableState::load_mcp_policy(data_dir)
                .map_err(|e| SyncError::new(ErrorCode::PermissionDenied, e.to_string()))?;
            let stored = PlanStore::open(data_dir)?.load(&self.plan_id)?;
            let uses_bypasses = !stored.plan.profile.filters.bypasses.is_empty()
                || !filter_options.bypasses.is_empty()
                || !stored.plan.applied_bypasses.is_empty();
            policy.check_filter_override(uses_bypasses, false)?;
            let record = execute_plan(
                data_dir,
                &self.plan_id,
                &ExecuteOptions {
                    dry_run: true,
                    allow_permanent: self.allow_permanent,
                    concurrency: self.copy_concurrency,
                    verify_after_copy: self.verify_after_copy,
                    now_unix_s: Some(now_s),
                    filter_options,
                    ..ExecuteOptions::default()
                },
                &OsCopyBackend,
                &OsTrashAdapter,
                &SystemClock::default(),
                cancel,
                |_| {},
            )?;
            return Ok(record.into());
        }

        // Enforce live MCP policy, human approval and cross-process locks before any write!
        let validated =
            authorize_mcp_plan_execution(data_dir, &self.plan_id, &filter_options, now_s, cancel)?;
        let record = execute_validated_plan(
            data_dir,
            &validated,
            &ExecuteOptions {
                dry_run: false,
                allow_permanent: self.allow_permanent,
                concurrency: self.copy_concurrency,
                verify_after_copy: self.verify_after_copy,
                now_unix_s: Some(now_s),
                filter_options,
                ..ExecuteOptions::default()
            },
            &OsCopyBackend,
            &OsTrashAdapter,
            &SystemClock::default(),
            cancel,
            Some(registry),
            |_| {},
        )?;
        Ok(record.into())
    }
}

impl SyncInput {
    pub fn execute_cli(
        self,
        data_dir: &Path,
        filter_options: FilterOptions,
        cancel: &CancellationToken,
        on_progress: impl Fn(TransferSnapshot) + Send + Sync,
    ) -> Result<ExecutionResult, SyncError> {
        // Validate copy concurrency BEFORE scanning.
        if let Some(conc) = self.copy_concurrency {
            validate_copy_concurrency(conc)?;
        }
        let profile_id = self.profile.as_ref().and_then(|p| {
            crate::ProfileStore::resolve_arg(data_dir, p)
                .ok()
                .and_then(|(_, id)| id)
                .or_else(|| {
                    p.file_stem()
                        .and_then(|s| s.to_str())
                        .map(ToOwned::to_owned)
                })
        });
        let plan_input = CreatePlanInput {
            left: self.left,
            right: self.right,
            profile: self.profile,
            exclude_pairs: self.exclude_pairs,
            mode: self.mode,
            method: self.method,
            deletion_policy: self.deletion_policy,
            confirm_deletions: self.confirm_deletions,
            custom_rules: None,
            resolutions: Vec::new(),
            overrides: self.overrides,
        };
        let summary = plan_input.execute(data_dir, filter_options.clone(), cancel)?;
        if !self.dry_run && summary.requires_approval {
            return Err(SyncError::new(
                ErrorCode::SafetyCheckFailed,
                format!(
                    "Plan {} requires explicit approval before execution. Inspect with `cleansync-cli plan show {}` and approve with `cleansync-cli plan approve {}`.",
                    summary.plan_id, summary.plan_id, summary.plan_id
                ),
            ));
        }
        let record = execute_plan(
            data_dir,
            &summary.plan_id,
            &ExecuteOptions {
                profile_id,
                dry_run: self.dry_run,
                allow_permanent: self.allow_permanent,
                concurrency: self.copy_concurrency,
                verify_after_copy: self.verify_after_copy,
                filter_options,
                ..ExecuteOptions::default()
            },
            &OsCopyBackend,
            &OsTrashAdapter,
            &SystemClock::default(),
            cancel,
            on_progress,
        )?;
        Ok(record.into())
    }
}

impl JobStatusInput {
    pub fn execute(
        self,
        data_dir: &Path,
        registry: Option<&ActiveJobRegistry>,
    ) -> Result<JobStatusResult, SyncError> {
        if let Some((plan_id, started_at, snap)) = registry.and_then(|r| r.snapshot(&self.job_id)) {
            return Ok(JobStatusResult {
                schema_version: SCHEMA_VERSION,
                job_id: self.job_id,
                plan_id,
                state: JobState::Running,
                outcome: RunOutcome::Success,
                dry_run: false,
                started_at_unix_s: started_at,
                completed_at_unix_s: None,
                effective_copy_limit: snap.effective_copy_limit,
                created_dirs: snap.totals.folders_created as usize,
                copied_files: (snap.totals.files_created + snap.totals.files_updated) as usize,
                trashed: snap.totals.recycled as usize,
                permanently_deleted: snap.totals.permanently_deleted as usize,
                removed_unverified: 0,
                skipped: snap.skipped_items as usize,
                failed_count: snap.error_count as usize,
                bytes_copied: snap.bytes_completed,
                warnings: Vec::new(),
                issues: Vec::new(),
                progress: Some(snap),
            });
        }
        let history = HistoryStore::open(data_dir)?;
        let r = history.load_run(&self.job_id)?;
        let issues = r.effective_issues();
        let (trashed, removed_unverified) = (r.confirmed_recycled(), r.unverified_removals());
        Ok(JobStatusResult {
            schema_version: SCHEMA_VERSION,
            job_id: r.job_id,
            plan_id: r.plan_id,
            state: r.state,
            outcome: r.outcome,
            dry_run: r.dry_run,
            started_at_unix_s: r.started_at_unix_s,
            completed_at_unix_s: r.completed_at_unix_s,
            effective_copy_limit: r.effective_copy_limit,
            created_dirs: r.created_dirs.len(),
            copied_files: r.copied_files.len(),
            trashed,
            permanently_deleted: r.permanently_deleted.len(),
            removed_unverified,
            skipped: r.skipped.len(),
            failed_count: r.failed.len(),
            bytes_copied: r.bytes_copied,
            warnings: r.warnings,
            issues,
            progress: None,
        })
    }
}

impl CancelJobInput {
    pub fn execute(
        self,
        data_dir: &Path,
        registry: Option<&ActiveJobRegistry>,
    ) -> Result<CancelJobResult, SyncError> {
        if registry.is_some_and(|r| r.cancel(&self.job_id)) {
            return Ok(CancelJobResult {
                schema_version: SCHEMA_VERSION,
                job_id: self.job_id,
                state: JobState::Cancelled,
                cancelled: true,
            });
        }
        let history = HistoryStore::open(data_dir)?;
        let record = history.load_run(&self.job_id)?;
        if record.state == JobState::Running {
            // Leftover running record from another terminated process -> mark interrupted.
            let _ = PlanStore::open(data_dir);
            let mut updated = record;
            updated.state = JobState::Cancelled;
            updated.outcome = RunOutcome::Cancelled;
            updated.completed_at_unix_s = Some(now_unix_s());
            history.save_run(&updated)?;
            return Ok(CancelJobResult {
                schema_version: SCHEMA_VERSION,
                job_id: self.job_id,
                state: JobState::Cancelled,
                cancelled: true,
            });
        }
        Ok(CancelJobResult {
            schema_version: SCHEMA_VERSION,
            job_id: self.job_id,
            state: record.state,
            cancelled: false,
        })
    }
}

impl JobsListInput {
    pub fn execute(
        self,
        data_dir: &Path,
        _registry: Option<&ActiveJobRegistry>,
    ) -> Result<JobsListResult, SyncError> {
        let limit = match self.limit {
            Some(0) => {
                return Err(SyncError::new(
                    ErrorCode::InvalidArguments,
                    "Limit must be between 1 and 200",
                ));
            }
            Some(n) if n > 200 => {
                return Err(SyncError::new(
                    ErrorCode::InvalidArguments,
                    "Limit must be between 1 and 200",
                ));
            }
            Some(n) => usize::from(n),
            None => 20,
        };
        let history = HistoryStore::open(data_dir)?;
        let runs = history.list_runs(limit)?;
        let jobs = runs
            .into_iter()
            .map(|r| JobSummaryItem {
                job_id: r.job_id,
                plan_id: r.plan_id,
                profile_name: r.profile_name,
                mode: r.mode,
                state: r.state,
                outcome: r.outcome,
                started_at_unix_s: r.started_at_unix_s,
                completed_at_unix_s: r.completed_at_unix_s,
                copied_files: r.copied_files.len(),
                deleted_files: r.trashed.len() + r.permanently_deleted.len(),
                failed_count: r.failed.len(),
                bytes_copied: r.bytes_copied,
            })
            .collect();
        Ok(JobsListResult {
            schema_version: SCHEMA_VERSION,
            jobs,
        })
    }
}
