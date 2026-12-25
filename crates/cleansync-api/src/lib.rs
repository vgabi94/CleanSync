//! Shared application commands, job coordination and results for all interfaces.

use std::{collections::BTreeSet, path::Path};

use serde::{Deserialize, Serialize};

pub mod baseline_store;
mod cli_process;
pub mod history;
pub mod inspection;
pub mod jobs;
pub mod plan_store;
pub mod policy;
mod portable;
pub mod profiles_store;
mod progress;
mod run_log;
pub mod update_install;
pub mod updates;
pub use baseline_store::BaselineStore;
pub use history::{
    HistoryStore, IssueSeverity, JobState, OVERDUE_THRESHOLD_SECS, PhaseTimings, ProfileRunSummary,
    RunIssue, RunOutcome, RunRecord,
};
pub use jobs::{
    ActiveJobRegistry, ExecuteOptions, MonotonicClock, SystemClock, execute_plan,
    execute_validated_plan,
};
pub use plan_store::{
    ApprovalActor, PlanApproval, PlanStore, StoredPlan, ValidatedPlan, WriteLockGuard,
};
pub use policy::{
    AuditEntry, AuditLog, AuditOutcome, DEFAULT_MAX_FILES_PER_OPERATION, DEFAULT_MAX_TRANSFER_MB,
    McpAccess, McpPolicy, audit_mcp_tool, authorize_mcp_plan_execution,
};
pub use portable::{
    DesktopLayout, PortableState, SETTINGS_VERSION, Settings, format_copy_concurrency,
    parse_batch_files_str, parse_copy_concurrency_str,
};
pub use profiles_store::{ProfileStore, SavedProfile};
pub use progress::{
    ActivityItem, CurrentOperation, OperationKind, OutcomeTotals, StageProgress, StageStatus,
    TransferSnapshot, TransferStage, TransferTracker,
};
pub use run_log::run_log_path;
pub use update_install::{
    AnchoredKeyVerifier, InstallError, InstallOutcome, ManifestAsset, OsRestartRunner,
    ReleaseManifest, RestartRunner, SignatureVerifier, SignedManifest, UPDATE_STAGING_PREFIX,
    UpdateConsent, UpdateInstallPhase, UpdateInstallProgress, cleanup_update_artifacts, cli_beside,
    default_release_verifier, install_verified_release,
};
pub use updates::{
    DEFAULT_RELEASES_URL, GitHubAsset, GitHubRelease, HttpReleaseTransport, ReleaseAsset,
    ReleaseOffer, ReleaseTarget, ReleaseTransport, SemVer, UpdateCheckOutcome, UpdateError,
    check_for_updates,
};

/// Wire format version, independent of the settings file and app release.
pub const SCHEMA_VERSION: u8 = 1;
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

pub use cleansync_core::{
    AUTO_SSD_COPIES, Action, ActionEvent, ActionOutcome, AdmissionEvent, AdmissionPermit,
    BaselineEntry, BypassScope, COPY_BUFFER_RESERVATION_BYTES, CancellationToken, CompareOptions,
    CompareProgress, Comparison, ComparisonReport, CompleteScan, ConflictOrigin, ConflictReason,
    CopyBackend, CopyConcurrency, CopyOptions, CopyReport, CopyTimings, CustomAction, CustomRules,
    DEFAULT_BATCH_FILES, DEFAULT_GLOBAL_WORKERS, DEFAULT_MAX_BUFFER_BYTES, DEFAULT_MAX_OPEN_FILES,
    DEFAULT_PLAN_LIFETIME_S, DeletionPolicy, DetectedRename, DeviceBudget, DeviceClass, DeviceId,
    Difference, DirectoryFilter, EndpointDevice, EntryKey, EntryKind, ErrorCode, ErrorLocation,
    Exclusion, ExplainDetails, FileBypass, FileState, FilterDecision, FilterOptions, Filters,
    FolderPair, LARGE_DELETE_WARNING_THRESHOLD, MAX_BATCH_FILES, MAX_FIXED_COPY_CONCURRENCY,
    OperationCounts, OsCopyBackend, OsTrashAdapter, PairBaseline, PairId, PairScan, Performance,
    Plan, PlanItem, PlanOptions, Profile, RecycleItem, RecycleStep, RelativePath, RemoveOptions,
    RemoveReport, ResourceLimits, ReviewedAction, ReviewedComparison, STAGING_PREFIX, Safety,
    ScanEntry, ScanOutcome, ScanProgress, ScanReport, Side, StagedFile, SyncError, SyncMode,
    TrashAdapter, TrashOutcome, VolumeIdentity, canonical_rule_source, classify_two_way,
    cleanup_staging_files, execute_copies, execute_deletions, explain_path_detailed,
    format_local_datetime, format_local_hms, planned_copy_limit, preflight_destinations,
    resolve_copy_concurrency, validate_batch_files, validate_copy_concurrency,
};

/// Temporary selections belong to one invocation and never change the saved profile.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RunRequest {
    pub profile: Profile,
    #[serde(default)]
    pub excluded_pairs: BTreeSet<PairId>,
}

impl RunRequest {
    /// Blocking, read-only scan. Run off the UI or async runtime thread.
    /// Discard excluded pairs before any root resolution or rule lookup.
    pub fn scan(
        self,
        base: &Path,
        options: &FilterOptions,
        cancel: &CancellationToken,
        progress: impl FnMut(ScanProgress) + Send,
    ) -> Result<ScanReport, SyncError> {
        cancel.check()?;
        self.select_pairs()?.scan(base, options, cancel, progress)
    }

    /// Resolve the selection before opening any root. A stale selection must
    /// never silently include a pair the caller intended to skip.
    pub fn into_selected_profile(self) -> Result<Profile, SyncError> {
        let profile = self.select_pairs()?;
        profile.validate()?;
        Ok(profile)
    }

    fn select_pairs(mut self) -> Result<Profile, SyncError> {
        FolderPair::check_ids(&self.profile.folders)
            .map_err(|message| SyncError::new(ErrorCode::InvalidArguments, message))?;
        self.profile
            .folders
            .retain(|pair| !self.excluded_pairs.remove(&pair.id));
        if !self.excluded_pairs.is_empty() || self.profile.folders.is_empty() {
            return Err(SyncError::new(
                ErrorCode::InvalidArguments,
                "Select at least one pair and exclude only known pair IDs",
            ));
        }
        Ok(self.profile)
    }

    /// Resolve only the selected pairs. For saved profiles, pass the absolute
    /// directory containing the profile, never an implicit working directory.
    pub fn into_resolved_profile(self, base: &Path) -> Result<Profile, SyncError> {
        self.select_pairs()?.resolve_roots(base)
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Phase {
    Scanning,
    Comparing,
    Planning,
    Transferring,
    Verifying,
    Paused,
    Cancelling,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct ActiveTransfer {
    pub key: EntryKey,
    pub target: Side,
    pub bytes_copied: u64,
    pub total_bytes: u64,
    /// Recent speed of this file. Absent until it has run long enough to tell.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bytes_per_second: Option<u64>,
}

/// Totals and ETA may be unknown, especially during discovery.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct Progress {
    pub job_id: String,
    pub phase: Phase,
    pub items_completed: u64,
    pub items_total: Option<u64>,
    pub bytes_completed: u64,
    pub bytes_total: Option<u64>,
    pub bytes_per_second: u64,
    pub eta_seconds: Option<u64>,
    pub active: Vec<ActiveTransfer>,
}
