//! Persistent job history, interrupted-job recovery and independent per-profile
//! Last sync / Log tracking.

use std::{
    collections::BTreeMap,
    fs::{self, File},
    io::{self, Write},
    path::{Path, PathBuf},
};

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use tempfile::NamedTempFile;

use crate::{EntryKey, ErrorCode, SyncError, SyncMode};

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

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct RunRecord {
    pub schema_version: u8,
    pub job_id: String,
    pub plan_id: String,
    pub profile_id: Option<String>,
    pub profile_name: String,
    pub mode: SyncMode,
    pub started_at_unix_s: i64,
    pub completed_at_unix_s: Option<i64>,
    pub state: JobState,
    pub outcome: RunOutcome,
    pub copied_files: Vec<EntryKey>,
    pub created_dirs: Vec<EntryKey>,
    pub trashed: Vec<EntryKey>,
    pub permanently_deleted: Vec<EntryKey>,
    pub skipped: Vec<EntryKey>,
    pub failed: Vec<(EntryKey, SyncError)>,
    pub warnings: Vec<SyncError>,
    pub bytes_copied: u64,
    pub dry_run: bool,
    #[serde(default)]
    pub effective_copy_limit: usize,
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
        serde_json::from_str(&text)
            .map_err(|e| SyncError::new(ErrorCode::SafetyCheckFailed, e.to_string()))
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
                && let Ok(run) = serde_json::from_str::<RunRecord>(&text)
            {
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
            run.warnings.push(SyncError::new(
                ErrorCode::PartialCompletion,
                "Synchronization was interrupted before completion. Inspect committed items and run a fresh comparison.",
            ));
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
        let lock = File::options()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(self.dir.join("history.lock"))
            .map_err(io_err)?;
        lock.lock().map_err(io_err)?;
        Ok(lock)
    }
}

fn validate_job_id(job_id: &str) -> Result<(), SyncError> {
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
    let mut staged = NamedTempFile::new_in(dir).map_err(io_err)?;
    staged.write_all(&bytes).map_err(io_err)?;
    staged.as_file().sync_all().map_err(io_err)?;
    staged.persist(target).map_err(|e| io_err(e.error))?;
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
