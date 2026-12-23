use std::{
    hash::{DefaultHasher, Hash, Hasher},
    path::Path,
};

use schemars::JsonSchema;
use serde::Serialize;

use super::{MAX_BYTES, bounded, invalid};
use crate::{
    CancellationToken, EntryKind, ErrorCode, Exclusion, PairId, PairScan, Profile, RelativePath,
    SCHEMA_VERSION, ScanOutcome, ScanProgress, SyncError,
};

#[derive(Serialize, JsonSchema)]
pub struct ScanResult {
    #[schemars(extend("const" = SCHEMA_VERSION))]
    pub schema_version: u8,
    pub respect_gitignore: bool,
    pub entries_seen: u64,
    pub ignored_files: u64,
    pub pruned_directories: u64,
    pub skipped_links: u64,
    pub roots: Vec<RootSummary>,
    pub total_rows: usize,
    pub entries: Vec<Item>,
    pub next_cursor: Option<String>,
}

#[derive(Serialize, JsonSchema, Hash)]
pub struct RootSummary {
    pub pair_id: Option<PairId>,
    pub destination_exists: Option<bool>,
    pub root_exclusion: Option<Exclusion>,
    pub rows: usize,
}

#[derive(Serialize, JsonSchema)]
pub struct Item {
    pub pair_id: Option<PairId>,
    pub path: RelativePath,
    pub left: Observation,
    pub right: Option<Observation>,
}

#[derive(Serialize, JsonSchema)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum Observation {
    Present { kind: EntryKind, size_bytes: u64 },
    Excluded { exclusion: Exclusion },
    Missing,
}

fn fingerprint(value: &ScanOutcome, hash: &mut DefaultHasher) {
    std::mem::discriminant(value).hash(hash);
    match value {
        ScanOutcome::Present { state } => (state.kind, state.size_bytes).hash(hash),
        ScanOutcome::Excluded { exclusion } => exclusion.hash(hash),
        _ => {}
    }
}

impl Observation {
    pub(super) fn from_outcome(value: &ScanOutcome) -> Result<Self, SyncError> {
        Ok(match value {
            ScanOutcome::Present { state } => Self::Present {
                kind: state.kind,
                size_bytes: state.size_bytes,
            },
            ScanOutcome::Excluded { exclusion } => Self::Excluded {
                exclusion: exclusion.clone(),
            },
            ScanOutcome::Missing => Self::Missing,
            _ => {
                return Err(SyncError::new(
                    ErrorCode::PartialCompletion,
                    "Incomplete scan",
                ));
            }
        })
    }
}

pub(super) struct Page {
    pub(super) limit: usize,
    pub(super) offset: usize,
    pub(super) stamp: Option<u64>,
}

impl Page {
    pub fn new(limit: Option<u16>, cursor: Option<String>) -> Result<Self, SyncError> {
        if limit.is_some_and(|n| !(1..=200).contains(&n)) || cursor.is_some() && limit.is_none() {
            return Err(invalid(
                "Expected a limit between 1 and 200 for entry pages",
            ));
        }
        let mut page = Self {
            limit: limit.unwrap_or_default().into(),
            offset: 0,
            stamp: None,
        };
        if let Some(cursor) = cursor {
            let bad = || invalid("Invalid scan cursor");
            let (stamp, offset) = cursor.split_once('-').ok_or_else(bad)?;
            page.stamp = Some(u64::from_str_radix(stamp, 16).map_err(|_| bad())?);
            page.offset = offset.parse().map_err(|_| bad())?;
            if page.offset == 0 {
                return Err(bad());
            }
        }
        Ok(page)
    }

