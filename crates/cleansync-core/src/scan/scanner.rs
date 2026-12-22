//! Read-only traversal. Pair results keep their configured order regardless of
//! worker scheduling. Only this module can construct a complete scan.
mod directory;
mod listing;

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
    CancellationToken, DirectoryFilter, ErrorCode, ErrorLocation, FilterOptions, PairId, Profile,
    SyncError,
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

impl Job<'_> {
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
        let job = Job {
            cancel,
            progress: Mutex::new(Reporter {
                send: &mut progress,
                counts: ScanProgress::default(),
                last: None,
            }),
        };
        let workers = if profile.performance.parallel_scanning {
            thread::available_parallelism().map_or(1, |n| n.get().min(4))
        } else {
            1
        };
        let pool = rayon::ThreadPoolBuilder::new()
            .num_threads(workers)
            .thread_name(|n| format!("cleansync-scan-{n}"))
            .build()
            .map_err(|e| SyncError::new(ErrorCode::Unexpected, e.to_string()))?;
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
                    let mut result = PairScan {
                        pair_id: pair.id,
                        destination_exists: right_exists,
                        root_exclusion: filter.root_exclusion().cloned(),
                        entries: Vec::new(),
                        errors: Vec::new(),
                    };
                    if result.root_exclusion.is_none() {
                        directory::walk(&job, pair, filter, &mut result)?;
                    }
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
        // A drive can disappear while another pair is still scanning.
        for (pair, result) in profile.folders.iter().zip(&pairs) {
            cancel.check()?;
            if directory::check_roots(pair)? != result.destination_exists {
                return Err(located(
                    SyncError::new(
                        ErrorCode::PathUnavailable,
                        format!("Destination changed during scan: {}", pair.right.display()),
                    ),
                    pair.id,
                    Some(Side::Right),
                    None,
                ));
            }
        }
        cancel.check()?;
        Ok(ScanReport {
            profile,
            pairs,
            progress: reporter.counts,
        })
    }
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
