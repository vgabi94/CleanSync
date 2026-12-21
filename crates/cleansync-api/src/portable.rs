use std::{
    env,
    fs::{self, File},
    io::{self, Write},
    path::{Path, PathBuf},
};

use tempfile::NamedTempFile;
use toml_edit::{DocumentMut, value};

const SETTINGS_VERSION: i64 = 1;

#[derive(Debug)]
pub struct Settings {
    pub check_for_updates_on_startup: bool,
}

#[derive(Debug)]
pub struct PortableState {
    pub root: PathBuf,
    pub settings: Settings,
}

impl PortableState {
    /// Resolve once at startup. Never fall back to the working directory or a user profile.
    pub fn resolve(data_dir: Option<PathBuf>) -> io::Result<PathBuf> {
        match data_dir {
            Some(path) if path.is_absolute() => Ok(path),
            Some(_) => Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "--data-dir must be absolute",
            )),
            None => Ok(env::current_exe()?.with_file_name(".usrdata")),
        }
    }

    /// Check that logging is writable before changing settings.
    pub fn open(root: PathBuf) -> io::Result<(Self, File)> {
        if !root.is_absolute() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "expected absolute data directory",
            ));
        }
        let logs = root.join("logs");
        fs::create_dir_all(&logs)?;
        let log = File::options()
            .create(true)
            .append(true)
            .open(logs.join("cleansync.log"))?;
        let settings = load_settings(&root)?;
        Ok((Self { root, settings }, log))
    }
}

fn invalid(message: impl std::fmt::Display) -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        format!("settings.toml: {message}"),
    )
}

fn load_settings(root: &Path) -> io::Result<Settings> {
    // Lock a stable sibling because replacing settings changes its file identity.
    // The OS releases this lock even when a process exits during migration.
    let lock = File::options()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(root.join("settings.lock"))?;
    lock.lock()?;
    let path = root.join("settings.toml");
    let (mut doc, read_only) = match path.symlink_metadata() {
        Ok(metadata) if metadata.is_file() => (
            fs::read_to_string(&path)?
                .parse::<DocumentMut>()
                .map_err(invalid)?,
            metadata.permissions().readonly(),
        ),
        Ok(_) => return Err(invalid("expected a regular file")),
        Err(e) if e.kind() == io::ErrorKind::NotFound => (DocumentMut::new(), false),
        Err(e) => return Err(e),
    };
    let version = match doc.get("schema_version") {
        None => 0,
        Some(item) => item
            .as_integer()
            .ok_or_else(|| invalid("expected integer schema_version"))?,
    };
    if !matches!(version, 0 | SETTINGS_VERSION) {
        return Err(invalid(format!("unsupported schema version {version}")));
    }
    let check_for_updates_on_startup = match doc.get("check_for_updates_on_startup") {
        None => true,
        Some(item) => item
            .as_bool()
            .ok_or_else(|| invalid("expected boolean check_for_updates_on_startup"))?,
    };
    if version == 0 {
        if read_only {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "settings.toml is read-only and requires migration",
            ));
        }
        doc["schema_version"] = value(SETTINGS_VERSION);
        if !doc.contains_key("check_for_updates_on_startup") {
            doc["check_for_updates_on_startup"] = value(check_for_updates_on_startup);
        }
        // Validate first, then replace in one step on the same filesystem.
        let mut staged = NamedTempFile::new_in(root)?;
        staged.write_all(doc.to_string().as_bytes())?;
        staged.as_file().sync_all()?;
        staged.persist(&path).map_err(|e| e.error)?;
    }
    Ok(Settings {
        check_for_updates_on_startup,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn concurrent_migration_preserves_opt_out_and_other_settings() -> io::Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("settings.toml");
        fs::write(
            &path,
            "# desktop\ncheck_for_updates_on_startup = false\n[ui]\nzoom = 2\n",
        )?;
        let start = std::sync::Barrier::new(4);
        std::thread::scope(|scope| {
            for _ in 0..4 {
                scope.spawn(|| {
                    start.wait();
                    let (state, _) = PortableState::open(dir.path().into()).unwrap();
                    assert!(!state.settings.check_for_updates_on_startup);
                });
            }
        });
        let migrated = fs::read_to_string(&path)?;
        assert!(migrated.contains("# desktop"));
        let doc = migrated.parse::<DocumentMut>().unwrap();
        assert_eq!(doc["schema_version"].as_integer(), Some(1));
        assert_eq!(doc["ui"]["zoom"].as_integer(), Some(2));
        assert!(!load_settings(dir.path())?.check_for_updates_on_startup);
        assert_eq!(fs::read_to_string(path)?, migrated);
        Ok(())
    }

    #[test]
    fn current_settings_use_defaults_without_rewriting() -> io::Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("settings.toml");
        let original = "schema_version = 1\n# retain this line\n";
        fs::write(&path, original)?;
        assert!(load_settings(dir.path())?.check_for_updates_on_startup);
        assert_eq!(fs::read_to_string(path)?, original);
        Ok(())
    }
}
