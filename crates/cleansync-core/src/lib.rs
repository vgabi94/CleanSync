//! Filesystem scanning, comparison, synchronization plans and execution.
//! Keep interface-specific concerns out of the engine.

mod budget;
mod compare;
mod copy;
mod filter;
mod job;
mod plan;
mod profile;
mod remove;
mod scan;

pub use budget::{
    AdmissionEvent, AdmissionPermit, COPY_BUFFER_RESERVATION_BYTES, DEFAULT_GLOBAL_WORKERS,
    DEFAULT_MAX_BUFFER_BYTES, DEFAULT_MAX_OPEN_FILES, DeviceBudget, DeviceClass, DeviceId,
    EndpointDevice, EndpointResolver, MAX_FIXED_COPY_CONCURRENCY, OsEndpointResolver,
    ResourceLimits, resolve_copy_concurrency, validate_copy_concurrency,
};
pub use compare::{CompareOptions, CompareProgress, ComparisonReport, ConflictReason, Difference};
pub use copy::{
    CopyBackend, CopyOptions, CopyReport, OsCopyBackend, STAGING_PREFIX, StagedFile,
    VolumeIdentity, cleanup_staging_files, execute_copies, preflight_destinations,
};
pub use filter::{DirectoryFilter, FilterDecision, FilterOptions};
pub use job::{CancellationToken, ErrorCode, ErrorLocation, SyncError};
pub use plan::{
    Action, DEFAULT_PLAN_LIFETIME_S, LARGE_DELETE_WARNING_THRESHOLD, OperationCounts, Plan,
    PlanItem, PlanOptions,
};
pub use profile::{
    Comparison, CopyConcurrency, DeletionPolicy, Filters, FolderPair, PairId, Performance, Profile,
    Safety, SyncMode, resolve_lock_path, resolved_paths_overlap, roots_overlap,
};
pub use remove::{OsTrashAdapter, RemoveOptions, RemoveReport, TrashAdapter, execute_deletions};
pub use scan::{
    CompleteScan, EntryKey, EntryKind, Exclusion, FileState, PairScan, RelativePath, ScanEntry,
    ScanOutcome, ScanProgress, ScanReport, Side, explain_path, scan_folder,
};
