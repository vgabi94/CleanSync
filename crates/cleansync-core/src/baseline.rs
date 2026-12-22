//! Per-pair two-way synchronization baselines and conflict-safe classification.
//! Missing history never authorizes inferring deletions.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::{
    Action, DeletionPolicy, Difference, EntryKind, FileState, PairId, RelativePath, ScanEntry,
    ScanOutcome, Side,
};

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct BaselineEntry {
    pub kind: EntryKind,
    pub size_bytes: u64,
    pub modified_unix_ns: Option<i64>,
    pub blake3: Option<String>,
    pub synced_at_unix_s: i64,
}

impl BaselineEntry {
    pub fn from_state(state: &FileState, synced_at_unix_s: i64) -> Self {
        Self {
            kind: state.kind,
            size_bytes: state.size_bytes,
            modified_unix_ns: state.modified_unix_ns,
            blake3: state.blake3.clone(),
            synced_at_unix_s,
        }
    }

    /// Returns true only when `state` conclusively matches the recorded baseline.
    /// Uncertain/missing metadata returns false so we never silently delete or overwrite.
    pub fn matches_state(&self, state: &FileState) -> bool {
        if self.kind != state.kind {
            return false;
        }
        if self.kind == EntryKind::Directory {
            return true;
        }
        if self.size_bytes != state.size_bytes {
            return false;
        }
        if let (Some(a), Some(b)) = (&self.blake3, &state.blake3) {
            return a == b;
        }
        match (self.modified_unix_ns, state.modified_unix_ns) {
            (Some(a), Some(b)) => a == b,
            _ => false,
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct PairBaseline {
    pub schema_version: u8,
    pub pair_id: PairId,
    pub entries: BTreeMap<RelativePath, BaselineEntry>,
}

impl PairBaseline {
    pub fn empty(pair_id: PairId) -> Self {
        Self {
            schema_version: 1,
            pair_id,
            entries: BTreeMap::new(),
        }
    }
}

/// Classify a two-way entry using optional prior baseline state.
///
/// Safety invariants:
/// - Protected paths on either side always stay `Action::Skip`.
/// - Missing baseline (first run or missing history) NEVER infers deletion.
/// - Simultaneous edits and edit-vs-delete always produce `Action::Conflict`.
pub fn classify_two_way(
    entry: &ScanEntry,
    diff: Difference,
    baseline: Option<&BaselineEntry>,
    policy: DeletionPolicy,
) -> Action {
    use Difference::*;
    match diff {
        Protected => Action::Skip,
        Identical => Action::Unchanged,
        Ambiguous { .. } => Action::Conflict,
        SourceOnly => {
            let ScanOutcome::Present { state: left } = &entry.left else {
                return Action::Conflict;
            };
            match baseline {
                // First run or missing history: reconcile new file right; never delete!
                None => Action::Create {
                    target: Side::Right,
                },
                Some(base) if base.matches_state(left) => Action::Delete {
                    target: Side::Left,
                    method: policy,
                },
                // Left modified while right deleted -> edit vs delete conflict!
                Some(_) => Action::Conflict,
            }
        }
        DestinationOnly => {
            let ScanOutcome::Present { state: right } = &entry.right else {
                return Action::Conflict;
            };
            match baseline {
                // First run or missing history: reconcile new file left; never delete!
                None => Action::Create { target: Side::Left },
                Some(base) if base.matches_state(right) => Action::Delete {
                    target: Side::Right,
                    method: policy,
                },
                // Right modified while left deleted -> edit vs delete conflict!
                Some(_) => Action::Conflict,
            }
        }
        Changed { .. } => {
            let (ScanOutcome::Present { state: left }, ScanOutcome::Present { state: right }) =
                (&entry.left, &entry.right)
            else {
                return Action::Conflict;
            };
            let Some(base) = baseline else {
                // First run with differing files on both sides requires explicit reconciliation.
                return Action::Conflict;
            };
            let left_changed = !base.matches_state(left);
            let right_changed = !base.matches_state(right);
            match (left_changed, right_changed) {
                (true, false) => Action::Update {
                    target: Side::Right,
                },
                (false, true) => Action::Update { target: Side::Left },
                _ => Action::Conflict,
            }
        }
        Inaccessible | Unknown => Action::Conflict,
    }
}
