use super::*;
use crate::{EntryKey, RelativePath};

fn state(ns: Option<i64>) -> FileState {
    FileState {
        kind: EntryKind::File,
        size_bytes: 3,
        modified_unix_ns: ns,
        blake3: None,
    }
}

fn entry(pair: &FolderPair, name: &str) -> ScanEntry {
    ScanEntry {
        key: EntryKey {
            pair_id: pair.id,
            relative_path: RelativePath::try_from(name.to_owned()).unwrap(),
        },
        left: ScanOutcome::Present { state: state(None) },
        right: ScanOutcome::Missing,
    }
}

#[test]
fn normalization_and_full_case_folding_find_same_side_aliases() {
    // Synthetic names exercise collisions even on volumes that reject the
    // second spelling at creation time.
    let pair = FolderPair::new("source", "target");
    let rows = [
        "a/é",
        "a/e\u{301}",
        "b/é",
        "Straße",
        "STRASSE",
        "a/é/child",
        "different",
    ]
    .map(|name| entry(&pair, name));
    let blocked = collisions(&rows, &Default::default()).unwrap();
    assert_eq!(blocked, [true, true, false, true, true, true, false]);
}

#[test]
fn timestamps_preserve_subsecond_ticks_before_and_after_epoch() {
    let ms = NonZeroU64::new(1_000_000).unwrap();
    for (a, b, expected) in [
        (1, 999_999, None),
        (999_999, 1_000_000, Some(Side::Right)),
        (-1, 0, Some(Side::Right)),
        (-1_000_000, -1, None),
        (i64::MAX, i64::MIN, Some(Side::Left)),
    ] {
        assert_eq!(newer_side(&state(Some(a)), &state(Some(b)), ms), expected);
    }
    assert_eq!(
        newer_side(&state(Some(1)), &state(Some(2)), NonZeroU64::MIN),
        Some(Side::Right)
    );
}

#[test]
fn unknown_observations_and_unavailable_times_do_not_imply_equality() {
    let pair = FolderPair::new("source", "target");
    let mut row = entry(&pair, "file");
    let mut job = Job {
        cancel: &CancellationToken::default(),
        progress: Default::default(),
        last: Instant::now(),
        sent_bytes: false,
        send: &mut |_| {},
        buffers: Default::default(),
    };
    let mut result = |row: &mut ScanEntry, method| {
        classify(row, false, method, NonZeroU64::MIN, &pair, &mut job).unwrap()
    };
    row.right = ScanOutcome::Unknown;
    assert_eq!(
        result(&mut row, Comparison::TimeAndSize),
        Difference::Unknown
    );
    row.right = ScanOutcome::Present {
        state: state(Some(123)),
    };
    assert_eq!(
        result(&mut row, Comparison::TimeAndSize),
        Difference::Ambiguous {
            reason: ConflictReason::MissingTimestamp
        }
    );
    assert_eq!(
        result(&mut row, Comparison::SizeOnly),
        Difference::Identical
    );
}
