//! Verified release installation: signed manifest verification, consent binding,
//! busy-job deferral, staged replacement of the desktop app and CLI together,
//! restart health check, automatic rollback, and orphan artifact cleanup.

use std::{
    fs::{self, File},
    io::{self, Write},
    path::{Path, PathBuf},
    process::Command,
};

use serde::{Deserialize, Serialize};

use crate::{
    ActiveJobRegistry, CancellationToken, ReleaseAsset, ReleaseOffer, ReleaseTarget,
    ReleaseTransport, UpdateError, cli_process::stop_running, plan_store::now_unix_s,
};

pub const UPDATE_STAGING_PREFIX: &str = ".cleansync-update-";

/// Version 1 described a single executable.
const MANIFEST_VERSION: u8 = 2;

/// Where the CLI lives: beside the desktop app, under its fixed name.
pub fn cli_beside(desktop_exe: &Path) -> PathBuf {
    desktop_exe.with_file_name(format!("cleansync-cli{}", std::env::consts::EXE_SUFFIX))
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ManifestAsset {
    pub name: String,
    pub size_bytes: u64,
    pub blake3_hex: String,
}

impl ManifestAsset {
    pub fn new(name: &str, payload: &[u8]) -> Self {
        Self {
            name: name.to_owned(),
            size_bytes: payload.len() as u64,
            blake3_hex: blake3::hash(payload).to_hex().to_string(),
        }
    }
}

/// One signature covers both files, so they cannot be mixed between releases.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReleaseManifest {
    pub schema_version: u8,
    pub version: String,
    pub target: String,
    pub desktop: ManifestAsset,
    pub cli: ManifestAsset,
    pub published_at_unix_s: i64,
    pub expires_at_unix_s: i64,
    pub key_id: String,
}

