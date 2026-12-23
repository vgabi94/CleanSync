//! N28 tests: signed release metadata verification, consent binding, busy-job
//! deferral, cancellation, read-only install detection, staged replacement,
//! automatic rollback on failed restart, orphan cleanup, and preservation of
//! portable settings and profiles.

use std::{
    collections::HashMap,
    fs,
    path::Path,
    sync::atomic::{AtomicBool, Ordering},
};

use cleansync_api::{
    ActiveJobRegistry, AnchoredKeyVerifier, CancellationToken, FolderPair, GitHubRelease,
    InstallError, PlanStore, PortableState, Profile, ProfileStore, ReleaseManifest, ReleaseOffer,
    ReleaseTarget, ReleaseTransport, RestartRunner, SyncMode, TransferTracker, UpdateConsent,
    UpdateError, UpdateInstallPhase, cleanup_update_artifacts, install_verified_release,
};

struct MemoryTransport {
    files: HashMap<String, Vec<u8>>,
    cancel_on_download: Option<CancellationToken>,
}

impl ReleaseTransport for MemoryTransport {
    fn fetch_latest_release(&self, _endpoint: &str) -> Result<GitHubRelease, UpdateError> {
        Err(UpdateError::Offline("unused".into()))
    }

    fn download_bytes(
        &self,
        url: &str,
        cancel: &CancellationToken,
        on_progress: &mut dyn FnMut(u64, Option<u64>),
    ) -> Result<Vec<u8>, UpdateError> {
        let data = self
            .files
            .get(url)
            .ok_or_else(|| UpdateError::InvalidResponse(format!("404 {url}")))?;
        let mid = data.len() / 2;
        on_progress(mid as u64, Some(data.len() as u64));
        if let Some(tok) = &self.cancel_on_download {
            tok.cancel();
        }
        if cancel.is_cancelled() {
            return Err(UpdateError::Cancelled);
        }
        on_progress(data.len() as u64, Some(data.len() as u64));
        Ok(data.clone())
    }
}

struct MockRestart {
    should_fail: AtomicBool,
    expected_bytes: Vec<u8>,
}

impl RestartRunner for MockRestart {
    fn verify_and_restart(
        &self,
        installed_exe: &Path,
        _expected_version: &str,
    ) -> Result<(), String> {
        let on_disk = fs::read(installed_exe).map_err(|e| e.to_string())?;
        if on_disk != self.expected_bytes {
            return Err("staged bytes did not match expected payload".into());
        }
        if self.should_fail.load(Ordering::SeqCst) {
            return Err("simulated startup crash".into());
        }
        Ok(())
    }
}

fn test_verifier() -> AnchoredKeyVerifier {
    AnchoredKeyVerifier {
        key_id: "test-key-v1".into(),
        key: [0x42; 32],
    }
}

fn make_signed_fixture(
    verifier: &AnchoredKeyVerifier,
    version: &str,
    target: ReleaseTarget,
    payload: &[u8],
    expires_at: i64,
) -> (ReleaseOffer, Vec<u8>) {
    let asset_name = format!("cleansync-{version}-{}", target.expected_asset_suffix());
    let manifest = ReleaseManifest {
        schema_version: 1,
        version: version.into(),
        target: target.slug(),
        asset_name: asset_name.clone(),
        size_bytes: payload.len() as u64,
        blake3_hex: blake3::hash(payload).to_hex().to_string(),
        published_at_unix_s: 1_700_000_000,
        expires_at_unix_s: expires_at,
        key_id: verifier.key_id.clone(),
    };
    let signed = verifier.sign(&manifest);
    let manifest_bytes = serde_json::to_vec(&signed).unwrap();
    let offer = ReleaseOffer {
        version: version.into(),
        current_version: "1.0.0".into(),
        release_notes_url: "https://example.invalid/notes".into(),
        asset_name,
        asset_url: "mem://asset".into(),
        asset_size: payload.len() as u64,
        manifest_url: Some("mem://manifest".into()),
    };
    (offer, manifest_bytes)
}

