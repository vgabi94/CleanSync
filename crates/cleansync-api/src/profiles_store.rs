//! Portable named profile storage under `<data-dir>/profiles/`, keeping
//! clean Section 9 TOML files separate from machine-local history and recents.

use std::{
    fs::{self, File},
    io::{self, Write},
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
};

use serde::{Deserialize, Serialize};
use tempfile::NamedTempFile;

use crate::{ErrorCode, FolderPair, Profile, SyncError, plan_store::now_unix_s};

const MAX_RECENT: usize = 20;

#[derive(Clone, Debug, Serialize, Deserialize)]
struct ProfileIndexEntry {
    id: String,
    name: String,
    filename: String,
}

#[derive(Default, Serialize, Deserialize)]
struct ProfileIndex {
    schema_version: u8,
    entries: Vec<ProfileIndexEntry>,
}

#[derive(Default, Serialize, Deserialize)]
struct RecentProfiles {
    schema_version: u8,
    ids: Vec<String>,
}

#[derive(Clone, Debug)]
pub struct SavedProfile {
    pub id: String,
    pub path: PathBuf,
    pub profile: Profile,
}

#[derive(Clone, Debug)]
pub struct ProfileStore {
    root: PathBuf,
    dir: PathBuf,
}

impl ProfileStore {
    pub fn open(data_dir: &Path) -> Result<Self, SyncError> {
        let dir = data_dir.join("profiles");
        fs::create_dir_all(&dir).map_err(io_err)?;
        Ok(Self {
            root: data_dir.to_path_buf(),
            dir,
        })
    }

    pub fn list(&self) -> Result<Vec<SavedProfile>, SyncError> {
        let _lock = self.lock()?;
        let index = self.read_or_discover_locked()?;
        let mut out = Vec::new();
        for e in &index.entries {
            let path = self.dir.join(&e.filename);
            if let Ok(text) = fs::read_to_string(&path)
                && let Ok(profile) = Profile::from_toml(&text)
            {
                out.push(SavedProfile {
                    id: e.id.clone(),
                    path,
                    profile,
                });
            }
        }
        Ok(out)
    }

    pub fn get(&self, name_or_id: &str) -> Result<SavedProfile, SyncError> {
        let _lock = self.lock()?;
        let index = self.read_or_discover_locked()?;
        let entry = match find_entry(&index, name_or_id) {
            Some(entry) => entry,
            None => {
                if let Some(err) = self.find_invalid_profile_error_locked(&index, name_or_id)? {
                    return Err(err);
                }
                return Err(SyncError::new(
                    ErrorCode::PathUnavailable,
                    format!("Profile \"{name_or_id}\" was not found"),
                ));
            }
        };
        let path = self.dir.join(&entry.filename);
        let text = fs::read_to_string(&path).map_err(io_err)?;
        let profile = Profile::from_toml(&text)?;
        Ok(SavedProfile {
            id: entry.id.clone(),
            path,
            profile,
        })
    }

