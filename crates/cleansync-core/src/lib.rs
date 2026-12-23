//! Filesystem scanning, comparison, synchronization plans and execution.
//! Keep interface-specific concerns out of the engine.

mod adaptive;
mod baseline;
mod budget;
mod compare;
mod copy;
mod filter;
mod job;
mod plan;
mod profile;
mod remove;
mod scan;

pub use adaptive::{
    ADAPTIVE_CONTROLLER_VERSION, AdaptiveConfig, AdaptiveCoordinator, AdaptiveDecisionEvent,
    AdaptiveReason, CachedHint, DEFAULT_AUTO_MAX_LIMIT, DEFAULT_BACKOFF_DROP_RATIO,
    DEFAULT_CACHE_TTL_SECS, DEFAULT_COOLDOWN_MS, DEFAULT_MIN_GAIN_RATIO,
    DEFAULT_NOISE_SPREAD_RATIO, DEFAULT_WARMUP_MS, DEFAULT_WINDOW_MS, DirectedPair, HintKey,
    LARGE_FILE_MIN_BYTES, PairController, TINY_FILE_MAX_BYTES, WindowObservation, WorkloadClass,
    current_machine_id,
};
pub use baseline::{BaselineEntry, PairBaseline, classify_two_way};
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
pub use filter::{DirectoryFilter, FilterDecision, FilterOptions, canonical_rule_source};
pub use job::{CancellationToken, ErrorCode, ErrorLocation, SyncError};
pub use plan::{
    Action, DEFAULT_PLAN_LIFETIME_S, DetectedRename, LARGE_DELETE_WARNING_THRESHOLD,
    OperationCounts, Plan, PlanItem, PlanOptions,
};
pub use profile::{
    Comparison, CopyConcurrency, CustomAction, CustomRules, DeletionPolicy, FileBypass, Filters,
    FolderPair, PairId, Performance, Profile, Safety, SyncMode, resolve_lock_path,
    resolved_paths_overlap, roots_overlap,
};
pub use remove::{OsTrashAdapter, RemoveOptions, RemoveReport, TrashAdapter, execute_deletions};
pub use scan::{
    CompleteScan, EntryKey, EntryKind, Exclusion, ExplainDetails, FileState, PairScan,
    RelativePath, ScanEntry, ScanOutcome, ScanProgress, ScanReport, Side, explain_path,
    explain_path_detailed, scan_folder,
};
