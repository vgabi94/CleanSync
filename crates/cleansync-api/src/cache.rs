//! Lifecycle of the disposable files under the cache root: stored plans, their
//! approvals and the run locks.
//!
//! Cleanup only removes regular files whose names CleanSync itself generates.
//! It holds the lock that guards each folder, never waits for one, and never
//! enters a linked folder. The guarding lock files stay in place, because
//! replacing one would let two processes hold "the same" lock.

use std::{
    collections::HashMap,
    fs::{self, File},
    io,
    path::{Path, PathBuf},
    sync::{Mutex, PoisonError},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use serde::Deserialize;

use crate::{ErrorCode, PortableState, SyncError, cache_root};

pub(crate) const COORDINATOR_LOCK: &str = "coordinator.lock";
pub(crate) const PLANS_LOCK: &str = "plans.lock";

/// Keep a plan this long after it expires, so using it still reports that it
/// expired. Also the minimum age of an abandoned temporary file.
const GRACE: Duration = Duration::from_secs(60 * 60);
/// Age at which unreadable plans and unused folders of older versions go away.
const RETIRE_AFTER: Duration = Duration::from_secs(24 * 60 * 60);
/// Shortest time between sweeps started by plan activity.
const SWEEP_INTERVAL: Duration = Duration::from_secs(10 * 60);

/// Remove expired plans, orphaned approvals, abandoned run locks and leftover
/// temporary files. Does nothing when `enabled` is false.
///
/// Cleanup is best effort. A file or folder that is busy or cannot be removed is
/// left for a later sweep, so this never prevents CleanSync from starting.
pub fn maintain_cache(data_dir: &Path, enabled: bool) -> Result<(), SyncError> {
    if !data_dir.is_absolute() {
        return Err(SyncError::new(
            ErrorCode::InvalidArguments,
            "Cache cleanup requires an absolute portable data directory",
        ));
    }
    // Startup counts as a sweep, so plan activity does not repeat it at once.
    sweep_due(data_dir, Instant::now());
    if enabled {
        sweep(data_dir, SystemTime::now());
    }
    Ok(())
}

/// Occasional cleanup for processes that stay open, such as the desktop app and
/// the MCP server. Call without holding any plan or run lock.
pub(crate) fn on_plan_activity(data_dir: &Path) {
    if sweep_due(data_dir, Instant::now())
        && let Ok(settings) = PortableState::load_settings(data_dir)
    {
        let _ = maintain_cache(data_dir, settings.auto_cleanup);
    }
}

/// The first call for a folder only starts its interval.
fn sweep_due(data_dir: &Path, now: Instant) -> bool {
    static LAST: Mutex<Option<HashMap<PathBuf, Instant>>> = Mutex::new(None);
    let mut last = LAST.lock().unwrap_or_else(PoisonError::into_inner);
    let last = last.get_or_insert_default();
    match last.get(data_dir) {
        Some(at) if now.saturating_duration_since(*at) < SWEEP_INTERVAL => false,
        previous => {
            let due = previous.is_some();
            last.insert(data_dir.to_owned(), now);
            due
        }
    }
}

fn sweep(data_dir: &Path, now: SystemTime) {
    let cache = cache_root(data_dir);
    let temp = cache.join("temp");
    if is_real_dir(&cache) && is_real_dir(&temp) {
        for (path, name) in regular_files(&temp).unwrap_or_default() {
            if name.strip_prefix(crate::staging::PREFIX).is_some_and(|id| {
                id.len() == 6 && id.bytes().all(|byte| byte.is_ascii_alphanumeric())
            }) && older_than(&path, GRACE, now)
                && let Some(_guard) = try_guard(&path)
            {
                let _ = fs::remove_file(path);
            }
        }
    }

    // Only retire known, unlocked, empty files left by the old store layout.
    for (folder, name) in [
        ("", "settings.lock"),
        ("profiles", "profiles.lock"),
        ("baselines", "baselines.lock"),
        ("history", "history.lock"),
        ("logs", "mcp-audit.lock"),
    ] {
        let dir = data_dir.join(folder);
        let path = dir.join(name);
        if is_real_dir(&dir)
            && older_than(&path, RETIRE_AFTER, now)
            && let Some(guard) = try_guard(&path)
            && guard.metadata().is_ok_and(|m| m.len() == 0)
        {
            let _ = fs::remove_file(path);
        }
    }

    let locks = cache.join("locks");
    if is_real_dir(&cache) && is_real_dir(&locks) {
        if let Some(_guard) = try_guard(&locks.join(COORDINATOR_LOCK)) {
            sweep_locks(&locks, now);
        }
        let plans = cache.join("plans");
        if is_real_dir(&plans)
            && !has_run_lock(&locks)
            && let Some(_guard) = try_guard(&locks.join(PLANS_LOCK))
        {
            sweep_plans(&plans, now);
        }
    }

    // Versions up to 0.1.1 kept both folders inside the data directory, each
    // with its own lock file. Without that file, the folder is not ours.
    type Sweep = fn(&Path, SystemTime);
    for (name, lock, clean) in [
        ("locks", COORDINATOR_LOCK, sweep_locks as Sweep),
        ("plans", PLANS_LOCK, sweep_plans as Sweep),
    ] {
        let dir = data_dir.join(name);
        if !is_real_dir(&dir) {
            continue;
        }
        let unused = older_than(&dir, RETIRE_AFTER, now);
        let Some(guard) = try_guard(&dir.join(lock)) else {
            continue;
        };
        clean(&dir, now);
        let only_lock_left = fs::read_dir(&dir)
            .is_ok_and(|mut entries| entries.all(|e| e.is_ok_and(|e| e.file_name() == lock)));
        if unused && only_lock_left && fs::remove_file(dir.join(lock)).is_ok() {
            drop(guard);
            // Fails harmlessly if anything has appeared in the folder.
            let _ = fs::remove_dir(&dir);
        }
    }
}

// Even an expired plan may still belong to a long-running transfer.
fn has_run_lock(dir: &Path) -> bool {
    regular_files(dir).map_or(true, |files| {
        files
            .iter()
            .any(|(_, name)| name.strip_suffix(".lock").is_some_and(is_run_name))
    })
}

/// Call while holding the folder's coordinator lock.
fn sweep_locks(dir: &Path, now: SystemTime) {
    let _ = active_run_locks(dir);
    for (path, name) in regular_files(dir).unwrap_or_default() {
        // A manifest is always written before its lock, under the coordinator.
        let orphan_manifest = name.strip_suffix(".json").is_some_and(is_run_name)
            && is_missing(&path.with_extension("lock"));
        if orphan_manifest || is_abandoned_temp(&path, &name, now) {
            let _ = fs::remove_file(&path);
        }
    }
}

/// Call while holding the lock that guards plan writes in this folder.
fn sweep_plans(dir: &Path, now: SystemTime) {
    let files = regular_files(dir).unwrap_or_default();
    for (path, name) in &files {
        let is_plan = name.strip_suffix(".json").is_some_and(|id| {
            crate::plan_store::validate_plan_id(id).is_ok() && is_finished_plan(path, id, now)
        });
        if is_plan || is_abandoned_temp(path, name, now) {
            let _ = fs::remove_file(path);
        }
    }
    // After the plans, so approvals of plans removed above go as well.
    for (path, name) in &files {
        if let Some(id) = name.strip_suffix(".approval.json")
            && crate::plan_store::validate_plan_id(id).is_ok()
            && is_missing(&dir.join(format!("{id}.json")))
        {
            let _ = fs::remove_file(path);
        }
    }
}

/// Only the fields cleanup needs, so plans of other versions can be read too.
#[derive(Deserialize)]
struct PlanHeader {
    plan: PlanExpiry,
}

#[derive(Deserialize)]
struct PlanExpiry {
    plan_id: String,
    expires_at_unix_s: i64,
}

fn is_finished_plan(path: &Path, id: &str, now: SystemTime) -> bool {
    // Plans can be large. Skip reading any that cannot be removed yet.
    if !older_than(path, GRACE, now) {
        return false;
    }
    let Ok(bytes) = fs::read(path) else {
        return false;
    };
    match serde_json::from_slice::<PlanHeader>(&bytes) {
        Ok(PlanHeader { plan }) if plan.plan_id == id => {
            let now = now
                .duration_since(UNIX_EPOCH)
                .map_or(0, |d| d.as_secs() as i64);
            plan.expires_at_unix_s
                .saturating_add(GRACE.as_secs() as i64)
                <= now
        }
        // Damaged, so it can never run.
        _ => older_than(path, RETIRE_AFTER, now),
    }
}

/// List run locks held by a live process, and remove those of ended ones.
/// Call while holding the folder's coordinator lock.
pub(crate) fn active_run_locks(dir: &Path) -> io::Result<Vec<PathBuf>> {
    if !is_missing(dir) && !is_real_dir(dir) {
        return Err(io::Error::other("Invalid run lock directory"));
    }
    let mut active = Vec::new();
    for (path, name) in regular_files(dir)? {
        if !name.strip_suffix(".lock").is_some_and(is_run_name) {
            continue;
        }
        match File::options().read(true).write(true).open(&path) {
            Ok(file) => {
                if file.try_lock().is_err() {
                    active.push(path);
                    continue;
                }
                // The OS released the lock, so its owner is gone.
                drop(file);
                let _ = fs::remove_file(&path);
                let _ = fs::remove_file(path.with_extension("json"));
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            // Assume the worst about a lock that cannot be checked.
            Err(_) => active.push(path),
        }
    }
    Ok(active)
}

/// Wait for the coordinator of an existing lock folder. `None` when no process
/// ever took a run lock there.
pub(crate) fn run_coordinator(locks_dir: &Path) -> io::Result<Option<File>> {
    if !is_missing(locks_dir) && !is_real_dir(locks_dir) {
        return Err(io::Error::other("Invalid run lock directory"));
    }
    match open_existing(&locks_dir.join(COORDINATOR_LOCK)) {
        Ok(file) => {
            file.lock()?;
            Ok(Some(file))
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

/// Never creates the file: without it there has been no activity to clean up.
fn try_guard(path: &Path) -> Option<File> {
    if !path.symlink_metadata().is_ok_and(|m| m.is_file()) {
        return None;
    }
    let file = open_existing(path).ok()?;
    file.try_lock().is_ok().then_some(file)
}

fn open_existing(path: &Path) -> io::Result<File> {
    File::options().read(true).write(true).open(path)
}

/// Regular files with Unicode names. Links and folders are left out.
fn regular_files(dir: &Path) -> io::Result<Vec<(PathBuf, String)>> {
    let entries = match fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(e),
    };
    let mut files = Vec::new();
    for entry in entries {
        let entry = entry?;
        // Does not follow links. An entry can vanish while listing.
        if entry.file_type().is_ok_and(|t| t.is_file())
            && let Ok(name) = entry.file_name().into_string()
        {
            files.push((entry.path(), name));
        }
    }
    Ok(files)
}

/// True for a folder that is not a symbolic link or a junction.
fn is_real_dir(path: &Path) -> bool {
    path.symlink_metadata().is_ok_and(|m| m.is_dir())
}

fn is_missing(path: &Path) -> bool {
    path.symlink_metadata()
        .is_err_and(|e| e.kind() == io::ErrorKind::NotFound)
}

/// False when the age is unknown or the timestamp is in the future.
fn older_than(path: &Path, age: Duration, now: SystemTime) -> bool {
    path.symlink_metadata()
        .and_then(|m| m.modified())
        .is_ok_and(|at| now.duration_since(at).is_ok_and(|elapsed| elapsed >= age))
}

/// `run_<process>_<time>_<sequence>`, as written by the plan store.
fn is_run_name(stem: &str) -> bool {
    stem.strip_prefix("run_").is_some_and(|id| {
        let mut parts = 0;
        id.split('_').all(|part| {
            parts += 1;
            !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit())
        }) && parts == 3
    })
}

/// Atomic writes stage under `.tmp` and six random characters.
fn is_abandoned_temp(path: &Path, name: &str, now: SystemTime) -> bool {
    name.strip_prefix(".tmp")
        .is_some_and(|id| id.len() == 6 && id.bytes().all(|b| b.is_ascii_alphanumeric()))
        && older_than(path, GRACE, now)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn activity_sweeps_wait_for_the_interval_per_folder() {
        let start = Instant::now();
        let (a, b) = (Path::new("throttle-a"), Path::new("throttle-b"));
        assert!(!sweep_due(a, start), "the first call starts the interval");
        assert!(!sweep_due(a, start + SWEEP_INTERVAL / 2));
        assert!(
            !sweep_due(b, start + SWEEP_INTERVAL),
            "folders are separate"
        );
        assert!(sweep_due(a, start + SWEEP_INTERVAL));
        assert!(!sweep_due(a, start + SWEEP_INTERVAL));
        assert!(sweep_due(a, start + SWEEP_INTERVAL * 2));
    }

    #[test]
    fn unused_folders_of_older_versions_are_retired_once_empty() {
        let dir = tempfile::tempdir().unwrap();
        let data = dir.path().join("data");
        let (plans, locks) = (data.join("plans"), data.join("locks"));
        fs::create_dir_all(&plans).unwrap();
        fs::create_dir_all(&locks).unwrap();
        fs::write(plans.join(PLANS_LOCK), b"").unwrap();
        fs::write(plans.join("mine.txt"), b"").unwrap();
        fs::write(locks.join(COORDINATOR_LOCK), b"").unwrap();
        let later = SystemTime::now() + RETIRE_AFTER * 2;

        sweep(&data, SystemTime::now());
        assert!(locks.join(COORDINATOR_LOCK).exists(), "used recently");
        let busy = open_existing(&locks.join(COORDINATOR_LOCK)).unwrap();
        busy.lock().unwrap();
        sweep(&data, later);
        assert!(locks.join(COORDINATOR_LOCK).exists(), "in use");
        drop(busy);
        sweep(&data, later);
        assert!(!locks.exists());
        assert!(plans.join("mine.txt").exists());
        assert!(plans.join(PLANS_LOCK).exists());
    }

    #[test]
    fn only_generated_names_match() {
        assert!(is_run_name("run_12_1700000000_3"));
        for other in [
            "run_",
            "run_1_2",
            "run_1_2_3_4",
            "run_1__3",
            "run_a_2_3",
            "x",
        ] {
            assert!(!is_run_name(other), "{other}");
        }
    }
}
