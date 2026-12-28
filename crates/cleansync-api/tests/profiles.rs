use std::{fs, io, path::Path};

use cleansync_api::{
    Comparison, CopyConcurrency, DeletionPolicy, ErrorCode, FolderPair, Profile, RunRequest, Side,
    SyncMode,
};

const EXAMPLE: &str = include_str!("../../../fixtures/two-pair-profile.toml");
const MINIMAL: &str = r#"
name = "Portable"
[[folders]]
id = "1276fb05-7834-45e6-bd5b-e628337ba801"
left = "source"
right = "backup"
"#;

fn profile() -> Profile {
    Profile::from_toml(MINIMAL).unwrap()
}

fn run(profile: Profile) -> RunRequest {
    RunRequest {
        profile,
        excluded_pairs: Default::default(),
    }
}

#[test]
fn portable_profile_preserves_pair_order_ids_and_paths() {
    let mut profile = Profile::from_toml(EXAMPLE).unwrap();
    assert_eq!(profile.name, "Projects Backup");
    assert_eq!(profile.mode, SyncMode::Mirror);
    assert_eq!(profile.folders.len(), 2);
    assert_eq!(profile.folders[0].left.as_os_str(), r"D:\Projects");
    assert_eq!(profile.folders[1].right.as_os_str(), r"E:\Backup\Docs");
    assert_eq!(
        profile.filters.exclude,
        ["*.tmp", "Thumbs.db", "desktop.ini"]
    );
    let first = profile.folders[0].id;
    let second = profile.folders[1].id;
    profile.folders.reverse();
    profile.name = "Arhivă 文書".into();
    profile.folders[1].left = r"D:\Proiecte noi".into();
    let saved = profile.to_toml().unwrap();
    assert_eq!(saved.matches("[[folders]]").count(), 2);
    let loaded = Profile::from_toml(&saved).unwrap();
    assert_eq!(loaded, profile);
    assert_eq!(loaded.folders[0].id, second);
    assert_eq!(loaded.folders[1].id, first);
    assert_eq!(loaded.to_toml().unwrap(), saved);
}

#[test]
fn profile_defaults_and_explicit_settings_round_trip() {
    let default = profile();
    assert_eq!(default.mode, SyncMode::Update);
    assert_eq!(default.comparison, Comparison::TimeAndSize);
    let f = &default.filters;
    assert!(
        f.respects_gitignore(&Default::default())
            && f.inherit_parent_rules
            && f.exclude_git_directory
    );
    assert!(!f.use_global_gitignore && !f.use_git_info_exclude);
    assert!(f.include.is_empty() && f.exclude.is_empty());
    assert_eq!(default.safety.deletion_policy, DeletionPolicy::Trash);
    assert!(default.safety.confirm_deletions && !default.safety.verify_after_copy);
    assert_eq!(default.performance.copy_concurrency, CopyConcurrency::Auto);
    assert!(default.performance.parallel_scanning);
    assert_eq!(
        Profile::from_toml(&default.to_toml().unwrap()).unwrap(),
        default
    );

    let custom = Profile::from_toml(&format!(
        r#"{MINIMAL}
[filters]
respect_gitignore = false
inherit_parent_rules = false
exclude_git_directory = false
use_global_gitignore = true
use_git_info_exclude = true
include = ["**/*.txt", "folder with space/"]
exclude = ["*.tmp", "!keep.tmp", "  leading", 'trailing\ ', "文書/"]
[safety]
deletion_policy = "permanent"
confirm_deletions = false
verify_after_copy = true
[performance]
parallel_scanning = false
copy_concurrency = 3
"#
    ))
    .unwrap();
    assert_eq!(
        custom.filters.exclude,
        ["*.tmp", "!keep.tmp", "  leading", r"trailing\ ", "文書/"]
    );
    assert_eq!(
        custom.performance.copy_concurrency,
        CopyConcurrency::Fixed(3.try_into().unwrap())
    );
    assert_eq!(custom.safety.deletion_policy, DeletionPolicy::Permanent);
    assert!(!custom.safety.confirm_deletions && custom.safety.verify_after_copy);
    let saved = custom.to_toml().unwrap();
    assert!(saved.contains("copy_concurrency = 3"));
    assert_eq!(Profile::from_toml(&saved).unwrap(), custom);
}