impl ReleaseManifest {
    /// Deterministic canonical representation covered by the release signature.
    pub fn canonical_bytes(&self) -> Vec<u8> {
        let mut text = format!(
            "cleansync-release-v{}\nversion={}\ntarget={}\n",
            self.schema_version, self.version, self.target
        );
        for (role, asset) in [("desktop", &self.desktop), ("cli", &self.cli)] {
            text += &format!(
                "{role}={}\nsize={}\nblake3={}\n",
                asset.name, asset.size_bytes, asset.blake3_hex
            );
        }
        text += &format!(
            "published={}\nexpires={}\nkey_id={}\n",
            self.published_at_unix_s, self.expires_at_unix_s, self.key_id
        );
        text.into_bytes()
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SignedManifest {
    pub manifest: ReleaseManifest,
    pub signature: String,
}

pub trait SignatureVerifier: Send + Sync {
    fn verify(&self, manifest: &ReleaseManifest, signature_hex: &str) -> Result<(), InstallError>;
}

/// Anchored keyed-BLAKE3 verifier with constant-time comparison for signed
/// release manifests and local fixture testing.
#[derive(Clone, Debug)]
pub struct AnchoredKeyVerifier {
    pub key_id: String,
    pub key: [u8; 32],
}

impl AnchoredKeyVerifier {
    pub fn sign(&self, manifest: &ReleaseManifest) -> SignedManifest {
        let mac = blake3::keyed_hash(&self.key, &manifest.canonical_bytes());
        SignedManifest {
            manifest: manifest.clone(),
            signature: mac.to_hex().to_string(),
        }
    }

    /// Sign both files into a serialized `SignedManifest` JSON document.
    pub fn sign_payload_json(
        &self,
        version: &str,
        target: ReleaseTarget,
        desktop: ManifestAsset,
        cli: ManifestAsset,
        published_at_unix_s: i64,
        expires_at_unix_s: i64,
    ) -> Vec<u8> {
        let manifest = ReleaseManifest {
            schema_version: MANIFEST_VERSION,
            version: version.to_owned(),
            target: target.slug(),
            desktop,
            cli,
            published_at_unix_s,
            expires_at_unix_s,
            key_id: self.key_id.clone(),
        };
        serde_json::to_vec(&self.sign(&manifest)).expect("manifest JSON serialization")
    }
}

impl SignatureVerifier for AnchoredKeyVerifier {
    fn verify(&self, manifest: &ReleaseManifest, signature_hex: &str) -> Result<(), InstallError> {
        if manifest.key_id != self.key_id {
            return Err(InstallError::InvalidSignature(format!(
                "unexpected signing key id '{}'",
                manifest.key_id
            )));
        }
        let expected = blake3::keyed_hash(&self.key, &manifest.canonical_bytes());
        let expected_hex = expected.to_hex();
        let a = expected_hex.as_bytes();
        let b = signature_hex.trim().as_bytes();
        let mut diff = a.len() ^ b.len();
        for (&x, &y) in a.iter().zip(b.iter()) {
            diff |= (x ^ y) as usize;
        }
        if diff != 0 {
            return Err(InstallError::InvalidSignature(
                "release manifest signature verification failed".into(),
            ));
        }
        Ok(())
    }
}

/// Default release verifier anchored in the build (replaced with official
/// release signing keys during live release publishing).
pub fn default_release_verifier() -> AnchoredKeyVerifier {
    AnchoredKeyVerifier {
        key_id: "cleansync-dev-v1".into(),
        key: *blake3::hash(b"cleansync-dev-release-signing-anchor-v1").as_bytes(),
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct UpdateConsent {
    pub version: String,
    pub desktop_asset: String,
    pub cli_asset: String,
}

impl UpdateConsent {
    /// The user agreed to install exactly this offer.
    pub fn to(offer: &ReleaseOffer) -> Self {
        Self {
            version: offer.version.clone(),
            desktop_asset: offer.desktop.name.clone(),
            cli_asset: offer.cli.name.clone(),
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
    MissingManifest,
    InvalidSignature(String),
    ExpiredManifest,
    TargetMismatch {
        expected: String,
        actual: String,
    },
    DigestMismatch {
        expected: String,
        actual: String,
    },
    SizeMismatch {
        expected: u64,
        actual: u64,
    },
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
            Self::MissingManifest => {
                write!(f, "Release is missing signed verification metadata.")
            }
            Self::InvalidSignature(m) => write!(f, "Release signature invalid: {m}"),
            Self::ExpiredManifest => write!(f, "Release metadata has expired."),
            Self::TargetMismatch { expected, actual } => {
                write!(
                    f,
                    "Release target mismatch (expected {expected}, got {actual})."
                )
            }
            Self::DigestMismatch { .. } => {
                write!(
                    f,
                    "Downloaded file failed cryptographic digest verification."
                )
            }
            Self::SizeMismatch { expected, actual } => {
                write!(
                    f,
                    "Downloaded size mismatch (expected {expected} B, got {actual} B)."
                )
            }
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
        let out = command
            .output()
            .map_err(|e| format!("failed to launch new binary: {e}"))?;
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

fn transport_error(e: UpdateError) -> InstallError {
    match e {
        UpdateError::Cancelled => InstallError::Cancelled,
        other => InstallError::Transport(other),
    }
}

/// Execute the complete verified release install pipeline:
/// 1. Defer if any local or cross-process sync job is active.
/// 2. Check consent binding against the offered version & files.
/// 3. Download and verify the signed manifest (signature, expiry, version, target).
/// 4. Download the desktop app and CLI with progress & cancellation support.
/// 5. Verify exact byte lengths and BLAKE3 digests.
/// 6. Stage both beside the current executable (detecting read-only install directories).
/// 7. Stop CLI commands and MCP servers running from this folder.
/// 8. Swap both with backups and check that both start; roll both back on failure.
#[allow(clippy::too_many_arguments)]
pub fn install_verified_release(
    data_dir: &Path,
    exe_path: &Path,
    offer: &ReleaseOffer,
    consent: &UpdateConsent,
    target: ReleaseTarget,
    transport: &dyn ReleaseTransport,
    verifier: &dyn SignatureVerifier,
    restart: &dyn RestartRunner,
    registry: Option<&ActiveJobRegistry>,
    now_s: Option<i64>,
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

    let manifest_url = offer
        .manifest_url
        .as_deref()
        .ok_or(InstallError::MissingManifest)?;

    on_progress(UpdateInstallProgress {
        phase: UpdateInstallPhase::Downloading,
        downloaded_bytes: 0,
        total_bytes: offer.total_size().max(1),
    });

    // Fetch and verify signed manifest before downloading either file.
    let manifest_bytes = transport
        .download_bytes(manifest_url, cancel, &mut |_, _| {})
        .map_err(transport_error)?;
    let signed: SignedManifest = serde_json::from_slice(&manifest_bytes).map_err(|e| {
        InstallError::InvalidSignature(format!("malformed signed manifest JSON: {e}"))
    })?;
    verifier.verify(&signed.manifest, &signed.signature)?;
    let manifest = signed.manifest;
    if manifest.schema_version != MANIFEST_VERSION {
        return Err(InstallError::InvalidSignature(format!(
            "unsupported manifest version {}",
            manifest.schema_version
        )));
    }

    let now = now_s.unwrap_or_else(now_unix_s);
    if now >= manifest.expires_at_unix_s {
        return Err(InstallError::ExpiredManifest);
    }
    if manifest.version != consent.version {
        return Err(InstallError::ConsentMismatch {
            expected: consent.version.clone(),
            actual: manifest.version,
        });
    }
    if manifest.target != target.slug() {
        return Err(InstallError::TargetMismatch {
            expected: target.slug(),
            actual: manifest.target,
        });
    }
    for (signed, offered) in [
        (&manifest.desktop, &offer.desktop),
        (&manifest.cli, &offer.cli),
    ] {
        if signed.name != offered.name {
            return Err(InstallError::TargetMismatch {
                expected: offered.name.clone(),
                actual: signed.name.clone(),
            });
        }
    }

    // Download both under one progress total. Check each against the manifest
    // BEFORE touching the install directory!
    let total_bytes = manifest
        .desktop
        .size_bytes
        .saturating_add(manifest.cli.size_bytes)
        .max(1);
    let mut done = 0;
    let mut fetch = |asset: &ReleaseAsset, signed: &ManifestAsset| {
        let payload = transport
            .download_bytes(&asset.url, cancel, &mut |bytes, _| {
                on_progress(UpdateInstallProgress {
                    phase: UpdateInstallPhase::Downloading,
                    downloaded_bytes: done + bytes,
                    total_bytes,
                });
            })
            .map_err(transport_error)?;
        if cancel.is_cancelled() {
            return Err(InstallError::Cancelled);
        }
        done += payload.len() as u64;
        on_progress(UpdateInstallProgress {
            phase: UpdateInstallPhase::Verifying,
            downloaded_bytes: done,
            total_bytes,
        });
        if payload.len() as u64 != signed.size_bytes {
            return Err(InstallError::SizeMismatch {
                expected: signed.size_bytes,
                actual: payload.len() as u64,
            });
        }
        let actual = blake3::hash(&payload).to_hex().to_string();
        if !actual.eq_ignore_ascii_case(&signed.blake3_hex) {
            return Err(InstallError::DigestMismatch {
                expected: signed.blake3_hex.clone(),
                actual,
            });
        }
        Ok(payload)
    };
    let desktop_payload = fetch(&offer.desktop, &manifest.desktop)?;
    let cli_payload = fetch(&offer.cli, &manifest.cli)?;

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
    let tag = format!("{}-{}-{now}", manifest.version, std::process::id());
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
        if let Err(reason) = restart.verify_and_restart(&swap.exe, &manifest.version) {
            return Err(roll_back(
                &placed,
                InstallError::RestartFailedRolledBack { reason },
            ));
        }
    }

    Ok(InstallOutcome {
        installed_version: manifest.version,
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
