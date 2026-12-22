//! Bounded, cancellable payload reads for equal-length files.
use std::{
    fs::{self, File, Metadata, OpenOptions},
    io::{self, Read},
    path::{Path, PathBuf},
};

use super::Job;
use crate::{
    Comparison, EntryKey, ErrorCode, ErrorLocation, FileState, FolderPair, Side, SyncError,
    filter::is_link,
    scan::{check_dir, modified},
};

const BLOCK: usize = 256 * 1024;

#[derive(Default)]
pub(super) struct Buffers {
    left: Vec<u8>,
    right: Vec<u8>,
}

struct Input<'a> {
    root: &'a Path,
    path: PathBuf,
    expected: &'a FileState,
    key: &'a EntryKey,
    side: Side,
}

impl Input<'_> {
    fn locate(&self, mut error: SyncError) -> SyncError {
        error.location = Some(ErrorLocation {
            pair_id: self.key.pair_id,
            side: Some(self.side),
            relative_path: Some(self.key.relative_path.clone()),
        });
        error
    }

    fn failure(&self, error: io::Error) -> SyncError {
        let code = match error.kind() {
            io::ErrorKind::PermissionDenied => ErrorCode::PermissionDenied,
            io::ErrorKind::UnexpectedEof => ErrorCode::SafetyCheckFailed,
            _ => ErrorCode::PathUnavailable,
        };
        self.locate(SyncError::new(
            code,
            format!("Cannot compare {}: {error}", self.path.display()),
        ))
    }

    fn validate(&self, metadata: io::Result<Metadata>) -> Result<(), SyncError> {
        let meta = metadata.map_err(|e| self.failure(e))?;
        if !meta.is_file()
            || is_link(&meta)
            || meta.len() != self.expected.size_bytes
            || modified(&meta).map_err(|e| self.failure(e))? != self.expected.modified_unix_ns
        {
            return Err(self.locate(SyncError::new(
                ErrorCode::SafetyCheckFailed,
                format!("File changed since scanning: {}", self.path.display()),
            )));
        }
        Ok(())
    }

    fn open(&self) -> Result<File, SyncError> {
        // A scanned directory might have been replaced by a link while
        // earlier files were being compared.
        let mut dir = self.root.to_owned();
        for part in self.key.relative_path.as_path() {
            check_dir(&dir).map_err(|e| self.locate(e))?;
            dir.push(part);
        }
        self.validate(fs::symlink_metadata(&self.path))?;
        let mut options = OpenOptions::new();
        options.read(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
        }
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            use windows_sys::Win32::Storage::FileSystem::FILE_FLAG_OPEN_REPARSE_POINT;
            options.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
        }
        let file = options.open(&self.path).map_err(|e| self.failure(e))?;
        self.validate(file.metadata())?;
        Ok(file)
    }

    fn finish(&self, file: &File) -> Result<(), SyncError> {
        self.validate(file.metadata())?;
        self.validate(fs::symlink_metadata(&self.path))
    }
}

pub(super) fn equal(
    job: &mut Job<'_>,
    pair: &FolderPair,
    key: &EntryKey,
    left: &mut FileState,
    right: &mut FileState,
    method: Comparison,
) -> Result<bool, SyncError> {
    let a = Input {
        root: &pair.left,
        path: pair.left.join(key.relative_path.as_path()),
        expected: left,
        key,
        side: Side::Left,
    };
    let b = Input {
        root: &pair.right,
        path: pair.right.join(key.relative_path.as_path()),
        expected: right,
        key,
        side: Side::Right,
    };
    let mut source = a.open()?;
    job.checkpoint()?;
    let mut target = b.open()?;
    let mut hashes =
        (method == Comparison::Blake3).then(|| (blake3::Hasher::new(), blake3::Hasher::new()));
    let mut remaining = left.size_bytes;
    let mut equal = true;
    while remaining > 0 {
        job.checkpoint()?;
        let len = remaining.min(BLOCK as u64) as usize;
        let buffers = &mut job.buffers;
        if buffers.left.len() < len {
            buffers.left.resize(len, 0);
            buffers.right.resize(len, 0);
        }
        let left_block = &mut buffers.left[..len];
        let right_block = &mut buffers.right[..len];
        source.read_exact(left_block).map_err(|e| a.failure(e))?;
        job.progress.bytes_read += len as u64;
        job.cancel.check()?;
        target.read_exact(right_block).map_err(|e| b.failure(e))?;
        job.progress.bytes_read += len as u64;
        if let Some((x, y)) = &mut hashes {
            x.update(left_block);
            y.update(right_block);
        } else if left_block != right_block {
            equal = false;
            break;
        }
        remaining -= len as u64;
    }
    a.finish(&source)?;
    b.finish(&target)?;
    if let Some((x, y)) = hashes {
        let (x, y) = (x.finalize(), y.finalize());
        left.blake3 = Some(x.to_hex().to_string());
        right.blake3 = Some(y.to_hex().to_string());
        equal = x == y;
    }
    Ok(equal)
}
