//! Persistent job history, interrupted-job recovery and independent per-profile
//! Last sync / Log tracking.

use std::{
    collections::BTreeMap,
    fs::{self, File},
    io,
    path::{Path, PathBuf},
};

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::{EntryKey, ErrorCode, FolderPair, PairId, RelativePath, Side, SyncError, SyncMode};

/// Exactly 7 days (168 hours) in seconds. Overdue starts strictly AFTER 7 days.
pub const OVERDUE_THRESHOLD_SECS: i64 = 168 * 3600;

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum JobState {
    Running,
    Completed,
    Cancelled,
    Interrupted,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum RunOutcome {
    Success,
    Warning,
    Error,
    Cancelled,
}

impl RunOutcome {
    /// Error takes precedence over warnings; cancellation without errors stays Cancelled.
    pub fn classify(cancelled: bool, error_count: usize, warning_count: usize) -> Self {
        if error_count > 0 {
            Self::Error
        } else if cancelled {
            Self::Cancelled
        } else if warning_count > 0 {
            Self::Warning
        } else {
            Self::Success
        }
    }
}

#[derive(
    Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum IssueSeverity {
    Error,
    Warning,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct RunIssue {
    pub severity: IssueSeverity,
    pub operation: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pair_id: Option<PairId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub relative_path: Option<RelativePath>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub side: Option<Side>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resolved_path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub code: Option<ErrorCode>,
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recovery_hint: Option<String>,
    #[serde(default)]
    pub original_intact: bool,
}

/// Mode recorded for a past run. Includes the retired Custom mode so older
/// history stays readable. It never converts back into a selectable `SyncMode`.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum HistoryMode {
    Update,
    Mirror,
    TwoWay,
    Custom,
}

impl From<SyncMode> for HistoryMode {
    fn from(mode: SyncMode) -> Self {
        match mode {
            SyncMode::Update => Self::Update,
            SyncMode::Mirror => Self::Mirror,
            SyncMode::TwoWay => Self::TwoWay,
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct RunRecord {
    pub schema_version: u8,
    pub job_id: String,
    pub plan_id: String,
    pub profile_id: Option<String>,
    pub profile_name: String,
    pub mode: HistoryMode,
    pub started_at_unix_s: i64,
    pub completed_at_unix_s: Option<i64>,
    pub state: JobState,
    pub outcome: RunOutcome,
    pub copied_files: Vec<EntryKey>,
    pub created_dirs: Vec<EntryKey>,
    pub trashed: Vec<EntryKey>,
    /// Older versions listed any successful Windows delete under `trashed`,
    /// including on drives without a Recycle Bin. Absent in those records.
    #[serde(default)]
    pub recycling_confirmed: bool,
    pub permanently_deleted: Vec<EntryKey>,
    pub skipped: Vec<EntryKey>,
    pub failed: Vec<(EntryKey, SyncError)>,
    pub warnings: Vec<SyncError>,
    pub bytes_copied: u64,
    pub dry_run: bool,
    #[serde(default)]
    pub effective_copy_limit: usize,
    #[serde(default)]
    pub created_files_count: usize,
    #[serde(default)]
    pub updated_files_count: usize,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub pair_roots: Vec<FolderPair>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub issues: Vec<RunIssue>,
    #[serde(default)]
    pub timings: PhaseTimings,
}

/// Where a run spent its time. Read, write, flush and rename are summed over
/// workers, so together they can exceed `copy_ms`.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct PhaseTimings {
    pub copy_ms: u64,
    pub read_ms: u64,
    pub write_ms: u64,
    pub flush_ms: u64,
    pub rename_ms: u64,
    pub delete_ms: u64,
}

impl RunRecord {
    /// Older plans and logs store approval prompts as untyped safety warnings.
    /// Only remove the planner's deletion prompts, never a file or execution error.
    pub(crate) fn normalize_deletion_notices(&mut self) {
        if self.dry_run {
            return;
        }
        let keep_notice = |code: Option<ErrorCode>, message: &mut String| {
            if code != Some(ErrorCode::SafetyCheckFailed) {
                return true;
            }
            if message.starts_with("Permanent deletion is enabled for ") {
                if self.permanently_deleted.is_empty() {
                    return false;
                }
                *message = if cfg!(target_os = "windows") {
                    "Permanent deletion bypassed the Recycle Bin."
                } else {
                    "Permanent deletion bypassed the Trash."
                }
                .into();
                return true;
            }
            !((message.starts_with("Plan schedules ")
                && message.contains(" deletions (warning threshold: "))
                || message.starts_with("Source folder is empty and Mirror would delete ")
                || message.starts_with("Source folder is empty and plan would delete "))
        };
        let before = self.warnings.len() + self.issues.len();
        self.warnings.retain_mut(|w| {
            w.location
                .as_ref()
                .is_some_and(|l| l.relative_path.is_some())
                || keep_notice(Some(w.code), &mut w.message)
        });
        self.issues.retain_mut(|i| {
            i.severity != IssueSeverity::Warning
                || i.operation != "Run"
                || i.relative_path.is_some()
                || keep_notice(i.code, &mut i.message)
        });
        if self.state == JobState::Completed
            && self.outcome == RunOutcome::Warning
            && before > self.warnings.len() + self.issues.len()
        {
            self.outcome = RunOutcome::classify(
                false,
                self.failed.len().max(self.error_issue_count()),
                self.warnings.len().max(self.warning_issue_count()),
            );
        }
    }

    /// Removals an older Windows version called recycled without confirmation.
    /// Other platforms have always moved files into the Trash themselves.
    pub fn unverified_removals(&self) -> usize {
        if cfg!(target_os = "windows") && !self.recycling_confirmed {
            self.trashed.len()
        } else {
            0
        }
    }

    /// Removals known to have reached the Recycle Bin or Trash.
    pub fn confirmed_recycled(&self) -> usize {
        self.trashed.len() - self.unverified_removals()
    }

    /// Return structured issues sorted with errors first, then warnings.
    /// Gracefully synthesizes issues from legacy records missing the `issues` field.
    pub fn effective_issues(&self) -> Vec<RunIssue> {
        let mut list = if !self.issues.is_empty() {
            self.issues.clone()
        } else {
            let mut legacy = Vec::new();
            for (key, err) in &self.failed {
                let side = err.location.as_ref().and_then(|l| l.side);
                let resolved_path = self.resolve_path(key, side);
                legacy.push(RunIssue {
                    severity: IssueSeverity::Error,
                    operation: "Failed".into(),
                    pair_id: Some(key.pair_id),
                    relative_path: Some(key.relative_path.clone()),
                    side,
                    resolved_path,
                    code: Some(err.code),
                    message: err.message.clone(),
                    recovery_hint: None,
                    original_intact: false,
                });
            }
            for warn in &self.warnings {
                let (pair_id, side, relative_path) = match &warn.location {
                    Some(loc) => (Some(loc.pair_id), loc.side, loc.relative_path.clone()),
                    None => (None, None, None),
                };
                let resolved_path = match (pair_id, &relative_path) {
                    (Some(pid), Some(rel)) => self.resolve_path(
                        &EntryKey {
                            pair_id: pid,
                            relative_path: rel.clone(),
                        },
                        side,
                    ),
                    _ => None,
                };
                legacy.push(RunIssue {
                    severity: IssueSeverity::Warning,
                    operation: if relative_path.is_some() {
                        "Warning".into()
                    } else {
                        "Run".into()
                    },
                    pair_id,
                    relative_path,
                    side,
                    resolved_path,
                    code: Some(warn.code),
                    message: warn.message.clone(),
                    recovery_hint: None,
                    original_intact: false,
                });
            }
            legacy
        };
        list.sort_by_key(|issue| issue.severity);
        list
    }

    pub fn resolve_path(&self, key: &EntryKey, side: Option<Side>) -> Option<String> {
        let pair = self.pair_roots.iter().find(|p| p.id == key.pair_id)?;
        let root = match side {
            Some(Side::Left) => &pair.left,
            _ => &pair.right,
        };
        Some(root.join(key.relative_path.as_path()).display().to_string())
    }

    pub fn error_issue_count(&self) -> usize {
        self.effective_issues()
            .iter()
            .filter(|i| i.severity == IssueSeverity::Error)
            .count()
    }

    pub fn warning_issue_count(&self) -> usize {
        self.effective_issues()
            .iter()
            .filter(|i| i.severity == IssueSeverity::Warning)
            .count()
    }
}

/// Independent Last sync timestamp and most-recent Log report per profile ID.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct ProfileRunSummary {
    /// Updated only by completed non-dry-run syncs (including with warnings/errors or zero changes).
    pub last_sync_unix_s: Option<i64>,
    /// Most recent sync attempt with a final report (may be Cancelled or Error without advancing last_sync).
    pub latest_log_job_id: Option<String>,
    pub latest_log_outcome: Option<RunOutcome>,
    pub latest_log_at_unix_s: Option<i64>,
}

impl ProfileRunSummary {
    /// Compare unrounded elapsed UTC seconds against 168 hours.
    /// Exactly 7 days (604,800 s) is NOT overdue; 1 second after IS overdue.
    pub fn is_overdue(&self, now_unix_s: i64) -> bool {
        self.last_sync_unix_s
            .is_some_and(|ts| now_unix_s.saturating_sub(ts) > OVERDUE_THRESHOLD_SECS)
    }

    pub fn format_age(&self, now_unix_s: i64) -> String {
        let Some(ts) = self.last_sync_unix_s else {
            return "Never".into();
        };
        let elapsed = now_unix_s.saturating_sub(ts).max(0);
        if elapsed < 60 {
            "<1 min".into()
        } else if elapsed < 3600 {
            format!("{} min", elapsed / 60)
        } else if elapsed < 86_400 {
            let h = elapsed / 3600;
            format!("{h} {}", if h == 1 { "hour" } else { "hours" })
        } else {
            let d = elapsed / 86_400;
            format!("{d} {}", if d == 1 { "day" } else { "days" })
        }
    }
}

#[derive(Default, Serialize, Deserialize)]
struct ProfileIndex {
    schema_version: u8,
    profiles: BTreeMap<String, ProfileRunSummary>,
}

/// Durable portable history store under `<data-dir>/history/`.
#[derive(Clone, Debug)]
pub struct HistoryStore {
    dir: PathBuf,
}

impl HistoryStore {
    pub fn open(data_dir: &Path) -> Result<Self, SyncError> {
        let dir = data_dir.join("history");
        fs::create_dir_all(&dir).map_err(io_err)?;
        Ok(Self { dir })
    }

    /// Persist a running or finalized job record atomically. When finalized
    /// (not Running and not dry_run), updates the profile's Last sync and Log
    /// columns independently.
    pub fn save_run(&self, record: &RunRecord) -> Result<(), SyncError> {
        validate_job_id(&record.job_id)?;
        let _lock = self.lock()?;
        let path = self.run_path(&record.job_id);
        write_atomic(&self.dir, &path, record)?;

        if !record.dry_run
            && record.state != JobState::Running
            && let Some(profile_id) = &record.profile_id
        {
            let mut index = self.read_index_locked()?;
            let entry = index.profiles.entry(profile_id.clone()).or_default();
            let finish_ts = record
                .completed_at_unix_s
                .unwrap_or(record.started_at_unix_s);
            // Log updates for every finalized attempt (completed, cancelled, interrupted).
            entry.latest_log_job_id = Some(record.job_id.clone());
            entry.latest_log_outcome = Some(record.outcome);
            entry.latest_log_at_unix_s = Some(finish_ts);
            // Last sync advances ONLY on completed runs (including warnings/errors or zero changes).
            if record.state == JobState::Completed {
                entry.last_sync_unix_s = Some(finish_ts);
            }
            self.write_index_locked(&index)?;
        }
        Ok(())
    }

    pub fn load_run(&self, job_id: &str) -> Result<RunRecord, SyncError> {
        validate_job_id(job_id)?;
        let text = fs::read_to_string(self.run_path(job_id)).map_err(|e| {
            if e.kind() == io::ErrorKind::NotFound {
                SyncError::new(ErrorCode::PathUnavailable, format!("Unknown job {job_id}"))
            } else {
                io_err(e)
            }
        })?;
        let mut run: RunRecord = serde_json::from_str(&text)
            .map_err(|e| SyncError::new(ErrorCode::SafetyCheckFailed, e.to_string()))?;
        run.normalize_deletion_notices();
        Ok(run)
    }

    pub fn list_runs(&self, limit: usize) -> Result<Vec<RunRecord>, SyncError> {
        let _lock = self.lock()?;
        let mut runs = Vec::new();
        for entry in fs::read_dir(&self.dir).map_err(io_err)? {
            let entry = entry.map_err(io_err)?;
            let path = entry.path();
            let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
                continue;
            };
            if !name.starts_with("job_") || !name.ends_with(".json") {
                continue;
            }
            if let Ok(text) = fs::read_to_string(&path)
                && let Ok(mut run) = serde_json::from_str::<RunRecord>(&text)
            {
                run.normalize_deletion_notices();
                runs.push(run);
            }
        }
        runs.sort_by(|a, b| {
            b.started_at_unix_s
                .cmp(&a.started_at_unix_s)
                .then_with(|| b.job_id.cmp(&a.job_id))
        });
        runs.truncate(limit);
        Ok(runs)
    }

    pub fn profile_summary(&self, profile_id: &str) -> Result<ProfileRunSummary, SyncError> {
        let _lock = self.lock()?;
        let index = self.read_index_locked()?;
        Ok(index.profiles.get(profile_id).cloned().unwrap_or_default())
    }

    pub fn all_profile_summaries(&self) -> Result<BTreeMap<String, ProfileRunSummary>, SyncError> {
        let _lock = self.lock()?;
        Ok(self.read_index_locked()?.profiles)
    }

    /// Transition any left-behind `Running` job records (from a crashed process)
    /// to `Interrupted` with `RunOutcome::Error`, updating `latest_log` without
    /// advancing `last_sync_unix_s`.
    pub fn recover_interrupted(&self, now_unix_s: i64) -> Result<Vec<RunRecord>, SyncError> {
        let _lock = self.lock()?;
        let mut index = self.read_index_locked()?;
        let mut recovered = Vec::new();
        for entry in fs::read_dir(&self.dir).map_err(io_err)? {
            let entry = entry.map_err(io_err)?;
            let path = entry.path();
            let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
                continue;
            };
            if !name.starts_with("job_") || !name.ends_with(".json") {
                continue;
            }
            let Ok(text) = fs::read_to_string(&path) else {
                continue;
            };
            let Ok(mut run) = serde_json::from_str::<RunRecord>(&text) else {
                continue;
            };
            if run.state != JobState::Running {
                continue;
            }
            run.state = JobState::Interrupted;
            run.outcome = RunOutcome::Error;
            run.completed_at_unix_s = Some(now_unix_s);
            let msg = "Synchronization was interrupted before completion. Inspect committed items and run a fresh comparison.";
            run.warnings
                .push(SyncError::new(ErrorCode::PartialCompletion, msg));
            run.issues.push(RunIssue {
                severity: IssueSeverity::Error,
                operation: "Interrupted".into(),
                pair_id: None,
                relative_path: None,
                side: None,
                resolved_path: None,
                code: Some(ErrorCode::PartialCompletion),
                message: msg.into(),
                recovery_hint: Some("Run a fresh comparison to finish remaining work.".into()),
                original_intact: false,
            });
            write_atomic(&self.dir, &path, &run)?;
            if !run.dry_run
                && let Some(profile_id) = &run.profile_id
            {
                let summary = index.profiles.entry(profile_id.clone()).or_default();
                summary.latest_log_job_id = Some(run.job_id.clone());
                summary.latest_log_outcome = Some(RunOutcome::Error);
                summary.latest_log_at_unix_s = Some(now_unix_s);
            }
            recovered.push(run);
        }
        if !recovered.is_empty() {
            self.write_index_locked(&index)?;
        }
        Ok(recovered)
    }

    fn run_path(&self, job_id: &str) -> PathBuf {
        self.dir.join(format!("{job_id}.json"))
    }

    fn index_path(&self) -> PathBuf {
        self.dir.join("profiles.json")
    }

    fn read_index_locked(&self) -> Result<ProfileIndex, SyncError> {
        match fs::read_to_string(self.index_path()) {
            Ok(text) => serde_json::from_str(&text)
                .map_err(|e| SyncError::new(ErrorCode::SafetyCheckFailed, e.to_string())),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(ProfileIndex {
                schema_version: crate::SCHEMA_VERSION,
                profiles: BTreeMap::new(),
            }),
            Err(e) => Err(io_err(e)),
        }
    }

    fn write_index_locked(&self, index: &ProfileIndex) -> Result<(), SyncError> {
        write_atomic(&self.dir, &self.index_path(), index)
    }

    fn lock(&self) -> Result<File, SyncError> {
        crate::store_lock::acquire(self.dir.parent().unwrap(), "history.lock").map_err(io_err)
    }
}

pub(crate) fn validate_job_id(job_id: &str) -> Result<(), SyncError> {
    let ok = job_id.starts_with("job_")
        && job_id.len() > 4
        && job_id.len() <= 80
        && job_id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-');
    if !ok {
        return Err(SyncError::new(
            ErrorCode::InvalidArguments,
            format!("Invalid job ID: {job_id}"),
        ));
    }
    Ok(())
}

fn write_atomic<T: Serialize>(dir: &Path, target: &Path, value: &T) -> Result<(), SyncError> {
    let bytes = serde_json::to_vec_pretty(value)
        .map_err(|e| SyncError::new(ErrorCode::Unexpected, e.to_string()))?;
    crate::staging::write(dir.parent().unwrap(), target, &bytes).map_err(io_err)?;
    Ok(())
}

fn io_err(error: io::Error) -> SyncError {
    let code = match error.kind() {
        io::ErrorKind::PermissionDenied | io::ErrorKind::ReadOnlyFilesystem => {
            ErrorCode::PermissionDenied
        }
        io::ErrorKind::NotFound => ErrorCode::PathUnavailable,
        _ => ErrorCode::Unexpected,
    };
    SyncError::new(code, error.to_string())
}
