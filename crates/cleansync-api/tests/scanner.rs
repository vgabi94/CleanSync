use std::{
    fs,
    path::{Path, PathBuf},
};

use cleansync_api::{
    CancellationToken, EntryKind, ErrorCode, Exclusion, FilterOptions, FolderPair, Profile,
    RunRequest, ScanEntry, ScanOutcome, ScanReport, Side, SyncMode,
};

fn request() -> RunRequest {
    let mut profile =
        Profile::from_toml(include_str!("../../../fixtures/two-pair-profile.toml")).unwrap();
    profile.folders = vec![FolderPair::new("source", "target")];
    profile.filters = Default::default();
    RunRequest {
        profile,
        excluded_pairs: Default::default(),
    }
}

fn file(base: &Path, path: impl AsRef<Path>, data: &str) {
    let path = base.join(path);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, data).unwrap();
}

fn scan(run: RunRequest, base: &Path) -> ScanReport {
    run.scan(base, &Default::default(), &Default::default(), |_| {})
        .unwrap()
}

fn row(report: &ScanReport, path: impl AsRef<Path>) -> &ScanEntry {
    report.pairs()[0]
        .entries
        .iter()
        .find(|row| row.key.relative_path.as_path() == path.as_ref())
        .unwrap()
}

#[test]
fn scans_selected_pairs_in_order_without_creating_missing_targets() {
    let tree = tempfile::tempdir().unwrap();
    let base = tree.path();
    file(base, "sentinel", "outside");
    file(base, "source/docs/report.txt", "first");
    file(base, "target/docs/report.txt", "old");
    file(base, "other/docs/report.txt", "second");
    file(base, "offline", "not a directory");
    let mut run = request();
    let offline = FolderPair::new("offline", "unavailable");
    run.excluded_pairs.insert(offline.id);
    run.profile
        .folders
        .extend([offline.clone(), FolderPair::new("other", "absent/target")]);
    let report = scan(run.clone(), base);
    let complete = report.require_complete().unwrap();
    assert_eq!(complete.report().profile().folders.len(), 2);
    assert_eq!(report.progress().pairs_finished, 2);
    assert_eq!(report.progress().entries_seen, 6);
    for (pair, original) in report.pairs().iter().zip([0, 2]) {
        assert_eq!(pair.pair_id, run.profile.folders[original].id);
        assert_eq!(pair.entries.len(), 2);
        let entry = &pair.entries[1];
        assert_eq!(entry.key.pair_id, pair.pair_id);
        assert_eq!(
            entry.key.relative_path.as_path(),
            Path::new("docs/report.txt")
        );
        let ScanOutcome::Present { state } = &entry.left else {
            panic!()
        };
        assert_eq!(state.kind, EntryKind::File);
        assert_eq!(state.size_bytes, if original == 0 { 5 } else { 6 });
        assert!(state.modified_unix_ns.is_some());
        assert_eq!(state.blake3, None);
        assert_eq!(pair.destination_exists, original == 0);
        assert_eq!(entry.right == ScanOutcome::Missing, original == 2);
    }
    assert!(!base.join("absent").exists());
    assert_eq!(fs::read(base.join("sentinel")).unwrap(), b"outside");
    assert_eq!(
        fs::read(base.join("target/docs/report.txt")).unwrap(),
        b"old"
    );
    run.excluded_pairs.clear();
    let error = run
        .scan(base, &Default::default(), &Default::default(), |_| {})
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::PathUnavailable);
    assert_eq!(error.location.unwrap().pair_id, offline.id);
}

#[test]
fn scanner_prunes_both_trees_and_counts_only_observed_entries() {
    let tree = tempfile::tempdir().unwrap();
    let base = tree.path();
    file(base, "source/.gitignore", "cache/\n*.tmp\n");
    file(base, "source/cache/.gitignore", "[z-a]");
    file(base, "source/cache/hidden", "");
    file(base, "source/a.tmp", "");
    file(base, "target/sub/cache/hidden", "");
    file(base, "target/b.tmp", "");
    file(base, "target/only.txt", "preserve");
    let report = scan(request(), base);
    report.require_complete().unwrap();
    assert_eq!(report.pairs()[0].entries.len(), 7);
    let totals = report.progress();
    assert_eq!(totals.entries_seen, 7);
    assert_eq!(totals.ignored_files, 2);
    assert_eq!(totals.pruned_directories, 2);
    assert!(
        matches!(&row(&report, "sub/cache").right, ScanOutcome::Excluded {
        exclusion: Exclusion::Rule { source, line, .. }
    } if source == &base.join("source/.gitignore") && line.get() == 1)
    );
    assert_eq!(row(&report, "only.txt").left, ScanOutcome::Missing);
    assert!(matches!(
        row(&report, "b.tmp").right,
        ScanOutcome::Excluded { .. }
    ));
    let off = request()
        .scan(
            base,
            &FilterOptions {
                respect_gitignore: Some(false),
                ..Default::default()
            },
            &Default::default(),
            |_| {},
        )
        .unwrap();
    off.require_complete().unwrap();
    assert_eq!(off.profile().filters.respect_gitignore, Some(false));
    assert!(matches!(
        row(&off, "sub/cache/hidden").right,
        ScanOutcome::Present { .. }
    ));
    assert_eq!(off.progress().pruned_directories, 0);
}

