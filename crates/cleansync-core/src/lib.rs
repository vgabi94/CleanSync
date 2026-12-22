//! Filesystem scanning, comparison, synchronization plans and execution.
//! Keep interface-specific concerns out of the engine.

mod compare;
mod filter;
mod job;
mod plan;
mod profile;
mod scan;

pub use compare::{CompareOptions, CompareProgress, ComparisonReport, ConflictReason, Difference};
pub use filter::{DirectoryFilter, FilterDecision, FilterOptions};
pub use job::{CancellationToken, ErrorCode, ErrorLocation, SyncError};
pub use plan::{Action, Plan, PlanItem};
pub use profile::{
    Comparison, CopyConcurrency, DeletionPolicy, Filters, FolderPair, PairId, Performance, Profile,
    Safety, SyncMode,
};
pub use scan::{
    CompleteScan, EntryKey, EntryKind, Exclusion, FileState, PairScan, RelativePath, ScanEntry,
    ScanOutcome, ScanProgress, ScanReport, Side, explain_path, scan_folder,
};
