use std::{collections::HashSet, path::Path};

use cleansync_api::{
    Action, ActiveTransfer, CancellationToken, Comparison, CopyConcurrency, DeletionPolicy,
    ErrorCode, Exclusion, FolderPair, Phase, Plan, Profile, Progress, RelativePath, RunRequest,
    ScanOutcome, Side, SyncMode,
};
use serde::{Serialize, de::DeserializeOwned};
use serde_json::{Value, from_str, from_value, json, to_value};

fn fixture() -> Plan {
    from_str(include_str!("../../../fixtures/two-pair-plan.json")).unwrap()
}

fn round_trip<T: Serialize + DeserializeOwned + Eq + std::fmt::Debug>(original: &T) -> T {
    let encoded = serde_json::to_string(original).unwrap();
    let decoded = from_str(&encoded).unwrap();
    assert_eq!(original, &decoded);
    decoded
}

#[test]
fn matching_names_stay_distinct_after_reordering() {
    let mut plan = fixture();
    plan.profile.folders.reverse();
    plan.profile.name = "Renamed".into();
    let plan = round_trip(&plan);
    let first = &plan.items[0].expected.key;
    let second = &plan.items[1].expected.key;
    assert_eq!(first.relative_path, second.relative_path);
    assert_eq!(
        first.relative_path.as_path(),
        Path::new("reports/summary.txt")
    );
    assert_eq!(HashSet::from([first, second]).len(), 2);
    assert_eq!(first.pair_id, plan.profile.folders[1].id);
    assert_eq!(second.pair_id, plan.profile.folders[0].id);
    assert_eq!(
        plan.items[0].action,
        Action::Create {
            target: Side::Right
        }
    );
    assert_eq!(plan.items[1].action, Action::Skip);
    let location = plan.warnings[0].location.as_ref().unwrap();
    assert_eq!(location.pair_id, second.pair_id);
    assert_eq!(location.relative_path.as_ref(), Some(&second.relative_path));
    assert_eq!(location.side, Some(Side::Left));
}

#[test]
fn scan_states_and_rule_origin_survive_serialization() {
    let plan = round_trip(&fixture());
    assert_eq!(plan.items[0].expected.right, ScanOutcome::Missing);
    assert!(matches!(
        plan.items[1].expected.left,
        ScanOutcome::Unreadable {
            code: ErrorCode::PermissionDenied,
            ..
        }
    ));
    let ignored = &plan.items[2].expected;
    assert_eq!(ignored.right, ScanOutcome::Unknown);
    assert_eq!(
        ignored.left,
        ScanOutcome::Excluded {
            exclusion: Exclusion::Rule {
                pattern: "build/".into(),
                source: ".gitignore".into(),
                line: 7.try_into().unwrap(),
            }
        }
    );
    let wire = to_value(plan).unwrap();
    assert_eq!(wire["items"][0]["expected"]["right"]["status"], "missing");
    assert_eq!(wire["items"][1]["expected"]["left"]["status"], "unreadable");
    assert_eq!(wire["items"][2]["expected"]["left"]["status"], "excluded");
    for invalid in [
        json!({}),
        json!({"status":"unreadable"}),
        json!({"status":"absent"}),
    ] {
        assert!(from_value::<ScanOutcome>(invalid).is_err());
    }
}

#[test]
fn pair_ids_are_created_once_and_required_on_read() {
    let pair = FolderPair::new("src", "dst");
    assert_ne!(pair.id, FolderPair::new("src", "dst").id);
    round_trip(&pair);
    for folders in [
        json!([]),
        json!([pair, pair]),
        json!([{"left":"src","right":"dst"}]),
        json!([{"id":"invalid","left":"src","right":"dst"}]),
    ] {
        assert!(from_value::<Profile>(json!({"name":"Example","folders":folders})).is_err());
    }
}

#[test]
fn profile_defaults_and_copy_limits_use_the_documented_forms() {
    let profile: Profile = from_value(json!({
        "name":"New", "folders":[FolderPair::new("src","dst")]
    }))
    .unwrap();
    assert_eq!(profile.mode, SyncMode::Update);
    assert_eq!(profile.comparison, Comparison::TimeAndSize);
    assert!(
        profile.filters.respects_gitignore(&Default::default())
            && profile.filters.exclude_git_directory
    );
    assert!(profile.safety.confirm_deletions);
    assert_eq!(profile.safety.deletion_policy, DeletionPolicy::Trash);
    assert_eq!(profile.performance.copy_concurrency, CopyConcurrency::Auto);
    assert_eq!(
        to_value(profile.performance).unwrap()["copy_concurrency"],
        "auto"
    );
    let fixed = CopyConcurrency::Fixed(4.try_into().unwrap());
    assert_eq!(to_value(round_trip(&fixed)).unwrap(), 4);
    for invalid in [
        json!(0),
        json!(-1),
        json!(1.5),
        json!("4"),
        json!("automatic"),
    ] {
        assert!(from_value::<CopyConcurrency>(invalid).is_err());
    }
}

