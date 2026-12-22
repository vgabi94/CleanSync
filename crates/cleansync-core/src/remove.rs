//! Guarded deletion via OS Trash / Recycle Bin or explicitly permitted
//! permanent removal. Never silently falls back to permanent deletion and
//! never performs blind recursive directory removal.

use std::{
    collections::{HashMap, HashSet},
    fs, io,
    path::Path,
    time::UNIX_EPOCH,
};

use crate::{
    Action, CancellationToken, CopyBackend, DeletionPolicy, EntryKey, EntryKind, ErrorCode,
    ErrorLocation, PairId, Plan, ScanOutcome, Side, SyncError, VolumeIdentity,
};

/// Pluggable Trash / Recycle Bin adapter. Tests supply a sandboxed adapter
/// so automated runs never touch the real OS Trash.
pub trait TrashAdapter: Send + Sync {
    fn move_to_trash(&self, path: &Path) -> Result<(), SyncError>;
}

/// Real platform Trash / Recycle Bin adapter. Fails explicitly on unsupported
/// volumes rather than silently falling back to permanent deletion.
#[derive(Clone, Copy, Debug, Default)]
pub struct OsTrashAdapter;

impl TrashAdapter for OsTrashAdapter {
    fn move_to_trash(&self, path: &Path) -> Result<(), SyncError> {
        os_move_to_trash(path)
    }
}

#[derive(Clone, Debug, Default)]
pub struct RemoveOptions {
    /// Expected destination volume identities captured before execution.
    pub expected_volumes: HashMap<PairId, VolumeIdentity>,
    /// Pairs already halted by a prior copy/verification/volume error;
    /// dependent deletions on halted pairs are blocked.
    pub halted_pairs: HashSet<PairId>,
    /// Explicit permission required before executing any `DeletionPolicy::Permanent` item.
    pub allow_permanent: bool,
}

#[derive(Clone, Debug, Default)]
pub struct RemoveReport {
    pub trashed: Vec<EntryKey>,
    pub permanently_deleted: Vec<EntryKey>,
    pub skipped: Vec<EntryKey>,
    pub failed: Vec<(EntryKey, SyncError)>,
    pub halted_pairs: HashSet<PairId>,
}

