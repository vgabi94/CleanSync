//! Shared profile, history and config requests for CLI and MCP.

use std::path::{Path, PathBuf};

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::{
    Comparison, CopyConcurrency, DeletionPolicy, ErrorCode, Filters, FolderPair, HistoryStore,
    JobState, Performance, PortableState, Profile, ProfileRunSummary, ProfileStore, RunOutcome,
    SCHEMA_VERSION, Safety, SyncError, SyncMode,
};

#[derive(Default, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ListProfilesInput {}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct GetProfileInput {
    /// Profile name or stable profile ID.
    pub profile: String,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SaveProfileInput {
    /// Existing profile ID to update (preserving history across renames). Omit to create or update by name.
    pub profile_id: Option<String>,
    /// Full portable profile definition.
    pub profile: Profile,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct GetSyncHistoryInput {
    /// Optional profile name or ID to filter history.
    pub profile: Option<String>,
    /// Maximum number of runs to return (1..=200, default 20).
    #[schemars(range(min = 1, max = 200))]
    pub limit: Option<u16>,
}

#[derive(Clone, Debug, Serialize, JsonSchema)]
pub struct ProfileListItem {
    pub profile_id: String,
    pub name: String,
    pub mode: SyncMode,
    pub pair_count: usize,
    pub copy_concurrency: CopyConcurrency,
    pub summary: ProfileRunSummary,
}

#[derive(Clone, Debug, Serialize, JsonSchema)]
pub struct ProfileListResult {
    #[schemars(extend("const" = SCHEMA_VERSION))]
    pub schema_version: u8,
    pub profiles: Vec<ProfileListItem>,
}

#[derive(Clone, Debug, Serialize, JsonSchema)]
pub struct ProfileDetailResult {
    #[schemars(extend("const" = SCHEMA_VERSION))]
    pub schema_version: u8,
    pub profile_id: String,
    pub path: PathBuf,
    pub profile: Profile,
    pub summary: ProfileRunSummary,
}

#[derive(Clone, Debug, Serialize, JsonSchema)]
pub struct ProfileDeletedResult {
    #[schemars(extend("const" = SCHEMA_VERSION))]
    pub schema_version: u8,
    pub profile_id: String,
    pub deleted: bool,
}

#[derive(Clone, Debug, Serialize, JsonSchema)]
pub struct HistoryRunItem {
    pub job_id: String,
    pub plan_id: String,
    pub profile_id: Option<String>,
    pub profile_name: String,
    pub mode: SyncMode,
    pub state: JobState,
    pub outcome: RunOutcome,
    pub started_at_unix_s: i64,
    pub completed_at_unix_s: Option<i64>,
    pub copied_files: usize,
    pub deleted_files: usize,
    pub failed_count: usize,
    pub bytes_copied: u64,
}

#[derive(Clone, Debug, Serialize, JsonSchema)]
pub struct SyncHistoryResult {
    #[schemars(extend("const" = SCHEMA_VERSION))]
    pub schema_version: u8,
    pub runs: Vec<HistoryRunItem>,
}

#[derive(Clone, Debug, Serialize, JsonSchema)]
pub struct ConfigResult {
    #[schemars(extend("const" = SCHEMA_VERSION))]
    pub schema_version: u8,
    pub key: String,
    pub value: String,
}

impl ListProfilesInput {
    pub fn execute(self, data_dir: &Path) -> Result<ProfileListResult, SyncError> {
        let store = ProfileStore::open(data_dir)?;
        let history = HistoryStore::open(data_dir)?;
        let summaries = history.all_profile_summaries()?;
        let profiles = store
            .list()?
            .into_iter()
            .map(|s| ProfileListItem {
                summary: summaries.get(&s.id).cloned().unwrap_or_default(),
                profile_id: s.id,
                name: s.profile.name,
                mode: s.profile.mode,
                pair_count: s.profile.folders.len(),
                copy_concurrency: s.profile.performance.copy_concurrency,
            })
            .collect();
        Ok(ProfileListResult {
            schema_version: SCHEMA_VERSION,
            profiles,
        })
    }
}

impl GetProfileInput {
    pub fn execute(self, data_dir: &Path) -> Result<ProfileDetailResult, SyncError> {
        let store = ProfileStore::open(data_dir)?;
        let saved = store.get(&self.profile)?;
        let summary = HistoryStore::open(data_dir)?.profile_summary(&saved.id)?;
        Ok(ProfileDetailResult {
            schema_version: SCHEMA_VERSION,
            profile_id: saved.id,
            path: saved.path,
            profile: saved.profile,
            summary,
        })
    }
}

impl SaveProfileInput {
    pub fn execute_cli(self, data_dir: &Path) -> Result<ProfileDetailResult, SyncError> {
        crate::validate_copy_concurrency(self.profile.performance.copy_concurrency)?;
        let store = ProfileStore::open(data_dir)?;
        let saved = store.save(self.profile_id.as_deref(), &self.profile)?;
        let _ = store.record_recent(&saved.id);
        let summary = HistoryStore::open(data_dir)?.profile_summary(&saved.id)?;
        Ok(ProfileDetailResult {
            schema_version: SCHEMA_VERSION,
            profile_id: saved.id,
            path: saved.path,
            profile: saved.profile,
            summary,
        })
    }

    pub fn execute_mcp(self, data_dir: &Path) -> Result<ProfileDetailResult, SyncError> {
        // Reload live MCP policy from settings.toml: profile edits are denied by default,
        // and persisting file bypasses also requires explicit filter-override permission.
        let policy = PortableState::load_mcp_policy(data_dir)
            .map_err(|e| SyncError::new(ErrorCode::PermissionDenied, e.to_string()))?;
        policy.check_profile_change()?;
        if !self.profile.filters.bypasses.is_empty() {
            policy.check_filter_override(true, false)?;
        }
        self.execute_cli(data_dir)
    }
}

impl GetSyncHistoryInput {
    pub fn execute(self, data_dir: &Path) -> Result<SyncHistoryResult, SyncError> {
        let limit = match self.limit {
            Some(0) | Some(201..) => {
                return Err(SyncError::new(
                    ErrorCode::InvalidArguments,
                    "Limit must be between 1 and 200",
                ));
            }
            Some(n) => usize::from(n),
            None => 20,
        };
        let filter_id = if let Some(ref p) = self.profile {
            ProfileStore::open(data_dir)
                .ok()
                .and_then(|s| s.get(p).ok())
                .map(|s| s.id)
        } else {
            None
        };
        let history = HistoryStore::open(data_dir)?;
        let runs = history
            .list_runs(200)?
            .into_iter()
            .filter(|r| match (&self.profile, &filter_id) {
                (None, _) => true,
                (Some(raw), Some(id)) => {
                    r.profile_id.as_deref() == Some(id.as_str())
                        || r.profile_name.eq_ignore_ascii_case(raw)
                }
                (Some(raw), None) => {
                    r.profile_id.as_deref() == Some(raw.as_str())
                        || r.profile_name.eq_ignore_ascii_case(raw)
                }
            })
            .take(limit)
            .map(|r| HistoryRunItem {
                job_id: r.job_id,
                plan_id: r.plan_id,
                profile_id: r.profile_id,
                profile_name: r.profile_name,
                mode: r.mode,
                state: r.state,
                outcome: r.outcome,
                started_at_unix_s: r.started_at_unix_s,
                completed_at_unix_s: r.completed_at_unix_s,
                copied_files: r.copied_files.len(),
                deleted_files: r.trashed.len() + r.permanently_deleted.len(),
                failed_count: r.failed.len(),
                bytes_copied: r.bytes_copied,
            })
            .collect();
        Ok(SyncHistoryResult {
            schema_version: SCHEMA_VERSION,
            runs,
        })
    }
}

#[allow(clippy::too_many_arguments)]
pub fn create_profile_cli(
    data_dir: &Path,
    name: String,
    left: PathBuf,
    right: PathBuf,
    mode: Option<SyncMode>,
    method: Option<Comparison>,
    deletion_policy: Option<DeletionPolicy>,
    copy_concurrency: Option<CopyConcurrency>,
) -> Result<ProfileDetailResult, SyncError> {
    let conc = copy_concurrency.unwrap_or(CopyConcurrency::Auto);
    crate::validate_copy_concurrency(conc)?;
    let profile = Profile {
        name,
        folders: vec![FolderPair::new(left, right)],
        mode: mode.unwrap_or_default(),
        comparison: method.unwrap_or_default(),
        filters: Filters::default(),
        safety: Safety {
            deletion_policy: deletion_policy.unwrap_or_default(),
            ..Safety::default()
        },
        performance: Performance {
            copy_concurrency: conc,
            ..Performance::default()
        },
        custom_rules: None,
    };
    SaveProfileInput {
        profile_id: None,
        profile,
    }
    .execute_cli(data_dir)
}