#[test]
fn protected_selection_is_explicit_and_never_opens_child_rules() {
    let tree = tempfile::tempdir().unwrap();
    let base = tree.path();
    fs::create_dir(base.join(".git")).unwrap();
    file(base, ".gitignore", "source/\n");
    file(base, "source/.gitignore", "[z-a]");
    file(base, "target/only.txt", "untouched");
    let report = scan(request(), base);
    assert!(report.pairs()[0].entries.is_empty());
    assert!(matches!(
        report.pairs()[0].root_exclusion,
        Some(Exclusion::Rule { .. })
    ));
    assert_eq!(report.progress().entries_seen, 0);
    assert_eq!(
        fs::read(base.join("target/only.txt")).unwrap(),
        b"untouched"
    );
}

#[test]
fn serial_and_parallel_scans_match_for_deep_unicode_and_wide_trees() {
    let tree = tempfile::tempdir().unwrap();
    let base = tree.path();
    let mut path = PathBuf::new();
    for _ in 0..28 {
        path.push("документы-2026");
    }
    path.push("夏🌲.txt");
    file(&base.join("source"), &path, "utf8");
    for i in 0..64 {
        file(base, format!("source/dir-{i}/src/test.txt"), "a");
        file(base, format!("target/dir-{i}/src/test.txt"), "b");
    }
    file(base, "source/conflict", "file");
    file(base, "target/conflict/child", "protected by conflict");
    let mut run = request();
    run.profile.mode = SyncMode::TwoWay;
    file(base, "target/.gitignore", "/dir-1/\n");
    let mut samples = Vec::new();
    let parallel = run
        .clone()
        .scan(base, &Default::default(), &Default::default(), |p| {
            samples.push(p)
        })
        .unwrap();
    run.profile.performance.parallel_scanning = false;
    let serial = scan(run, base);
    serial.require_complete().unwrap();
    parallel.require_complete().unwrap();
    let rows = &parallel.pairs()[0].entries;
    assert_eq!(rows.len(), serial.pairs()[0].entries.len());
    for (a, b) in rows.iter().zip(&serial.pairs()[0].entries) {
        assert_eq!(a, b);
    }
    assert_eq!(parallel.progress(), serial.progress());
    assert_eq!(samples.last(), Some(&serial.progress()));
    assert!(
        samples
            .windows(2)
            .all(|p| p[0].entries_seen <= p[1].entries_seen)
    );
    assert_eq!(serial.progress().pruned_directories, 2);
    let entries = &serial.pairs()[0].entries;
    assert!(
        entries
            .windows(2)
            .all(|w| w[0].key.relative_path < w[1].key.relative_path)
    );
    assert!(matches!(
        row(&serial, path).left,
        ScanOutcome::Present { .. }
    ));
    let conflict = row(&serial, "conflict");
    assert!(
        matches!(&conflict.left, ScanOutcome::Present { state } if state.kind == EntryKind::File)
    );
    assert!(
        matches!(&conflict.right, ScanOutcome::Present { state } if state.kind == EntryKind::Directory)
    );
    assert!(
        !entries
            .iter()
            .any(|e| e.key.relative_path.as_path() == Path::new("conflict/child"))
    );
}

#[test]
fn cancelled_scans_never_return_planning_input() {
    let tree = tempfile::tempdir().unwrap();
    let base = tree.path();
    let cancelled = CancellationToken::default();
    cancelled.cancel();
    let before = request()
        .scan(base, &Default::default(), &cancelled, |_| panic!())
        .unwrap_err();
    assert_eq!(before.code, ErrorCode::Cancelled);
    for i in 0..320 {
        file(base, format!("source/{i}.bin"), "sample");
    }
    file(base, "target/only.txt", "preserve");
    for parallel in [false, true] {
        let mut run = request();
        run.profile.performance.parallel_scanning = parallel;
        let token = CancellationToken::default();
        let mut interrupted = false;
        let result = run.scan(base, &Default::default(), &token, |p| {
            assert!(p.entries_seen > 0 && p.entries_seen < 321);
            interrupted = true;
            token.cancel();
        });
        assert!(interrupted);
        assert_eq!(result.unwrap_err().code, ErrorCode::Cancelled);
    }
    assert_eq!(fs::read(base.join("target/only.txt")).unwrap(), b"preserve");
    scan(request(), base).require_complete().unwrap();
}

