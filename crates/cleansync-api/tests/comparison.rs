use std::{
    collections::BTreeMap,
    fs::{self, File},
    num::NonZeroU64,
    path::{Path, PathBuf},
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use Comparison::*;
use Difference::*;
use cleansync_api::{
    CancellationToken, CompareOptions, Comparison, ComparisonReport, ConflictReason, Difference,
    ErrorCode, FolderPair, Profile, RunRequest, ScanEntry, ScanOutcome, ScanReport, Side,
};

const METHODS: [Comparison; 4] = [TimeAndSize, SizeOnly, Blake3, ByteByByte];

fn request(method: Comparison) -> RunRequest {
    let mut profile =
        Profile::from_toml(include_str!("../../../fixtures/two-pair-profile.toml")).unwrap();
    profile.folders = vec![FolderPair::new("source", "target")];
    profile.filters = Default::default();
    profile.comparison = method;
    RunRequest {
        profile,
        excluded_pairs: Default::default(),
    }
}

fn file(base: &Path, path: &str, data: impl AsRef<[u8]>, seconds: u64) {
    let path = base.join(path);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    let mut f = File::create(path).unwrap();
    std::io::Write::write_all(&mut f, data.as_ref()).unwrap();
    f.set_modified(UNIX_EPOCH + Duration::from_secs(1_700_000_000 + seconds))
        .unwrap();
}

fn scan(base: &Path, method: Comparison) -> ScanReport {
    request(method)
        .scan(base, &Default::default(), &Default::default(), |_| {})
        .unwrap()
}

fn compare(scan: ScanReport) -> ComparisonReport {
    scan.compare(Default::default(), &Default::default(), |_| {})
        .unwrap()
}

fn row<'a>(report: &'a ComparisonReport, name: &str) -> (&'a ScanEntry, Difference) {
    report
        .rows()
        .find(|(row, _)| row.key.relative_path.as_path() == Path::new(name))
        .unwrap()
}

fn hash(outcome: &ScanOutcome) -> Option<&str> {
    let ScanOutcome::Present { state } = outcome else {
        panic!("expected present file")
    };
    state.blake3.as_deref()
}

fn snapshot(base: &Path) -> BTreeMap<PathBuf, (SystemTime, Option<Vec<u8>>)> {
    let mut dirs = vec![base.to_owned()];
    let mut result = BTreeMap::new();
    while let Some(dir) = dirs.pop() {
        for entry in dir.read_dir().unwrap() {
            let path = entry.unwrap().path();
            let meta = path.symlink_metadata().unwrap();
            let contents = if meta.is_dir() {
                dirs.push(path.clone());
                None
            } else {
                Some(fs::read(&path).unwrap())
            };
            result.insert(path, (meta.modified().unwrap(), contents));
        }
    }
    result
}

#[test]
fn four_methods_distinguish_contents_sizes_and_times_without_writes() {
    let tree = tempfile::tempdir().unwrap();
    let base = tree.path();
    file(base, "source/sub/same", "same", 0);
    file(base, "target/sub/same", "same", 0);
    file(base, "source/content", "abc", 0);
    file(base, "target/content", "xyz", 0);
    file(base, "source/time", "abc", 4);
    file(base, "target/time", "abc", 0);
    file(base, "source/size", "a", 0);
    file(base, "target/size", "longer", 2);
    file(base, "source/local", "new", 0);
    file(base, "target/remote", "keep", 0);
    file(base, "source/.gitignore", "*.tmp\ncache/\n", 0);
    file(base, "source/private.tmp", "private", 0);
    file(base, "target/private.tmp", "hidden!", 0);
    file(base, "target/cache/preserved", "untouched", 0);
    file(base, "sentinel", "outside", 0);
    let before = snapshot(base);
    for method in METHODS {
        let report = compare(scan(base, method));
        report.scan().require_complete().unwrap();
        let content = matches!(method, Blake3 | ByteByByte);
        assert_eq!(report.progress().bytes_read, if content { 20 } else { 0 });
        assert_eq!(report.progress().rows_completed, report.rows().count());
        for (name, expected) in [
            ("sub", Identical),
            ("sub/same", Identical),
            (
                "content",
                if content {
                    Changed { newer: None }
                } else {
                    Identical
                },
            ),
            (
                "time",
                if method == TimeAndSize {
                    Changed {
                        newer: Some(Side::Left),
                    }
                } else {
                    Identical
                },
            ),
            (
                "size",
                Changed {
                    newer: Some(Side::Right),
                },
            ),
            ("local", SourceOnly),
            ("remote", DestinationOnly),
            ("private.tmp", Protected),
            ("cache", Protected),
        ] {
            assert_eq!(row(&report, name).1, expected, "{method:?} {name}");
        }
        assert!(
            !report.rows().any(|(entry, _)| entry
                .key
                .relative_path
                .as_path()
                .ends_with("preserved"))
        );
        let (entry, _) = row(&report, "content");
        if method == Blake3 {
            assert_eq!(
                hash(&entry.left),
                Some("6437b3ac38465133ffb63b75273a8db548c558465d79db03fd359c6cd5bd9d85")
            );
            assert_ne!(hash(&entry.left), hash(&entry.right));
        } else {
            assert_eq!(hash(&entry.left), None);
        }
        assert_eq!(hash(&row(&report, "size").0.left), None);
        assert_eq!(snapshot(base), before);
    }
}