/// Execute `Action::Delete` items in the plan's bottom-up order with live
/// staleness checks, non-empty directory guards, volume identity checks and
/// zero silent fallback from Trash to permanent deletion.
pub fn execute_deletions(
    plan: &Plan,
    copy_backend: &dyn CopyBackend,
    trash: &dyn TrashAdapter,
    options: &RemoveOptions,
    cancel: &CancellationToken,
) -> Result<RemoveReport, SyncError> {
    cancel.check()?;
    let pair_map: HashMap<PairId, (&Path, &Path)> = plan
        .profile
        .folders
        .iter()
        .map(|p| (p.id, (p.left.as_path(), p.right.as_path())))
        .collect();

    let mut report = RemoveReport {
        halted_pairs: options.halted_pairs.clone(),
        ..Default::default()
    };

    for item in &plan.items {
        cancel.check()?;
        let Action::Delete { target, method } = item.action else {
            continue;
        };
        let key = &item.expected.key;
        let loc = || {
            Some(ErrorLocation {
                pair_id: key.pair_id,
                side: Some(target),
                relative_path: Some(key.relative_path.clone()),
            })
        };

        if report.halted_pairs.contains(&key.pair_id) {
            report.skipped.push(key.clone());
            continue;
        }

        let (left_root, right_root) = pair_map[&key.pair_id];
        let (target_root, target_expected) = match target {
            Side::Right => (right_root, &item.expected.right),
            Side::Left => (left_root, &item.expected.left),
        };
        let dst = target_root.join(key.relative_path.as_path());

        // 1. Confirm destination volume identity before every deletion.
        if target == Side::Right
            && let Some(expected_vol) = options.expected_volumes.get(&key.pair_id)
        {
            match copy_backend.volume_identity(target_root) {
                Ok(current) if current == *expected_vol => {}
                Ok(_) => {
                    report.halted_pairs.insert(key.pair_id);
                    report.failed.push((
                        key.clone(),
                        SyncError {
                            code: ErrorCode::SafetyCheckFailed,
                            message: format!(
                                "Destination volume identity changed for {}; blocking deletions.",
                                target_root.display()
                            ),
                            location: loc(),
                        },
                    ));
                    continue;
                }
                Err(mut err) => {
                    err.location = loc();
                    report.halted_pairs.insert(key.pair_id);
                    report.failed.push((key.clone(), err));
                    continue;
                }
            }
        }

        // 2. Permanent deletion requires explicit permission.
        if method == DeletionPolicy::Permanent && !options.allow_permanent {
            report.halted_pairs.insert(key.pair_id);
            report.failed.push((
                key.clone(),
                SyncError {
                    code: ErrorCode::PermissionDenied,
                    message: format!(
                        "Permanent deletion of {} requires explicit permission",
                        key.relative_path.as_path().display()
                    ),
                    location: loc(),
                },
            ));
            continue;
        }

        // 3. Revalidate live target metadata against the plan's expected state.
        let meta = match fs::symlink_metadata(&dst) {
            Ok(meta) => meta,
            Err(err) if err.kind() == io::ErrorKind::NotFound => {
                report.failed.push((
                    key.clone(),
                    SyncError {
                        code: ErrorCode::StalePlan,
                        message: format!(
                            "Planned deletion target {} no longer exists",
                            key.relative_path.as_path().display()
                        ),
                        location: loc(),
                    },
                ));
                continue;
            }
            Err(err) => {
                let code = if err.kind() == io::ErrorKind::PermissionDenied {
                    ErrorCode::PermissionDenied
                } else {
                    ErrorCode::PathUnavailable
                };
                report.failed.push((
                    key.clone(),
                    SyncError {
                        code,
                        message: err.to_string(),
                        location: loc(),
                    },
                ));
                continue;
            }
        };

        if meta.file_type().is_symlink() || is_reparse_point(&meta) {
            report.failed.push((
                key.clone(),
                SyncError {
                    code: ErrorCode::SafetyCheckFailed,
                    message: format!(
                        "Refusing to delete symbolic link or junction {}",
                        key.relative_path.as_path().display()
                    ),
                    location: loc(),
                },
            ));
            continue;
        }

        let expected_state = match target_expected {
            ScanOutcome::Present { state } => state,
            _ => {
                report.failed.push((
                    key.clone(),
                    SyncError {
                        code: ErrorCode::StalePlan,
                        message: "Planned deletion entry has no expected target state".into(),
                        location: loc(),
                    },
                ));
                continue;
            }
        };

        let live_kind = if meta.is_dir() {
            EntryKind::Directory
        } else if meta.is_file() {
            EntryKind::File
        } else {
            EntryKind::Other
        };
        if live_kind != expected_state.kind {
            report.failed.push((
                key.clone(),
                SyncError {
                    code: ErrorCode::StalePlan,
                    message: format!(
                        "Target {} changed type since planning",
                        key.relative_path.as_path().display()
                    ),
                    location: loc(),
                },
            ));
            continue;
        }

        if live_kind == EntryKind::File {
            let live_mtime = meta.modified().ok().and_then(|t| {
                t.duration_since(UNIX_EPOCH)
                    .ok()
                    .and_then(|d| i64::try_from(d.as_nanos()).ok())
            });
            if meta.len() != expected_state.size_bytes
                || (expected_state.modified_unix_ns.is_some()
                    && live_mtime != expected_state.modified_unix_ns)
            {
                report.failed.push((
                    key.clone(),
                    SyncError {
                        code: ErrorCode::StalePlan,
                        message: format!(
                            "Target file {} changed since planning; refusing deletion",
                            key.relative_path.as_path().display()
                        ),
                        location: loc(),
                    },
                ));
                continue;
            }
        } else if live_kind == EntryKind::Directory {
            // Never recursively delete a non-empty directory — a protected or newly
            // added descendant must never be removed!
            match fs::read_dir(&dst) {
                Ok(mut entries) => {
                    if entries.next().is_some() {
                        report.failed.push((
                            key.clone(),
                            SyncError {
                                code: ErrorCode::SafetyCheckFailed,
                                message: format!(
                                    "Directory {} is not empty (may contain protected or new files); refusing removal",
                                    key.relative_path.as_path().display()
                                ),
                                location: loc(),
                            },
                        ));
                        continue;
                    }
                }
                Err(err) => {
                    report.failed.push((
                        key.clone(),
                        SyncError {
                            code: ErrorCode::PermissionDenied,
                            message: err.to_string(),
                            location: loc(),
                        },
                    ));
                    continue;
                }
            }
        }

        // 4. Perform the approved removal method. NEVER silently fall back!
        match method {
            DeletionPolicy::Trash => match trash.move_to_trash(&dst) {
                Ok(()) => report.trashed.push(key.clone()),
                Err(mut err) => {
                    err.location = loc();
                    // Block further deletions on this pair when Trash fails.
                    report.halted_pairs.insert(key.pair_id);
                    report.failed.push((key.clone(), err));
                }
            },
            DeletionPolicy::Permanent => {
                let res = if live_kind == EntryKind::Directory {
                    fs::remove_dir(&dst)
                } else {
                    fs::remove_file(&dst)
                };
                match res {
                    Ok(()) => report.permanently_deleted.push(key.clone()),
                    Err(err) => {
                        let code = if err.kind() == io::ErrorKind::PermissionDenied {
                            ErrorCode::PermissionDenied
                        } else {
                            ErrorCode::Unexpected
                        };
                        report.failed.push((
                            key.clone(),
                            SyncError {
                                code,
                                message: err.to_string(),
                                location: loc(),
                            },
                        ));
                    }
                }
            }
        }
    }

    Ok(report)
}