#[test]
fn cancellation_at_final_progress_discards_even_an_empty_source_scan() {
    let tree = tempfile::tempdir().unwrap();
    let base = tree.path();
    fs::create_dir(base.join("source")).unwrap();
    file(base, "target/only.txt", "keep");
    let token = CancellationToken::default();
    let result = request().scan(base, &Default::default(), &token, |p| {
        if p.pairs_finished == 1 {
            token.cancel();
        }
    });
    assert_eq!(result.unwrap_err().code, ErrorCode::Cancelled);
    assert_eq!(fs::read(base.join("target/only.txt")).unwrap(), b"keep");
}

#[test]
fn vanished_subtree_keeps_peer_entries_unknown_and_blocks_planning() {
    let tree = tempfile::tempdir().unwrap();
    let base = tree.path();
    file(base, "source/sub/file", "");
    file(base, "target/sub/only.txt", "keep");
    let mut run = request();
    run.profile.performance.parallel_scanning = false;
    let mut changed = false;
    let report = run
        .scan(base, &Default::default(), &Default::default(), |_| {
            if !changed {
                fs::rename(base.join("source/sub"), base.join("moved")).unwrap();
                changed = true;
            }
        })
        .unwrap();
    let error = report.require_complete().unwrap_err();
    assert_eq!(error.code, ErrorCode::PartialCompletion);
    let at = error.location.unwrap();
    assert_eq!(at.pair_id, report.pairs()[0].pair_id);
    assert_eq!(at.side, Some(Side::Left));
    assert_eq!(at.relative_path.unwrap().as_path(), Path::new("sub"));
    assert!(matches!(
        row(&report, "sub").left,
        ScanOutcome::Unreadable { .. }
    ));
    let child = row(&report, "sub/only.txt");
    assert_eq!(child.left, ScanOutcome::Unknown);
    assert!(matches!(child.right, ScanOutcome::Present { .. }));
    assert_eq!(fs::read(base.join("target/sub/only.txt")).unwrap(), b"keep");
}

#[test]
fn lost_roots_reject_the_whole_scan_before_publication() {
    for (name, side) in [("source", Side::Left), ("target", Side::Right)] {
        let tree = tempfile::tempdir().unwrap();
        let base = tree.path();
        file(base, "source/foo", "test");
        file(base, "target/bar", "test");
        let run = request();
        let id = run.profile.folders[0].id;
        let mut changed = false;
        let error = run
            .scan(base, &Default::default(), &Default::default(), |p| {
                if p.pairs_finished == 1 && !changed {
                    fs::rename(base.join(name), base.join("offline")).unwrap();
                    changed = true;
                }
            })
            .unwrap_err();
        assert_eq!(error.code, ErrorCode::PathUnavailable);
        let at = error.location.unwrap();
        assert_eq!(at.pair_id, id);
        assert_eq!(at.side, Some(side));
    }
}

#[test]
fn invalid_nested_rules_block_completion_without_losing_siblings() {
    let tree = tempfile::tempdir().unwrap();
    let base = tree.path();
    file(base, "source/broken/.gitignore", "[z-a]");
    file(base, "target/broken/keep", "preserve");
    file(base, "source/ok/sub", "data");
    let report = scan(request(), base);
    assert!(report.require_complete().is_err());
    let errors = &report.pairs()[0].errors;
    assert_eq!(errors.len(), 1);
    assert!(errors[0].message.contains(".gitignore line 1"));
    assert_eq!(errors[0].location.as_ref().unwrap().side, Some(Side::Left));
    assert!(matches!(
        row(&report, "broken").right,
        ScanOutcome::Present { .. }
    ));
    assert!(matches!(
        row(&report, "broken").left,
        ScanOutcome::Unreadable { .. }
    ));
    assert_eq!(row(&report, "ok/sub").right, ScanOutcome::Missing);
    assert_eq!(report.pairs()[0].entries.len(), 3);
}

