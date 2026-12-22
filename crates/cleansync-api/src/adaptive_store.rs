//! Portable persistence for proven Auto copy-concurrency endpoint hints.
//! Keyed by machine, directed endpoints, workload class and controller version.

use std::{
    fs::{self, File},
    io::{self, Write},
    path::{Path, PathBuf},
};

use serde::{Deserialize, Serialize};
use tempfile::NamedTempFile;

use crate::{CachedHint, ErrorCode, HintKey, SyncError};

pub use cleansync_core::current_machine_id;

#[derive(Default, Serialize, Deserialize)]
struct HintFile {
    schema_version: u8,
    entries: Vec<HintEntry>,
}

#[derive(Clone, Serialize, Deserialize)]
struct HintEntry {
    key: HintKey,
    hint: CachedHint,
}

#[derive(Clone, Debug)]
pub struct AdaptiveHintStore {
    root: PathBuf,
}

impl AdaptiveHintStore {
    pub fn open(data_dir: &Path) -> Result<Self, SyncError> {
        fs::create_dir_all(data_dir).map_err(io_err)?;
        Ok(Self {
            root: data_dir.to_path_buf(),
        })
    }

    fn path(&self) -> PathBuf {
        self.root.join("adaptive-hints.json")
    }

    fn lock(&self) -> Result<File, SyncError> {
        let f = File::options()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(self.root.join("adaptive-hints.lock"))
            .map_err(io_err)?;
        f.lock().map_err(io_err)?;
        Ok(f)
    }

    /// Look up a cached hint. Corrupt, mismatched, expired or out-of-range
    /// entries are ignored safely and return `None`.
    pub fn load_hint(
        &self,
        key: &HintKey,
        now_unix_s: i64,
        ttl_secs: i64,
        max_limit: usize,
    ) -> Option<CachedHint> {
        let _lock = self.lock().ok()?;
        let text = fs::read_to_string(self.path()).ok()?;
        let file: HintFile = serde_json::from_str(&text).ok()?;
        if file.schema_version != crate::SCHEMA_VERSION {
            return None;
        }
        let entry = file.entries.into_iter().find(|e| &e.key == key)?;
        let h = entry.hint;
        if h.limit == 0
            || h.limit > max_limit
            || !h.baseline_rate.is_finite()
            || h.baseline_rate <= 0.0
        {
            return None;
        }
        if h.saved_at_unix_s > now_unix_s.saturating_add(300) {
            return None;
        }
        if now_unix_s.saturating_sub(h.saved_at_unix_s) > ttl_secs {
            return None;
        }
        Some(h)
    }

    /// Atomically upsert a proven Auto hint.
    pub fn save_hint(&self, key: HintKey, hint: CachedHint) -> Result<(), SyncError> {
        let _lock = self.lock()?;
        let mut file = fs::read_to_string(self.path())
            .ok()
            .and_then(|t| serde_json::from_str::<HintFile>(&t).ok())
            .filter(|f| f.schema_version == crate::SCHEMA_VERSION)
            .unwrap_or_else(|| HintFile {
                schema_version: crate::SCHEMA_VERSION,
                entries: Vec::new(),
            });
        if let Some(existing) = file.entries.iter_mut().find(|e| e.key == key) {
            existing.hint = hint;
        } else {
            file.entries.push(HintEntry { key, hint });
        }
        let mut staged = NamedTempFile::new_in(&self.root).map_err(io_err)?;
        let bytes = serde_json::to_vec_pretty(&file)
            .map_err(|e| SyncError::new(ErrorCode::Unexpected, e.to_string()))?;
        staged.write_all(&bytes).map_err(io_err)?;
        staged.as_file().sync_all().map_err(io_err)?;
        staged.persist(self.path()).map_err(|e| io_err(e.error))?;
        Ok(())
    }
}

fn io_err(err: io::Error) -> SyncError {
    let code = match err.kind() {
        io::ErrorKind::PermissionDenied | io::ErrorKind::ReadOnlyFilesystem => {
            ErrorCode::PermissionDenied
        }
        _ => ErrorCode::PathUnavailable,
    };
    SyncError::new(code, err.to_string())
}
