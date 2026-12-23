//! Read-only traversal. Pair results keep their configured order regardless of
//! worker scheduling. Only this module can construct a complete scan.
mod directory;
pub(crate) mod listing;

use std::{
    path::Path,
    sync::Mutex,
    thread,
    time::{Duration, Instant},
};

use rayon::prelude::*;
use serde::Serialize;

use super::{Exclusion, RelativePath, ScanEntry, Side};
use crate::{
    CancellationToken, DirectoryFilter, EntryKind, ErrorCode, ErrorLocation, FileBypass,
    FilterDecision, FilterOptions, Filters, FolderPair, PairId, Profile, SyncError, SyncMode,
    filter::is_link,
};

/// Counts are per observed filesystem entry. Skipped directories do not
/// contribute hypothetical descendants. Total work is unknown until completion.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
pub struct ScanProgress {
    /// Most recently sampled pair. Parallel workers can visit several at once.
    pub pair_id: Option<PairId>,
    pub entries_seen: u64,
    pub ignored_files: u64,
    pub pruned_directories: u64,
    pub skipped_links: u64,
    pub pairs_finished: usize,
}

#[derive(Debug, PartialEq, Eq, Serialize)]
pub struct PairScan {
    pub pair_id: PairId,
    pub destination_exists: bool,
    pub root_exclusion: Option<Exclusion>,
    pub entries: Vec<ScanEntry>,
    pub errors: Vec<SyncError>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub applied_bypasses: Vec<FileBypass>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ExplainDetails {
    pub exclusion: Option<Exclusion>,
    pub applied_bypasses: Vec<FileBypass>,
}

/// Immutable, in-process evidence. Serialized output is for display only.
#[derive(Debug, Serialize)]
pub struct ScanReport {
    profile: Profile,
    pairs: Vec<PairScan>,
    progress: ScanProgress,
}

/// A prerequisite for destructive planning. Approval and execution-time
/// revalidation are separate requirements.
#[derive(Clone, Copy, Debug)]
pub struct CompleteScan<'a>(&'a ScanReport);

impl CompleteScan<'_> {
    pub fn report(&self) -> &ScanReport {
        self.0
    }
}

impl ScanReport {
    pub fn profile(&self) -> &Profile {
        &self.profile
    }

    pub fn pairs(&self) -> &[PairScan] {
        &self.pairs
    }

    pub fn progress(&self) -> ScanProgress {
        self.progress
    }

    pub fn require_complete(&self) -> Result<CompleteScan<'_>, SyncError> {
        if let Some(first) = self.pairs.iter().find_map(|pair| pair.errors.first()) {
            return Err(SyncError {
                code: ErrorCode::PartialCompletion,
                message: format!("Incomplete scan: {first}"),
                location: first.location.clone(),
            });
        }
        Ok(CompleteScan(self))
    }
}

struct Reporter<'a> {
    send: &'a mut (dyn FnMut(ScanProgress) + Send),
    counts: ScanProgress,
    last: Option<Instant>,
}

struct Job<'a> {
    cancel: &'a CancellationToken,
    progress: Mutex<Reporter<'a>>,
}

fn worker_pool(parallel: bool) -> Result<rayon::ThreadPool, SyncError> {
    let workers = if parallel {
        thread::available_parallelism().map_or(1, |n| n.get().min(4))
    } else {
        1
    };
    rayon::ThreadPoolBuilder::new()
        .num_threads(workers)
        .thread_name(|n| format!("cleansync-scan-{n}"))
        .build()
        .map_err(|e| SyncError::new(ErrorCode::Unexpected, e.to_string()))
}

impl Job<'_> {
    fn walk(
        &self,
        pair: &FolderPair,
        filter: DirectoryFilter,
        destination_exists: bool,
    ) -> Result<PairScan, SyncError> {
        let mut result = PairScan {
            pair_id: pair.id,
            destination_exists,
            root_exclusion: filter.root_exclusion().cloned(),
            entries: Vec::new(),
            errors: Vec::new(),
            applied_bypasses: Vec::new(),
        };
        if result.root_exclusion.is_none() {
            directory::walk(self, pair, filter, &mut result)?;
        }
        Ok(result)
    }

    fn record(&self, delta: ScanProgress) {
        let mut reporter = self.progress.lock().unwrap();
        let counts = &mut reporter.counts;
        if delta.pair_id.is_some() {
            counts.pair_id = delta.pair_id;
        }
        counts.entries_seen += delta.entries_seen;
        counts.ignored_files += delta.ignored_files;
        counts.pruned_directories += delta.pruned_directories;
        counts.skipped_links += delta.skipped_links;
        counts.pairs_finished += delta.pairs_finished;
        if reporter
            .last
            .is_none_or(|t| t.elapsed() >= Duration::from_millis(100))
        {
            reporter.last = Some(Instant::now());
            let snapshot = reporter.counts;
            (reporter.send)(snapshot);
        }
    }
}