#[test]
fn invalid_toml_and_run_only_fields_are_rejected() {
    for input in [
        "name = 'bad'\nfolders = []".to_owned(),
        MINIMAL.replace("Portable", "   "),
        MINIMAL.replace("source", ""),
        MINIMAL.replace("backup", r"bad\u0000root"),
        MINIMAL.replace("id =", "other ="),
        MINIMAL.replace(
            "1276fb05-7834-45e6-bd5b-e628337ba801",
            "00000000-0000-0000-0000-000000000000",
        ),
        EXAMPLE.replace(
            "7eb39824-6c47-4b79-9d7d-6a71cb8d0402",
            "1276fb05-7834-45e6-bd5b-e628337ba801",
        ),
        format!("excluded_pairs = []\n{MINIMAL}"),
        format!("approved = true\n{MINIMAL}"),
        format!("{MINIMAL}excluded = true"),
        format!("{MINIMAL}[filters]\nrespect_git_ignore = false"),
        format!("{MINIMAL}[safety]\ndelete = true"),
        format!("{MINIMAL}[performance]\nworkers = 2"),
        format!("{MINIMAL}[filters]\nexclude = [\"*.tmp\", \"first\\nsecond\"]"),
        format!("mode = 'erase'\n{MINIMAL}"),
        format!("comparison = 'other'\n{MINIMAL}"),
    ] {
        let error = Profile::from_toml(&input).expect_err(&input);
        assert_eq!(error.code, ErrorCode::InvalidArguments, "{input}");
    }
    for value in [
        "0",
        "-1",
        "false",
        "1.25",
        r#""4""#,
        r#""automatic""#,
        "{ auto = {} }",
        "{ fixed = 3 }",
        "9999999999999999999999999",
    ] {
        let text = format!("{MINIMAL}[performance]\ncopy_concurrency = {value}");
        assert_eq!(
            Profile::from_toml(&text).expect_err(value).code,
            ErrorCode::InvalidArguments
        );
    }
    let error = Profile::from_toml("name = 'ok'\nfolders = [}").unwrap_err();
    assert!(error.message.contains("line 2"), "{error}");
    let mut edited = profile();
    edited.folders.push(edited.folders[0].clone());
    assert!(edited.to_toml().is_err());
}

#[test]
fn missing_source_is_valid_offline_but_cannot_start_a_run() -> io::Result<()> {
    let dir = tempfile::tempdir()?;
    let mut profile = profile();
    profile.mode = SyncMode::Mirror;
    let saved = profile.to_toml().unwrap();
    let request = run(Profile::from_toml(&saved).unwrap());
    let error = request.into_resolved_profile(dir.path()).unwrap_err();
    assert_eq!(error.code, ErrorCode::PathUnavailable);
    assert_eq!(error.location.unwrap().side, Some(Side::Left));
    assert!(dir.path().read_dir()?.next().is_none());
    Ok(())
}