fn is_reparse_point(meta: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        meta.file_attributes() & 0x0400 != 0
    }
    #[cfg(not(windows))]
    {
        let _ = meta;
        false
    }
}

fn os_move_to_trash(path: &Path) -> Result<(), SyncError> {
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        use windows_sys::Win32::UI::Shell::{
            FO_DELETE, FOF_ALLOWUNDO, FOF_NOCONFIRMATION, FOF_NOERRORUI, FOF_SILENT,
            FOF_WANTNUKEWARNING, SHFILEOPSTRUCTW, SHFileOperationW,
        };
        // SHFileOperationW requires a double-NUL-terminated UTF-16 path list.
        // Without FOF_ALLOWUNDO, Windows would permanently delete; with
        // FOF_WANTNUKEWARNING + FOF_NOERRORUI/SILENT, unsupported Recycle Bin
        // volumes fail instead of silently nuking the file.
        let canonical = fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
        let raw = canonical.to_string_lossy();
        // SHFileOperationW does not accept \\?\ prefixes.
        let clean = raw.strip_prefix(r"\\?\").unwrap_or(&raw);
        let mut wide: Vec<u16> = Path::new(clean).as_os_str().encode_wide().collect();
        wide.push(0);
        wide.push(0);
        let mut op = SHFILEOPSTRUCTW {
            hwnd: std::ptr::null_mut(),
            wFunc: FO_DELETE,
            pFrom: wide.as_ptr(),
            pTo: std::ptr::null(),
            fFlags: (FOF_ALLOWUNDO
                | FOF_NOCONFIRMATION
                | FOF_NOERRORUI
                | FOF_SILENT
                | FOF_WANTNUKEWARNING) as u16,
            fAnyOperationsAborted: 0,
            hNameMappings: std::ptr::null_mut(),
            lpszProgressTitle: std::ptr::null(),
        };
        // SAFETY: `wide` is double-NUL-terminated and lives across the call.
        let rc = unsafe { SHFileOperationW(&mut op) };
        if rc != 0 || op.fAnyOperationsAborted != 0 {
            return Err(SyncError::new(
                ErrorCode::SafetyCheckFailed,
                format!(
                    "Recycle Bin is unavailable or rejected deleting {} (code {rc}); refusing permanent deletion",
                    path.display()
                ),
            ));
        }
        Ok(())
    }
    #[cfg(unix)]
    {
        use std::io::Write;
        let home = std::env::var_os("HOME").ok_or_else(|| {
            SyncError::new(
                ErrorCode::SafetyCheckFailed,
                "Trash directory is unavailable (HOME unset); refusing permanent deletion",
            )
        })?;
        let trash_files = if cfg!(target_os = "macos") {
            Path::new(&home).join(".Trash")
        } else {
            let base = std::env::var_os("XDG_DATA_HOME")
                .map(std::path::PathBuf::from)
                .unwrap_or_else(|| Path::new(&home).join(".local/share"));
            base.join("Trash/files")
        };
        fs::create_dir_all(&trash_files).map_err(|e| {
            SyncError::new(
                ErrorCode::SafetyCheckFailed,
                format!("Trash directory unavailable: {e}; refusing permanent deletion"),
            )
        })?;
        let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("entry");
        let unique = format!("{name}.{}", uuid::Uuid::new_v4().simple());
        let dest = trash_files.join(&unique);
        if !cfg!(target_os = "macos") {
            let info_dir = trash_files.parent().unwrap().join("info");
            fs::create_dir_all(&info_dir)
                .map_err(|e| SyncError::new(ErrorCode::SafetyCheckFailed, e.to_string()))?;
            let info_path = info_dir.join(format!("{unique}.trashinfo"));
            let mut f = fs::File::create(&info_path)
                .map_err(|e| SyncError::new(ErrorCode::SafetyCheckFailed, e.to_string()))?;
            let _ = writeln!(f, "[Trash Info]\nPath={}", path.display());
        }
        fs::rename(path, &dest).map_err(|e| {
            SyncError::new(
                ErrorCode::SafetyCheckFailed,
                format!(
                    "Cannot move {} to Trash on this volume ({e}); refusing permanent deletion",
                    path.display()
                ),
            )
        })
    }
}