#[test]
fn two_way_rule_errors_identify_the_destination() {
    let tree = tempfile::tempdir().unwrap();
    let base = tree.path();
    file(base, "source/docs/readme", "ok");
    file(base, "target/docs/.gitignore", "[z-a]");
    let mut run = request();
    run.profile.mode = SyncMode::TwoWay;
    let report = scan(run.clone(), base);
    let at = report.require_complete().unwrap_err().location.unwrap();
    assert_eq!(at.pair_id, run.profile.folders[0].id);
    assert_eq!(at.side, Some(Side::Right));
    assert_eq!(at.relative_path.unwrap().as_path(), Path::new("docs"));
    assert!(matches!(
        row(&report, "docs").left,
        ScanOutcome::Present { .. }
    ));
    assert!(matches!(
        row(&report, "docs").right,
        ScanOutcome::Unreadable { .. }
    ));
    file(base, "target/.gitignore", "[z-a]");
    let error = run
        .scan(base, &Default::default(), &Default::default(), |_| {})
        .unwrap_err();
    let at = error.location.unwrap();
    assert_eq!(at.side, Some(Side::Right));
    assert_eq!(at.relative_path, None);
}

#[test]
fn directory_links_and_loops_are_skipped_even_with_filtering_off() {
    let tree = tempfile::tempdir().unwrap();
    let base = tree.path();
    file(base, "source/ordinary", "ok");
    file(base, "outside/secret", "sentinel");
    for (name, destination) in [("loop", "source"), ("alias", "outside")] {
        #[cfg(unix)]
        std::os::unix::fs::symlink(base.join(destination), base.join("source").join(name)).unwrap();
        #[cfg(windows)]
        {
            let result = std::process::Command::new("cmd.exe")
                .current_dir(base)
                .args([
                    "/d",
                    "/c",
                    "mklink",
                    "/J",
                    &format!("source\\{name}"),
                    destination,
                ])
                .output()
                .unwrap();
            assert!(result.status.success(), "{result:?}");
        }
    }
    let mut run = request();
    run.profile.filters.respect_gitignore = Some(false);
    let report = scan(run.clone(), base);
    report.require_complete().unwrap();
    assert_eq!(report.progress().skipped_links, 2);
    assert_eq!(report.pairs()[0].entries.len(), 3);
    for link in ["loop", "alias"] {
        assert_eq!(
            row(&report, link).left,
            ScanOutcome::Excluded {
                exclusion: Exclusion::Link
            }
        );
    }
    run.profile.folders[0].left = "source/alias".into();
    let error = run
        .scan(base, &Default::default(), &Default::default(), |_| {})
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::SafetyCheckFailed);
    assert_eq!(fs::read(base.join("outside/secret")).unwrap(), b"sentinel");
}

#[cfg(unix)]
#[test]
fn unrepresentable_names_and_special_files_fail_closed() {
    use std::{
        ffi::OsString,
        os::unix::{ffi::OsStringExt, net::UnixListener},
    };
    let tree = tempfile::tempdir().unwrap();
    let base = tree.path();
    file(base, "source/a\\b", "");
    // macOS refuses to create names that are not UTF-8.
    let mut unreadable = 2;
    if !cfg!(target_os = "macos") {
        file(&base.join("source"), OsString::from_vec(vec![0xff]), "");
        unreadable += 1;
    }
    file(base, "target/only", "keep");
    let _socket = UnixListener::bind(base.join("source/socket")).unwrap();
    let report = scan(request(), base);
    assert_eq!(report.pairs()[0].errors.len(), unreadable);
    assert!(report.require_complete().is_err());
    assert_eq!(row(&report, "only").left, ScanOutcome::Unknown);
    assert!(matches!(
        row(&report, "socket").left,
        ScanOutcome::Unreadable { .. }
    ));
}

#[cfg(windows)]
#[test]
fn locked_rule_file_prevents_destructive_planning() {
    use std::os::windows::fs::OpenOptionsExt;
    let tree = tempfile::tempdir().unwrap();
    let base = tree.path();
    file(base, "source/private/.gitignore", "*.bin");
    file(base, "target/private/data.bin", "keep");
    let _lock = fs::OpenOptions::new()
        .read(true)
        .share_mode(0)
        .open(base.join("source/private/.gitignore"))
        .unwrap();
    let report = scan(request(), base);
    assert_eq!(
        report.require_complete().unwrap_err().code,
        ErrorCode::PartialCompletion
    );
    assert_eq!(report.pairs()[0].entries.len(), 1);
    assert!(matches!(
        row(&report, "private").left,
        ScanOutcome::Unreadable { .. }
    ));
}