    /// Save a new or existing profile atomically. Passing an existing `id`
    /// preserves its stable profile ID across renames so history stays attached.
    /// Existing file bypasses whose pair root was replaced are automatically invalidated.
    pub fn save(&self, id: Option<&str>, profile: &Profile) -> Result<SavedProfile, SyncError> {
        profile.validate()?;
        let _lock = self.lock()?;
        let mut index = self.read_or_discover_locked()?;

        let mut profile = profile.clone();
        // Identify any existing stored profile being updated so replaced pair
        // roots automatically invalidate previously saved bypasses for that pair.
        let prev_entry = if let Some(existing_id) = id {
            index.entries.iter().find(|e| e.id == existing_id)
        } else {
            index
                .entries
                .iter()
                .find(|e| e.name.eq_ignore_ascii_case(&profile.name))
        };
        if self
            .find_invalid_profile_error_locked(&index, &profile.name)?
            .is_some()
        {
            return Err(SyncError::new(
                ErrorCode::Conflict,
                "An unsupported or invalid profile already has this name. Choose a different name.",
            ));
        }
        if let Some(path) = prev_entry.map(|prev| self.dir.join(&prev.filename))
            && path.try_exists().map_err(io_err)?
        {
            let text = fs::read_to_string(&path).map_err(io_err)?;
            let prev_profile = Profile::from_toml(&text).map_err(|_| SyncError::new(
                ErrorCode::Conflict,
                format!("Cannot replace an unsupported or invalid profile at {}. Choose a different name.", path.display()),
            ))?;
            let changed_pairs: std::collections::HashSet<_> = prev_profile
                .folders
                .iter()
                .filter(|old| {
                    profile
                        .folders
                        .iter()
                        .find(|curr| curr.id == old.id)
                        .is_some_and(|curr| curr.left != old.left || curr.right != old.right)
                })
                .map(|old| old.id)
                .collect();
            if !changed_pairs.is_empty() {
                profile.filters.bypasses.retain(|b| {
                    !changed_pairs.contains(&b.pair_id)
                        || !prev_profile.filters.bypasses.contains(b)
                });
            }
        }
        let toml = profile.to_toml()?;

        // Check duplicate name collision with a different profile ID.
        if let Some(other) = index
            .entries
            .iter()
            .find(|e| e.name.eq_ignore_ascii_case(&profile.name) && id != Some(e.id.as_str()))
        {
            if id.is_some() {
                return Err(SyncError::new(
                    ErrorCode::Conflict,
                    format!("A profile named \"{}\" already exists", other.name),
                ));
            }
            // Overwrite existing profile by matching name when id is omitted.
            let filename = other.filename.clone();
            let existing_id = other.id.clone();
            let path = self.dir.join(&filename);
            write_atomic_bytes(&self.root, &path, toml.as_bytes())?;
            if let Some(e) = index.entries.iter_mut().find(|e| e.id == existing_id) {
                e.name = profile.name.clone();
            }
            self.write_index_locked(&index)?;
            return Ok(SavedProfile {
                id: existing_id,
                path,
                profile,
            });
        }

        if let Some(existing_id) = id
            && let Some(entry) = index.entries.iter_mut().find(|e| e.id == existing_id)
        {
            let path = self.dir.join(&entry.filename);
            write_atomic_bytes(&self.root, &path, toml.as_bytes())?;
            entry.name = profile.name.clone();
            let out_id = entry.id.clone();
            self.write_index_locked(&index)?;
            return Ok(SavedProfile {
                id: out_id,
                path,
                profile,
            });
        }

        let new_id = id.map(ToOwned::to_owned).unwrap_or_else(new_profile_id);
        let filename = unique_filename(&self.dir, &profile.name, &index);
        let path = self.dir.join(&filename);
        write_atomic_bytes(&self.root, &path, toml.as_bytes())?;
        index.entries.push(ProfileIndexEntry {
            id: new_id.clone(),
            name: profile.name.clone(),
            filename,
        });
        self.write_index_locked(&index)?;
        Ok(SavedProfile {
            id: new_id,
            path,
            profile,
        })
    }

    pub fn delete(&self, name_or_id: &str) -> Result<String, SyncError> {
        let _lock = self.lock()?;
        let mut index = self.read_or_discover_locked()?;
        let pos = index
            .entries
            .iter()
            .position(|e| e.id == name_or_id || e.name.eq_ignore_ascii_case(name_or_id))
            .ok_or_else(|| {
                SyncError::new(
                    ErrorCode::PathUnavailable,
                    format!("Profile \"{name_or_id}\" was not found"),
                )
            })?;
        let removed = index.entries.remove(pos);
        let _ = fs::remove_file(self.dir.join(&removed.filename));
        self.write_index_locked(&index)?;
        Ok(removed.id)
    }