#[test]
fn run_selection_is_temporary_and_rejects_stale_or_empty_selections() {
    let profile = fixture().profile;
    let mut request: RunRequest = from_value(json!({"profile": profile})).unwrap();
    assert_eq!(request.clone().into_selected_profile().unwrap(), profile);
    request.excluded_pairs.insert(profile.folders[0].id);
    let selected = round_trip(&request).into_selected_profile().unwrap();
    assert_eq!(selected.folders, profile.folders[1..]);
    assert!(
        to_value(&request.profile)
            .unwrap()
            .get("excluded_pairs")
            .is_none()
    );
    assert_eq!(request.profile, profile);
    for id in [profile.folders[1].id, FolderPair::new("new", "other").id] {
        let mut invalid = request.clone();
        invalid.excluded_pairs.insert(id);
        assert_eq!(
            invalid.into_selected_profile().unwrap_err().code,
            ErrorCode::InvalidArguments
        );
    }
}

#[test]
fn malformed_selections_never_silently_run_more_pairs() {
    let profile = fixture().profile;
    let typo = json!({"profile": profile, "exclude_pairs": [profile.folders[0].id]});
    assert!(from_value::<RunRequest>(typo).is_err());
    let mut request: RunRequest = from_value(json!({"profile": profile})).unwrap();
    request.excluded_pairs.insert(profile.folders[0].id);
    request.profile.folders.push(profile.folders[0].clone());
    assert_eq!(
        request.into_selected_profile().unwrap_err().code,
        ErrorCode::InvalidArguments
    );
}

#[test]
fn relative_paths_are_checked_on_input_and_preserve_unicode() {
    let native = Path::new("文書").join("résumé.txt");
    let valid = RelativePath::from_native(&native).unwrap();
    assert_eq!(round_trip(&valid).as_path(), native);
    assert_eq!(to_value(valid).unwrap(), "文書/résumé.txt");
    for path in [
        "",
        "/",
        ".",
        "..",
        "a/../b",
        "/etc",
        "./a",
        "a//b",
        "a/",
        "a\0b",
        "C:temp",
        "C:/temp",
        "a/D:other",
        r"..\other",
        r"\\server\share",
        r"\root",
    ] {
        assert!(
            from_value::<RelativePath>(Value::from(path)).is_err(),
            "{path:?}"
        );
    }
}

#[cfg(unix)]
#[test]
fn non_utf8_paths_are_never_lossily_merged() {
    use std::{ffi::OsStr, os::unix::ffi::OsStrExt};
    assert!(RelativePath::from_native(Path::new(OsStr::from_bytes(b"x\xff"))).is_err());
}

#[test]
fn delete_actions_keep_their_side_and_method() {
    let action = Action::Delete {
        target: Side::Left,
        method: DeletionPolicy::Trash,
    };
    assert_eq!(
        to_value(round_trip(&action)).unwrap(),
        json!({"kind":"delete","target":"left","method":"trash"})
    );
    assert!(from_value::<Action>(json!({"kind":"delete","target":"right"})).is_err());
}

#[test]
fn progress_identifies_each_active_copy() {
    let plan = fixture();
    let progress = Progress {
        job_id: "job_42".into(),
        phase: Phase::Transferring,
        items_completed: 0,
        items_total: Some(1),
        bytes_completed: 16,
        bytes_total: Some(64),
        bytes_per_second: 16,
        eta_seconds: None,
        active: vec![ActiveTransfer {
            key: plan.items[0].expected.key.clone(),
            target: Side::Right,
            bytes_copied: 16,
            total_bytes: 64,
            bytes_per_second: None,
        }],
    };
    let decoded = round_trip(&progress);
    assert_eq!(decoded.active[0].key.pair_id, plan.profile.folders[0].id);
    assert_eq!(decoded.eta_seconds, None);
}

#[test]
fn cancellation_reaches_clones_and_is_isolated_by_job() {
    let token = CancellationToken::default();
    let independent = CancellationToken::default();
    let worker = token.clone();
    assert!(worker.check().is_ok());
    std::thread::spawn(move || {
        worker.cancel();
        worker.cancel();
    })
    .join()
    .unwrap();
    let error = token.check().unwrap_err();
    assert_eq!(round_trip(&error).code, ErrorCode::Cancelled);
    assert!(independent.check().is_ok());
}