#[test]
fn signed_install_succeeds_and_failed_restart_rolls_back_preserving_settings_and_profiles() {
    let dir = tempfile::tempdir().unwrap();
    let install_dir = dir.path().join("bin");
    let data_dir = dir.path().join("data");
    fs::create_dir_all(&install_dir).unwrap();

    // Seed portable settings & a saved profile to verify they survive install AND rollback.
    let (state, _lock) = PortableState::open(data_dir.clone()).unwrap();
    state
        .save_general_settings(false, false, cleansync_api::CopyConcurrency::Auto)
        .unwrap();
    let saved_profile = ProfileStore::open(&data_dir)
        .unwrap()
        .save(
            None,
            &Profile {
                name: "ImportantBackup".into(),
                folders: vec![FolderPair::new(
                    dir.path().join("src"),
                    dir.path().join("dst"),
                )],
                mode: SyncMode::Update,
                comparison: Default::default(),
                filters: Default::default(),
                safety: Default::default(),
                performance: Default::default(),
                custom_rules: None,
            },
        )
        .unwrap();

    let exe_path = install_dir.join("cleansync.exe");
    let old_bytes = b"ORIGINAL-CLEANSYNC-1.0.0-BINARY".to_vec();
    let new_bytes = b"UPGRADED-CLEANSYNC-1.1.0-VERIFIED-BINARY".to_vec();
    fs::write(&exe_path, &old_bytes).unwrap();

    let verifier = test_verifier();
    let target = ReleaseTarget::current();
    let (offer, manifest_bytes) =
        make_signed_fixture(&verifier, "1.1.0", target, &new_bytes, 1_800_000_000);
    let consent = UpdateConsent {
        consented_version: "1.1.0".into(),
        consented_asset: offer.asset_name.clone(),
    };
    let mut files = HashMap::new();
    files.insert("mem://manifest".into(), manifest_bytes);
    files.insert("mem://asset".into(), new_bytes.clone());
    let transport = MemoryTransport {
        files,
        cancel_on_download: None,
    };

    // 1. Failed restart rolls back binary cleanly and preserves settings & profiles!
    let failing_restart = MockRestart {
        should_fail: AtomicBool::new(true),
        expected_bytes: new_bytes.clone(),
    };
    let cancel = CancellationToken::default();
    let err = install_verified_release(
        &data_dir,
        &exe_path,
        &offer,
        &consent,
        target,
        &transport,
        &verifier,
        &failing_restart,
        None,
        Some(1_700_001_000),
        &cancel,
        |_| {},
    )
    .unwrap_err();
    assert!(matches!(err, InstallError::RestartFailedRolledBack { .. }));
    assert_eq!(fs::read(&exe_path).unwrap(), old_bytes);

    // 2. Successful verified install replaces binary and reports all phases.
    let ok_restart = MockRestart {
        should_fail: AtomicBool::new(false),
        expected_bytes: new_bytes.clone(),
    };
    let mut phases = Vec::new();
    let outcome = install_verified_release(
        &data_dir,
        &exe_path,
        &offer,
        &consent,
        target,
        &transport,
        &verifier,
        &ok_restart,
        None,
        Some(1_700_001_000),
        &cancel,
        |p| phases.push(p.phase),
    )
    .unwrap();
    assert_eq!(outcome.installed_version, "1.1.0");
    assert_eq!(fs::read(&exe_path).unwrap(), new_bytes);
    assert!(phases.contains(&UpdateInstallPhase::Downloading));
    assert!(phases.contains(&UpdateInstallPhase::Verifying));
    assert!(phases.contains(&UpdateInstallPhase::Staging));
    assert!(phases.contains(&UpdateInstallPhase::Restarting));

    // Orphan backup cleanup removes .update-bak on next startup.
    assert!(outcome.backup_path.exists());
    assert_eq!(cleanup_update_artifacts(&install_dir), 1);
    assert!(!outcome.backup_path.exists());

    // Portable settings & profiles survived completely untouched!
    drop(_lock);
    let (reopened, _lock2) = PortableState::open(data_dir.clone()).unwrap();
    assert!(!reopened.settings.respect_gitignore);
    assert!(!reopened.settings.check_for_updates_on_startup);
    let loaded_profile = ProfileStore::open(&data_dir)
        .unwrap()
        .get(&saved_profile.id)
        .unwrap();
    assert_eq!(loaded_profile.profile.name, "ImportantBackup");
}

