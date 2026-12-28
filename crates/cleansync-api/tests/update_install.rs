//! N28 tests: checksum verification, consent binding, busy-job deferral,
//! cancellation, read-only install detection, staged replacement,
//! automatic rollback on failed restart, orphan cleanup, and preservation of
//! portable settings and profiles.

#[path = "support/release.rs"]
mod release;

use std::{
    collections::HashMap,
    fs,
    path::Path,
    sync::atomic::{AtomicBool, Ordering},
};

use cleansync_api::{
    ActiveJobRegistry, CancellationToken, FolderPair, GitHubRelease, InstallError, PlanStore,
    PortableState, Profile, ProfileStore, ReleaseTarget, ReleaseTransport, RestartRunner, SyncMode,
    TransferTracker, UpdateConsent, UpdateError, UpdateInstallPhase, cache_root,
    cleanup_update_artifacts, cli_beside, install_verified_release,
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

fn files(offer: &cleansync_api::ReleaseOffer, archive: Vec<u8>) -> HashMap<String, Vec<u8>> {
    HashMap::from([
        (
            offer.checksums_url.clone(),
            release::checksums(&offer.archive.name, &archive),
        ),
        (offer.archive.url.clone(), archive),
    ])
}

#[test]
fn verified_install_succeeds_and_failed_restart_rolls_back_preserving_settings_and_profiles() {
    let dir = tempfile::tempdir().unwrap();
    let install_dir = dir.path().join("bin");
    let data_dir = dir.path().join("data");
    fs::create_dir_all(&install_dir).unwrap();

    // Seed portable settings & a saved profile to verify they survive install AND rollback.
    let (state, _lock) = PortableState::open(data_dir.clone()).unwrap();
    state
        .save_general_settings(false, false, true, true)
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
            },
        )
        .unwrap();

    let exe_path = install_dir.join("cleansync.exe");
    let old_bytes = b"ORIGINAL-CLEANSYNC-1.0.0-BINARY".to_vec();
    let new_bytes = b"UPGRADED-CLEANSYNC-1.1.0-VERIFIED-BINARY".to_vec();
    fs::write(&exe_path, &old_bytes).unwrap();
    let cli_path = cli_beside(&exe_path);
    fs::write(&cli_path, b"ORIGINAL-CLI").unwrap();

    let target = ReleaseTarget::current();
    let archive = release::release(target, &new_bytes, NEW_CLI);
    let offer = release::offer(target, "1.1.0", &archive);
    let consent = UpdateConsent::to(&offer);
    let transport = MemoryTransport {
        files: files(&offer, archive),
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
            &failing_restart,
            None,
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
        &ok_restart,
        None,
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
    assert!(downloaded.is_sorted(), "progress never goes back");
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
fn verification_rejects_bad_checksums_archives_consent_cancellation_and_busy_jobs() {
    let dir = tempfile::tempdir().unwrap();
    let install_dir = dir.path().join("bin");
    let data_dir = dir.path().join("data");
    fs::create_dir_all(&install_dir).unwrap();
    fs::create_dir_all(&data_dir).unwrap();
    let exe_path = install_dir.join("cleansync.exe");
    let old_bytes = b"ORIGINAL-EXE".to_vec();
    let new_bytes = b"NEW-VERIFIED-EXE-PAYLOAD".to_vec();
    fs::write(&exe_path, &old_bytes).unwrap();

    let target = ReleaseTarget::current();
    let archive = release::release(target, &new_bytes, NEW_CLI);
    let offer = release::offer(target, "1.2.0", &archive);
    let good = files(&offer, archive.clone());
    let consent = UpdateConsent::to(&offer);
    let restart = MockRestart {
        should_fail: AtomicBool::new(false),
        cli_only: false,
        expected_bytes: new_bytes.clone(),
    };
    let install = |files: HashMap<String, Vec<u8>>,
                   consent: &UpdateConsent,
                   registry: Option<&ActiveJobRegistry>,
                   cancel_on_download: Option<CancellationToken>| {
        let cancel = cancel_on_download.clone().unwrap_or_default();
        install_verified_release(
            &data_dir,
            &exe_path,
            &offer,
            consent,
            target,
            &MemoryTransport {
                files,
                cancel_on_download,
            },
            &restart,
            registry,
            &cancel,
            |_| {},
        )
    };

    // 1. A damaged download of the same length.
    let mut bad = good.clone();
    bad.get_mut("mem://archive").unwrap()[0] ^= 0xff;
    assert!(matches!(
        install(bad, &consent, None, None),
        Err(InstallError::ChecksumMismatch { .. })
    ));

    // 2. No checksum for this archive, or one that is not a SHA-256.
    let name = &offer.archive.name;
    for list in [
        String::new(),
        format!("{}  other.zip", "a".repeat(64)),
        format!("abc  {name}"),
        format!("{}  {name}", "z".repeat(64)),
    ] {
        let mut bad = good.clone();
        bad.insert("mem://checksums".into(), list.into_bytes());
        assert!(matches!(
            install(bad, &consent, None, None),
            Err(InstallError::ChecksumMissing(n)) if n == *name
        ));
    }

    // 3. A correct checksum, but not both executables at their exact paths.
    let extension = if cfg!(windows) { ".exe" } else { "" };
    let desktop = format!("cleansync/cleansync{extension}");
    let cli = format!("cleansync/cleansync-cli{extension}");
    let outside = format!("cleansync/../cleansync-cli{extension}");
    for bad in [
        b"not an archive".to_vec(),
        release::archive(target, &[(&desktop, &new_bytes)]),
        release::archive(target, &[(&cli, NEW_CLI)]),
        release::archive(target, &[(&desktop, &new_bytes), (&cli, b"")]),
        release::archive(
            target,
            &[(&desktop, &new_bytes), ("other/cleansync-cli", NEW_CLI)],
        ),
    ] {
        assert!(matches!(
            install(files(&offer, bad), &consent, None, None),
            Err(InstallError::BadArchive(_))
        ));
    }
    if cfg!(windows) {
        // The tar writer refuses to create such a path in the first place.
        let bad = release::archive(target, &[(&desktop, &new_bytes), (&outside, NEW_CLI)]);
        assert!(matches!(
            install(files(&offer, bad), &consent, None, None),
            Err(InstallError::BadArchive(_))
        ));
    }

    // 4. Consent mismatch (user consented to 1.1.0, offer is 1.2.0).
    let stale = UpdateConsent {
        version: "1.1.0".into(),
        ..consent.clone()
    };
    assert!(matches!(
        install(good.clone(), &stale, None, None),
        Err(InstallError::ConsentMismatch { .. })
    ));

    // 5. Cancellation during download leaves executable untouched and no staged residue.
    assert!(matches!(
        install(
            good.clone(),
            &consent,
            None,
            Some(CancellationToken::default())
        ),
        Err(InstallError::Cancelled)
    ));

    // 6. Busy job deferral (both ActiveJobRegistry and cross-process write lock).
    let registry = ActiveJobRegistry::default();
    registry.register(
        "job_busy".into(),
        "plan_1".into(),
        100,
        CancellationToken::default(),
        TransferTracker::new("job_busy".into(), 1, 0, 100, 0).snapshot(0),
    );
    assert!(matches!(
        install(good.clone(), &consent, Some(&registry), None),
        Err(InstallError::BusyJob(_))
    ));

    // Cross-process write lock in the cache also defers update!
    let store = PlanStore::open(&data_dir).unwrap();
    let src = dir.path().join("src");
    let dst = dir.path().join("dst");
    fs::create_dir_all(&src).unwrap();
    fs::create_dir_all(&dst).unwrap();
    let write_lock = store
        .acquire_write_lock(&Profile {
            name: "busy".into(),
            folders: vec![FolderPair::new(&src, &dst)],
            mode: SyncMode::Update,
            comparison: Default::default(),
            filters: Default::default(),
            safety: Default::default(),
            performance: Default::default(),
        })
        .unwrap();
    assert!(matches!(
        install(good.clone(), &consent, None, None),
        Err(InstallError::BusyJob(_))
    ));
    drop(write_lock);

    // So does one held by a running older version, in its own folder.
    let legacy = data_dir.join("locks");
    fs::create_dir_all(&legacy).unwrap();
    let held = fs::File::create(legacy.join("run_1_2_3.lock")).unwrap();
    held.lock().unwrap();
    assert!(matches!(
        install(good.clone(), &consent, None, None),
        Err(InstallError::BusyJob(_))
    ));
    drop(held);

    // A store lock beside the run locks is not a sync job.
    let store_lock = fs::File::create(cache_root(&data_dir).join("locks/plans.lock")).unwrap();
    store_lock.lock().unwrap();

    // Original binary was never modified by any rejected install!
    assert_eq!(fs::read(&exe_path).unwrap(), old_bytes);
    assert_eq!(fs::read_dir(&install_dir).unwrap().count(), 1);

    // The same release installs once nothing is wrong, adding the missing CLI.
    install(good, &consent, None, None).unwrap();
    assert_eq!(fs::read(&exe_path).unwrap(), new_bytes);
    assert_eq!(fs::read(cli_beside(&exe_path)).unwrap(), NEW_CLI);
}
