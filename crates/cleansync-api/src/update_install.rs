//! Verified release installation: signed manifest verification, consent binding,
//! busy-job deferral, staged replacement beside the executable, restart health
//! check, automatic rollback, and orphan artifact cleanup.

use std::{
    fs::{self, File},
    io::{self, Write},
    path::{Path, PathBuf},
    process::Command,
};

use serde::{Deserialize, Serialize};

use crate::{
    ActiveJobRegistry, CancellationToken, ReleaseOffer, ReleaseTarget, ReleaseTransport,
    UpdateError, plan_store::now_unix_s,
};

pub const UPDATE_STAGING_PREFIX: &str = ".cleansync-update-";

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReleaseManifest {
    pub schema_version: u8,
    pub version: String,
    pub target: String,
    pub asset_name: String,
    pub size_bytes: u64,
    pub blake3_hex: String,
    pub published_at_unix_s: i64,
    pub expires_at_unix_s: i64,
    pub key_id: String,
}

impl ReleaseManifest {
    /// Deterministic canonical representation covered by the release signature.
    pub fn canonical_bytes(&self) -> Vec<u8> {
        format!(
            "cleansync-release-v{}\nversion={}\ntarget={}\nasset={}\nsize={}\nblake3={}\npublished={}\nexpires={}\nkey_id={}\n",
            self.schema_version,
            self.version,
            self.target,
            self.asset_name,
            self.size_bytes,
            self.blake3_hex,
            self.published_at_unix_s,
            self.expires_at_unix_s,
            self.key_id,
        )
        .into_bytes()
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

    /// Sign a binary payload into a serialized `SignedManifest` JSON document.
    pub fn sign_payload_json(
        &self,
        version: &str,
        target: ReleaseTarget,
        asset_name: &str,
        payload: &[u8],
        published_at_unix_s: i64,
        expires_at_unix_s: i64,
    ) -> Vec<u8> {
        let manifest = ReleaseManifest {
            schema_version: 1,
            version: version.to_owned(),
            target: target.slug(),
            asset_name: asset_name.to_owned(),
            size_bytes: payload.len() as u64,
            blake3_hex: blake3::hash(payload).to_hex().to_string(),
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
    pub consented_version: String,
    pub consented_asset: String,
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
    ConsentMismatch { expected: String, actual: String },
    MissingManifest,
    InvalidSignature(String),
    ExpiredManifest,
    TargetMismatch { expected: String, actual: String },
    DigestMismatch { expected: String, actual: String },
    SizeMismatch { expected: u64, actual: u64 },
    ReadOnlyInstall(String),
    Transport(UpdateError),
    RestartFailedRolledBack { reason: String },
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
        let out = Command::new(installed_exe)
            .arg("--version")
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
    pub backup_path: PathBuf,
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

/// Execute the complete verified release install pipeline:
/// 1. Defer if any local or cross-process sync job is active.
/// 2. Check consent binding against the offered version & asset.
/// 3. Download and verify the signed manifest (signature, expiry, version, target).
/// 4. Download binary with progress & cancellation support.
/// 5. Verify exact byte length and BLAKE3 digest.
/// 6. Stage beside the current executable (detecting read-only install directories).
/// 7. Atomically swap with backup and verify restart; roll back automatically on failure.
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

    if offer.version != consent.consented_version || offer.asset_name != consent.consented_asset {
        return Err(InstallError::ConsentMismatch {
            expected: consent.consented_version.clone(),
            actual: offer.version.clone(),
        });
    }

    let manifest_url = offer
        .manifest_url
        .as_deref()
        .ok_or(InstallError::MissingManifest)?;

    let total_expected = offer.asset_size.max(1);
    on_progress(UpdateInstallProgress {
        phase: UpdateInstallPhase::Downloading,
        downloaded_bytes: 0,
        total_bytes: total_expected,
    });

    // Fetch and verify signed manifest before downloading the binary.
    let manifest_bytes = transport
        .download_bytes(manifest_url, cancel, &mut |_, _| {})
        .map_err(|e| match e {
            UpdateError::Cancelled => InstallError::Cancelled,
            other => InstallError::Transport(other),
        })?;
    let signed: SignedManifest = serde_json::from_slice(&manifest_bytes).map_err(|e| {
        InstallError::InvalidSignature(format!("malformed signed manifest JSON: {e}"))
    })?;
    verifier.verify(&signed.manifest, &signed.signature)?;

    let now = now_s.unwrap_or_else(now_unix_s);
    if now >= signed.manifest.expires_at_unix_s {
        return Err(InstallError::ExpiredManifest);
    }
    if signed.manifest.version != consent.consented_version {
        return Err(InstallError::ConsentMismatch {
            expected: consent.consented_version.clone(),
            actual: signed.manifest.version.clone(),
        });
    }
    if signed.manifest.target != target.slug() {
        return Err(InstallError::TargetMismatch {
            expected: target.slug(),
            actual: signed.manifest.target.clone(),
        });
    }
    if signed.manifest.asset_name != offer.asset_name {
        return Err(InstallError::TargetMismatch {
            expected: offer.asset_name.clone(),
            actual: signed.manifest.asset_name.clone(),
        });
    }

    // Download binary with live progress reporting and cooperative cancellation.
    let expected_size = signed.manifest.size_bytes;
    let payload = transport
        .download_bytes(&offer.asset_url, cancel, &mut |dl, tot| {
            on_progress(UpdateInstallProgress {
                phase: UpdateInstallPhase::Downloading,
                downloaded_bytes: dl,
                total_bytes: tot.unwrap_or(expected_size).max(1),
            });
        })
        .map_err(|e| match e {
            UpdateError::Cancelled => InstallError::Cancelled,
            other => InstallError::Transport(other),
        })?;

    if cancel.is_cancelled() {
        return Err(InstallError::Cancelled);
    }

    // Verify exact byte count and BLAKE3 digest BEFORE touching the install directory!
    on_progress(UpdateInstallProgress {
        phase: UpdateInstallPhase::Verifying,
        downloaded_bytes: payload.len() as u64,
        total_bytes: expected_size.max(1),
    });
    if payload.len() as u64 != expected_size {
        return Err(InstallError::SizeMismatch {
            expected: expected_size,
            actual: payload.len() as u64,
        });
    }
    let actual_digest = blake3::hash(&payload).to_hex().to_string();
    if !actual_digest.eq_ignore_ascii_case(&signed.manifest.blake3_hex) {
        return Err(InstallError::DigestMismatch {
            expected: signed.manifest.blake3_hex.clone(),
            actual: actual_digest,
        });
    }

    // Recheck busy jobs and cancellation right before touching disk.
    if cancel.is_cancelled() {
        return Err(InstallError::Cancelled);
    }
    check_no_busy_jobs(data_dir, registry)?;

    on_progress(UpdateInstallProgress {
        phase: UpdateInstallPhase::Staging,
        downloaded_bytes: expected_size,
        total_bytes: expected_size.max(1),
    });

    let exe_dir = exe_path
        .parent()
        .ok_or_else(|| InstallError::Io("executable has no parent directory".into()))?;
    let exe_name = exe_path
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or_else(|| InstallError::Io("invalid executable filename".into()))?;
    let staged_path = exe_dir.join(format!(
        "{UPDATE_STAGING_PREFIX}{}-{}-{}.staged",
        signed.manifest.version,
        std::process::id(),
        now
    ));
    let backup_path = exe_dir.join(format!("{exe_name}.update-bak"));

    // Write staged file beside executable; fail cleanly on read-only install directory.
    let mut staged_file = File::create(&staged_path).map_err(|e| classify_write_err(e, exe_dir))?;
    if let Err(e) = staged_file
        .write_all(&payload)
        .and_then(|()| staged_file.sync_all())
    {
        let _ = fs::remove_file(&staged_path);
        return Err(classify_write_err(e, exe_dir));
    }
    drop(staged_file);

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(&staged_path, fs::Permissions::from_mode(0o755));
    }

    if cancel.is_cancelled() {
        let _ = fs::remove_file(&staged_path);
        return Err(InstallError::Cancelled);
    }

    // Remove any stale backup file from an older upgrade.
    if backup_path.exists() {
        let _ = fs::remove_file(&backup_path);
    }

    // Swap current executable -> backup, then staged -> executable.
    if let Err(e) = fs::rename(exe_path, &backup_path) {
        let _ = fs::remove_file(&staged_path);
        return Err(classify_write_err(e, exe_dir));
    }
    if let Err(e) = fs::rename(&staged_path, exe_path) {
        // Immediately restore backup if moving staged file into place fails.
        let _ = fs::rename(&backup_path, exe_path);
        let _ = fs::remove_file(&staged_path);
        return Err(classify_write_err(e, exe_dir));
    }

    // Verify new executable starts cleanly; roll back automatically on failure!
    on_progress(UpdateInstallProgress {
        phase: UpdateInstallPhase::Restarting,
        downloaded_bytes: expected_size,
        total_bytes: expected_size.max(1),
    });
    if let Err(reason) = restart.verify_and_restart(exe_path, &signed.manifest.version) {
        let _ = fs::remove_file(exe_path);
        let _ = fs::rename(&backup_path, exe_path);
        return Err(InstallError::RestartFailedRolledBack { reason });
    }

    Ok(InstallOutcome {
        installed_version: signed.manifest.version,
        exe_path: exe_path.to_path_buf(),
        backup_path,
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
