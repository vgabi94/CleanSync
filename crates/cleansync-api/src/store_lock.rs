//! Durable stores use a stable lock file independent of atomic replacements.
use std::{
    fs::{self, File},
    io,
    path::{Path, PathBuf},
};

pub(crate) fn directory(root: &Path, name: &str) -> io::Result<PathBuf> {
    let mut cache = crate::cache_root(root);
    // A custom --data-dir can itself be the only writable mount. Never
    // switch away from existing coordinator locks on a permission error.
    if let Err(err) = fs::create_dir_all(&cache) {
        if matches!(
            err.kind(),
            io::ErrorKind::PermissionDenied | io::ErrorKind::ReadOnlyFilesystem
        ) && cache.try_exists().is_ok_and(|exists| !exists)
            && root
                .file_name()
                .is_some_and(|s| !s.eq_ignore_ascii_case(".usrdata"))
        {
            fs::create_dir_all(root.join(".cleansync-cache"))?;
            cache = crate::cache_root(root);
        } else {
            return Err(err);
        }
    }
    let child = cache.join(name);
    for dir in [&cache, &child] {
        fs::create_dir_all(dir)?;
        let metadata = dir.symlink_metadata()?;
        #[cfg(windows)]
        let linked = {
            use std::os::windows::fs::MetadataExt;
            metadata.file_attributes() & 0x400 != 0
        };
        #[cfg(not(windows))]
        let linked = metadata.is_symlink();
        if linked || !metadata.is_dir() {
            return Err(io::Error::other(format!(
                "Invalid CleanSync cache directory {}",
                dir.display()
            )));
        }
    }
    Ok(child)
}

pub(crate) fn acquire(root: &Path, name: &str) -> io::Result<File> {
    let path = directory(root, "locks")?.join(name);
    if path.symlink_metadata().is_ok_and(|meta| !meta.is_file()) {
        return Err(io::Error::other("Invalid CleanSync lock file"));
    }
    let file = File::options()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(path)?;
    file.lock()?;
    Ok(file)
}