    /// Duplicate a profile with fresh pair UUIDs and a brand-new profile ID
    /// so the copy starts with no sync history.
    pub fn duplicate(&self, name_or_id: &str, new_name: &str) -> Result<SavedProfile, SyncError> {
        let src = self.get(name_or_id)?;
        let mut copy = src.profile;
        copy.name = new_name.trim().to_owned();
        let mut id_map = std::collections::HashMap::new();
        copy.folders = copy
            .folders
            .into_iter()
            .map(|p| {
                let fresh = FolderPair::new(p.left, p.right);
                id_map.insert(p.id, fresh.id);
                fresh
            })
            .collect();
        for bypass in &mut copy.filters.bypasses {
            if let Some(&new_id) = id_map.get(&bypass.pair_id) {
                bypass.pair_id = new_id;
            }
        }
        self.save(None, &copy)
    }

    pub fn import(&self, source_toml: &Path) -> Result<SavedProfile, SyncError> {
        let text = fs::read_to_string(source_toml).map_err(io_err)?;
        let profile = Profile::from_toml(&text)?;
        self.save(None, &profile)
    }

    pub fn export(&self, name_or_id: &str, dest_toml: &Path) -> Result<(), SyncError> {
        let saved = self.get(name_or_id)?;
        let toml = saved.profile.to_toml()?;
        let parent = dest_toml.parent().unwrap_or(Path::new("."));
        fs::create_dir_all(parent).map_err(io_err)?;
        let mut staged = NamedTempFile::new_in(parent).map_err(io_err)?;
        staged.write_all(toml.as_bytes()).map_err(io_err)?;
        staged.as_file().sync_all().map_err(io_err)?;
        staged.persist(dest_toml).map_err(|e| io_err(e.error))?;
        Ok(())
    }

    pub fn record_recent(&self, profile_id: &str) -> Result<(), SyncError> {
        let _lock = self.lock()?;
        let path = self.root.join("recent-profiles.json");
        let mut recents: RecentProfiles = fs::read_to_string(&path)
            .ok()
            .and_then(|t| serde_json::from_str(&t).ok())
            .unwrap_or(RecentProfiles {
                schema_version: crate::SCHEMA_VERSION,
                ids: Vec::new(),
            });
        recents.ids.retain(|id| id != profile_id);
        recents.ids.insert(0, profile_id.to_owned());
        recents.ids.truncate(MAX_RECENT);
        let bytes = serde_json::to_vec_pretty(&recents)
            .map_err(|e| SyncError::new(ErrorCode::Unexpected, e.to_string()))?;
        write_atomic_bytes(&self.root, &path, &bytes)
    }

    pub fn recent(&self) -> Vec<String> {
        let path = self.root.join("recent-profiles.json");
        fs::read_to_string(path)
            .ok()
            .and_then(|t| serde_json::from_str::<RecentProfiles>(&t).ok())
            .map(|r| r.ids)
            .unwrap_or_default()
    }

    /// Resolve a CLI/MCP `--profile` argument: if it points to an existing file
    /// on disk, return that file path; otherwise look up a saved profile by name
    /// or ID in `<data-dir>/profiles/`.
    pub fn resolve_arg(
        data_dir: &Path,
        arg: &Path,
    ) -> Result<(PathBuf, Option<String>), SyncError> {
        if fs::metadata(arg).is_ok_and(|m| m.is_file()) {
            let abs = std::path::absolute(arg)
                .map(|p| p.components().collect())
                .map_err(io_err)?;
            return Ok((abs, None));
        }
        if let Some(raw) = arg.to_str()
            && let Ok(store) = Self::open(data_dir)
        {
            match store.get(raw) {
                Ok(saved) => return Ok((saved.path, Some(saved.id))),
                Err(err) if err.code != ErrorCode::PathUnavailable => return Err(err),
                Err(_) => {}
            }
        }
        Err(SyncError::new(
            ErrorCode::PathUnavailable,
            format!(
                "Profile file or saved profile \"{}\" was not found",
                arg.display()
            ),
        ))
    }

    fn index_path(&self) -> PathBuf {
        self.dir.join("index.json")
    }

