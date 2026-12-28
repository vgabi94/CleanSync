//! Cache cleanup: what it removes, what it must keep, and that it stays clear of
//! files in use, linked folders and anything CleanSync did not create.

use std::{
    fs::{self, File},
    path::{Path, PathBuf},
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use cleansync_api::{ErrorCode, cache_root, maintain_cache};

const MINUTE: u64 = 60;
const HOUR: u64 = 60 * MINUTE;
const DAY: u64 = 24 * HOUR;

struct Tree {
    dir: tempfile::TempDir,
    data: PathBuf,
}

impl Tree {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let data = dir.path().join(".usrdata");
        let tree = Self { dir, data };
        for path in [tree.plans(), tree.locks(), tree.data.clone()] {
            fs::create_dir_all(path).unwrap();
        }
        for lock in ["plans.lock", "coordinator.lock"] {
            fs::write(tree.locks().join(lock), b"").unwrap();
        }
        tree
    }

    fn plans(&self) -> PathBuf {
        cache_root(&self.data).join("plans")
    }

    fn locks(&self) -> PathBuf {
        cache_root(&self.data).join("locks")
    }

    fn clean(&self) {
        maintain_cache(&self.data, true).unwrap();
    }
}

fn put(path: PathBuf, content: &str, age_s: u64) -> PathBuf {
    fs::write(&path, content).unwrap();
    File::options()
        .write(true)
        .open(&path)
        .unwrap()
        .set_modified(SystemTime::now() - Duration::from_secs(age_s))
        .unwrap();
    path
}

/// A plan as any version writes it, with fields cleanup does not know.
fn plan(dir: &Path, id: &str, expired_s_ago: i64, age_s: u64) -> PathBuf {
    let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap();
    let expires = now.as_secs() as i64 - expired_s_ago;
    let text = format!(
        r#"{{"schema_version":1,"action_digest":"x","plan":{{"plan_id":"{id}","expires_at_unix_s":{expires},"profile":{{"mode":"custom"}}}}}}"#
    );
    put(dir.join(format!("{id}.json")), &text, age_s)
}

fn names(dir: &Path) -> Vec<String> {
    let mut names: Vec<_> = fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .collect();
    names.sort();
    names
}

fn link_dir(target: &Path, link: &Path) {
    #[cfg(unix)]
    std::os::unix::fs::symlink(target, link).unwrap();
    // A junction needs no special permission, unlike a symbolic link.
    #[cfg(windows)]
    assert!(
        std::process::Command::new("cmd")
            .args(["/c", "mklink", "/J"])
            .args([link, target])
            .output()
            .unwrap()
            .status
            .success()
    );
}

#[test]
fn cleanup_removes_only_finished_plans_orphans_and_old_temporary_files() {
    let tree = Tree::new();
    let dir = tree.plans();
    let gone = [
        plan(&dir, "plan_expired", 2 * HOUR as i64, 3 * HOUR),
        put(dir.join("plan_expired.approval.json"), "{}", 0),
        put(dir.join("plan_missing.approval.json"), "{}", 0),
        put(dir.join("plan_damaged.json"), "{", 2 * DAY),
        put(dir.join(".tmpAb12Cd"), "", 2 * HOUR),
        put(tree.locks().join(".tmpAb12Cd"), "", 2 * HOUR),
    ];
    let kept = [
        plan(&dir, "plan_active", -600, 3 * HOUR),
        put(dir.join("plan_active.approval.json"), "{}", 3 * HOUR),
        // Just expired: using it must still say so.
        plan(&dir, "plan_recent", 10 * MINUTE as i64, 3 * HOUR),
        // Written a moment ago, whatever its expiry says.
        plan(&dir, "plan_new", 5 * DAY as i64, 0),
        put(dir.join("plan_unreadable.json"), "{", 2 * HOUR),
        put(dir.join(".tmpZz98Yy"), "", 0),
        put(dir.join("notes.json"), "{}", 30 * DAY),
        put(dir.join(".tmpfile-of-mine"), "", 30 * DAY),
        put(tree.data.join("settings.toml"), "", 30 * DAY),
        put(tree.data.join(".tmpAb12Cd"), "", 30 * DAY),
        put(tree.locks().join("settings.lock"), "", 30 * DAY),
    ];
    let folder = dir.join("plan_folder.json");
    fs::create_dir(&folder).unwrap();

    // Switched off, nothing at all is removed.
    maintain_cache(&tree.data, false).unwrap();
    assert!(gone.iter().chain(&kept).all(|p| p.exists()));

    tree.clean();
    for path in &gone {
        assert!(!path.exists(), "{} was left", path.display());
    }
    for path in kept.iter().chain([&folder]) {
        assert!(path.exists(), "{} was removed", path.display());
    }
    assert_eq!(
        names(&tree.locks()),
        ["coordinator.lock", "plans.lock", "settings.lock"]
    );
}