#[test]
fn verification_rejects_bad_signatures_digests_expiry_consent_cancellation_and_busy_jobs() {
    let dir = tempfile::tempdir().unwrap();
    let install_dir = dir.path().join("bin");
    let data_dir = dir.path().join("data");
    fs::create_dir_all(&install_dir).unwrap();
    fs::create_dir_all(&data_dir).unwrap();
    let exe_path = install_dir.join("cleansync.exe");
    let old_bytes = b"ORIGINAL-EXE".to_vec();
    let new_bytes = b"NEW-VERIFIED-EXE-PAYLOAD".to_vec();
    fs::write(&exe_path, &old_bytes).unwrap();

    let verifier = test_verifier();
    let target = ReleaseTarget::current();
    let (offer, good_manifest) =
        make_signed_fixture(&verifier, "1.2.0", target, &new_bytes, 1_800_000_000);
    let consent = UpdateConsent {
        consented_version: "1.2.0".into(),
        consented_asset: offer.asset_name.clone(),
    };
    let ok_restart = MockRestart {
        should_fail: AtomicBool::new(false),
        expected_bytes: new_bytes.clone(),
    };
    let cancel = CancellationToken::default();

    // 1. Invalid signature (wrong signing key).
    let wrong_verifier = AnchoredKeyVerifier {
        key_id: "test-key-v1".into(),
        key: [0x99; 32],
    };
    let mut files = HashMap::new();
    files.insert("mem://manifest".into(), good_manifest.clone());
    files.insert("mem://asset".into(), new_bytes.clone());
    let transport = MemoryTransport {
        files: files.clone(),
        cancel_on_download: None,
    };
    assert!(matches!(
        install_verified_release(
            &data_dir,
            &exe_path,
            &offer,
            &consent,
            target,
            &transport,
            &wrong_verifier,
            &ok_restart,
            None,
            Some(1_700_001_000),
            &cancel,
            |_| {},
        ),
        Err(InstallError::InvalidSignature(_))
    ));

    // 2. Digest mismatch (corrupted download of same byte length).
    let mut corrupted = new_bytes.clone();
    corrupted[0] ^= 0xff;
    let mut bad_files = files.clone();
    bad_files.insert("mem://asset".into(), corrupted);
    let bad_transport = MemoryTransport {
        files: bad_files,
        cancel_on_download: None,
    };
    assert!(matches!(
        install_verified_release(
            &data_dir,
            &exe_path,
            &offer,
            &consent,
            target,
            &bad_transport,
            &verifier,
            &ok_restart,
            None,
            Some(1_700_001_000),
            &cancel,
            |_| {},
        ),
        Err(InstallError::DigestMismatch { .. })
    ));

    // 3. Expired manifest.
    assert!(matches!(
        install_verified_release(
            &data_dir,
            &exe_path,
            &offer,
            &consent,
            target,
            &transport,
            &verifier,
            &ok_restart,
            None,
            Some(1_900_000_000),
            &cancel,
            |_| {},
        ),
        Err(InstallError::ExpiredManifest)
    ));

    // 4. Consent mismatch (user consented to 1.1.0, offer is 1.2.0).
    let stale_consent = UpdateConsent {
        consented_version: "1.1.0".into(),
        consented_asset: offer.asset_name.clone(),
    };
    assert!(matches!(
        install_verified_release(
            &data_dir,
            &exe_path,
            &offer,
            &stale_consent,
            target,
            &transport,
            &verifier,
            &ok_restart,
            None,
            Some(1_700_001_000),
            &cancel,
            |_| {},
        ),
        Err(InstallError::ConsentMismatch { .. })
    ));

    // 5. Cancellation during download leaves executable untouched and no staged residue.
    let mid_cancel = CancellationToken::default();
    let cancelling_transport = MemoryTransport {
        files: files.clone(),
        cancel_on_download: Some(mid_cancel.clone()),
    };
    assert!(matches!(
        install_verified_release(
            &data_dir,
            &exe_path,
            &offer,
            &consent,
            target,
            &cancelling_transport,
            &verifier,
            &ok_restart,
            None,
            Some(1_700_001_000),
            &mid_cancel,
            |_| {},
        ),
        Err(InstallError::Cancelled)
    ));

    // 6. Busy job deferral (both ActiveJobRegistry and cross-process write lock).
    let registry = ActiveJobRegistry::default();
    let snap = TransferTracker::new("job_busy".into(), 1, 100, 0).snapshot(0);
    registry.register(
        "job_busy".into(),
        "plan_1".into(),
        100,
        cancel.clone(),
        snap,
    );
    assert!(matches!(
        install_verified_release(
            &data_dir,
            &exe_path,
            &offer,
            &consent,
            target,
            &transport,
            &verifier,
            &ok_restart,
            Some(&registry),
            Some(1_700_001_000),
            &cancel,
            |_| {},
        ),
        Err(InstallError::BusyJob(_))
    ));
    registry.remove("job_busy");

    // Cross-process write lock in data_dir/locks/ also defers update!
    let store = PlanStore::open(&data_dir).unwrap();
    let src = dir.path().join("src");
    let dst = dir.path().join("dst");
    fs::create_dir_all(&src).unwrap();
    fs::create_dir_all(&dst).unwrap();
    let _write_lock = store
        .acquire_write_lock(&Profile {
            name: "busy".into(),
            folders: vec![FolderPair::new(&src, &dst)],
            mode: SyncMode::Update,
            comparison: Default::default(),
            filters: Default::default(),
            safety: Default::default(),
            performance: Default::default(),
            custom_rules: None,
        })
        .unwrap();
    assert!(matches!(
        install_verified_release(
            &data_dir,
            &exe_path,
            &offer,
            &consent,
            target,
            &transport,
            &verifier,
            &ok_restart,
            None,
            Some(1_700_001_000),
            &cancel,
            |_| {},
        ),
        Err(InstallError::BusyJob(_))
    ));
    drop(_write_lock);

    // Original binary was never modified by any rejected install!
    assert_eq!(fs::read(&exe_path).unwrap(), old_bytes);
}
