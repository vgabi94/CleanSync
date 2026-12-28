//! Application-owned paths are protected for a pair, independently of user filters.
use std::{
    ffi::OsString,
    path::{Path, PathBuf},
};

use crate::{FolderPair, Side, SyncError, resolve_lock_path};

/// Keep independent portable instances isolated even when they share a parent.
/// A filesystem root has no sibling, so use a private child in that case.
pub fn cache_root(data_dir: &Path) -> PathBuf {
    // Resolve alternate spellings (including junctions) before choosing locks.
    let resolved = data_dir.canonicalize();
    let data_dir = resolved.as_deref().unwrap_or(data_dir);
    let fallback = data_dir.join(".cleansync-cache");
    let Some(name) = data_dir.file_name() else {
        return fallback;
    };
    if name == ".usrdata" || (cfg!(windows) && name.eq_ignore_ascii_case(".usrdata")) {
        // The home directory's .cache is shared with other applications.
        if std::env::home_dir()
            .and_then(|p| p.canonicalize().ok())
            .as_deref()
            == data_dir.parent()
        {
            return data_dir.with_file_name(".cache-cleansync");
        }
        return data_dir.with_file_name(".cache");
    }
    let mut sibling = OsString::from(".cache-");
    sibling.push(name);
    let primary = data_dir.with_file_name(sibling);
    if primary.try_exists().is_ok_and(|exists| !exists) && fallback.is_dir() {
        fallback
    } else {
        primary
    }
}

// Resolve aliases once per pair. Comparing a row must never require filesystem I/O.
#[derive(Debug, Default)]
pub(super) struct ProtectedPaths {
    pub root: bool,
    paths: Vec<PathBuf>,
}

fn normalized(path: &Path) -> PathBuf {
    #[cfg(windows)]
    {
        PathBuf::from(path.to_string_lossy().to_lowercase())
    }
    #[cfg(not(windows))]
    path.to_owned()
}

impl ProtectedPaths {
    pub fn new(pair: &FolderPair, data_dir: &Path) -> Result<Self, SyncError> {
        let data = normalized(&resolve_lock_path(data_dir, Side::Right)?);
        let cache = normalized(&resolve_lock_path(&cache_root(data_dir), Side::Right)?);
        let mut result = Self::default();
        for root in [&pair.left, &pair.right] {
            let root = normalized(&resolve_lock_path(root, Side::Right)?);
            // Old portable versions kept lock files beside their stores.
            for path in [
                cache.clone(),
                data.join("plans"),
                data.join("locks"),
                data.join("settings.lock"),
                data.join("profiles/profiles.lock"),
                data.join("baselines/baselines.lock"),
                data.join("history/history.lock"),
                data.join("logs/mcp-audit.lock"),
                // MCP appends an audit record after each tool, including plan creation.
                data.join("logs/mcp-audit.jsonl"),
                data.join("logs/cleansync.log"),
            ] {
                if root.starts_with(&path) {
                    result.root = true;
                    return Ok(result);
                }
                if let Ok(rel) = path.strip_prefix(&root)
                    && !result.paths.iter().any(|entry| entry == rel)
                {
                    result.paths.push(rel.to_owned());
                }
            }
        }
        Ok(result)
    }

    pub fn contains(&self, path: &Path) -> bool {
        if self.paths.is_empty() {
            return false;
        }
        // Traversal and point explanations always visit the parent first.
        #[cfg(windows)]
        let path = {
            let Some(name) = path.file_name() else {
                return false;
            };
            if name.is_ascii()
                && !self.paths.iter().any(|entry| {
                    entry
                        .file_name()
                        .is_some_and(|candidate| candidate.eq_ignore_ascii_case(name))
                })
            {
                return false;
            }
            &normalized(path)
        };
        self.paths.iter().any(|entry| entry == path)
    }
}
