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
    InstallError, ManifestAsset, PlanStore, PortableState, Profile, ProfileStore, ReleaseAsset,
    ReleaseOffer, ReleaseTarget, ReleaseTransport, RestartRunner, SyncMode, TransferTracker,
    UpdateConsent, UpdateError, UpdateInstallPhase, cleanup_update_artifacts, cli_beside,
    install_verified_release,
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

const NEW_CLI: &[u8] = b"UPGRADED-CLI-VERIFIED";

/// Checks the bytes on disk. Can report that one of the two files will not start.
struct MockRestart {
    should_fail: AtomicBool,
    cli_only: bool,
    expected_bytes: Vec<u8>,
}

impl RestartRunner for MockRestart {
    fn verify_and_restart(
        &self,
        installed_exe: &Path,
        _expected_version: &str,
    ) -> Result<(), String> {
        let on_disk = fs::read(installed_exe).map_err(|e| e.to_string())?;
        let is_cli = installed_exe == cli_beside(installed_exe);
        let expected = if is_cli {
            NEW_CLI
        } else {
            &self.expected_bytes
        };
        if on_disk != expected {
            return Err("staged bytes did not match expected payload".into());
        }
        if self.cli_only != is_cli {
            return Ok(());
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
    let name = format!("cleansync-{version}-{}", target.expected_asset_suffix());
    let cli_name = format!("cleansync-cli-{version}-{}", target.expected_asset_suffix());
    let manifest_bytes = verifier.sign_payload_json(
        version,
        target,
        ManifestAsset::new(&name, payload),
        ManifestAsset::new(&cli_name, NEW_CLI),
        1_700_000_000,
        expires_at,
    );
    let offer = ReleaseOffer {
        version: version.into(),
        current_version: "1.0.0".into(),
        release_notes_url: "https://example.invalid/notes".into(),
        desktop: ReleaseAsset {
            name,
            url: "mem://asset".into(),
            size: payload.len() as u64,
        },
        cli: ReleaseAsset {
            name: cli_name,
            url: "mem://cli".into(),
            size: NEW_CLI.len() as u64,
        },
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
    state.save_general_settings(false, false, true).unwrap();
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
    let cli_path = cli_beside(&exe_path);
    fs::write(&cli_path, b"ORIGINAL-CLI").unwrap();

    let verifier = test_verifier();
    let target = ReleaseTarget::current();
    let (offer, manifest_bytes) =
        make_signed_fixture(&verifier, "1.1.0", target, &new_bytes, 1_800_000_000);
    let consent = UpdateConsent::to(&offer);
    let mut files = HashMap::new();
    files.insert("mem://manifest".into(), manifest_bytes);
    files.insert("mem://asset".into(), new_bytes.clone());
    files.insert("mem://cli".into(), NEW_CLI.to_vec());
    let transport = MemoryTransport {
        files,
        cancel_on_download: None,
    };

    // 1. If either file will not start, both go back, and settings & profiles survive!
    let cancel = CancellationToken::default();
    for (cli_only, had_cli) in [(false, true), (true, true), (false, false)] {
        if !had_cli {
            fs::remove_file(&cli_path).unwrap();
        }
        let failing_restart = MockRestart {
            should_fail: AtomicBool::new(true),
            cli_only,
            expected_bytes: new_bytes.clone(),
        };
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
        assert_eq!(cli_path.exists(), had_cli);
        if had_cli {
            assert_eq!(fs::read(&cli_path).unwrap(), b"ORIGINAL-CLI");
        }
        let left = fs::read_dir(&install_dir).unwrap().count();
        assert_eq!(left, 1 + usize::from(had_cli), "no staged files or backups");
    }
    fs::write(&cli_path, b"ORIGINAL-CLI").unwrap();

    // 2. Successful verified install replaces binary and reports all phases.
    let ok_restart = MockRestart {
        should_fail: AtomicBool::new(false),
        cli_only: false,
        expected_bytes: new_bytes.clone(),
    };
    let mut phases = Vec::new();
    let mut downloaded = Vec::new();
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
        |p| {
            phases.push(p.phase);
            downloaded.push(p.downloaded_bytes);
            assert!(p.downloaded_bytes <= p.total_bytes);
        },
    )
    .unwrap();
    assert_eq!(outcome.installed_version, "1.1.0");
    assert_eq!(fs::read(&exe_path).unwrap(), new_bytes);
    assert_eq!(fs::read(&cli_path).unwrap(), NEW_CLI);
    assert!(downloaded.is_sorted(), "one total covers both downloads");
    assert!(phases.contains(&UpdateInstallPhase::Downloading));
    assert!(phases.contains(&UpdateInstallPhase::Verifying));
    assert!(phases.contains(&UpdateInstallPhase::Staging));
    assert!(phases.contains(&UpdateInstallPhase::Restarting));

    // Orphan backup cleanup removes .update-bak on next startup.
    assert_eq!(outcome.backup_paths.len(), 2);
    assert!(outcome.backup_paths.iter().all(|p| p.exists()));
    assert_eq!(cleanup_update_artifacts(&install_dir), 2);
    assert!(outcome.backup_paths.iter().all(|p| !p.exists()));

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
    let consent = UpdateConsent::to(&offer);
    let ok_restart = MockRestart {
        should_fail: AtomicBool::new(false),
        cli_only: false,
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
    files.insert("mem://cli".into(), NEW_CLI.to_vec());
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

    // A bad CLI download stops the update as well.
    let mut bad_files = files.clone();
    bad_files.insert("mem://cli".into(), b"SHORT".to_vec());
    assert!(matches!(
        install_verified_release(
            &data_dir,
            &exe_path,
            &offer,
            &consent,
            target,
            &MemoryTransport {
                files: bad_files,
                cancel_on_download: None,
            },
            &verifier,
            &ok_restart,
            None,
            Some(1_700_001_000),
            &cancel,
            |_| {},
        ),
        Err(InstallError::SizeMismatch { .. })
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
        version: "1.1.0".into(),
        ..consent.clone()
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
    let snap = TransferTracker::new("job_busy".into(), 1, 0, 100, 0).snapshot(0);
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
    assert_eq!(fs::read_dir(&install_dir).unwrap().count(), 1);
}