    fn read_or_discover_locked(&self) -> Result<ProfileIndex, SyncError> {
        let mut index: ProfileIndex = match fs::read_to_string(self.index_path()) {
            Ok(text) => serde_json::from_str(&text)
                .map_err(|e| SyncError::new(ErrorCode::SafetyCheckFailed, e.to_string()))?,
            Err(e) if e.kind() == io::ErrorKind::NotFound => ProfileIndex {
                schema_version: crate::SCHEMA_VERSION,
                entries: Vec::new(),
            },
            Err(e) => return Err(io_err(e)),
        };
        let mut changed = false;
        // Discover any portable .toml files dropped directly into profiles/.
        for entry in fs::read_dir(&self.dir).map_err(io_err)? {
            let entry = entry.map_err(io_err)?;
            let path = entry.path();
            let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
                continue;
            };
            if !name.ends_with(".toml") {
                continue;
            }
            if index.entries.iter().any(|e| e.filename == name) {
                continue;
            }
            if let Ok(text) = fs::read_to_string(&path)
                && let Ok(profile) = Profile::from_toml(&text)
            {
                index.entries.push(ProfileIndexEntry {
                    id: new_profile_id(),
                    name: profile.name,
                    filename: name.to_owned(),
                });
                changed = true;
            }
        }
        if changed {
            self.write_index_locked(&index)?;
        }
        Ok(index)
    }

    fn find_invalid_profile_error_locked(
        &self,
        index: &ProfileIndex,
        name_or_id: &str,
    ) -> Result<Option<SyncError>, SyncError> {
        for entry in fs::read_dir(&self.dir).map_err(io_err)? {
            let entry = entry.map_err(io_err)?;
            let path = entry.path();
            let Some(filename) = path.file_name().and_then(|n| n.to_str()) else {
                continue;
            };
            if !filename.ends_with(".toml") || index.entries.iter().any(|e| e.filename == filename)
            {
                continue;
            }
            let Ok(text) = fs::read_to_string(&path) else {
                continue;
            };
            let matches_name = text
                .parse::<toml_edit::DocumentMut>()
                .ok()
                .and_then(|doc| doc.get("name")?.as_str().map(ToOwned::to_owned))
                .is_some_and(|name| name.eq_ignore_ascii_case(name_or_id));
            if matches_name && let Err(err) = Profile::from_toml(&text) {
                return Ok(Some(err));
            }
        }
        Ok(None)
    }

    fn write_index_locked(&self, index: &ProfileIndex) -> Result<(), SyncError> {
        let bytes = serde_json::to_vec_pretty(index)
            .map_err(|e| SyncError::new(ErrorCode::Unexpected, e.to_string()))?;
        write_atomic_bytes(&self.root, &self.index_path(), &bytes)
    }

    fn lock(&self) -> Result<File, SyncError> {
        crate::store_lock::acquire(&self.root, "profiles.lock").map_err(io_err)
    }
}

fn find_entry<'a>(index: &'a ProfileIndex, name_or_id: &str) -> Option<&'a ProfileIndexEntry> {
    index
        .entries
        .iter()
        .find(|e| e.id == name_or_id || e.name.eq_ignore_ascii_case(name_or_id))
}

fn new_profile_id() -> String {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    format!(
        "prof_{}_{}_{}",
        std::process::id(),
        now_unix_s().max(0),
        NEXT.fetch_add(1, Ordering::Relaxed)
    )
}

fn unique_filename(dir: &Path, name: &str, index: &ProfileIndex) -> String {
    let base: String = name
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() {
                c.to_ascii_lowercase()
            } else {
                '-'
            }
        })
        .collect::<String>()
        .trim_matches('-')
        .to_owned();
    let slug = if base.is_empty() { "profile" } else { &base };
    let mut candidate = format!("{slug}.toml");
    let mut n = 2usize;
    while index.entries.iter().any(|e| e.filename == candidate) || dir.join(&candidate).exists() {
        candidate = format!("{slug}-{n}.toml");
        n += 1;
    }
    candidate
}

fn write_atomic_bytes(root: &Path, target: &Path, bytes: &[u8]) -> Result<(), SyncError> {
    crate::staging::write(root, target, bytes).map_err(io_err)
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
