//! Shared read-only planning & plan-inspection requests for CLI and MCP.

use std::{
    collections::BTreeSet,
    fs,
    hash::{DefaultHasher, Hash, Hasher},
    path::{Path, PathBuf},
};

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::{
    MAX_BYTES, Observation, Overrides, absolute, bounded, invalid, page::Page, single_error,
    unavailable,
};
use crate::{
    Action, ApprovalActor, CancellationToken, CompareOptions, Comparison, CustomRules,
    DeletionPolicy, DetectedRename, EntryKey, FileBypass, FilterOptions, Filters, FolderPair,
    OperationCounts, OsTrashAdapter, PairId, Performance, PlanOptions, PlanStore, Profile,
    RelativePath, RunRequest, SCHEMA_VERSION, Safety, Side, SyncError, SyncMode,
    plan_store::now_unix_s,
};

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ActionFilter {
    /// Only write operations (create, update, delete).
    Changes,
    Create,
    Update,
    Delete,
    Unchanged,
    Skip,
    Conflict,
}

impl ActionFilter {
    fn matches(self, action: Action) -> bool {
        match self {
            Self::Changes => action.is_write(),
            Self::Create => matches!(action, Action::Create { .. }),
            Self::Update => matches!(action, Action::Update { .. }),
            Self::Delete => matches!(action, Action::Delete { .. }),
            Self::Unchanged => matches!(action, Action::Unchanged),
            Self::Skip => matches!(action, Action::Skip),
            Self::Conflict => matches!(action, Action::Conflict),
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ResolutionChoice {
    Skip,
    ReplaceDestination,
    ReplaceSource,
    DeleteDestination,
    DeleteSource,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ActionOverride {
    /// Pair UUID (optional when the plan has only one folder pair).
    pub pair_id: Option<PairId>,
    /// Relative path inside the folder pair.
    pub path: RelativePath,
    /// Action to apply for this path.
    pub action: ResolutionChoice,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CreatePlanInput {
    /// Source folder. Supply left and right together, or profile.
    pub left: Option<PathBuf>,
    /// Destination folder. Supply left and right together, or profile.
    pub right: Option<PathBuf>,
    /// TOML profile file. Relative pairs resolve beside the file.
    pub profile: Option<PathBuf>,
    /// Skip these profile pair IDs before accessing their folders.
    #[serde(default)]
    pub exclude_pairs: BTreeSet<PairId>,
    /// Override synchronization mode (update, mirror, two_way, custom).
    pub mode: Option<SyncMode>,
    /// Override comparison method (time_and_size, size_only, blake3, byte_by_byte).
    pub method: Option<Comparison>,
    /// Override deletion policy (trash or permanent).
    pub deletion_policy: Option<DeletionPolicy>,
    /// Override whether deletions require confirmation.
    pub confirm_deletions: Option<bool>,
    /// Custom per-category rules when mode is custom.
    pub custom_rules: Option<CustomRules>,
    /// Optional explicit per-path conflict or action overrides.
    #[serde(default)]
    pub resolutions: Vec<ActionOverride>,
    #[serde(flatten)]
    pub overrides: Overrides,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct GetPlanInput {
    /// Plan identifier returned by create_sync_plan or `cleansync-cli plan`.
    pub plan_id: String,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ListChangesInput {
    /// Plan identifier returned by create_sync_plan or `cleansync-cli plan`.
    pub plan_id: String,
    /// Optional action filter. Omit for all plan entries.
    pub action: Option<ActionFilter>,
    /// Page size from 1 to 200 (defaults to 50).
    #[schemars(range(min = 1, max = 200))]
    pub limit: Option<u16>,
    /// Continue a previous page using its next_cursor.
    pub cursor: Option<String>,
}

#[derive(Serialize, JsonSchema)]
pub struct PlanSummary {
    #[schemars(extend("const" = SCHEMA_VERSION))]
    pub schema_version: u8,
    pub plan_id: String,
    pub action_digest: String,
    pub expires_at_unix_s: i64,
    pub expired: bool,
    pub mode: SyncMode,
    pub comparison: Comparison,
    pub deletion_policy: DeletionPolicy,
    pub operations: OperationCounts,
    pub transfer_bytes: u64,
    pub requires_approval: bool,
    pub approved: bool,
    pub warnings: Vec<SyncError>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub detected_renames: Vec<DetectedRename>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub applied_bypasses: Vec<FileBypass>,
}

#[derive(Serialize, JsonSchema)]
pub struct PlanChangeItem {
    pub pair_id: PairId,
    pub path: RelativePath,
    pub action: Action,
    pub left: Observation,
    pub right: Observation,
}

#[derive(Serialize, JsonSchema)]
pub struct PlanChangesResult {
    #[schemars(extend("const" = SCHEMA_VERSION))]
    pub schema_version: u8,
    pub plan_id: String,
    pub action_digest: String,
    pub total_items: usize,
    pub matching_items: usize,
    pub entries: Vec<PlanChangeItem>,
    pub next_cursor: Option<String>,
}

fn summarize_stored(
    stored: &crate::StoredPlan,
    approved: bool,
    now_s: i64,
) -> Result<PlanSummary, SyncError> {
    let plan = &stored.plan;
    let expired = plan.is_expired(now_s);
    let mut warnings = plan.warnings.clone();
    // Checked live, since the drive can differ from the one present at planning.
    if !expired && let Err(blocked) = plan.check_recycling(&OsTrashAdapter) {
        warnings.push(blocked);
    }
    bounded(PlanSummary {
        schema_version: SCHEMA_VERSION,
        plan_id: plan.plan_id.clone(),
        action_digest: stored.action_digest.clone(),
        expires_at_unix_s: plan.expires_at_unix_s,
        expired,
        mode: plan.profile.mode,
        comparison: plan.profile.comparison,
        deletion_policy: plan.profile.safety.deletion_policy,
        operations: plan.counts(),
        transfer_bytes: plan.transfer_bytes,
        requires_approval: plan.requires_approval,
        approved,
        warnings,
        detected_renames: plan.detected_renames.clone(),
        applied_bypasses: plan.applied_bypasses.clone(),
    })
}

fn map_resolution_overrides(
    plan: &crate::Plan,
    resolutions: &[ActionOverride],
) -> Result<Vec<(EntryKey, Action)>, SyncError> {
    let policy = plan.profile.safety.deletion_policy;
    let mut out = Vec::with_capacity(resolutions.len());
    for res in resolutions {
        let pair_id = match res.pair_id {
            Some(id) => id,
            None if plan.profile.folders.len() == 1 => plan.profile.folders[0].id,
            None => {
                return Err(invalid(
                    "pair_id is required when resolving overrides on a multi-pair plan",
                ));
            }
        };
        let key = EntryKey {
            pair_id,
            relative_path: res.path.clone(),
        };
        let item = plan
            .items
            .iter()
            .find(|i| i.expected.key == key)
            .ok_or_else(|| invalid("Override path was not found in the plan"))?;
        let action = match res.action {
            ResolutionChoice::Skip => Action::Skip,
            ResolutionChoice::ReplaceDestination => {
                if matches!(item.expected.right, crate::ScanOutcome::Missing) {
                    Action::Create {
                        target: Side::Right,
                    }
                } else {
                    Action::Update {
                        target: Side::Right,
                    }
                }
            }
            ResolutionChoice::ReplaceSource => {
                if matches!(item.expected.left, crate::ScanOutcome::Missing) {
                    Action::Create { target: Side::Left }
                } else {
                    Action::Update { target: Side::Left }
                }
            }
            ResolutionChoice::DeleteDestination => Action::Delete {
                target: Side::Right,
                method: policy,
            },
            ResolutionChoice::DeleteSource => Action::Delete {
                target: Side::Left,
                method: policy,
            },
        };
        out.push((key, action));
    }
    Ok(out)
}

impl CreatePlanInput {
    pub fn execute(
        self,
        data_dir: &Path,
        mut options: FilterOptions,
        cancel: &CancellationToken,
    ) -> Result<PlanSummary, SyncError> {
        cancel.check()?;
        let (profile, base, direct) = match (self.left, self.right, self.profile) {
            (Some(left), Some(right), None) if self.exclude_pairs.is_empty() => {
                let left = absolute(&left)?;
                let right = absolute(&right)?;
                let base = left.parent().unwrap_or(&left).to_path_buf();
                let mut profile = Profile {
                    name: "plan".into(),
                    folders: vec![FolderPair::new(left, right)],
                    mode: self.mode.unwrap_or_default(),
                    comparison: self.method.unwrap_or_default(),
                    filters: Filters::default(),
                    safety: Safety {
                        deletion_policy: self.deletion_policy.unwrap_or_default(),
                        confirm_deletions: self.confirm_deletions.unwrap_or(true),
                        verify_after_copy: false,
                    },
                    performance: Performance::default(),
                    custom_rules: self.custom_rules,
                };
                self.overrides
                    .apply_for_pairs(&profile.folders, &mut options, &mut profile.filters)
                    .map_err(single_error)?;
                profile.validate().map_err(single_error)?;
                (profile, base, true)
            }
            (None, None, Some(file)) => {
                let (file, _) = crate::ProfileStore::resolve_arg(data_dir, &file)?;
                let base = file
                    .parent()
                    .ok_or_else(|| invalid("Expected a profile file"))?
                    .to_path_buf();
                if !fs::metadata(&file).map_err(unavailable)?.is_file() {
                    return Err(invalid("Expected a regular TOML profile file"));
                }
                let mut profile =
                    Profile::from_toml(&fs::read_to_string(&file).map_err(unavailable)?)?;
                if let Some(mode) = self.mode {
                    profile.mode = mode;
                }
                if let Some(method) = self.method {
                    profile.comparison = method;
                }
                if let Some(policy) = self.deletion_policy {
                    profile.safety.deletion_policy = policy;
                }
                if let Some(confirm) = self.confirm_deletions {
                    profile.safety.confirm_deletions = confirm;
                }
                if let Some(rules) = self.custom_rules {
                    rules.validate()?;
                    profile.custom_rules = Some(rules);
                }
                self.overrides.apply_for_pairs(
                    &profile.folders,
                    &mut options,
                    &mut profile.filters,
                )?;
                (profile, base, false)
            }
            (Some(_), Some(_), None) => return Err(invalid("Pair exclusions require a profile")),
            _ => {
                return Err(invalid(
                    "Supply either source and destination folders or a TOML profile",
                ));
            }
        };

        let request = RunRequest {
            profile,
            excluded_pairs: self.exclude_pairs,
        };
        let scan = request.scan(&base, &options, cancel, |_| {});
        let scan = if direct {
            scan.map_err(single_error)?
        } else {
            scan?
        };
        let report = scan.compare(CompareOptions::default(), cancel, |_| {});
        let report = if direct {
            report.map_err(single_error)?
        } else {
            report?
        };
        let baselines = if report.scan().profile().mode == SyncMode::TwoWay {
            crate::BaselineStore::open(data_dir)?.load_for_profile(report.scan().profile())?
        } else {
            std::collections::HashMap::new()
        };
        let mut plan = report.plan_with_baselines(PlanOptions::default(), &baselines)?;
        if !self.resolutions.is_empty() {
            let mapped = map_resolution_overrides(&plan, &self.resolutions)?;
            plan = plan.with_overrides(&mapped, PlanOptions::default())?;
        }
        let store = PlanStore::open(data_dir)?;
        let stored = store.save(&plan)?;
        summarize_stored(&stored, false, now_unix_s())
    }
}

pub fn resolve_plan_cli(
    data_dir: &Path,
    plan_id: &str,
    resolutions: &[ActionOverride],
) -> Result<PlanSummary, SyncError> {
    if resolutions.is_empty() {
        return Err(invalid("Provide at least one path resolution override"));
    }
    let store = PlanStore::open(data_dir)?;
    let stored = store.load(plan_id)?;
    let mapped = map_resolution_overrides(&stored.plan, resolutions)?;
    let derived = stored
        .plan
        .with_overrides(&mapped, PlanOptions::default())?;
    let saved = store.save(&derived)?;
    summarize_stored(&saved, false, now_unix_s())
}

impl GetPlanInput {
    pub fn execute(self, data_dir: &Path) -> Result<PlanSummary, SyncError> {
        let store = PlanStore::open(data_dir)?;
        let stored = store.load(&self.plan_id)?;
        let approved = store
            .load_approval(&self.plan_id)?
            .is_some_and(|a| a.action_digest == stored.action_digest);
        summarize_stored(&stored, approved, now_unix_s())
    }
}

pub fn approve_plan_cli(
    data_dir: &Path,
    plan_id: &str,
    expected_digest: Option<&str>,
) -> Result<PlanSummary, SyncError> {
    let store = PlanStore::open(data_dir)?;
    let stored = store.load(plan_id)?;
    let digest = expected_digest.unwrap_or(&stored.action_digest);
    let now = now_unix_s();
    store.approve(plan_id, digest, ApprovalActor::CliUser, now)?;
    summarize_stored(&stored, true, now)
}

impl ListChangesInput {
    pub fn execute(self, data_dir: &Path) -> Result<PlanChangesResult, SyncError> {
        let limit = self.limit.unwrap_or(50);
        let page = Page::new(Some(limit), self.cursor)?;
        let store = PlanStore::open(data_dir)?;
        let stored = store.load(&self.plan_id)?;
        let plan = &stored.plan;

        let mut hash = DefaultHasher::new();
        "plan-changes".hash(&mut hash);
        stored.action_digest.hash(&mut hash);
        self.action.hash(&mut hash);
        let stamp = hash.finish();

        let matching_items = plan
            .items
            .iter()
            .filter(|item| self.action.is_none_or(|f| f.matches(item.action)))
            .count();

        if page
            .stamp
            .is_some_and(|expected| expected != stamp || page.offset >= matching_items)
        {
            return Err(invalid(
                "Plan changes cursor is stale or invalid. Restart without a cursor.",
            ));
        }

        let mut result = PlanChangesResult {
            schema_version: SCHEMA_VERSION,
            plan_id: plan.plan_id.clone(),
            action_digest: stored.action_digest.clone(),
            total_items: plan.items.len(),
            matching_items,
            entries: Vec::new(),
            next_cursor: None,
        };
        let mut space = MAX_BYTES.saturating_sub(
            serde_json::to_vec(&result)
                .map_err(|e| invalid(e.to_string()))?
                .len()
                + 64,
        );

        let mut matched = 0usize;
        for item in &plan.items {
            if !self.action.is_none_or(|f| f.matches(item.action)) {
                continue;
            }
            let current = matched;
            matched += 1;
            if current < page.offset || result.entries.len() == page.limit {
                continue;
            }
            let entry = PlanChangeItem {
                pair_id: item.expected.key.pair_id,
                path: item.expected.key.relative_path.clone(),
                action: item.action,
                left: Observation::from_outcome(&item.expected.left)?,
                right: Observation::from_outcome(&item.expected.right)?,
            };
            let bytes = serde_json::to_vec(&entry)
                .map_err(|e| invalid(e.to_string()))?
                .len()
                + 1;
            if bytes <= space {
                space -= bytes;
                result.entries.push(entry);
            } else if result.entries.is_empty() {
                return Err(invalid("A single plan entry exceeds the response budget"));
            } else {
                break;
            }
        }
        let end = page.offset + result.entries.len();
        if end < matching_items {
            result.next_cursor = Some(format!("{stamp:016x}-{end}"));
        }
        bounded(result)
    }
}