#[test]
fn overlapping_writes_are_rejected_on_load_save_and_selection() {
    for (left, right) in [
        ("source", "source"),
        ("source", "source/backup"),
        ("source/sub", "source"),
        ("a/b/../c", "a/./c/"),
    ] {
        let input = MINIMAL
            .replace("source", left)
            .replace(r#""backup""#, &format!(r#""{right}""#));
        let error = Profile::from_toml(&input).unwrap_err();
        assert_eq!(error.code, ErrorCode::SafetyCheckFailed);
        assert_eq!(error.location.unwrap().side, Some(Side::Right));
    }

    for (left, right, side) in [
        ("others", "backup", Side::Right),
        ("others", "backup/sub", Side::Right),
        ("others", "source/sub", Side::Right),
        ("backup/sub", "others", Side::Left),
        ("backup", "source", Side::Left),
    ] {
        let mut edited = profile();
        let pair = FolderPair::new(left, right);
        let id = pair.id;
        edited.folders.push(pair);
        let error = edited.to_toml().unwrap_err();
        assert_eq!(error.code, ErrorCode::SafetyCheckFailed);
        assert!(error.message.contains("pair 1") && error.message.contains("pair 2"));
        let location = error.location.as_ref().unwrap();
        assert_eq!(location.pair_id, id);
        assert_eq!(location.side, Some(side));
        assert_eq!(run(edited).into_selected_profile().unwrap_err(), error);
    }
}

#[test]
fn windows_destination_aliases_collide_even_offline() {
    for (first, second) in [
        (r"E:\Backup\Docs", "e:/backup//docs/"),
        (r"E:\Backup\Docs", r"e:\Backup\Docs. "),
        (r"E:\Backup\Docs", r"\\?\E:\BACKUP\Docs"),
        (r"\\server\share\a", r"\\?\UNC\SERVER\Share\A"),
        (r"\\Server\Share\docs", r"\\server\share\temp\..\Docs"),
    ] {
        let mut edited = profile();
        edited.folders[0].right = first.into();
        edited.folders.push(FolderPair::new("other", second));
        let error = edited.validate().unwrap_err();
        assert!(error.message.contains("Duplicate destination"), "{error}");
    }
    assert!(
        Profile::from_toml(&EXAMPLE.replace(r"E:\Backup\Docs", r"E:\Backup\Projects")).is_err()
    );
}

#[test]
fn one_way_profiles_allow_shared_sources_and_sibling_targets() {
    let mut edited = profile();
    edited.folders.push(FolderPair::new("source", "backup-old"));
    edited
        .folders
        .push(FolderPair::new("source/nested", "backup2"));
    for mode in [SyncMode::Mirror, SyncMode::Update] {
        edited.mode = mode;
        edited.validate().unwrap();
    }
    edited.mode = SyncMode::TwoWay;
    let error = edited.validate().unwrap_err();
    assert_eq!(error.location.unwrap().side, Some(Side::Left));
}

#[test]
fn legacy_custom_profiles_are_rejected_without_breaking_listing_or_mutating_files() -> io::Result<()>
{
    let legacy_with_rules = format!(
        "mode = \"custom\"\n{MINIMAL}[custom_rules]\nsource_only = \"copy_to_right\"\ndestination_only = \"skip\"\n"
    );
    let legacy_mode_only = format!("mode = \"custom\"\n{MINIMAL}");
    let legacy_rules_only = format!("{MINIMAL}[custom_rules]\nsource_only = \"copy_to_right\"\n");
    for text in [&legacy_with_rules, &legacy_mode_only, &legacy_rules_only] {
        let err = Profile::from_toml(text).unwrap_err();
        assert_eq!(err.code, ErrorCode::InvalidArguments);
        assert!(
            err.message.contains("custom") && err.message.contains("no longer supported"),
            "{err}"
        );
        assert!(
            err.message.contains("update")
                && err.message.contains("mirror")
                && err.message.contains("two_way"),
            "{err}"
        );
    }

    let json_err = serde_json::from_str::<SyncMode>("\"custom\"").unwrap_err();
    assert!(
        json_err.to_string().contains("no longer supported"),
        "{json_err}"
    );

    let dir = tempfile::tempdir()?;
    let data = dir.path().join("data");
    let store = cleansync_api::ProfileStore::open(&data).unwrap();
    let valid = store.save(None, &profile()).unwrap();

    // Simulate both an indexed legacy Custom profile (upgrade case) and a newly dropped file.
    let profiles_dir = data.join("profiles");
    let indexed_path = profiles_dir.join("legacy-indexed.toml");
    let indexed_text = legacy_with_rules.replace("Portable", "LegacyIndexed");
    fs::write(&indexed_path, &indexed_text)?;
    let index_path = profiles_dir.join("index.json");
    let mut index: serde_json::Value = serde_json::from_str(&fs::read_to_string(&index_path)?)?;
    index["entries"]
        .as_array_mut()
        .unwrap()
        .push(serde_json::json!({
            "id": "prof_legacy_1",
            "name": "LegacyIndexed",
            "filename": "legacy-indexed.toml",
        }));
    fs::write(&index_path, serde_json::to_vec_pretty(&index).unwrap())?;

    let dropped_path = profiles_dir.join("legacy-dropped.toml");
    let dropped_text = legacy_mode_only.replace("Portable", "LegacyDropped");
    fs::write(&dropped_path, &dropped_text)?;

    // Listing still succeeds and returns all valid profiles without failing.
    let listed = store.list().unwrap();
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].id, valid.id);
    assert_eq!(listed[0].profile.name, "Portable");

    // Direct lookups, arg resolution and import reject legacy Custom profiles with a clear error.
    for key in ["LegacyIndexed", "prof_legacy_1", "LegacyDropped"] {
        let err = store.get(key).unwrap_err();
        assert_eq!(err.code, ErrorCode::InvalidArguments, "{key}");
        assert!(err.message.contains("no longer supported"), "{key}: {err}");
        let arg_err = cleansync_api::ProfileStore::resolve_arg(&data, Path::new(key)).unwrap_err();
        assert_eq!(arg_err.code, ErrorCode::InvalidArguments, "{key}");
        assert!(
            arg_err.message.contains("no longer supported"),
            "{key}: {arg_err}"
        );
    }
    let import_err = store.import(&dropped_path).unwrap_err();
    assert_eq!(import_err.code, ErrorCode::InvalidArguments);
    assert!(import_err.message.contains("no longer supported"));

    let mut replacement = profile();
    replacement.name = "LegacyIndexed".into();
    for id in [None, Some("prof_legacy_1")] {
        assert_eq!(
            store.save(id, &replacement).unwrap_err().code,
            ErrorCode::Conflict
        );
    }
    replacement.name = "LegacyDropped".into();
    assert_eq!(
        store.save(None, &replacement).unwrap_err().code,
        ErrorCode::Conflict
    );
    // Legacy files are never silently converted or deleted.
    assert_eq!(fs::read_to_string(&indexed_path)?, indexed_text);
    assert_eq!(fs::read_to_string(&dropped_path)?, dropped_text);
    Ok(())
}

