use std::{collections::HashMap, fs, io, path::Path, time::UNIX_EPOCH};

use super::{Job, ScanProgress, located};
use crate::{
    EntryKind, ErrorCode, FileState, PairId, RelativePath, ScanOutcome, Side, SyncError,
    filter::is_link,
};

/// An incomplete enumeration can only establish presence. Its unobserved
/// names stay Unknown, including names seen on the opposite side.
#[derive(Default)]
pub(super) struct Listing {
    pub entries: HashMap<RelativePath, ScanOutcome>,
    pub errors: Vec<SyncError>,
    incomplete: bool,
}

impl Listing {
    pub fn absent(&self) -> ScanOutcome {
        if self.incomplete {
            ScanOutcome::Unknown
        } else {
            ScanOutcome::Missing
        }
    }
}

pub(super) fn io_error(path: &Path, error: io::Error) -> SyncError {
    let code = match error.kind() {
        io::ErrorKind::PermissionDenied => ErrorCode::PermissionDenied,
        _ => ErrorCode::PathUnavailable,
    };
    SyncError::new(code, format!("Cannot inspect {}: {error}", path.display()))
}

pub(super) fn unreadable(error: &SyncError) -> ScanOutcome {
    ScanOutcome::Unreadable {
        code: error.code,
        message: error.message.clone(),
    }
}

pub(crate) fn check_dir(path: &Path) -> Result<fs::Metadata, SyncError> {
    let meta = fs::symlink_metadata(path).map_err(|e| io_error(path, e))?;
    require_dir(path, &meta)?;
    Ok(meta)
}

pub(super) fn require_dir(path: &Path, meta: &fs::Metadata) -> Result<(), SyncError> {
    if is_link(meta) || !meta.is_dir() {
        return Err(SyncError::new(
            ErrorCode::SafetyCheckFailed,
            format!(
                "Expected a directory without a link or junction at {}",
                path.display()
            ),
        ));
    }
    Ok(())
}

pub(super) fn list(
    job: &Job<'_>,
    pair_id: PairId,
    side: Side,
    root: &Path,
    parent: Option<&RelativePath>,
    state: &mut ScanOutcome,
) -> Listing {
    let mut listing = Listing::default();
    if job.cancel.check().is_err() || matches!(state, ScanOutcome::Missing) {
        return listing;
    }
    let dir = parent.map_or(Path::new(""), RelativePath::as_path);
    let absolute = parent.map_or_else(|| root.to_owned(), |_| root.join(dir));
    let mut batch = ScanProgress::default();
    let mut enumerate = || -> Result<(), SyncError> {
        let meta = check_dir(&absolute)?;
        // Windows parent listings may cache stale directory timestamps.
        // Prefer the metadata obtained when checking the directory itself.
        if let ScanOutcome::Present { state } = state {
            state.modified_unix_ns = modified(&meta).map_err(|e| io_error(&absolute, e))?;
        }
        let mut entries = fs::read_dir(&absolute).map_err(|e| io_error(&absolute, e))?;
        while job.cancel.check().is_ok() {
            let Some(entry) = entries.next() else { break };
            let entry = entry.map_err(|e| io_error(&absolute, e))?;
            batch.pair_id = Some(pair_id);
            batch.entries_seen += 1;
            if batch.entries_seen == 128 {
                job.record(std::mem::take(&mut batch));
                if job.cancel.check().is_err() {
                    break;
                }
            }
            let name = dir.join(entry.file_name());
            let path = match RelativePath::from_native(&name) {
                Ok(path) => path,
                Err(reason) => {
                    let error = SyncError::new(
                        ErrorCode::SafetyCheckFailed,
                        format!("Unsupported path {name:?}: {reason}"),
                    );
                    listing
                        .errors
                        .push(located(error, pair_id, Some(side), parent));
                    listing.incomplete = true;
                    continue;
                }
            };
            // DirEntry::metadata does not follow symlinks. On Windows it can
            // reuse directory enumeration data without another filesystem call.
            let outcome = match inspect(&entry) {
                Ok(state) => ScanOutcome::Present { state },
                Err(error) => {
                    let outcome = unreadable(&error);
                    listing
                        .errors
                        .push(located(error, pair_id, Some(side), Some(&path)));
                    outcome
                }
            };
            if listing.entries.insert(path, outcome).is_some() {
                return Err(SyncError::new(
                    ErrorCode::SafetyCheckFailed,
                    format!("Duplicate name while reading {}", absolute.display()),
                ));
            }
        }
        Ok(())
    };
    if let Err(error) = enumerate() {
        *state = unreadable(&error);
        listing.incomplete = true;
        listing
            .errors
            .push(located(error, pair_id, Some(side), parent));
    }
    if batch.entries_seen > 0 {
        job.record(batch);
    }
    listing
}

fn inspect(entry: &fs::DirEntry) -> Result<FileState, SyncError> {
    let meta = entry.metadata().map_err(|e| io_error(&entry.path(), e))?;
    let kind = if is_link(&meta) {
        EntryKind::Symlink
    } else if meta.is_dir() {
        EntryKind::Directory
    } else if meta.is_file() {
        EntryKind::File
    } else {
        return Err(SyncError::new(
            ErrorCode::SafetyCheckFailed,
            format!("Unsupported file type at {}", entry.path().display()),
        ));
    };
    // Directory timestamps come from check_dir on descent. A type conflict
    // stops at the parent, so leave that directory's timestamp unknown.
    let modified_unix_ns = if kind == EntryKind::File {
        modified(&meta).map_err(|e| io_error(&entry.path(), e))?
    } else {
        None
    };
    Ok(FileState {
        kind,
        size_bytes: if meta.is_file() { meta.len() } else { 0 },
        modified_unix_ns,
        blake3: None,
    })
}

pub(crate) fn modified(meta: &fs::Metadata) -> io::Result<Option<i64>> {
    let time = match meta.modified() {
        Ok(time) => time,
        Err(e) if e.kind() == io::ErrorKind::Unsupported => return Ok(None),
        Err(e) => return Err(e),
    };
    let nanos = match time.duration_since(UNIX_EPOCH) {
        Ok(duration) => duration.as_nanos() as i128,
        Err(error) => -(error.duration().as_nanos() as i128),
    };
    Ok(nanos.try_into().ok())
}