impl Profile {
    /// Scan a selected profile without creating folders or reading file contents
    /// other than rule files. Progress callbacks are serialized across workers
    /// and must return promptly. Cancellation discards all partial results.
    pub fn scan(
        self,
        base: &Path,
        options: &FilterOptions,
        cancel: &CancellationToken,
        mut progress: impl FnMut(ScanProgress) + Send,
    ) -> Result<ScanReport, SyncError> {
        cancel.check()?;
        let mut profile = self.resolve_roots_with(base, || cancel.check())?;
        profile.filters.respect_gitignore = Some(profile.filters.respects_gitignore(options));
        if !options.bypasses.is_empty() {
            let valid_ids: std::collections::HashSet<PairId> =
                profile.folders.iter().map(|p| p.id).collect();
            for bypass in &options.bypasses {
                bypass.validate()?;
                if valid_ids.contains(&bypass.pair_id) && !profile.filters.bypasses.contains(bypass)
                {
                    profile.filters.bypasses.push(bypass.clone());
                }
            }
            profile.filters.bypasses.sort();
            profile.filters.bypasses.dedup();
        }
        let job = Job {
            cancel,
            progress: Mutex::new(Reporter {
                send: &mut progress,
                counts: ScanProgress::default(),
                last: None,
            }),
        };
        let pool = worker_pool(profile.performance.parallel_scanning)?;
        let pairs = pool.install(|| {
            profile
                .folders
                .par_iter()
                .map(|pair| {
                    cancel.check()?;
                    let right_exists = directory::check_roots(pair)?;
                    cancel.check()?;
                    let filter =
                        DirectoryFilter::new(pair, profile.mode, &profile.filters, options)?;
                    let result = job.walk(pair, filter, right_exists)?;
                    job.record(ScanProgress {
                        pair_id: Some(pair.id),
                        pairs_finished: 1,
                        ..Default::default()
                    });
                    Ok(result)
                })
                .collect::<Result<Vec<_>, SyncError>>()
        })?;
        cancel.check()?;
        let reporter = job.progress.into_inner().unwrap();
        (reporter.send)(reporter.counts);
        let report = ScanReport {
            profile,
            pairs,
            progress: reporter.counts,
        };
        report.check_roots(cancel)?;
        Ok(report)
    }
}

impl ScanReport {
    pub(crate) fn comparison_parts(&mut self) -> (&Profile, &mut [PairScan]) {
        (&self.profile, &mut self.pairs)
    }

    pub(crate) fn check_roots(&self, cancel: &CancellationToken) -> Result<(), SyncError> {
        // A drive can disappear while another pair is still scanning.
        for (pair, result) in self.profile.folders.iter().zip(&self.pairs) {
            cancel.check()?;
            if directory::check_roots(pair)? != result.destination_exists {
                return Err(located(
                    SyncError::new(
                        ErrorCode::PathUnavailable,
                        format!("Destination availability changed: {}", pair.right.display()),
                    ),
                    pair.id,
                    Some(Side::Right),
                    None,
                ));
            }
        }
        cancel.check()
    }
}

// A single root uses only the source scope. The walker's absent right side
// never enumerates a second folder or produces evidence for sync planning.
fn single_root(
    root: &Path,
    pair_id: Option<PairId>,
    filters: &Filters,
    options: &FilterOptions,
) -> Result<(FolderPair, DirectoryFilter), SyncError> {
    if !root.is_absolute() {
        return Err(SyncError::new(
            ErrorCode::InvalidArguments,
            "Expected an absolute scan root",
        ));
    }
    listing::check_dir(root)?;
    let mut pair = FolderPair::new(root, root);
    if let Some(id) = pair_id {
        pair.id = id;
    } else if let Some(first) = filters
        .bypasses
        .first()
        .or_else(|| options.bypasses.first())
    {
        pair.id = first.pair_id;
    }
    let filter = DirectoryFilter::new(&pair, SyncMode::Update, filters, options)?;
    Ok((pair, filter))
}