#[test]
fn cleanup_keeps_held_run_locks_and_skips_busy_folders() {
    let tree = Tree::new();
    let locks = tree.locks();
    for id in ["run_1_2_3", "run_4_5_6"] {
        put(locks.join(format!("{id}.lock")), "", 30 * DAY);
        put(locks.join(format!("{id}.json")), "{}", 30 * DAY);
    }
    put(locks.join("run_7_8_9.json"), "{}", 0);
    put(locks.join("run_mine.lock"), "", 30 * DAY);
    let expired = plan(&tree.plans(), "plan_expired", 2 * DAY as i64, 2 * DAY);
    let open = |name: &str| {
        let file = File::options()
            .read(true)
            .write(true)
            .open(locks.join(name))
            .unwrap();
        file.lock().unwrap();
        file
    };
    let running = open("run_1_2_3.lock");
    let before = names(&locks);

    // While others hold the guards, cleanup returns at once and changes nothing.
    let guards = [open("coordinator.lock"), open("plans.lock")];
    tree.clean();
    assert_eq!(names(&locks), before);
    assert!(expired.exists());
    drop(guards);

    tree.clean();
    assert!(expired.exists(), "preserve plans during active transfers");
    let left = [
        "coordinator.lock",
        "plans.lock",
        "run_1_2_3.json",
        "run_1_2_3.lock",
        "run_mine.lock",
    ];
    assert_eq!(names(&locks), left);
    drop(running);
    tree.clean();
    assert!(!expired.exists());
    assert!(!locks.join("run_1_2_3.lock").exists());
    assert!(!locks.join("run_1_2_3.json").exists());
}

#[test]
fn cleanup_never_enters_linked_folders() {
    // A linked plan folder, then a linked cache root.
    let tree = Tree::new();
    let outside = tree.dir.path().join("outside");
    fs::create_dir_all(outside.join("plans")).unwrap();
    let target = plan(&outside.join("plans"), "plan_a", 9 * DAY as i64, 9 * DAY);
    fs::remove_dir(tree.plans()).unwrap();
    link_dir(&outside.join("plans"), &tree.plans());
    let inside = tree.locks().join("run_1_2_3.lock");
    fs::write(&inside, b"").unwrap();
    tree.clean();
    assert!(target.exists());
    assert!(!inside.exists(), "the real lock folder is still cleaned");

    fs::rename(tree.locks(), outside.join("locks")).unwrap();
    fs::write(outside.join("locks/run_1_2_3.lock"), b"").unwrap();
    // Neither call follows the link itself.
    #[cfg(windows)]
    fs::remove_dir(tree.plans()).unwrap();
    #[cfg(unix)]
    fs::remove_file(tree.plans()).unwrap();
    fs::remove_dir(cache_root(&tree.data)).unwrap();
    link_dir(&outside, &cache_root(&tree.data));
    tree.clean();
    assert!(target.exists());
    assert!(outside.join("locks/run_1_2_3.lock").exists());
}

#[test]
fn folders_of_older_versions_are_cleaned_but_unrelated_ones_are_not() {
    let tree = Tree::new();
    let plans = tree.data.join("plans");
    let locks = tree.data.join("locks");
    fs::create_dir(&plans).unwrap();
    fs::create_dir(&locks).unwrap();

    // Without the lock file these folders are not recognizably ours.
    let old = plan(&plans, "plan_old", 9 * DAY as i64, 9 * DAY);
    tree.clean();
    assert!(old.exists());
    assert_eq!(names(&plans), ["plan_old.json"]);

    // An older version may still be using a plan that has not expired.
    fs::write(plans.join("plans.lock"), b"").unwrap();
    fs::write(locks.join("coordinator.lock"), b"").unwrap();
    fs::write(locks.join("run_1_2_3.lock"), b"").unwrap();
    let live = plan(&plans, "plan_live", -600, 0);
    tree.clean();
    assert!(!old.exists() && live.exists());
    // Recently used, so the folders and their guards stay for now.
    assert_eq!(names(&plans), ["plan_live.json", "plans.lock"]);
    assert_eq!(names(&locks), ["coordinator.lock"]);
}

#[test]
fn cleanup_creates_nothing_and_requires_an_absolute_folder() {
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("data");
    fs::create_dir(&data).unwrap();
    maintain_cache(&data, true).unwrap();
    assert_eq!(names(dir.path()), ["data"]);
    assert_eq!(names(&data), Vec::<String>::new());
    assert_eq!(
        maintain_cache(Path::new("data"), true).unwrap_err().code,
        ErrorCode::InvalidArguments
    );
}

#[test]
fn data_directory_aliases_use_the_same_cache_and_locks() {
    let tree = Tree::new();
    let alias = tree.dir.path().join("alias");
    link_dir(&tree.data, &alias);
    assert_eq!(cache_root(&alias), cache_root(&tree.data));
}
