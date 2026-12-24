use std::{
    collections::{HashMap, HashSet},
    path::Path,
    time::{SystemTime, UNIX_EPOCH},
};

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::{
    ComparisonReport, CustomAction, CustomRules, DeletionPolicy, Difference, EntryKind, ErrorCode,
    ErrorLocation, FileBypass, PairBaseline, PairId, Profile, RelativePath, ScanEntry, ScanOutcome,
    Side, SyncError, SyncMode, classify_two_way,
};

pub const DEFAULT_PLAN_LIFETIME_S: i64 = 15 * 60;
pub const LARGE_DELETE_WARNING_THRESHOLD: usize = 100;

/// Target is the side that will change. Copies read from the opposite side.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Action {
    Create {
        target: Side,
    },
    Update {
        target: Side,
    },
    Delete {
        target: Side,
        method: DeletionPolicy,
    },
    Unchanged,
    Skip,
    Conflict,
}

impl Action {
    pub fn is_write(self) -> bool {
        matches!(
            self,
            Self::Create { .. } | Self::Update { .. } | Self::Delete { .. }
        )
    }

    pub fn is_delete(self) -> bool {
        matches!(self, Self::Delete { .. })
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct PlanItem {
    pub expected: ScanEntry,
    pub action: Action,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct OperationCounts {
    pub create: usize,
    pub update: usize,
    pub delete: usize,
    pub unchanged: usize,
    pub skip: usize,
    pub conflict: usize,
}

impl OperationCounts {
    pub fn total_changes(self) -> usize {
        self.create + self.update + self.delete
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct PlanOptions {
    pub now_unix_s: i64,
    pub lifetime_s: i64,
    pub large_delete_threshold: usize,
}

impl Default for PlanOptions {
    fn default() -> Self {
        let now_unix_s = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_secs() as i64);
        Self {
            now_unix_s,
            lifetime_s: DEFAULT_PLAN_LIFETIME_S,
            large_delete_threshold: LARGE_DELETE_WARNING_THRESHOLD,
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct DetectedRename {
    pub pair_id: PairId,
    pub target: Side,
    pub from: RelativePath,
    pub to: RelativePath,
    pub size_bytes: u64,
    pub blake3: String,
}

/// Preview snapshot with only the included pairs and effective settings.
/// Execution must load and revalidate the stored plan and its separate approval.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct Plan {
    pub plan_id: String,
    pub expires_at_unix_s: i64,
    pub profile: Profile,
    pub items: Vec<PlanItem>,
    pub transfer_bytes: u64,
    pub requires_approval: bool,
    pub warnings: Vec<SyncError>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub detected_renames: Vec<DetectedRename>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub applied_bypasses: Vec<FileBypass>,
}

impl Plan {
    pub fn counts(&self) -> OperationCounts {
        let mut counts = OperationCounts::default();
        for item in &self.items {
            match item.action {
                Action::Create { .. } => counts.create += 1,
                Action::Update { .. } => counts.update += 1,
                Action::Delete { .. } => counts.delete += 1,
                Action::Unchanged => counts.unchanged += 1,
                Action::Skip => counts.skip += 1,
                Action::Conflict => counts.conflict += 1,
            }
        }
        counts
    }

    pub fn is_expired(&self, now_unix_s: i64) -> bool {
        now_unix_s >= self.expires_at_unix_s
    }

    /// Derive a new immutable plan with explicit per-entry action overrides.
    /// Produces a fresh plan_id and recomputes totals, warnings, protected
    /// ancestors and approval requirements; prior approvals never carry over.
    pub fn with_overrides(
        &self,
        overrides: &[(crate::EntryKey, Action)],
        options: PlanOptions,
    ) -> Result<Plan, SyncError> {
        let mut items = self.items.clone();
        for (key, new_action) in overrides {
            let item = items
                .iter_mut()
                .find(|i| &i.expected.key == key)
                .ok_or_else(|| SyncError {
                    code: ErrorCode::InvalidArguments,
                    message: "Action override references a path not in this plan".into(),
                    location: Some(ErrorLocation {
                        pair_id: key.pair_id,
                        side: None,
                        relative_path: Some(key.relative_path.clone()),
                    }),
                })?;
            // Protected entries can never be overridden into writes or deletions.
            if matches!(
                (&item.expected.left, &item.expected.right),
                (ScanOutcome::Excluded { .. }, _) | (_, ScanOutcome::Excluded { .. })
            ) && new_action.is_write()
            {
                return Err(SyncError {
                    code: ErrorCode::SafetyCheckFailed,
                    message: "Ignored or protected paths cannot be overridden to write or delete"
                        .into(),
                    location: Some(ErrorLocation {
                        pair_id: key.pair_id,
                        side: None,
                        relative_path: Some(key.relative_path.clone()),
                    }),
                });
            }
            if matches!(
                new_action,
                Action::Create { target: Side::Left }
                    | Action::Update { target: Side::Left }
                    | Action::Delete {
                        target: Side::Left,
                        ..
                    }
            ) && matches!(self.profile.mode, SyncMode::Update | SyncMode::Mirror)
            {
                return Err(SyncError::new(
                    ErrorCode::InvalidArguments,
                    "One-way plans only allow changes on the destination side",
                ));
            }
            item.action = *new_action;
        }

        // Re-enforce bottom-up ancestor protection per pair in case a file was skipped.
        for pair in &self.profile.folders {
            let mut kept_ancestors: HashSet<std::path::PathBuf> = HashSet::new();
            for item in items.iter().filter(|i| i.expected.key.pair_id == pair.id) {
                if !item.action.is_delete() {
                    for ancestor in item
                        .expected
                        .key
                        .relative_path
                        .as_path()
                        .ancestors()
                        .skip(1)
                    {
                        if !ancestor.as_os_str().is_empty() {
                            kept_ancestors.insert(ancestor.to_path_buf());
                        }
                    }
                }
            }
            for item in items
                .iter_mut()
                .filter(|i| i.expected.key.pair_id == pair.id)
            {
                if item.action.is_delete()
                    && kept_ancestors.contains(item.expected.key.relative_path.as_path())
                {
                    item.action = Action::Skip;
                }
            }
        }

        // Reorder deterministically per pair (non-deletes ascending, deletes descending).
        let mut ordered = Vec::with_capacity(items.len());
        let mut transfer_bytes = 0u64;
        let mut total_deletes = 0usize;
        let mut total_conflicts = 0usize;
        let mut warnings = Vec::new();
        let mut empty_source_warning = false;

        for pair in &self.profile.folders {
            let mut pair_items: Vec<PlanItem> = items
                .iter()
                .filter(|i| i.expected.key.pair_id == pair.id)
                .cloned()
                .collect();
            pair_items.sort_by(|a, b| {
                a.expected
                    .key
                    .relative_path
                    .cmp(&b.expected.key.relative_path)
            });
            let pair_source_present = pair_items
                .iter()
                .filter(|i| matches!(i.expected.left, ScanOutcome::Present { .. }))
                .count();
            let mut non_deletes = Vec::new();
            let mut deletes = Vec::new();
            for item in pair_items {
                match item.action {
                    Action::Create { target } | Action::Update { target } => {
                        let src_outcome = match target {
                            Side::Right => &item.expected.left,
                            Side::Left => &item.expected.right,
                        };
                        if let ScanOutcome::Present { state } = src_outcome
                            && state.kind == EntryKind::File
                        {
                            transfer_bytes = transfer_bytes.saturating_add(state.size_bytes);
                        }
                        non_deletes.push(item);
                    }
                    Action::Delete { .. } => {
                        total_deletes += 1;
                        deletes.push(item);
                    }
                    Action::Conflict => {
                        total_conflicts += 1;
                        non_deletes.push(item);
                    }
                    _ => non_deletes.push(item),
                }
            }
            if pair_source_present == 0 && !deletes.is_empty() {
                empty_source_warning = true;
                warnings.push(SyncError {
                    code: ErrorCode::SafetyCheckFailed,
                    message: format!(
                        "Source folder is empty and plan would delete {} destination {}.",
                        deletes.len(),
                        if deletes.len() == 1 {
                            "entry"
                        } else {
                            "entries"
                        }
                    ),
                    location: Some(ErrorLocation {
                        pair_id: pair.id,
                        side: Some(Side::Left),
                        relative_path: None,
                    }),
                });
            }
            deletes.reverse();
            ordered.extend(non_deletes);
            ordered.extend(deletes);
        }

        let large_delete_warning =
            options.large_delete_threshold > 0 && total_deletes >= options.large_delete_threshold;
        if large_delete_warning {
            warnings.push(SyncError::new(
                ErrorCode::SafetyCheckFailed,
                format!(
                    "Plan schedules {total_deletes} deletions (warning threshold: {}).",
                    options.large_delete_threshold
                ),
            ));
        }
        if total_deletes > 0 && self.profile.safety.deletion_policy == DeletionPolicy::Permanent {
            warnings.push(SyncError::new(
                ErrorCode::SafetyCheckFailed,
                format!("Permanent deletion is enabled for {total_deletes} entries."),
            ));
        }
        if total_conflicts > 0 {
            warnings.push(SyncError::new(
                ErrorCode::Conflict,
                format!("{total_conflicts} unresolved conflicts will be left untouched."),
            ));
        }

        let requires_approval = total_deletes > 0
            && (self.profile.safety.confirm_deletions
                || self.profile.safety.deletion_policy == DeletionPolicy::Permanent
                || empty_source_warning
                || large_delete_warning);

        let overridden_keys: HashSet<&crate::EntryKey> = overrides.iter().map(|(k, _)| k).collect();
        let detected_renames = self
            .detected_renames
            .iter()
            .filter(|r| {
                !overridden_keys.iter().any(|k| {
                    k.pair_id == r.pair_id && (k.relative_path == r.from || k.relative_path == r.to)
                })
            })
            .cloned()
            .collect();

        Ok(Plan {
            plan_id: format!("plan_{}", Uuid::new_v4().simple()),
            expires_at_unix_s: options.now_unix_s.saturating_add(options.lifetime_s.max(1)),
            profile: self.profile.clone(),
            items: ordered,
            transfer_bytes,
            requires_approval,
            warnings,
            detected_renames,
            applied_bypasses: self.applied_bypasses.clone(),
        })
    }

    /// Stable BLAKE3 digest binding approval to the exact ordered actions,
    /// roots, filter settings and deletion policy of this plan.
    pub fn action_digest(&self) -> String {
        fn feed_str(h: &mut blake3::Hasher, s: &str) {
            h.update(&(s.len() as u64).to_le_bytes());
            h.update(s.as_bytes());
        }
        fn feed_outcome(h: &mut blake3::Hasher, outcome: &ScanOutcome) {
            match outcome {
                ScanOutcome::Present { state } => {
                    h.update(&[1]);
                    h.update(&[state.kind as u8]);
                    h.update(&state.size_bytes.to_le_bytes());
                    h.update(&[u8::from(state.modified_unix_ns.is_some())]);
                    if let Some(ts) = state.modified_unix_ns {
                        h.update(&ts.to_le_bytes());
                    }
                    h.update(&[u8::from(state.blake3.is_some())]);
                    if let Some(digest) = &state.blake3 {
                        feed_str(h, digest);
                    }
                }
                ScanOutcome::Missing => {
                    h.update(&[2]);
                }
                ScanOutcome::Excluded { exclusion } => {
                    h.update(&[3]);
                    match exclusion {
                        crate::Exclusion::Rule {
                            pattern,
                            source,
                            line,
                        } => {
                            h.update(&[1]);
                            feed_str(h, pattern);
                            feed_str(h, &source.to_string_lossy());
                            h.update(&(line.get() as u64).to_le_bytes());
                        }
                        crate::Exclusion::GitMetadata => {
                            h.update(&[2]);
                        }
                        crate::Exclusion::NotIncluded => {
                            h.update(&[3]);
                        }
                        crate::Exclusion::Link => {
                            h.update(&[4]);
                        }
                    }
                }
                ScanOutcome::Unreadable { code, message } => {
                    h.update(&[4, *code as u8]);
                    feed_str(h, message);
                }
                ScanOutcome::Unknown => {
                    h.update(&[5]);
                }
            }
        }

        let mut h = blake3::Hasher::new();
        h.update(b"cleansync-plan-v1\0");
        h.update(&[self.profile.mode as u8, self.profile.comparison as u8]);
        if let Some(rules) = &self.profile.custom_rules {
            h.update(&[
                1,
                rules.source_only as u8,
                rules.destination_only as u8,
                rules.left_newer as u8,
                rules.right_newer as u8,
                rules.equal_time_different as u8,
            ]);
        } else {
            h.update(&[0]);
        }
        h.update(&[
            self.profile.safety.deletion_policy as u8,
            u8::from(self.profile.safety.confirm_deletions),
            u8::from(self.profile.safety.verify_after_copy),
            u8::from(self.requires_approval),
        ]);
        h.update(&[
            match self.profile.filters.respect_gitignore {
                None => 0,
                Some(false) => 1,
                Some(true) => 2,
            },
            u8::from(self.profile.filters.read_nested_rules),
            u8::from(self.profile.filters.inherit_parent_rules),
            u8::from(self.profile.filters.exclude_git_directory),
            u8::from(self.profile.filters.use_global_gitignore),
            u8::from(self.profile.filters.use_git_info_exclude),
        ]);
        h.update(&(self.profile.filters.include.len() as u64).to_le_bytes());
        for p in &self.profile.filters.include {
            feed_str(&mut h, p);
        }
        h.update(&(self.profile.filters.exclude.len() as u64).to_le_bytes());
        for p in &self.profile.filters.exclude {
            feed_str(&mut h, p);
        }
        h.update(&(self.profile.filters.bypasses.len() as u64).to_le_bytes());
        for b in &self.profile.filters.bypasses {
            feed_str(&mut h, &b.pair_id.to_string());
            feed_str(&mut h, b.path.as_path().to_str().unwrap_or_default());
            feed_str(&mut h, &b.rule_source);
            h.update(&[b.side as u8, b.scope as u8]);
            feed_str(&mut h, &b.pattern);
        }
        h.update(&(self.applied_bypasses.len() as u64).to_le_bytes());
        for b in &self.applied_bypasses {
            feed_str(&mut h, &b.pair_id.to_string());
            feed_str(&mut h, b.path.as_path().to_str().unwrap_or_default());
            feed_str(&mut h, &b.rule_source);
            h.update(&[b.side as u8, b.scope as u8]);
            feed_str(&mut h, &b.pattern);
        }
        h.update(&(self.profile.folders.len() as u64).to_le_bytes());
        for pair in &self.profile.folders {
            feed_str(&mut h, &pair.id.to_string());
            feed_str(&mut h, &pair.left.to_string_lossy());
            feed_str(&mut h, &pair.right.to_string_lossy());
        }
        h.update(&(self.items.len() as u64).to_le_bytes());
        for item in &self.items {
            feed_str(&mut h, &item.expected.key.pair_id.to_string());
            feed_str(
                &mut h,
                item.expected
                    .key
                    .relative_path
                    .as_path()
                    .to_str()
                    .unwrap_or_default(),
            );
            feed_outcome(&mut h, &item.expected.left);
            feed_outcome(&mut h, &item.expected.right);
            match item.action {
                Action::Create { target } => h.update(&[1, target as u8]),
                Action::Update { target } => h.update(&[2, target as u8]),
                Action::Delete { target, method } => h.update(&[3, target as u8, method as u8]),
                Action::Unchanged => h.update(&[4]),
                Action::Skip => h.update(&[5]),
                Action::Conflict => h.update(&[6]),
            };
        }
        h.finalize().to_hex().to_string()
    }
}

/// Immutable decisions in scan order. Keep the comparison and its decisions
/// together so a later plan cannot accidentally use another scan's rows.
pub struct ReviewedComparison {
    report: ComparisonReport,
    decisions: Decisions,
}

#[derive(Default)]
struct Decisions {
    pairs: Vec<Vec<ReviewedAction>>,
    renames: Vec<DetectedRename>,
    warnings: Vec<SyncError>,
}

/// Additional context when a row's difference alone cannot explain a conflict.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ConflictOrigin {
    Ancestor,
    AmbiguousRename,
}

#[derive(Clone, Copy, Debug)]
pub struct ReviewedAction {
    pub action: Action,
    pub origin: Option<ConflictOrigin>,
}

impl ReviewedComparison {
    pub fn scan(&self) -> &crate::ScanReport {
        self.report.scan()
    }

    pub fn pairs(
        &self,
    ) -> impl Iterator<Item = (&crate::PairScan, &[Difference], &[ReviewedAction])> {
        self.report
            .pairs()
            .zip(&self.decisions.pairs)
            .map(|((pair, diffs), actions)| (pair, diffs, actions.as_slice()))
    }

    /// Issue a fresh ID and expiry only when the user requests a plan.
    pub fn plan(&self, options: PlanOptions) -> Result<Plan, SyncError> {
        self.report.plan_from_decisions(options, &self.decisions)
    }
}

impl ComparisonReport {
    /// Run on the comparison worker. Rename detection may read file contents.
    /// Incomplete scans remain inspectable but cannot produce a plan.
    pub fn review(
        self,
        baselines: &HashMap<PairId, PairBaseline>,
        cancel: &crate::CancellationToken,
    ) -> Result<ReviewedComparison, SyncError> {
        let decisions = self.classify(baselines, cancel)?;
        Ok(ReviewedComparison {
            report: self,
            decisions,
        })
    }

    /// Build a deterministic, immutable Update, Mirror or Two-way plan from a
    /// complete comparison without persisted baselines (first-run safe for Two-way).
    pub fn plan(&self, options: PlanOptions) -> Result<Plan, SyncError> {
        self.plan_with_baselines(options, &HashMap::new())
    }

    /// Build a deterministic, immutable plan using persisted per-pair baselines
    /// when `profile.mode == SyncMode::TwoWay` and `profile.custom_rules` when
    /// `profile.mode == SyncMode::Custom`.
    pub fn plan_with_baselines(
        &self,
        options: PlanOptions,
        baselines: &HashMap<PairId, PairBaseline>,
    ) -> Result<Plan, SyncError> {
        self.scan().require_complete()?;
        let decisions = self.classify(baselines, &crate::CancellationToken::default())?;
        self.plan_from_decisions(options, &decisions)
    }

    fn classify(
        &self,
        baselines: &HashMap<PairId, PairBaseline>,
        cancel: &crate::CancellationToken,
    ) -> Result<Decisions, SyncError> {
        cancel.check()?;
        let profile = self.scan().profile();
        if let Some(rules) = &profile.custom_rules {
            rules.validate()?;
        }
        let mut decisions = Decisions::default();
        for ((pair, diffs), roots) in self.pairs().zip(&profile.folders) {
            debug_assert_eq!(pair.pair_id, roots.id);
            // Pass 1 (top-down): classify every entry and propagate unresolved
            // ancestor conflicts so children of conflicted paths are never written or deleted.
            let mut conflicted_ancestors: HashSet<&Path> = HashSet::new();
            let mut classified: Vec<ReviewedAction> = Vec::with_capacity(pair.entries.len());

            for (row, &diff) in pair.entries.iter().zip(diffs) {
                cancel.check()?;
                let path = row.key.relative_path.as_path();
                let ancestor_conflict = path.ancestors().skip(1).any(|ancestor| {
                    !ancestor.as_os_str().is_empty() && conflicted_ancestors.contains(ancestor)
                });

                let action = if diff == Difference::Protected {
                    Action::Skip
                } else if ancestor_conflict
                    || matches!(diff, Difference::Inaccessible | Difference::Unknown)
                {
                    Action::Conflict
                } else if profile.mode == SyncMode::TwoWay {
                    let base_entry = baselines
                        .get(&pair.pair_id)
                        .and_then(|b| b.entries.get(&row.key.relative_path));
                    classify_two_way(row, diff, base_entry, profile.safety.deletion_policy)
                } else if profile.mode == SyncMode::Custom {
                    let rules = profile.custom_rules.unwrap_or_default();
                    classify_custom(rules, diff, profile.safety.deletion_policy)
                } else {
                    classify_action(profile.mode, diff, profile.safety.deletion_policy)
                };

                if action == Action::Conflict {
                    conflicted_ancestors.insert(path);
                }
                classified.push(ReviewedAction {
                    action,
                    origin: (action == Action::Conflict && ancestor_conflict)
                        .then_some(ConflictOrigin::Ancestor),
                });
            }

            // Match moves before protecting parents of unresolved entries.
            if pair.errors.is_empty() && profile.mode != SyncMode::Update {
                detect_renames_for_pair(
                    roots,
                    profile.mode,
                    &pair.entries,
                    &mut classified,
                    &mut decisions,
                    cancel,
                )?;
            }

            // Pass 2 (bottom-up): never delete a directory that still contains
            // any non-deleted (protected, skipped, unchanged, or conflicted) descendant.
            let mut kept_ancestors: HashSet<&Path> = HashSet::new();
            for (row, decision) in pair.entries.iter().zip(&mut classified).rev() {
                cancel.check()?;
                let action = &mut decision.action;
                let path = row.key.relative_path.as_path();
                if action.is_delete() && kept_ancestors.contains(path) {
                    *action = Action::Skip;
                }
                if !action.is_delete() {
                    for ancestor in path.ancestors().skip(1) {
                        if !ancestor.as_os_str().is_empty() {
                            kept_ancestors.insert(ancestor);
                        }
                    }
                }
            }

            decisions.pairs.push(classified);
        }
        Ok(decisions)
    }

    fn plan_from_decisions(
        &self,
        options: PlanOptions,
        decisions: &Decisions,
    ) -> Result<Plan, SyncError> {
        self.scan().require_complete()?;
        let profile = self.scan().profile();
        let mut items = Vec::new();
        let mut warnings = decisions.warnings.clone();
        let mut applied_bypasses = Vec::new();
        let mut transfer_bytes = 0u64;
        let mut total_deletes = 0usize;
        let mut total_conflicts = 0usize;
        let mut empty_source_warning = false;

        for ((pair, diffs), actions) in self.pairs().zip(&decisions.pairs) {
            applied_bypasses.extend(pair.applied_bypasses.iter().cloned());
            if pair.root_exclusion.is_some() {
                warnings.push(SyncError {
                    code: ErrorCode::SafetyCheckFailed,
                    message: "Selected root is protected by ignore rules; no changes planned."
                        .into(),
                    location: Some(ErrorLocation {
                        pair_id: pair.pair_id,
                        side: None,
                        relative_path: None,
                    }),
                });
                continue;
            }

            // Pass 3: deterministic ordering — non-deletes top-down (parents before
            // children for creates/updates), deletes bottom-up (children before parents).
            let mut non_deletes = Vec::new();
            let mut deletes = Vec::new();
            let mut pair_deletes = 0usize;

            let mut pair_source_present = 0usize;
            for ((row, &diff), decision) in pair.entries.iter().zip(diffs).zip(actions) {
                if matches!(diff, Difference::Inaccessible | Difference::Unknown) {
                    return Err(SyncError {
                        code: ErrorCode::PartialCompletion,
                        message: "Cannot build sync plan from incomplete comparison entry".into(),
                        location: Some(ErrorLocation {
                            pair_id: pair.pair_id,
                            side: None,
                            relative_path: Some(row.key.relative_path.clone()),
                        }),
                    });
                }
                if matches!(row.left, ScanOutcome::Present { .. }) {
                    pair_source_present += 1;
                }
                let action = decision.action;
                match action {
                    Action::Create { target } | Action::Update { target } => {
                        let src_outcome = match target {
                            Side::Right => &row.left,
                            Side::Left => &row.right,
                        };
                        if let ScanOutcome::Present { state } = src_outcome
                            && state.kind == EntryKind::File
                        {
                            transfer_bytes = transfer_bytes.saturating_add(state.size_bytes);
                        }
                        non_deletes.push(PlanItem {
                            expected: row.clone(),
                            action,
                        });
                    }
                    Action::Delete { .. } => {
                        pair_deletes += 1;
                        total_deletes += 1;
                        deletes.push(PlanItem {
                            expected: row.clone(),
                            action,
                        });
                    }
                    Action::Conflict => {
                        total_conflicts += 1;
                        non_deletes.push(PlanItem {
                            expected: row.clone(),
                            action,
                        });
                    }
                    _ => {
                        non_deletes.push(PlanItem {
                            expected: row.clone(),
                            action,
                        });
                    }
                }
            }

            // Reverse deletes so leaf files and nested subdirectories precede their parents.
            deletes.reverse();
            items.extend(non_deletes);
            items.extend(deletes);

            if profile.mode == SyncMode::Mirror && pair_source_present == 0 && pair_deletes > 0 {
                empty_source_warning = true;
                warnings.push(SyncError {
                    code: ErrorCode::SafetyCheckFailed,
                    message: format!(
                        "Source folder is empty and Mirror would delete {pair_deletes} destination {}. Verify the source drive before approving.",
                        if pair_deletes == 1 { "entry" } else { "entries" }
                    ),
                    location: Some(ErrorLocation {
                        pair_id: pair.pair_id,
                        side: Some(Side::Left),
                        relative_path: None,
                    }),
                });
            }
        }

        let large_delete_warning =
            options.large_delete_threshold > 0 && total_deletes >= options.large_delete_threshold;
        if large_delete_warning {
            warnings.push(SyncError::new(
                ErrorCode::SafetyCheckFailed,
                format!(
                    "Plan schedules {total_deletes} deletions (warning threshold: {}). Review carefully before approving.",
                    options.large_delete_threshold
                ),
            ));
        }

        if total_deletes > 0 && profile.safety.deletion_policy == DeletionPolicy::Permanent {
            warnings.push(SyncError::new(
                ErrorCode::SafetyCheckFailed,
                format!(
                    "Permanent deletion is enabled for {total_deletes} {}. Deleted files cannot be recovered from Trash.",
                    if total_deletes == 1 { "entry" } else { "entries" }
                ),
            ));
        }

        if total_conflicts > 0 {
            warnings.push(SyncError::new(
                ErrorCode::Conflict,
                format!(
                    "{total_conflicts} unresolved {} will be left untouched.",
                    if total_conflicts == 1 {
                        "conflict"
                    } else {
                        "conflicts"
                    }
                ),
            ));
        }

        let requires_approval = total_deletes > 0
            && (profile.safety.confirm_deletions
                || profile.safety.deletion_policy == DeletionPolicy::Permanent
                || empty_source_warning
                || large_delete_warning);

        applied_bypasses.sort();
        applied_bypasses.dedup();
        Ok(Plan {
            plan_id: format!("plan_{}", Uuid::new_v4().simple()),
            expires_at_unix_s: options.now_unix_s.saturating_add(options.lifetime_s.max(1)),
            profile: profile.clone(),
            items,
            transfer_bytes,
            requires_approval,
            warnings,
            detected_renames: decisions.renames.clone(),
            applied_bypasses,
        })
    }
}

fn hash_file_blake3(
    path: &Path,
    cancel: &crate::CancellationToken,
) -> Result<Option<String>, SyncError> {
    use std::io::Read;
    cancel.check()?;
    let Ok(mut file) = std::fs::File::open(path) else {
        return Ok(None);
    };
    let mut hasher = blake3::Hasher::new();
    let mut buf = [0u8; 64 * 1024];
    loop {
        cancel.check()?;
        let Ok(n) = file.read(&mut buf) else {
            return Ok(None);
        };
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(Some(hasher.finalize().to_hex().to_string()))
}

fn detect_renames_for_pair(
    roots: &crate::FolderPair,
    mode: SyncMode,
    rows: &[ScanEntry],
    classified: &mut [ReviewedAction],
    decisions: &mut Decisions,
    cancel: &crate::CancellationToken,
) -> Result<(), SyncError> {
    for target in [Side::Right, Side::Left] {
        let mut by_size: HashMap<u64, (Vec<usize>, Vec<usize>)> = HashMap::new();
        for (idx, (row, decision)) in rows.iter().zip(&*classified).enumerate() {
            cancel.check()?;
            match decision.action {
                Action::Delete { target: t, .. } if t == target => {
                    let outcome = match target {
                        Side::Right => &row.right,
                        Side::Left => &row.left,
                    };
                    if let ScanOutcome::Present { state } = outcome
                        && state.kind == EntryKind::File
                        && state.size_bytes > 0
                    {
                        by_size.entry(state.size_bytes).or_default().0.push(idx);
                    }
                }
                Action::Create { target: t } if t == target => {
                    let outcome = match target {
                        Side::Right => &row.left,
                        Side::Left => &row.right,
                    };
                    if let ScanOutcome::Present { state } = outcome
                        && state.kind == EntryKind::File
                        && state.size_bytes > 0
                    {
                        by_size.entry(state.size_bytes).or_default().1.push(idx);
                    }
                }
                _ => {}
            }
        }

        let mut sizes: Vec<u64> = by_size.keys().copied().collect();
        sizes.sort_unstable();

        for size_bytes in sizes {
            let (dels, cres) = &by_size[&size_bytes];
            if dels.is_empty() || cres.is_empty() {
                continue;
            }
            let mut by_hash: HashMap<String, (Vec<usize>, Vec<usize>)> = HashMap::new();
            for &idx in dels.iter().chain(cres) {
                cancel.check()?;
                let row = &rows[idx];
                let deleting = classified[idx].action.is_delete();
                // Deleted files exist on the target, new files on the opposite side.
                let (root, outcome) = match (target, deleting) {
                    (Side::Right, true) | (Side::Left, false) => (&roots.right, &row.right),
                    (Side::Left, true) | (Side::Right, false) => (&roots.left, &row.left),
                };
                let ScanOutcome::Present { state } = outcome else {
                    continue;
                };
                let digest = match &state.blake3 {
                    Some(h) => Some(h.clone()),
                    None => hash_file_blake3(&root.join(row.key.relative_path.as_path()), cancel)?,
                };
                if let Some(h) = digest {
                    let (old, new) = by_hash.entry(h).or_default();
                    if deleting {
                        old.push(idx);
                    } else {
                        new.push(idx);
                    }
                }
            }

            let mut hashes: Vec<String> = by_hash.keys().cloned().collect();
            hashes.sort();
            for digest in hashes {
                let (h_dels, h_cres) = &by_hash[&digest];
                if h_dels.is_empty() || h_cres.is_empty() {
                    continue;
                }
                if h_dels.len() == 1 && h_cres.len() == 1 {
                    let from = rows[h_dels[0]].key.relative_path.clone();
                    let to = rows[h_cres[0]].key.relative_path.clone();
                    decisions.renames.push(DetectedRename {
                        pair_id: roots.id,
                        target,
                        from,
                        to,
                        size_bytes,
                        blake3: digest,
                    });
                } else if mode == SyncMode::Mirror {
                    // The source defines the final paths. Retain the original
                    // creates and deletes without guessing a move pairing.
                    continue;
                } else {
                    for &idx in h_dels.iter().chain(h_cres.iter()) {
                        classified[idx] = ReviewedAction {
                            action: Action::Conflict,
                            origin: Some(ConflictOrigin::AmbiguousRename),
                        };
                    }
                    decisions.warnings.push(SyncError {
                        code: ErrorCode::Conflict,
                        message: format!(
                            "Ambiguous rename detected ({} deleted vs {} created matching {} bytes); marked as conflict.",
                            h_dels.len(),
                            h_cres.len(),
                            size_bytes
                        ),
                        location: Some(ErrorLocation {
                            pair_id: roots.id,
                            side: Some(target),
                            relative_path: None,
                        }),
                    });
                }
            }
        }
    }
    Ok(())
}

fn classify_custom(rules: CustomRules, diff: Difference, policy: DeletionPolicy) -> Action {
    use Difference::*;
    let map = |ca: CustomAction, is_create: bool| match ca {
        CustomAction::CopyToRight => {
            if is_create {
                Action::Create {
                    target: Side::Right,
                }
            } else {
                Action::Update {
                    target: Side::Right,
                }
            }
        }
        CustomAction::CopyToLeft => {
            if is_create {
                Action::Create { target: Side::Left }
            } else {
                Action::Update { target: Side::Left }
            }
        }
        CustomAction::DeleteRight => Action::Delete {
            target: Side::Right,
            method: policy,
        },
        CustomAction::DeleteLeft => Action::Delete {
            target: Side::Left,
            method: policy,
        },
        CustomAction::Skip => Action::Skip,
        CustomAction::Conflict => Action::Conflict,
    };
    match diff {
        Protected => Action::Skip,
        Identical => Action::Unchanged,
        Ambiguous { .. } => Action::Conflict,
        SourceOnly => map(rules.source_only, true),
        DestinationOnly => map(rules.destination_only, true),
        Changed {
            newer: Some(Side::Left),
        } => map(rules.left_newer, false),
        Changed {
            newer: Some(Side::Right),
        } => map(rules.right_newer, false),
        Changed { newer: None } => map(rules.equal_time_different, false),
        Inaccessible | Unknown => unreachable!("rejected before classification"),
    }
}

fn classify_action(mode: SyncMode, diff: Difference, policy: DeletionPolicy) -> Action {
    use Difference::*;
    match diff {
        Protected => Action::Skip,
        Identical => Action::Unchanged,
        Ambiguous { .. } => Action::Conflict,
        SourceOnly => Action::Create {
            target: Side::Right,
        },
        DestinationOnly => match mode {
            SyncMode::Mirror => Action::Delete {
                target: Side::Right,
                method: policy,
            },
            SyncMode::Update => Action::Skip,
            SyncMode::TwoWay | SyncMode::Custom => unreachable!("checked before classification"),
        },
        Changed { newer } => match mode {
            SyncMode::Mirror => Action::Update {
                target: Side::Right,
            },
            SyncMode::Update => match newer {
                Some(Side::Left) => Action::Update {
                    target: Side::Right,
                },
                Some(Side::Right) => Action::Skip,
                None => Action::Conflict,
            },
            SyncMode::TwoWay | SyncMode::Custom => unreachable!("checked before classification"),
        },
        Inaccessible | Unknown => unreachable!("rejected before classification"),
    }
}