#[test]
fn selection_omits_offline_pairs_without_changing_saved_data() -> io::Result<()> {
    let dir = tempfile::tempdir()?;
    let base = dir.path();
    fs::create_dir(base.join("source"))?;
    fs::write(base.join("offline"), "not a directory")?;
    let mut request = run(profile());
    let offline = FolderPair::new("offline", "other/backup");
    request.excluded_pairs.insert(offline.id);
    request.profile.folders.push(offline);
    let before = request.profile.to_toml().unwrap();
    let resolved = request.clone().into_resolved_profile(base).unwrap();
    assert_eq!(resolved.folders.len(), 1);
    assert_eq!(resolved.folders[0].left, base.join("source"));
    assert_eq!(resolved.folders[0].right, base.join("backup"));
    assert!(!base.join("backup").exists());
    assert_eq!(request.profile.to_toml().unwrap(), before);
    assert!(!before.contains("excluded"));
    let next = run(Profile::from_toml(&before).unwrap());
    assert_eq!(next.profile.folders.len(), 2);
    let error = next.into_resolved_profile(base).unwrap_err();
    assert_eq!(error.code, ErrorCode::PathUnavailable);
    assert_eq!(
        error.location.unwrap().pair_id,
        request.profile.folders[1].id
    );
    Ok(())
}

#[test]
fn matching_filenames_and_missing_destinations_are_safe_to_resolve() -> io::Result<()> {
    let dir = tempfile::tempdir()?;
    let base = dir.path();
    fs::write(base.join("sentinel"), "outside")?;
    for root in ["source", "other", "backup"] {
        fs::create_dir(base.join(root))?;
        fs::write(base.join(root).join("summary.txt"), root)?;
    }
    let mut edited = profile();
    edited
        .folders
        .push(FolderPair::new("other", "missing/target"));
    let request = run(edited);
    let resolved = request.clone().into_resolved_profile(base).unwrap();
    assert_eq!(resolved.folders.len(), 2);
    for pair in &resolved.folders {
        assert_eq!(
            fs::read_to_string(pair.left.join("summary.txt"))?,
            pair.left.file_name().unwrap().to_str().unwrap()
        );
    }
    assert_eq!(
        fs::read_to_string(base.join("backup/summary.txt"))?,
        "backup"
    );
    assert!(!base.join("missing").exists());
    assert!(
        request
            .clone()
            .into_resolved_profile(Path::new("relative"))
            .is_err()
    );
    let mut mixed = request;
    mixed.profile.folders[1].right = base.join("backup");
    assert_eq!(
        mixed.into_resolved_profile(base).unwrap_err().code,
        ErrorCode::SafetyCheckFailed
    );
    assert_eq!(fs::read_to_string(base.join("sentinel"))?, "outside");
    Ok(())
}

#[test]
fn directory_aliases_cannot_hide_overlap_under_missing_targets() -> io::Result<()> {
    let dir = tempfile::tempdir()?;
    let base = dir.path();
    fs::create_dir(base.join("source"))?;
    #[cfg(unix)]
    std::os::unix::fs::symlink(base.join("source"), base.join("alias"))?;
    // A junction works on Windows without developer mode or elevated privileges.
    #[cfg(windows)]
    {
        let result = std::process::Command::new("cmd.exe")
            .current_dir(base)
            .args(["/d", "/c", "mklink", "/J", "alias", "source"])
            .output()?;
        assert!(result.status.success(), "{result:?}");
    }
    let mut edited = profile();
    edited.folders[0].right = "alias/missing/target".into();
    edited.validate().unwrap();
    let error = run(edited).into_resolved_profile(base).unwrap_err();
    assert_eq!(error.code, ErrorCode::SafetyCheckFailed);
    assert!(!base.join("source/missing").exists());

    fs::create_dir(base.join("other"))?;
    let mut duplicates = profile();
    duplicates.folders = vec![
        FolderPair::new("other", "source/missing"),
        FolderPair::new("other", "alias/missing"),
    ];
    let error = run(duplicates).into_resolved_profile(base).unwrap_err();
    assert!(error.message.contains("Duplicate destination"), "{error}");
    assert!(!base.join("source/missing").exists());
    Ok(())
}

#[cfg(unix)]
#[test]
fn unix_rejects_foreign_drive_roots_and_unencodable_profile_paths() -> io::Result<()> {
    use std::{ffi::OsString, os::unix::ffi::OsStringExt};
    let dir = tempfile::tempdir()?;
    let imported = Profile::from_toml(EXAMPLE).unwrap();
    let error = run(imported).into_resolved_profile(dir.path()).unwrap_err();
    assert_eq!(error.code, ErrorCode::InvalidArguments);
    let mut edited = profile();
    edited.folders[0].right = OsString::from_vec(vec![0xff]).into();
    let error = edited.to_toml().unwrap_err();
    assert_eq!(error.location.unwrap().side, Some(Side::Right));
    Ok(())
}
