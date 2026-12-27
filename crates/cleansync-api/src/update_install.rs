//! Verified release installation: checksum verification, consent binding, busy-job
//! deferral, staged replacement of the desktop app and CLI together, restart
//! health check, automatic rollback, and orphan artifact cleanup.

use std::{
    fs::{self, File},
    io::{self, Read, Write},
    path::{Path, PathBuf},
    process::Command,
};

use flate2::read::GzDecoder;
use sha2::{Digest, Sha256};

use crate::{
    ActiveJobRegistry, CHECKSUMS_NAME, CancellationToken, ReleaseOffer, ReleaseTarget,
    ReleaseTransport, UpdateError, cli_process::stop_running, plan_store::now_unix_s,
};

pub const UPDATE_STAGING_PREFIX: &str = ".cleansync-update-";

/// Top folder inside each release archive.
const ARCHIVE_ROOT: &str = "cleansync";
const MAX_EXE_BYTES: u64 = 256 * 1024 * 1024;

/// Where the CLI lives: beside the desktop app, under its fixed name.
pub fn cli_beside(desktop_exe: &Path) -> PathBuf {
    desktop_exe.with_file_name(format!("cleansync-cli{}", std::env::consts::EXE_SUFFIX))
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct UpdateConsent {
    pub version: String,
    pub archive: String,
}

impl UpdateConsent {
    /// The user agreed to install exactly this offer.
    pub fn to(offer: &ReleaseOffer) -> Self {
        Self {
            version: offer.version.clone(),
            archive: offer.archive.name.clone(),
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum UpdateInstallPhase {
    Downloading,
    Verifying,
    Staging,
    Restarting,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct UpdateInstallProgress {
    pub phase: UpdateInstallPhase,
    pub downloaded_bytes: u64,
    pub total_bytes: u64,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum InstallError {
    BusyJob(String),
    ConsentMismatch {
        expected: String,
        actual: String,
    },
    /// The checksum list does not mention the archive.
    ChecksumMissing(String),
    ChecksumMismatch {
        expected: String,
        actual: String,
    },
    /// The archive cannot be read or does not hold both executables.
    BadArchive(String),
    ReadOnlyInstall(String),
    Transport(UpdateError),
    /// A running command could not be stopped. Nothing was replaced.
    CliStillRunning(String),
    RestartFailedRolledBack {
        reason: String,
    },
    /// The previous files could not all be put back.
    RollbackIncomplete(String),
    Io(String),
    Cancelled,
}

impl std::fmt::Display for InstallError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::BusyJob(m) => write!(f, "Cannot install update while sync jobs are active: {m}"),
            Self::ConsentMismatch { expected, actual } => write!(
                f,
                "Release changed from consented {expected} to {actual}; confirmation required again."
            ),
            Self::ChecksumMissing(name) => {
                write!(f, "{CHECKSUMS_NAME} has no checksum for {name}.")
            }
            Self::ChecksumMismatch { .. } => write!(
                f,
                "The download does not match its checksum in {CHECKSUMS_NAME}. Nothing was replaced."
            ),
            Self::BadArchive(m) => write!(f, "The release archive cannot be used: {m}."),
            Self::ReadOnlyInstall(m) => write!(
                f,
                "Install folder is read-only ({m}). Download the new version manually."
            ),
            Self::Transport(e) => write!(f, "{e}"),
            Self::RestartFailedRolledBack { reason } => write!(
                f,
                "Updated executable failed to start ({reason}). Restored previous version."
            ),
            Self::CliStillRunning(m) => write!(
                f,
                "Could not stop a running cleansync-cli command ({m}). Nothing was replaced. End it and try again."
            ),
            Self::RollbackIncomplete(m) => write!(
                f,
                "The update failed and the previous version could not be fully restored. {m}"
            ),
            Self::Io(m) => write!(f, "Update I/O error: {m}"),
            Self::Cancelled => write!(f, "Update cancelled."),
        }
    }
}

pub trait RestartRunner: Send + Sync {
    fn verify_and_restart(
        &self,
        installed_exe: &Path,
        expected_version: &str,
    ) -> Result<(), String>;
}

/// Default OS restart smoke check: runs `<installed_exe> --version` and checks
/// it exits cleanly before completing replacement.
pub struct OsRestartRunner;

impl RestartRunner for OsRestartRunner {
    fn verify_and_restart(
        &self,
        installed_exe: &Path,
        expected_version: &str,
    ) -> Result<(), String> {
        let mut command = Command::new(installed_exe);
        command.arg("--version");
        #[cfg(windows)]
        {
            // The CLI is a console program. Do not flash its window.
            use std::os::windows::process::CommandExt;
            command.creation_flags(windows_sys::Win32::System::Threading::CREATE_NO_WINDOW);
        }
        let mut out = command.output();
        // On Linux a sibling thread's concurrent fork can briefly hold a
        // freshly written executable busy (ETXTBSY).
        for delay_ms in [10u64, 25, 50, 100] {
            match &out {
                Err(e) if e.kind() == io::ErrorKind::ExecutableFileBusy => {
                    std::thread::sleep(std::time::Duration::from_millis(delay_ms));
                    out = command.output();
                }
                _ => break,
            }
        }
        let out = out.map_err(|e| format!("failed to launch new binary: {e}"))?;
        if !out.status.success() {
            return Err(format!("new binary exited with {}", out.status));
        }
        let stdout = String::from_utf8_lossy(&out.stdout);
        if !stdout.contains(expected_version) {
            return Err(format!(
                "new binary reported unexpected version '{}'",
                stdout.trim()
            ));
        }
        Ok(())
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct InstallOutcome {
    pub installed_version: String,
    pub exe_path: PathBuf,
    pub cli_path: PathBuf,
    pub backup_paths: Vec<PathBuf>,
    /// Running CLI commands and MCP servers ended for the update.
    pub stopped_commands: usize,
}

/// Check if any local or cross-process sync write lock is currently held.
fn check_no_busy_jobs(
    data_dir: &Path,
    registry: Option<&ActiveJobRegistry>,
) -> Result<(), InstallError> {
    if let Some(reg) = registry {
        let active = reg.list_ids();
        if !active.is_empty() {
            return Err(InstallError::BusyJob(format!(
                "{} active sync job(s) in this process",
                active.len()
            )));
        }
    }
    let locks_dir = data_dir.join("locks");
    if let Ok(entries) = fs::read_dir(&locks_dir) {
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().and_then(|e| e.to_str()) != Some("lock") {
                continue;
            }
            if let Ok(file) = File::options().read(true).write(true).open(&path) {
                match file.try_lock() {
                    Ok(()) => {
                        let _ = file.unlock();
                    }
                    Err(_) => {
                        return Err(InstallError::BusyJob(
                            "another CleanSync process holds an active sync write lock".into(),
                        ));
                    }
                }
            }
        }
    }
    Ok(())
}

/// Remove leftover staging or backup files from previous updates.
pub fn cleanup_update_artifacts(exe_dir: &Path) -> usize {
    let mut removed = 0;
    let Ok(entries) = fs::read_dir(exe_dir) else {
        return 0;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if (name.starts_with(UPDATE_STAGING_PREFIX) || name.ends_with(".update-bak"))
            && fs::remove_file(entry.path()).is_ok()
        {
            removed += 1;
        }
    }
    removed
}

/// One executable being replaced.
struct Swap {
    exe: PathBuf,
    staged: PathBuf,
    backup: PathBuf,
    had_previous: bool,
}

impl Swap {
    fn stage(exe: &Path, payload: &[u8], tag: &str) -> Result<Self, InstallError> {
        let dir = exe
            .parent()
            .ok_or_else(|| InstallError::Io("executable has no parent directory".into()))?;
        let name = exe
            .file_name()
            .and_then(|n| n.to_str())
            .ok_or_else(|| InstallError::Io("invalid executable filename".into()))?;
        // Dropping the swap removes a staged file that was never placed.
        let swap = Self {
            exe: exe.to_path_buf(),
            staged: dir.join(format!("{UPDATE_STAGING_PREFIX}{tag}-{name}.staged")),
            backup: dir.join(format!("{name}.update-bak")),
            had_previous: exe.exists(),
        };
        let write = || -> io::Result<()> {
            let mut file = File::create(&swap.staged)?;
            file.write_all(payload)?;
            file.sync_all()
        };
        write().map_err(|e| classify_write_err(e, dir))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = fs::set_permissions(&swap.staged, fs::Permissions::from_mode(0o755));
        }
        Ok(swap)
    }

    /// Current -> backup, then staged -> current. Undone if the second step fails.
    fn place(&self) -> io::Result<()> {
        if self.backup.exists() {
            let _ = fs::remove_file(&self.backup);
        }
        if self.had_previous {
            fs::rename(&self.exe, &self.backup)?;
        }
        fs::rename(&self.staged, &self.exe).inspect_err(|_| {
            if self.had_previous {
                let _ = fs::rename(&self.backup, &self.exe);
            }
        })
    }

    fn undo(&self) -> io::Result<()> {
        fs::remove_file(&self.exe)?;
        if self.had_previous {
            fs::rename(&self.backup, &self.exe)?;
        }
        Ok(())
    }
}

impl Drop for Swap {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.staged);
    }
}

/// Put back every replaced file, then report why.
fn roll_back(placed: &[&Swap], cause: InstallError) -> InstallError {
    let stuck: Vec<_> = placed
        .iter()
        .rev()
        .filter_map(|swap| {
            let error = swap.undo().err()?;
            Some(format!(
                "Restore {} from {} ({error}).",
                swap.exe.display(),
                swap.backup.display()
            ))
        })
        .collect();
    if stuck.is_empty() {
        cause
    } else {
        InstallError::RollbackIncomplete(stuck.join(" "))
    }
}

/// Find one file's hash in `sha256sum` output.
fn find_checksum(list: &str, name: &str) -> Option<String> {
    list.lines().find_map(|line| {
        let (hash, file) = line.trim().split_once(char::is_whitespace)?;
        let file = file.trim_start();
        let file = file.strip_prefix('*').unwrap_or(file);
        let file = file.strip_prefix("./").unwrap_or(file);
        (file == name && hash.len() == 64 && hash.bytes().all(|b| b.is_ascii_hexdigit()))
            .then(|| hash.to_ascii_lowercase())
    })
}

/// Read both executables from a release archive. Only their two exact paths are
/// read, so nothing else in the archive can reach the disk.
fn unpack(archive: &[u8], target: ReleaseTarget) -> Result<(Vec<u8>, Vec<u8>), InstallError> {
    let bad = |e: &dyn std::fmt::Display| InstallError::BadArchive(e.to_string());
    let extension = if target.os == "windows" { ".exe" } else { "" };
    let names =
        ["cleansync", "cleansync-cli"].map(|name| format!("{ARCHIVE_ROOT}/{name}{extension}"));
    let mut found = [None, None];
    let mut take = |path: &str, reader: &mut dyn Read| -> Result<(), InstallError> {
        let path = path.replace('\\', "/");
        let path = path.strip_prefix("./").unwrap_or(&path);
        let Some(index) = names.iter().position(|n| n == path) else {
            return Ok(());
        };
        let mut data = Vec::new();
        reader
            .take(MAX_EXE_BYTES + 1)
            .read_to_end(&mut data)
            .map_err(|e| bad(&e))?;
        if data.is_empty() || data.len() as u64 > MAX_EXE_BYTES {
            return Err(bad(&format!("{path} has an unexpected size")));
        }
        found[index] = Some(data);
        Ok(())
    };
    if target.os == "windows" {
        let mut zip = zip::ZipArchive::new(io::Cursor::new(archive)).map_err(|e| bad(&e))?;
        for index in 0..zip.len() {
            let mut entry = zip.by_index(index).map_err(|e| bad(&e))?;
            if entry.is_file() {
                let path = entry.name().map_err(|e| bad(&e))?.into_owned();
                take(&path, &mut entry)?;
            }
        }
    } else {
        let mut tar = tar::Archive::new(GzDecoder::new(archive));
        for entry in tar.entries().map_err(|e| bad(&e))? {
            let mut entry = entry.map_err(|e| bad(&e))?;
            if entry.header().entry_type().is_file() {
                let path = entry
                    .path()
                    .map_err(|e| bad(&e))?
                    .to_string_lossy()
                    .into_owned();
                take(&path, &mut entry)?;
            }
        }
    }
    match found {
        [Some(desktop), Some(cli)] => Ok((desktop, cli)),
        [None, _] => Err(bad(&format!("{} is missing", names[0]))),
        [_, None] => Err(bad(&format!("{} is missing", names[1]))),
    }
}

fn transport_error(e: UpdateError) -> InstallError {
    match e {
        UpdateError::Cancelled => InstallError::Cancelled,
        other => InstallError::Transport(other),
    }
}

/// Execute the complete verified release install pipeline:
/// 1. Defer if any local or cross-process sync job is active.
/// 2. Check consent binding against the offered version & archive.
/// 3. Download the checksum list, then the archive with progress & cancellation.
/// 4. Verify the archive's SHA-256 and read both executables from it.
/// 5. Stage both beside the current executable (detecting read-only install directories).
/// 6. Stop CLI commands and MCP servers running from this folder.
/// 7. Swap both with backups and check that both start; roll both back on failure.
#[allow(clippy::too_many_arguments)]
pub fn install_verified_release(
    data_dir: &Path,
    exe_path: &Path,
    offer: &ReleaseOffer,
    consent: &UpdateConsent,
    target: ReleaseTarget,
    transport: &dyn ReleaseTransport,
    restart: &dyn RestartRunner,
    registry: Option<&ActiveJobRegistry>,
    cancel: &CancellationToken,
    mut on_progress: impl FnMut(UpdateInstallProgress),
) -> Result<InstallOutcome, InstallError> {
    if cancel.is_cancelled() {
        return Err(InstallError::Cancelled);
    }
    check_no_busy_jobs(data_dir, registry)?;

    if *consent != UpdateConsent::to(offer) {
        return Err(InstallError::ConsentMismatch {
            expected: consent.version.clone(),
            actual: offer.version.clone(),
        });
    }

    let mut total_bytes = offer.archive.size.max(1);
    on_progress(UpdateInstallProgress {
        phase: UpdateInstallPhase::Downloading,
        downloaded_bytes: 0,
        total_bytes,
    });

    // Fetch the checksum first, so there is no download without one.
    let checksums = transport
        .download_bytes(&offer.checksums_url, cancel, &mut |_, _| {})
        .map_err(transport_error)?;
    let expected = find_checksum(&String::from_utf8_lossy(&checksums), &offer.archive.name)
        .ok_or_else(|| InstallError::ChecksumMissing(offer.archive.name.clone()))?;
    let archive = transport
        .download_bytes(&offer.archive.url, cancel, &mut |bytes, total| {
            total_bytes = total.unwrap_or(total_bytes).max(bytes).max(1);
            on_progress(UpdateInstallProgress {
                phase: UpdateInstallPhase::Downloading,
                downloaded_bytes: bytes,
                total_bytes,
            });
        })
        .map_err(transport_error)?;
    if cancel.is_cancelled() {
        return Err(InstallError::Cancelled);
    }

    // Verify the archive BEFORE reading it or touching the install directory!
    let total_bytes = (archive.len() as u64).max(1);
    on_progress(UpdateInstallProgress {
        phase: UpdateInstallPhase::Verifying,
        downloaded_bytes: total_bytes,
        total_bytes,
    });
    let actual: String = Sha256::digest(&archive)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    if actual != expected {
        return Err(InstallError::ChecksumMismatch { expected, actual });
    }
    let (desktop_payload, cli_payload) = unpack(&archive, target)?;

    on_progress(UpdateInstallProgress {
        phase: UpdateInstallPhase::Staging,
        downloaded_bytes: total_bytes,
        total_bytes,
    });

    // Write both files first, so a full or read-only folder changes nothing.
    let cli_path = cli_beside(exe_path);
    if cli_path == exe_path {
        return Err(InstallError::Io(
            "the desktop app is using the CLI's file name".into(),
        ));
    }
    let tag = format!("{}-{}-{}", offer.version, std::process::id(), now_unix_s());
    let swaps = [
        Swap::stage(&cli_path, &cli_payload, &tag)?,
        Swap::stage(exe_path, &desktop_payload, &tag)?,
    ];

    // Recheck cancellation and busy jobs right before the first lasting step.
    if cancel.is_cancelled() {
        return Err(InstallError::Cancelled);
    }
    check_no_busy_jobs(data_dir, registry)?;
    let stopped_commands =
        stop_running(&cli_path).map_err(|e| InstallError::CliStillRunning(e.to_string()))?;

    let mut placed: Vec<&Swap> = Vec::new();
    for swap in &swaps {
        if let Err(e) = swap.place() {
            let dir = swap.exe.parent().unwrap_or(&swap.exe);
            return Err(roll_back(&placed, classify_write_err(e, dir)));
        }
        placed.push(swap);
    }

    // Verify both new executables start cleanly; roll back automatically on failure!
    on_progress(UpdateInstallProgress {
        phase: UpdateInstallPhase::Restarting,
        downloaded_bytes: total_bytes,
        total_bytes,
    });
    for swap in &swaps {
        if let Err(reason) = restart.verify_and_restart(&swap.exe, &offer.version) {
            return Err(roll_back(
                &placed,
                InstallError::RestartFailedRolledBack { reason },
            ));
        }
    }

    Ok(InstallOutcome {
        installed_version: offer.version.clone(),
        exe_path: exe_path.to_path_buf(),
        backup_paths: swaps
            .iter()
            .filter(|s| s.had_previous)
            .map(|s| s.backup.clone())
            .collect(),
        cli_path,
        stopped_commands,
    })
}

fn classify_write_err(e: io::Error, dir: &Path) -> InstallError {
    match e.kind() {
        io::ErrorKind::PermissionDenied | io::ErrorKind::ReadOnlyFilesystem => {
            InstallError::ReadOnlyInstall(format!("{}: {e}", dir.display()))
        }
        _ => InstallError::Io(format!("{}: {e}", dir.display())),
    }
}