    pub fn render(
        self,
        source: &Path,
        profile: Option<&Profile>,
        pairs: &[PairScan],
        respect: bool,
        progress: ScanProgress,
        cancel: &CancellationToken,
    ) -> Result<ScanResult, SyncError> {
        let roots: Vec<_> = pairs
            .iter()
            .map(|pair| RootSummary {
                pair_id: profile.map(|_| pair.pair_id),
                destination_exists: profile.map(|_| pair.destination_exists),
                root_exclusion: pair.root_exclusion.clone(),
                rows: pair.entries.len(),
            })
            .collect();
        let mut result = ScanResult {
            schema_version: SCHEMA_VERSION,
            respect_gitignore: respect,
            entries_seen: progress.entries_seen,
            ignored_files: progress.ignored_files,
            pruned_directories: progress.pruned_directories,
            skipped_links: progress.skipped_links,
            total_rows: roots.iter().map(|root| root.rows).sum(),
            roots,
            entries: Vec::new(),
            next_cursor: None,
        };
        cancel.check()?;
        if self.limit == 0 {
            return bounded(result);
        }
        // Rescan on continuation. Fingerprint the visible inventory, independent
        // of worker order and transient single-folder IDs. No server-side cache.
        let mut hash = DefaultHasher::new();
        source.hash(&mut hash);
        respect.hash(&mut hash);
        result.roots.hash(&mut hash);
        if let Some(profile) = profile {
            for pair in &profile.folders {
                pair.left.hash(&mut hash);
                pair.right.hash(&mut hash);
            }
        }
        let mut space = MAX_BYTES.saturating_sub(
            serde_json::to_vec(&result)
                .map_err(|e| invalid(e.to_string()))?
                .len()
                + 64,
        );
        let mut index = 0;
        for (root, pair) in result.roots.iter().zip(pairs) {
            for row in &pair.entries {
                cancel.check()?;
                // Hash borrowed fields. Clone only the requested rows.
                row.key.relative_path.hash(&mut hash);
                fingerprint(&row.left, &mut hash);
                if profile.is_some() {
                    fingerprint(&row.right, &mut hash);
                }
                let current = index;
                index += 1;
                if current != self.offset + result.entries.len()
                    || result.entries.len() == self.limit
                {
                    continue;
                }
                let item = Item {
                    pair_id: root.pair_id,
                    path: row.key.relative_path.clone(),
                    left: Observation::from_outcome(&row.left)?,
                    right: profile
                        .map(|_| Observation::from_outcome(&row.right))
                        .transpose()?,
                };
                let bytes = serde_json::to_vec(&item)
                    .map_err(|e| invalid(e.to_string()))?
                    .len()
                    + 1;
                if bytes <= space {
                    space -= bytes;
                    result.entries.push(item);
                } else if result.entries.is_empty() {
                    return Err(invalid("A single scan entry exceeds the response budget"));
                }
            }
        }
        let stamp = hash.finish();
        if self
            .stamp
            .is_some_and(|expected| stamp != expected || self.offset >= index)
        {
            return Err(invalid("Scan cursor is stale. Restart without a cursor."));
        }
        let end = self.offset + result.entries.len();
        if end < index {
            result.next_cursor = Some(format!("{stamp:016x}-{end}"));
        }
        bounded(result)
    }
}

#[test]
fn byte_budget_splits_pages_without_dropping_long_paths() {
    use crate::{EntryKey, FolderPair, ScanEntry};
    let id = FolderPair::new("source", "target").id;
    let entries = (0..200)
        .map(|i| ScanEntry {
            key: EntryKey {
                pair_id: id,
                relative_path: RelativePath::try_from(format!("{}{i:03}", "long/".repeat(200)))
                    .unwrap(),
            },
            left: ScanOutcome::Excluded {
                exclusion: Exclusion::Link,
            },
            right: ScanOutcome::Missing,
        })
        .collect();
    let pair = PairScan {
        pair_id: id,
        destination_exists: false,
        root_exclusion: None,
        entries,
        errors: vec![],
        applied_bypasses: vec![],
    };
    let get = |cursor| {
        Page::new(Some(200), cursor)
            .unwrap()
            .render(
                Path::new("source"),
                None,
                std::slice::from_ref(&pair),
                true,
                ScanProgress::default(),
                &CancellationToken::default(),
            )
            .unwrap()
    };
    let first = get(None);
    assert!(serde_json::to_vec(&first).unwrap().len() <= MAX_BYTES);
    assert!(first.next_cursor.is_some());
    let last = get(first.next_cursor);
    assert!(last.next_cursor.is_none());
    assert_eq!(first.entries.len() + last.entries.len(), 200);
    assert_eq!(
        last.entries[0].path,
        pair.entries[first.entries.len()].key.relative_path
    );
}
