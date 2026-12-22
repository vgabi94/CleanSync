//! Profile checks work offline. Run checks additionally compare canonical paths
//! of existing paths and the parents of still-missing destination directories.
use std::{
    fs, io,
    path::{Path, PathBuf},
};

use super::{Profile, SyncMode, invalid};
use crate::{ErrorCode, ErrorLocation, PairId, Side, SyncError};

impl Profile {
    pub(super) fn check_configured_paths(&self) -> Result<(), SyncError> {
        self.check_overlaps(|path, _| Key::new(path))
    }

    /// Anchor relative paths without changing the saved profile. Preserve the
    /// configured path spelling for later link checks and execution revalidation.
    pub fn resolve_roots(self, base: &Path) -> Result<Self, SyncError> {
        self.resolve_roots_with(base, || Ok(()))
    }

    pub(crate) fn resolve_roots_with(
        mut self,
        base: &Path,
        check_cancel: impl Fn() -> Result<(), SyncError>,
    ) -> Result<Self, SyncError> {
        if !base.is_absolute() {
            return Err(invalid("Expected an absolute profile directory"));
        }
        for (index, pair) in self.folders.iter_mut().enumerate() {
            for (side, path) in [(Side::Left, &mut pair.left), (Side::Right, &mut pair.right)] {
                let root = Root {
                    index,
                    id: pair.id,
                    side,
                };
                let raw = path_text(path).map_err(|e| root.annotate(e))?;
                if !cfg!(windows) && (has_drive(raw) || raw.starts_with(r"\\")) {
                    return Err(root.annotate(invalid("Use a native folder path on this system")));
                }
                if path.is_relative() {
                    if path.has_root() || (cfg!(windows) && has_drive(raw)) {
                        return Err(root.annotate(invalid(
                            "A drive and root are required for an absolute Windows path",
                        )));
                    }
                    *path = base.join(&*path);
                }
            }
        }
        self.validate()?;
        self.check_overlaps(|path, side| {
            check_cancel()?;
            Key::new(&resolved_path(path, side)?)
        })?;
        Ok(self)
    }

    fn check_overlaps(
        &self,
        key_for: impl Fn(&Path, Side) -> Result<Key, SyncError>,
    ) -> Result<(), SyncError> {
        let both_writable = matches!(self.mode, SyncMode::TwoWay | SyncMode::Custom);
        let mut seen: Vec<(Root, Key)> = Vec::new();
        for (index, pair) in self.folders.iter().enumerate() {
            for (side, path) in [(Side::Left, &pair.left), (Side::Right, &pair.right)] {
                let root = Root {
                    index,
                    id: pair.id,
                    side,
                };
                let key = key_for(path, side).map_err(|error| root.annotate(error))?;
                for (other, previous) in &seen {
                    // In one-way modes a shared source can back up to several drives.
                    if !both_writable && side == Side::Left && other.side == Side::Left {
                        continue;
                    }
                    if key.overlaps(previous) {
                        let duplicate =
                            side == Side::Right && other.side == Side::Right && key == *previous;
                        let problem = if duplicate {
                            "Duplicate destination"
                        } else {
                            "Overlapping folder roots"
                        };
                        return Err(root.annotate(SyncError::new(
                            ErrorCode::SafetyCheckFailed,
                            format!("{problem} with {} ({})", other.label(), path.display()),
                        )));
                    }
                }
                seen.push((root, key));
            }
        }
        Ok(())
    }
}

struct Root {
    index: usize,
    id: PairId,
    side: Side,
}

impl Root {
    fn label(&self) -> String {
        let field = match self.side {
            Side::Left => "left",
            Side::Right => "right",
        };
        format!("pair {} {field}", self.index + 1)
    }

    fn annotate(&self, mut error: SyncError) -> SyncError {
        error.message = format!("{}: {}", self.label(), error.message);
        error.location = Some(ErrorLocation {
            pair_id: self.id,
            side: Some(self.side),
            relative_path: None,
        });
        error
    }
}

fn path_text(path: &Path) -> Result<&str, SyncError> {
    path.to_str()
        .filter(|s| !s.trim().is_empty() && !s.contains('\0'))
        .ok_or_else(|| invalid("Expected a nonblank UTF-8 folder path without NUL"))
}

fn has_drive(path: &str) -> bool {
    matches!(path.as_bytes(), [letter, b':', ..] if letter.is_ascii_alphabetic())
}

/// Compare components, so "backup" and "backup-old" are siblings. Recognize
/// the Windows paths in exported profiles even when editing them on Unix.
#[derive(PartialEq)]
struct Key {
    anchor: String,
    parts: Vec<String>,
}

