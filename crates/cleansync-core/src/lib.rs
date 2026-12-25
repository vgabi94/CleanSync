//! Filesystem scanning, comparison, synchronization plans and execution.
//! Keep interface-specific concerns out of the engine.

mod baseline;
mod budget;
mod compare;
mod copy;
mod drive;
mod event;
mod filter;
mod job;
mod plan;
mod profile;
mod remove;
mod scan;

pub use baseline::{BaselineEntry, PairBaseline, classify_two_way};
pub use budget::{
    AUTO_SSD_COPIES, AdmissionEvent, AdmissionPermit, COPY_BUFFER_RESERVATION_BYTES,
    DEFAULT_GLOBAL_WORKERS, DEFAULT_MAX_BUFFER_BYTES, DEFAULT_MAX_OPEN_FILES, DeviceBudget,
    DeviceClass, DeviceId, EndpointDevice, MAX_FIXED_COPY_CONCURRENCY, ResourceLimits,
    resolve_copy_concurrency, validate_copy_concurrency,
};
pub use compare::{CompareOptions, CompareProgress, ComparisonReport, ConflictReason, Difference};
pub use copy::{
    CopyBackend, CopyOptions, CopyReport, CopyTimings, DEFAULT_BATCH_FILES, MAX_BATCH_FILES,
    OsCopyBackend, STAGING_PREFIX, StagedFile, VolumeIdentity, cleanup_staging_files,
    execute_copies, planned_copy_limit, preflight_destinations, validate_batch_files,
};
pub use event::{ActionEvent, ActionOutcome};
pub use filter::{DirectoryFilter, FilterDecision, FilterOptions, canonical_rule_source};
pub use job::{
    CancellationToken, ErrorCode, ErrorLocation, SyncError, format_local_datetime, format_local_hms,
};
pub use plan::{
    Action, ConflictOrigin, DEFAULT_PLAN_LIFETIME_S, DetectedRename,
    LARGE_DELETE_WARNING_THRESHOLD, OperationCounts, Plan, PlanItem, PlanOptions, ReviewedAction,
    ReviewedComparison,
};
pub use profile::{
    BypassScope, Comparison, CopyConcurrency, CustomAction, CustomRules, DeletionPolicy,
    FileBypass, Filters, FolderPair, PairId, Performance, Profile, Safety, SyncMode,
    resolve_lock_path, resolved_paths_overlap, roots_overlap,
};
pub use remove::{
    OsTrashAdapter, RecycleItem, RecycleStep, RemoveOptions, RemoveReport, TrashAdapter,
    TrashOutcome, execute_deletions,
};
pub use scan::{
    CompleteScan, EntryKey, EntryKind, Exclusion, ExplainDetails, FileState, PairScan,
    RelativePath, ScanEntry, ScanOutcome, ScanProgress, ScanReport, Side, explain_path,
    explain_path_detailed, scan_folder,
};