#[test]
fn empty_and_chunked_reads_detect_early_and_late_differences() {
    let tree = tempfile::tempdir().unwrap();
    let base = tree.path();
    let data = vec![1u8; 1024 * 1024 + 19];
    for root in ["source", "target"] {
        file(base, &format!("{root}/empty"), [], 0);
        file(base, &format!("{root}/same"), &data, 0);
    }
    for (name, pos) in [("early", 0), ("late", data.len() - 1)] {
        let mut other = data.clone();
        other[pos] += 1;
        file(base, &format!("source/{name}"), &data, 0);
        file(base, &format!("target/{name}"), other, 0);
    }
    for method in [ByteByByte, Blake3] {
        let report = compare(scan(base, method));
        report.scan().require_complete().unwrap();
        assert_eq!(row(&report, "empty").1, Identical);
        assert_eq!(row(&report, "same").1, Identical);
        assert_eq!(row(&report, "early").1, Changed { newer: None });
        assert_eq!(row(&report, "late").1, Changed { newer: None });
        let full = data.len() as u64 * 6;
        if method == Blake3 {
            assert_eq!(report.progress().bytes_read, full);
            assert_eq!(hash(&row(&report, "empty").0.left).unwrap().len(), 64);
        } else {
            assert!(report.progress().bytes_read < full);
        }
    }
}

#[test]
fn timestamp_precision_is_pair_specific_and_preserves_tick_boundaries() {
    let tree = tempfile::tempdir().unwrap();
    let base = tree.path();
    for (name, left, right) in [("within", 1, 0), ("boundary", 1, 2)] {
        file(base, &format!("source/{name}"), "x", left);
        for target in ["target", "coarse"] {
            file(base, &format!("{target}/{name}"), "x", right);
        }
    }
    let mut run = request(TimeAndSize);
    let coarse = FolderPair::new("source", "coarse");
    let missing = FolderPair::new("source", "missing");
    let mut options = CompareOptions::default();
    options
        .timestamp_precision_ns
        .insert(coarse.id, NonZeroU64::new(2_000_000_000).unwrap());
    run.profile.folders.extend([coarse, missing]);
    let pairs = run.profile.folders.clone();
    let report = run
        .scan(base, &Default::default(), &Default::default(), |_| {})
        .unwrap()
        .compare(options, &Default::default(), |_| {})
        .unwrap();
    report.scan().require_complete().unwrap();
    let right = Changed {
        newer: Some(Side::Right),
    };
    let expected = [
        [
            right,
            Changed {
                newer: Some(Side::Left),
            },
        ],
        [right, Identical],
        [SourceOnly, SourceOnly],
    ];
    assert_eq!(report.pairs().len(), 3);
    for ((pair, rows), (original, kinds)) in report.pairs().zip(pairs.iter().zip(expected)) {
        assert_eq!(pair.pair_id, original.id);
        assert!(pair.entries.iter().all(|e| e.key.pair_id == original.id));
        assert_eq!(rows, kinds);
    }
    assert!(!base.join("missing").exists());
}

#[test]
fn conflicting_names_and_types_block_both_sides_and_descendants() {
    let tree = tempfile::tempdir().unwrap();
    let base = tree.path();
    file(base, "source/Docs/local", "x", 0);
    file(base, "target/docs/remote", "y", 0);
    file(base, "source/docs-more", "z", 0);
    file(base, "source/README", "x", 0);
    file(base, "target/readme", "y", 0);
    file(base, "source/a/hidden", "x", 0);
    file(base, "target/a", "y", 0);
    file(base, "source/b", "x", 0);
    file(base, "target/b/hidden", "y", 0);
    for method in METHODS {
        let report = compare(scan(base, method));
        report.scan().require_complete().unwrap();
        assert_eq!(report.rows().count(), 9);
        for path in [
            "Docs",
            "Docs/local",
            "docs",
            "docs/remote",
            "README",
            "readme",
        ] {
            assert_eq!(
                row(&report, path).1,
                Ambiguous {
                    reason: ConflictReason::NameCollision
                }
            );
        }
        for path in ["a", "b"] {
            assert_eq!(
                row(&report, path).1,
                Ambiguous {
                    reason: ConflictReason::TypeMismatch
                }
            );
        }
        assert_eq!(row(&report, "docs-more").1, SourceOnly);
        assert_eq!(report.progress().bytes_read, 0);
    }
}

