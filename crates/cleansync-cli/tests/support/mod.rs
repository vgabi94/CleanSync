use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::Command;

use tempfile::TempDir;

/// Copy a test executable without opening a writable file descriptor in this
/// multithreaded test process, avoiding Linux `ETXTBSY` when sibling threads
/// fork concurrently.
pub fn copy_executable(src: &Path, dst: &Path) -> io::Result<()> {
    #[cfg(unix)]
    {
        if fs::hard_link(src, dst).is_ok() {
            return Ok(());
        }
        if let Ok(status) = Command::new("cp").arg(src).arg(dst).status()
            && status.success()
        {
            return Ok(());
        }
    }
    fs::copy(src, dst)?;
    Ok(())
}

/// One private tree per test. Nothing is placed beside the developer's binary.
pub struct Sandbox {
    root: TempDir,
    pub source: PathBuf,
    pub destination: PathBuf,
    pub data: PathBuf,
}

impl Sandbox {
    pub fn new() -> io::Result<Self> {
        let root = tempfile::Builder::new()
            .prefix("cleansync-test-")
            .tempdir()?;
        let source = root.path().join("source");
        let destination = root.path().join("destination");
        let data = root.path().join("portable app").join(".usrdata");
        fs::create_dir(&source)?;
        fs::create_dir(&destination)?;
        fs::create_dir_all(data.join("logs"))?;
        fs::write(root.path().join("sentinel"), b"outside both sync roots")?;
        Ok(Self {
            root,
            source,
            destination,
            data,
        })
    }

    pub fn working_dir(&self) -> &std::path::Path {
        self.root.path()
    }

    pub fn command(&self) -> io::Result<Command> {
        let executable = self
            .data
            .with_file_name(format!("cleansync-cli{}", std::env::consts::EXE_SUFFIX));
        if !executable.try_exists()? {
            copy_executable(Path::new(env!("CARGO_BIN_EXE_cleansync-cli")), &executable)?;
        }
        let mut command = Command::new(executable);
        command.current_dir(self.working_dir());
        Ok(command)
    }

    pub fn assert_sentinel_intact(&self) {
        assert_eq!(
            fs::read(self.root.path().join("sentinel")).unwrap(),
            b"outside both sync roots"
        );
    }
}
