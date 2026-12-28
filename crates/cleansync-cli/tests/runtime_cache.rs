//! Regression for backing up the running portable install inside a Mirror source.
use cleansync_api::{
    CancellationToken, Exclusion, FilterOptions, Filters, RelativePath, cache_root,
    explain_path_detailed,
};
use serde_json::Value;
use std::{fs, path::Path};

fn run(data: &Path, args: &[&str]) -> Value {
    let output = std::process::Command::new(env!("CARGO_BIN_EXE_cleansync-cli"))
        .args(["--non-interactive", "--json", "--data-dir"])
        .arg(data)
        .args(args)
        .output()
        .unwrap();
    assert!(output.status.success(), "{args:?} {output:?}");
    let result: Value = serde_json::from_slice(&output.stdout).unwrap();
    result["result"].clone()
}

#[test]
fn mirror_running_install_backs_up_profiles_and_protects_both_caches() {
    let sandbox = tempfile::tempdir().unwrap();
    let source = sandbox.path().join("source");
    let dest = sandbox.path().join("dest");
    let data = source.join("app/.usrdata");
    let cache = source.join("app/.cache");
    let profile = "app/.usrdata/profiles/goldusb.toml";
    let sentinel = "app/.cache/only-on-destination.txt";
    fs::create_dir_all(dest.join("app/.cache")).unwrap();
    fs::write(dest.join(sentinel), b"protected").unwrap();
    fs::create_dir_all(source.join("other/.cache")).unwrap();
    fs::write(source.join("other/.cache/file"), b"unrelated").unwrap();
    fs::create_dir_all(data.join("profiles")).unwrap();
    fs::write(source.join(profile), b"name = 'GoldUSB'\n").unwrap();
    let plan = run(
        &data,
        &[
            "plan",
            source.to_str().unwrap(),
            dest.to_str().unwrap(),
            "--mode",
            "mirror",
            "--no-gitignore",
            "--method",
            "time-and-size",
        ],
    );
    let id = plan["plan_id"].as_str().unwrap();
    assert!(cache.join("plans").join(format!("{id}.json")).is_file());
    assert!(cache.join("locks/settings.lock").is_file());
    assert!(!data.join("settings.lock").exists());
    // Simulate another plan arriving between compare and execution.
    fs::write(cache.join("plans/other.bin"), b"runtime").unwrap();
    run(
        &data,
        &[
            "plan",
            "approve",
            id,
            "--digest",
            plan["action_digest"].as_str().unwrap(),
        ],
    );
    let result = run(&data, &["apply", id]);
    assert_eq!(result["failed_count"], 0);
    assert_eq!(
        fs::read(dest.join(profile)).unwrap(),
        fs::read(source.join(profile)).unwrap()
    );
    assert_eq!(fs::read(dest.join(sentinel)).unwrap(), b"protected");
    assert_eq!(
        fs::read(dest.join("other/.cache/file")).unwrap(),
        b"unrelated"
    );
    assert!(!dest.join("app/.cache/plans").exists());
    assert!(!dest.join("app/.cache/locks").exists());
}

#[test]
fn runtime_exclusions_are_scoped_to_the_active_store() {
    let sandbox = tempfile::tempdir().unwrap();
    let root = sandbox.path();
    let data = root.join("my-data");
    let cache = cache_root(&data);
    assert_ne!(cache, cache_root(&root.join("other-data")));
    fs::create_dir_all(&data).unwrap();
    fs::create_dir_all(&cache).unwrap();
    let options = FilterOptions {
        data_dir: Some(data.clone()),
        ..Default::default()
    };
    let explain = |root: &Path, relative: &Path| {
        explain_path_detailed(
            root,
            &RelativePath::from_native(relative).unwrap(),
            false,
            None,
            &Filters::default(),
            &options,
            &CancellationToken::default(),
        )
        .unwrap()
        .exclusion
    };
    assert_eq!(
        explain(&cache, Path::new("plans/test")),
        Some(Exclusion::RuntimeCache)
    );
    assert_eq!(
        explain(root, cache.strip_prefix(root).unwrap()),
        Some(Exclusion::RuntimeCache)
    );
    for file in [
        "plans/plan_old.json",
        "locks/run_old.lock",
        "profiles/profiles.lock",
        "settings.lock",
    ] {
        assert_eq!(
            explain(&data, Path::new(file)),
            Some(Exclusion::RuntimeCache)
        );
    }
    for file in [
        "profiles/goldusb.toml",
        "settings.toml",
        "history/runs.json",
        "baselines/pair.json",
        "logs/runs/run.log",
    ] {
        assert_eq!(explain(&data, Path::new(file)), None);
    }
    assert_eq!(explain(root, Path::new("other-data/plans/a.json")), None);
}

#[test]
fn cleanup_setting_controls_abandoned_staging_and_legacy_locks() {
    use std::time::{Duration, SystemTime};
    let sandbox = tempfile::tempdir().unwrap();
    let data = sandbox.path().join(".usrdata");
    run(&data, &["config", "set", "auto_cleanup", "false"]);
    let temp = cache_root(&data).join("temp");
    let abandoned = temp.join(".cleansync-write-ABC123");
    let live = temp.join(".cleansync-write-ABC456");
    let unrelated = temp.join("notes.txt");
    let legacy = data.join("settings.lock");
    for path in [&abandoned, &live, &unrelated, &legacy] {
        let file = fs::File::create(path).unwrap();
        file.set_modified(SystemTime::now() - Duration::from_secs(3 * 86400))
            .unwrap();
    }
    let busy = fs::File::options()
        .read(true)
        .write(true)
        .open(&live)
        .unwrap();
    busy.lock().unwrap();
    run(&data, &["doctor"]);
    assert!(abandoned.exists() && legacy.exists());
    run(&data, &["config", "set", "auto_cleanup", "true"]);
    run(&data, &["doctor"]);
    assert!(!abandoned.exists() && !legacy.exists());
    assert!(live.exists() && unrelated.exists());
}

#[test]
fn first_two_way_backup_can_include_its_own_baselines() {
    let dir = tempfile::tempdir().unwrap();
    let left = dir.path().join("portable");
    let right = dir.path().join("backup");
    let data = left.join(".usrdata");
    fs::create_dir_all(data.join("profiles")).unwrap();
    fs::create_dir_all(&right).unwrap();
    fs::write(data.join("profiles/important.toml"), b"profile").unwrap();
    let plan = run(
        &data,
        &[
            "plan",
            left.to_str().unwrap(),
            right.to_str().unwrap(),
            "--mode",
            "two-way",
        ],
    );
    let id = plan["plan_id"].as_str().unwrap();
    run(
        &data,
        &[
            "plan",
            "approve",
            id,
            "--digest",
            plan["action_digest"].as_str().unwrap(),
        ],
    );
    let result = run(&data, &["apply", id]);
    assert_eq!(result["failed_count"], 0);
    assert_eq!(
        fs::read(right.join(".usrdata/profiles/important.toml")).unwrap(),
        b"profile"
    );
    assert!(!right.join(".cache").exists());
}
