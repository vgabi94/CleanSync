//! Classify immutable scan observations without choosing any sync actions.
mod content;
#[cfg(test)]
mod tests;

use std::{
    borrow::Cow,
    collections::{BTreeMap, HashMap, HashSet},
    num::NonZeroU64,
    time::{Duration, Instant},
};

use serde::Serialize;
use unicase::UniCase;
use unicode_normalization::UnicodeNormalization;

use crate::{
    CancellationToken, Comparison, EntryKind, ErrorCode, FileState, FolderPair, PairId, PairScan,
    ScanEntry, ScanOutcome, ScanReport, Side, SyncError,
};

#[derive(Clone, Debug, Default, Serialize)]
pub struct CompareOptions {
    /// Coarser of the two known timestamp resolutions for each selected pair.
    /// No entry means exact recorded nanoseconds. Never guess from file dates.
    pub timestamp_precision_ns: BTreeMap<PairId, NonZeroU64>,
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq, Serialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ConflictReason {
    NameCollision,
    TypeMismatch,
    MissingTimestamp,
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq, Serialize, schemars::JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Difference {
    SourceOnly,
    DestinationOnly,
    Identical,
    /// The chosen method proved a difference. Equal or unavailable times
    /// provide no evidence for a copy direction.
    Changed {
        newer: Option<Side>,
    },
    Protected,
    Ambiguous {
        reason: ConflictReason,
    },
    Inaccessible,
    Unknown,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize)]
pub struct CompareProgress {
    pub rows_completed: usize,
    pub total_rows: usize,
    /// Payload bytes across both sides, excluding metadata and rule files.
    pub bytes_read: u64,
}

/// Preserve the original pair order, paths and filter evidence. Only compact
/// classifications are stored alongside the scan, even for very large trees.
#[derive(Debug, Serialize)]
pub struct ComparisonReport {
    scan: ScanReport,
    differences: Vec<Vec<Difference>>,
    options: CompareOptions,
    progress: CompareProgress,
}

impl ComparisonReport {
    /// Content errors also invalidate the scan's completeness check.
    pub fn scan(&self) -> &ScanReport {
        &self.scan
    }

    pub fn options(&self) -> &CompareOptions {
        &self.options
    }

    pub fn progress(&self) -> CompareProgress {
        self.progress
    }

    /// The classification at index i corresponds to pair.entries[i].
    pub fn pairs(&self) -> impl ExactSizeIterator<Item = (&PairScan, &[Difference])> {
        self.scan
            .pairs()
            .iter()
            .zip(self.differences.iter().map(Vec::as_slice))
    }

    pub fn rows(&self) -> impl Iterator<Item = (&ScanEntry, Difference)> {
        self.pairs()
            .flat_map(|(pair, differences)| pair.entries.iter().zip(differences.iter().copied()))
    }
}

struct Job<'a> {
    cancel: &'a CancellationToken,
    progress: CompareProgress,
    send: &'a mut dyn FnMut(CompareProgress),
    last: Instant,
    sent_bytes: bool,
    buffers: content::Buffers,
}

impl Job<'_> {
    fn checkpoint(&mut self) -> Result<(), SyncError> {
        self.cancel.check()?;
        if (!self.sent_bytes && self.progress.bytes_read != 0)
            || self.last.elapsed() >= Duration::from_millis(100)
        {
            (self.send)(self.progress);
            self.sent_bytes = self.progress.bytes_read != 0;
            self.last = Instant::now();
            self.cancel.check()?;
        }
        Ok(())
    }
}

impl ScanReport {
    /// Blocking, read-only comparison. Cancellation discards the entire result.
    /// Retain partial reports for inspection, never for destructive planning.
    pub fn compare(
        mut self,
        options: CompareOptions,
        cancel: &CancellationToken,
        mut progress: impl FnMut(CompareProgress),
    ) -> Result<ComparisonReport, SyncError> {
        cancel.check()?;
        let initial = CompareProgress {
            total_rows: self.pairs().iter().map(|p| p.entries.len()).sum(),
            ..Default::default()
        };
        progress(initial);
        cancel.check()?;
        let mut job = Job {
            cancel,
            progress: initial,
            send: &mut progress,
            last: Instant::now(),
            sent_bytes: false,
            buffers: content::Buffers::default(),
        };
        let (profile, pairs) = self.comparison_parts();
        let mut differences = Vec::with_capacity(pairs.len());
        for (pair, scan) in profile.folders.iter().zip(pairs) {
            cancel.check()?;
            let precision = options
                .timestamp_precision_ns
                .get(&pair.id)
                .copied()
                .unwrap_or(NonZeroU64::MIN);
            let aliases = collisions(&scan.entries, cancel)?;
            let mut results = Vec::with_capacity(scan.entries.len());
            for (row, collision) in scan.entries.iter_mut().zip(aliases) {
                job.checkpoint()?;
                let result = classify(
                    row,
                    collision,
                    profile.comparison,
                    precision,
                    pair,
                    &mut job,
                );
                results.push(match result {
                    Ok(difference) => difference,
                    Err(error) if error.code == ErrorCode::Cancelled => return Err(error),
                    Err(error) => {
                        let difference = if error.code == ErrorCode::SafetyCheckFailed {
                            Difference::Unknown
                        } else {
                            Difference::Inaccessible
                        };
                        scan.errors.push(error);
                        difference
                    }
                });
                job.progress.rows_completed += 1;
            }
            differences.push(results);
        }
        let progress = job.progress;
        (job.send)(progress);
        self.check_roots(cancel)?;
        Ok(ComparisonReport {
            scan: self,
            differences,
            options,
            progress,
        })
    }
}

