//! Stage portable metadata outside the tree being backed up. User exports
//! and file transfers have to stage on their own destination filesystem.
use std::{
    fs::File,
    io::{self, Write},
    path::Path,
};

pub(crate) const PREFIX: &str = ".cleansync-write-";

pub(crate) fn write(root: &Path, target: &Path, bytes: &[u8]) -> io::Result<()> {
    replace(root, target, |file| file.write_all(bytes))
}

pub(crate) fn replace(
    root: &Path,
    target: &Path,
    write: impl Fn(&mut File) -> io::Result<()>,
) -> io::Result<()> {
    let temp = crate::store_lock::directory(root, "temp")?;
    let stage = |dir: &Path| {
        let mut file = tempfile::Builder::new().prefix(PREFIX).tempfile_in(dir)?;
        file.as_file().lock()?;
        write(file.as_file_mut())?;
        file.as_file().sync_all()?;
        file.as_file().unlock()?;
        file.persist(target).map_err(|e| e.error)?;
        Ok::<(), io::Error>(())
    };
    match stage(&temp) {
        // A portable directory can be a mount point on a different volume.
        Err(err) if err.kind() == io::ErrorKind::CrossesDevices => {
            stage(target.parent().ok_or(err)?)
        }
        result => result,
    }
}