#[test]
fn incomplete_and_stale_observations_never_authorize_planning() {
    let tree = tempfile::tempdir().unwrap();
    let base = tree.path();
    file(base, "source/broken/.gitignore", "[z-a]", 0);
    for root in ["source", "target"] {
        for name in ["missing", "changed", "ok"] {
            file(base, &format!("{root}/{name}"), "abc", 0);
        }
    }
    let inventory = scan(base, Blake3);
    fs::remove_file(base.join("target/missing")).unwrap();
    file(base, "source/changed", "longer", 0);
    let report = compare(inventory);
    let pair = &report.scan().pairs()[0];
    assert_eq!(pair.errors.len(), 3);
    assert_eq!(
        report.scan().require_complete().unwrap_err().code,
        ErrorCode::PartialCompletion
    );
    assert_eq!(row(&report, "broken").1, Inaccessible);
    assert_eq!(row(&report, "changed").1, Unknown);
    assert_eq!(row(&report, "missing").1, Inaccessible);
    assert_eq!(row(&report, "ok").1, Identical);
    for (name, side) in [("changed", Side::Left), ("missing", Side::Right)] {
        assert!(pair.errors.iter().any(|e| {
            e.location.as_ref().is_some_and(|at| {
                at.pair_id == pair.pair_id
                    && at.side == Some(side)
                    && at.relative_path.as_ref().unwrap().as_path() == Path::new(name)
            })
        }));
        assert_eq!(hash(&row(&report, name).0.left), None);
    }
}

#[test]
fn cancellation_before_during_and_after_content_reads_discards_results() {
    let tree = tempfile::tempdir().unwrap();
    let base = tree.path();
    for root in ["source", "target"] {
        file(base, &format!("{root}/large"), vec![7; 1024 * 1024], 0);
    }
    for method in [Blake3, ByteByByte] {
        for phase in 0..3 {
            let token = CancellationToken::default();
            if phase == 0 {
                token.cancel();
            }
            let error = scan(base, method)
                .compare(Default::default(), &token, |p| {
                    if (phase == 1 && p.bytes_read > 0 && p.bytes_read < 2 * 1024 * 1024)
                        || (phase == 2 && p.rows_completed == p.total_rows)
                    {
                        token.cancel();
                    }
                })
                .unwrap_err();
            assert_eq!(error.code, ErrorCode::Cancelled);
        }
    }
}

#[test]
fn changes_during_reads_and_lost_roots_invalidate_results() {
    let tree = tempfile::tempdir().unwrap();
    let base = tree.path();
    for root in ["source", "target"] {
        file(base, &format!("{root}/large"), vec![7; 1024 * 1024], 0);
    }
    let mut changed = false;
    let report = scan(base, Blake3)
        .compare(Default::default(), &Default::default(), |p| {
            if p.bytes_read > 0 && !changed {
                changed = true;
                File::options()
                    .write(true)
                    .open(base.join("target/large"))
                    .unwrap()
                    .set_len(0)
                    .unwrap();
            }
        })
        .unwrap();
    assert_eq!(row(&report, "large").1, Unknown);
    assert_eq!(
        report
            .scan()
            .require_complete()
            .unwrap_err()
            .location
            .unwrap()
            .side,
        Some(Side::Right)
    );
    assert_eq!(hash(&row(&report, "large").0.left), None);

    let inventory = scan(base, SizeOnly);
    fs::rename(base.join("target"), base.join("detached")).unwrap();
    let error = inventory
        .compare(Default::default(), &Default::default(), |_| {})
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::PathUnavailable);
    assert_eq!(error.location.unwrap().side, Some(Side::Right));
}

#[test]
fn replaced_directory_links_are_never_read() {
    let tree = tempfile::tempdir().unwrap();
    let base = tree.path();
    file(base, "source/sub/file", "a", 0);
    file(base, "target/sub/file", "a", 0);
    file(base, "outside/file", "b", 0);
    let inventory = scan(base, ByteByByte);
    fs::rename(base.join("source/sub"), base.join("moved")).unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(base.join("outside"), base.join("source/sub")).unwrap();
    #[cfg(windows)]
    {
        let output = std::process::Command::new("cmd.exe")
            .current_dir(base)
            .args(["/d", "/c", "mklink", "/J", "source\\sub", "outside"])
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
    }
    let report = compare(inventory);
    assert_eq!(row(&report, "sub/file").1, Unknown);
    assert_eq!(report.progress().bytes_read, 0);
    assert!(report.scan().require_complete().is_err());
    assert_eq!(fs::read(base.join("outside/file")).unwrap(), b"b");

    let fresh = compare(scan(base, Blake3));
    assert_eq!(row(&fresh, "sub").1, Protected);
    assert_eq!(fresh.rows().count(), 1);
}