/// Check the union of both sides, including ignored names. A directory alias
/// also blocks its children even if none of their filenames match.
fn collisions(entries: &[ScanEntry], cancel: &CancellationToken) -> Result<Vec<bool>, SyncError> {
    let mut names = HashMap::with_capacity(entries.len());
    let mut aliases = HashSet::new();
    for row in entries {
        cancel.check()?;
        let path = row.key.relative_path.as_path();
        let text = path.to_str().expect("RelativePath is UTF-8");
        let normalized = if text.is_ascii() {
            Cow::Borrowed(text)
        } else {
            Cow::Owned(text.nfc().collect::<String>())
        };
        if let Some(other) = names.insert(UniCase::new(normalized), path) {
            aliases.insert(other);
            aliases.insert(path);
        }
    }
    drop(names);
    let mut blocked = vec![false; entries.len()];
    if !aliases.is_empty() {
        for (flag, row) in blocked.iter_mut().zip(entries) {
            cancel.check()?;
            *flag = row
                .key
                .relative_path
                .as_path()
                .ancestors()
                .any(|p| aliases.contains(p));
        }
    }
    Ok(blocked)
}

fn classify(
    row: &mut ScanEntry,
    collision: bool,
    method: Comparison,
    precision: NonZeroU64,
    pair: &FolderPair,
    job: &mut Job<'_>,
) -> Result<Difference, SyncError> {
    use Difference::*;
    use ScanOutcome::{Excluded, Missing, Present, Unreadable};
    let (left, right) = match (&mut row.left, &mut row.right) {
        (Excluded { .. }, _) | (_, Excluded { .. }) => return Ok(Protected),
        (Unreadable { .. }, _) | (_, Unreadable { .. }) => return Ok(Inaccessible),
        (ScanOutcome::Unknown, _) | (_, ScanOutcome::Unknown) | (Missing, Missing) => {
            return Ok(Unknown);
        }
        _ if collision => {
            return Ok(Ambiguous {
                reason: ConflictReason::NameCollision,
            });
        }
        (Present { .. }, Missing) => return Ok(SourceOnly),
        (Missing, Present { .. }) => return Ok(DestinationOnly),
        (Present { state: a }, Present { state: b }) => (a, b),
    };
    if left.kind != right.kind {
        return Ok(Ambiguous {
            reason: ConflictReason::TypeMismatch,
        });
    }
    // A folder's children have their own rows. Folder timestamps do not
    // establish a content difference.
    if left.kind == EntryKind::Directory {
        return Ok(Identical);
    }
    let newer = newer_side(left, right, precision);
    if left.size_bytes != right.size_bytes {
        return Ok(Changed { newer });
    }
    let identical = match method {
        Comparison::TimeAndSize => {
            if left.modified_unix_ns.is_none() || right.modified_unix_ns.is_none() {
                return Ok(Ambiguous {
                    reason: ConflictReason::MissingTimestamp,
                });
            }
            newer.is_none()
        }
        Comparison::SizeOnly => true,
        Comparison::Blake3 | Comparison::ByteByByte => {
            content::equal(job, pair, &row.key, left, right, method)?
        }
    };
    Ok(if identical {
        Identical
    } else {
        Changed { newer }
    })
}

fn newer_side(left: &FileState, right: &FileState, precision: NonZeroU64) -> Option<Side> {
    // Epoch-aligned buckets, including dates before 1970. A sliding tolerance
    // could hide distinct timestamps on adjacent filesystem ticks.
    let tick = |ns: i64| i128::from(ns).div_euclid(i128::from(precision.get()));
    let left = tick(left.modified_unix_ns?);
    let right = tick(right.modified_unix_ns?);
    match left.cmp(&right) {
        std::cmp::Ordering::Less => Some(Side::Right),
        std::cmp::Ordering::Greater => Some(Side::Left),
        std::cmp::Ordering::Equal => None,
    }
}