impl Key {
    fn new(path: &Path) -> Result<Self, SyncError> {
        let raw = path_text(path)?;
        let windows = cfg!(windows) || has_drive(raw) || raw.starts_with(r"\\");
        let mut normalized;
        let text = if windows {
            normalized = raw.replace('\\', "/").to_lowercase();
            // Windows canonicalize returns extended-length drive or UNC paths.
            if normalized.starts_with("//?/unc/") {
                normalized.replace_range(..8, "//");
            }
            normalized.strip_prefix("//?/").unwrap_or(&normalized)
        } else {
            raw
        };
        let (mut anchor, tail) = if has_drive(text) {
            let tail = text[2..]
                .strip_prefix('/')
                .ok_or_else(|| invalid("Drive-relative paths are ambiguous"))?;
            (text[..2].to_owned(), tail)
        } else if windows && text.starts_with("//") {
            let mut unc = text[2..].splitn(3, '/');
            let server = unc.next().unwrap_or_default();
            let share = unc.next().unwrap_or_default();
            if server.is_empty() || share.is_empty() || server == "." {
                return Err(invalid("Expected a UNC server and share"));
            }
            (
                format!("//{server}/{share}"),
                unc.next().unwrap_or_default(),
            )
        } else if let Some(tail) = text.strip_prefix('/') {
            ("/".into(), tail)
        } else {
            (String::new(), text)
        };

        let relative = anchor.is_empty();
        let mut parts = Vec::new();
        for part in tail.split('/') {
            match part {
                "" | "." => {}
                ".." => {
                    if parts.pop().is_none() && relative {
                        anchor.push_str("../");
                    }
                }
                _ if windows => {
                    // Win32 can drop trailing spaces and periods even for paths
                    // that do not exist yet. Keep the saved spelling unchanged.
                    let part = part.trim_end_matches([' ', '.']);
                    if part.is_empty() {
                        return Err(invalid("Ambiguous Windows path component"));
                    }
                    parts.push(part.to_owned());
                }
                _ => parts.push(part.to_owned()),
            }
        }
        Ok(Self { anchor, parts })
    }

    fn overlaps(&self, other: &Self) -> bool {
        self.anchor == other.anchor
            && (self.parts.starts_with(&other.parts) || other.parts.starts_with(&self.parts))
    }
}

/// Resolve a folder root (or nearest existing ancestor for a missing destination)
/// and check whether two roots overlap on the filesystem.
pub fn roots_overlap(
    left_a: &Path,
    side_a: Side,
    left_b: &Path,
    side_b: Side,
) -> Result<bool, SyncError> {
    let a = Key::new(&resolved_path(left_a, side_a)?)?;
    let b = Key::new(&resolved_path(left_b, side_b)?)?;
    Ok(a.overlaps(&b))
}

/// Resolve a root path for cross-process lock comparison.
pub fn resolve_lock_path(path: &Path, side: Side) -> Result<PathBuf, SyncError> {
    resolved_path(path, side)
}

/// Compare two already-resolved root paths for overlap (identical or nested).
pub fn resolved_paths_overlap(a: &Path, b: &Path) -> Result<bool, SyncError> {
    Ok(Key::new(a)?.overlaps(&Key::new(b)?))
}

/// A missing final component is valid. Only peel a component if it truly is
/// missing, never on a permission error or a dangling link.
pub(crate) fn resolved_path(path: &Path, side: Side) -> Result<PathBuf, SyncError> {
    let fail = |error: io::Error| {
        let code = match error.kind() {
            io::ErrorKind::PermissionDenied => ErrorCode::PermissionDenied,
            _ => ErrorCode::PathUnavailable,
        };
        SyncError::new(code, format!("Cannot resolve {}: {error}", path.display()))
    };
    for ancestor in path.ancestors() {
        match fs::symlink_metadata(ancestor) {
            Ok(_) => {
                let canonical = fs::canonicalize(ancestor).map_err(fail)?;
                if !fs::metadata(&canonical).map_err(fail)?.is_dir() {
                    return Err(fail(io::ErrorKind::NotADirectory.into()));
                }
                return Ok(canonical.join(path.strip_prefix(ancestor).unwrap()));
            }
            Err(error)
                if side == Side::Right
                    && error.kind() == io::ErrorKind::NotFound
                    && ancestor.file_name().is_some() => {}
            Err(error) => return Err(fail(error)),
        }
    }
    Err(fail(io::ErrorKind::NotFound.into()))
}