/// Inspect one directory without a destination. The internal pair ID is transient.
pub fn scan_folder(
    root: &Path,
    filters: &Filters,
    options: &FilterOptions,
    cancel: &CancellationToken,
) -> Result<(PairScan, ScanProgress), SyncError> {
    cancel.check()?;
    let (pair, filter) = single_root(root, None, filters, options)?;
    let mut ignore_progress = |_| {};
    let job = Job {
        cancel,
        progress: Mutex::new(Reporter {
            send: &mut ignore_progress,
            counts: ScanProgress::default(),
            last: None,
        }),
    };
    let result = worker_pool(true)?.install(|| job.walk(&pair, filter, false))?;
    cancel.check()?;
    listing::check_dir(root)?;
    Ok((result, job.progress.into_inner().unwrap().counts))
}

/// Follow the scanner's decisions down one branch, without listing siblings
/// or looking inside a skipped directory. Missing leaves can be hypothetical.
pub fn explain_path(
    root: &Path,
    path: &RelativePath,
    directory: bool,
    filters: &Filters,
    options: &FilterOptions,
    cancel: &CancellationToken,
) -> Result<Option<Exclusion>, SyncError> {
    explain_path_detailed(root, path, directory, None, filters, options, cancel)
        .map(|details| details.exclusion)
}

/// Like `explain_path`, also returning any single-file bypass rules that applied.
pub fn explain_path_detailed(
    root: &Path,
    path: &RelativePath,
    directory: bool,
    pair_id: Option<PairId>,
    filters: &Filters,
    options: &FilterOptions,
    cancel: &CancellationToken,
) -> Result<ExplainDetails, SyncError> {
    cancel.check()?;
    let (_, mut scope) = single_root(root, pair_id, filters, options)?;
    if let Some(reason) = scope.root_exclusion() {
        return Ok(ExplainDetails {
            exclusion: Some(reason.clone()),
            applied_bypasses: Vec::new(),
        });
    }
    let mut relative = std::path::PathBuf::new();
    for part in path.as_path() {
        cancel.check()?;
        relative.push(part);
        let full = root.join(&relative);
        let leaf = relative == path.as_path();
        let kind = match std::fs::symlink_metadata(&full) {
            Ok(meta) if is_link(&meta) => {
                return Ok(ExplainDetails {
                    exclusion: Some(Exclusion::Link),
                    applied_bypasses: Vec::new(),
                });
            }
            Ok(meta) if meta.is_dir() => EntryKind::Directory,
            Ok(meta) if meta.is_file() && leaf => EntryKind::File,
            Ok(_) => {
                return Err(SyncError::new(
                    ErrorCode::SafetyCheckFailed,
                    format!("Unexpected file type at {}", full.display()),
                ));
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                if directory || !leaf {
                    EntryKind::Directory
                } else {
                    EntryKind::File
                }
            }
            Err(e) => return Err(listing::io_error(&full, e)),
        };
        let key = RelativePath::from_native(&relative)
            .map_err(|e| SyncError::new(ErrorCode::InvalidArguments, e))?;
        let (decision, applied) = scope.entry_for_sides(&key, kind, true, true)?;
        match decision {
            FilterDecision::Exclude(reason) => {
                return Ok(ExplainDetails {
                    exclusion: Some(reason),
                    applied_bypasses: applied,
                });
            }
            FilterDecision::Descend(child) => scope = child,
            FilterDecision::Include => {
                return Ok(ExplainDetails {
                    exclusion: None,
                    applied_bypasses: applied,
                });
            }
        }
    }
    Ok(ExplainDetails {
        exclusion: None,
        applied_bypasses: Vec::new(),
    })
}

fn located(
    mut error: SyncError,
    pair_id: PairId,
    side: Option<Side>,
    path: Option<&RelativePath>,
) -> SyncError {
    error.location = Some(ErrorLocation {
        pair_id,
        side,
        relative_path: path.cloned(),
    });
    error
}
