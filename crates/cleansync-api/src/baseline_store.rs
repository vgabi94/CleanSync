//! Durable per-pair two-way sync baseline persistence under `<data-dir>/baselines/`,
//! strictly separated from reporting history. Advances only for verified successful operations.

use std::{
    collections::{HashMap, HashSet},
    fs::{self, File},
    io::{self, Write},
    path::{Path, PathBuf},
};

use tempfile::NamedTempFile;

use crate::{
    Action, BaselineEntry, EntryKey, ErrorCode, PairBaseline, PairId, Plan, Profile, RunRecord,
    ScanOutcome, Side, SyncError,
};

#[derive(Clone, Debug)]
pub struct BaselineStore {
    dir: PathBuf,
}

impl BaselineStore {
    pub fn open(data_dir: &Path) -> Result<Self, SyncError> {
        let dir = data_dir.join("baselines");
        fs::create_dir_all(&dir).map_err(io_err)?;
        Ok(Self { dir })
    }

    pub fn load_pair(&self, pair_id: PairId) -> Result<Option<PairBaseline>, SyncError> {
        let _lock = self.lock()?;
        self.read_pair_locked(pair_id)
    }

    pub fn load_for_profile(
        &self,
        profile: &Profile,
    ) -> Result<HashMap<PairId, PairBaseline>, SyncError> {
        let _lock = self.lock()?;
        let mut out = HashMap::new();
        for pair in &profile.folders {
            if let Some(base) = self.read_pair_locked(pair.id)? {
                out.insert(pair.id, base);
            }
        }
        Ok(out)
    }

    /// Advance per-pair baselines strictly for verified successful operations
    /// (copied files, created directories, completed deletions, and confirmed
    /// unchanged items). Failed, skipped, conflicted and protected entries are
    /// NEVER advanced.
    pub fn advance_from_execution(
        &self,
        plan: &Plan,
        record: &RunRecord,
        now_unix_s: i64,
    ) -> Result<(), SyncError> {
        if record.dry_run {
            return Ok(());
        }
        let _lock = self.lock()?;
        let copied: HashSet<&EntryKey> = record
            .copied_files
            .iter()
            .chain(record.created_dirs.iter())
            .collect();
        let deleted: HashSet<&EntryKey> = record
            .trashed
            .iter()
            .chain(record.permanently_deleted.iter())
            .collect();
        let failed: HashSet<&EntryKey> = record.failed.iter().map(|(k, _)| k).collect();

        let mut per_pair: HashMap<PairId, PairBaseline> = HashMap::new();
        for pair in &plan.profile.folders {
            let base = self
                .read_pair_locked(pair.id)?
                .unwrap_or_else(|| PairBaseline::empty(pair.id));
            per_pair.insert(pair.id, base);
        }

        for item in &plan.items {
            let key = &item.expected.key;
            if failed.contains(key) {
                continue;
            }
            let Some(base) = per_pair.get_mut(&key.pair_id) else {
                continue;
            };
            match item.action {
                Action::Create { target } | Action::Update { target } => {
                    if !copied.contains(key) {
                        continue;
                    }
                    let src_outcome = match target {
                        Side::Right => &item.expected.left,
                        Side::Left => &item.expected.right,
                    };
                    if let ScanOutcome::Present { state } = src_outcome {
                        base.entries.insert(
                            key.relative_path.clone(),
                            BaselineEntry::from_state(state, now_unix_s),
                        );
                    }
                }
                Action::Delete { .. } => {
                    if deleted.contains(key) {
                        base.entries.remove(&key.relative_path);
                    }
                }
                Action::Unchanged => {
                    if let (
                        ScanOutcome::Present { state: left },
                        ScanOutcome::Present { state: _ },
                    ) = (&item.expected.left, &item.expected.right)
                    {
                        base.entries.insert(
                            key.relative_path.clone(),
                            BaselineEntry::from_state(left, now_unix_s),
                        );
                    }
                }
                Action::Skip | Action::Conflict => {}
            }
        }

        for (pair_id, baseline) in per_pair {
            let bytes = serde_json::to_vec_pretty(&baseline)
                .map_err(|e| SyncError::new(ErrorCode::Unexpected, e.to_string()))?;
            let mut staged = NamedTempFile::new_in(&self.dir).map_err(io_err)?;
            staged.write_all(&bytes).map_err(io_err)?;
            staged.as_file().sync_all().map_err(io_err)?;
            staged
                .persist(self.pair_path(pair_id))
                .map_err(|e| io_err(e.error))?;
        }
        Ok(())
    }

    fn pair_path(&self, pair_id: PairId) -> PathBuf {
        self.dir.join(format!("{pair_id}.json"))
    }

    fn read_pair_locked(&self, pair_id: PairId) -> Result<Option<PairBaseline>, SyncError> {
        match fs::read_to_string(self.pair_path(pair_id)) {
            Ok(text) => {
                let parsed: PairBaseline = serde_json::from_str(&text)
                    .map_err(|e| SyncError::new(ErrorCode::SafetyCheckFailed, e.to_string()))?;
                Ok(Some(parsed))
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(io_err(e)),
        }
    }

    fn lock(&self) -> Result<File, SyncError> {
        let f = File::options()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(self.dir.join("baselines.lock"))
            .map_err(io_err)?;
        f.lock().map_err(io_err)?;
        Ok(f)
    }
}

fn io_err(err: io::Error) -> SyncError {
    let code = match err.kind() {
        io::ErrorKind::PermissionDenied | io::ErrorKind::ReadOnlyFilesystem => {
            ErrorCode::PermissionDenied
        }
        io::ErrorKind::NotFound => ErrorCode::PathUnavailable,
        _ => ErrorCode::Unexpected,
    };
    SyncError::new(code, err.to_string())
}
