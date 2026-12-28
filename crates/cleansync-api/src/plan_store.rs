//! Immutable plan persistence, approval binding, live revalidation and
//! cross-process overlapping write locks.

use std::{
    collections::{BTreeMap, BTreeSet},
    fs::{self, File},
    io::{self, Write},
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
    time::{SystemTime, UNIX_EPOCH},
};

use cleansync_core::{resolve_lock_path, resolved_paths_overlap};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use tempfile::NamedTempFile;

use crate::{
    CancellationToken, CompareOptions, ErrorCode, ErrorLocation, FilterOptions, Plan, Profile,
    RunRequest, ScanOutcome, Side, SyncError, SyncMode, cache, store_lock,
};

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ApprovalActor {
    DesktopUser,
    CliUser,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StoredPlan {
    pub schema_version: u8,
    pub action_digest: String,
    pub plan: Plan,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PlanApproval {
    pub schema_version: u8,
    pub plan_id: String,
    pub action_digest: String,
    pub approved_at_unix_s: i64,
    pub actor: ApprovalActor,
}

/// Active exclusive lock over the resolved roots of one sync execution.
/// Dropping the guard releases the OS file lock and removes its registry file.
#[derive(Debug)]
pub struct WriteLockGuard {
    file: Option<File>,
    path: PathBuf,
}

impl Drop for WriteLockGuard {
    fn drop(&mut self) {
        // Close first. Some Windows file systems keep a deleted name until then.
        drop(self.file.take());
        let _ = fs::remove_file(&self.path);
        let _ = fs::remove_file(self.path.with_extension("json"));
    }
}

/// A plan proven unexpired, approved (when required), fresh against the live
/// filesystem, and holding exclusive cross-process locks on affected roots.
#[derive(Debug)]
pub struct ValidatedPlan {
    pub plan: Plan,
    pub action_digest: String,
    pub approval: Option<PlanApproval>,
    pub _lock: WriteLockGuard,
}

#[derive(Serialize, Deserialize)]
struct LockRecord {
    pid: u32,
    roots: Vec<LockedRoot>,
}

#[derive(Clone, Serialize, Deserialize)]
struct LockedRoot {
    path: PathBuf,
    writable: bool,
}

/// Persistent plan store in the cache root of a portable data directory. Plans
/// are disposable: losing one only means comparing again.
#[derive(Clone, Debug)]
pub struct PlanStore {
    data_dir: PathBuf,
    plans_dir: PathBuf,
    locks_dir: PathBuf,
}

impl PlanStore {
    pub fn open(data_dir: &Path) -> Result<Self, SyncError> {
        if !data_dir.is_absolute() {
            return Err(SyncError::new(
                ErrorCode::InvalidArguments,
                "Plan store requires an absolute portable data directory",
            ));
        }
        fs::create_dir_all(data_dir).map_err(io_err)?;
        let locks_dir = store_lock::directory(data_dir, "locks").map_err(io_err)?;
        let plans_dir = store_lock::directory(data_dir, "plans").map_err(io_err)?;
        Ok(Self {
            data_dir: data_dir.to_owned(),
            plans_dir,
            locks_dir,
        })
    }

    pub fn save(&self, plan: &Plan) -> Result<StoredPlan, SyncError> {
        validate_plan_id(&plan.plan_id)?;
        cache::on_plan_activity(&self.data_dir);
        let _lock = self.lock_plans()?;
        let path = self.plan_path(&plan.plan_id);
        if path.exists() {
            return Err(SyncError::new(
                ErrorCode::SafetyCheckFailed,
                format!("Plan {} already exists and is immutable", plan.plan_id),
            ));
        }
        let stored = StoredPlan {
            schema_version: crate::SCHEMA_VERSION,
            action_digest: plan.action_digest(),
            plan: plan.clone(),
        };
        write_atomic(&self.plans_dir, &path, &stored)?;
        Ok(stored)
    }

    pub fn load(&self, plan_id: &str) -> Result<StoredPlan, SyncError> {
        validate_plan_id(plan_id)?;
        let path = self.plan_path(plan_id);
        let text = fs::read_to_string(&path).map_err(|e| {
            if e.kind() != io::ErrorKind::NotFound {
                io_err(e)
            } else if self.legacy_plan_path(plan_id).is_file() {
                older_version(plan_id)
            } else {
                SyncError::new(
                    ErrorCode::PathUnavailable,
                    format!("Unknown plan {plan_id}"),
                )
            }
        })?;
        let stored: StoredPlan = serde_json::from_str(&text).map_err(|e| {
            SyncError::new(
                ErrorCode::SafetyCheckFailed,
                format!("Stored plan {plan_id} is corrupted: {e}"),
            )
        })?;
        if stored.schema_version != crate::SCHEMA_VERSION {
            return Err(older_version(plan_id));
        }
        if stored.plan.plan_id != plan_id || stored.action_digest != stored.plan.action_digest() {
            return Err(SyncError::new(
                ErrorCode::SafetyCheckFailed,
                format!("Stored plan {plan_id} failed integrity verification"),
            ));
        }
        Ok(stored)
    }

    pub fn approve(
        &self,
        plan_id: &str,
        expected_digest: &str,
        actor: ApprovalActor,
        now_unix_s: i64,
    ) -> Result<PlanApproval, SyncError> {
        validate_plan_id(plan_id)?;
        let _lock = self.lock_plans()?;
        let stored = self.load(plan_id)?;
        if stored.plan.is_expired(now_unix_s) {
            return Err(SyncError::new(
                ErrorCode::StalePlan,
                format!("Plan {plan_id} has expired. Create a fresh plan before approving."),
            ));
        }
        if stored.action_digest != expected_digest {
            return Err(SyncError::new(
                ErrorCode::StalePlan,
                format!("Approval digest does not match plan {plan_id}. Re-review the plan."),
            ));
        }
        let approval = PlanApproval {
            schema_version: crate::SCHEMA_VERSION,
            plan_id: plan_id.to_owned(),
            action_digest: stored.action_digest,
            approved_at_unix_s: now_unix_s,
            actor,
        };
        let path = self.approval_path(plan_id);
        write_atomic(&self.plans_dir, &path, &approval)?;
        Ok(approval)
    }

    pub fn load_approval(&self, plan_id: &str) -> Result<Option<PlanApproval>, SyncError> {
        validate_plan_id(plan_id)?;
        let path = self.approval_path(plan_id);
        match fs::read_to_string(&path) {
            Ok(text) => {
                let approval: PlanApproval = serde_json::from_str(&text).map_err(|e| {
                    SyncError::new(
                        ErrorCode::SafetyCheckFailed,
                        format!("Approval record for {plan_id} is corrupted: {e}"),
                    )
                })?;
                if approval.plan_id != plan_id {
                    return Err(SyncError::new(
                        ErrorCode::SafetyCheckFailed,
                        format!("Approval record does not match plan {plan_id}"),
                    ));
                }
                Ok(Some(approval))
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(io_err(e)),
        }
    }

    /// Acquire exclusive cross-process write locks for all roots of a profile.
    /// Overlapping writes (and reading a root another process is writing) fail
    /// with `SafetyCheckFailed`. Locks from crashed processes are cleaned up.
    pub fn acquire_write_lock(&self, profile: &Profile) -> Result<WriteLockGuard, SyncError> {
        let desired = collect_locked_roots(profile)?;
        let _coordinator =
            store_lock::acquire(&self.data_dir, cache::COORDINATOR_LOCK).map_err(io_err)?;
        // A version up to 0.1.1 can still be running, with its locks in the data
        // directory. It only ever takes its own coordinator, so this order is safe.
        let legacy_dir = self.data_dir.join("locks");
        let _legacy = cache::run_coordinator(&legacy_dir).map_err(io_err)?;

        let mut active = cache::active_run_locks(&self.locks_dir).map_err(io_err)?;
        active.extend(cache::active_run_locks(&legacy_dir).map_err(io_err)?);
        for path in active {
            // Active lock held by another process/thread: read its manifest sibling.
            // An active lock with an unreadable manifest fails closed.
            let existing = fs::read_to_string(path.with_extension("json"))
                .ok()
                .and_then(|s| serde_json::from_str::<LockRecord>(&s).ok())
                .ok_or_else(|| {
                    SyncError::new(
                        ErrorCode::SafetyCheckFailed,
                        "Another synchronization job holds an unreadable root lock",
                    )
                })?;
            for ours in &desired {
                for theirs in &existing.roots {
                    if (ours.writable || theirs.writable)
                        && resolved_paths_overlap(&ours.path, &theirs.path)?
                    {
                        return Err(SyncError::new(
                            ErrorCode::SafetyCheckFailed,
                            format!(
                                "Overlapping folder root is busy in another operation ({})",
                                ours.path.display()
                            ),
                        ));
                    }
                }
            }
        }

        static NEXT_LOCK: AtomicU64 = AtomicU64::new(1);
        let seq = NEXT_LOCK.fetch_add(1, Ordering::Relaxed);
        let id = format!("{}_{}_{}", std::process::id(), now_unix_s(), seq);
        let lock_path = self.locks_dir.join(format!("run_{id}.lock"));
        let manifest_path = lock_path.with_extension("json");
        let record = LockRecord {
            pid: std::process::id(),
            roots: desired,
        };
        write_atomic(&self.locks_dir, &manifest_path, &record)?;
        let file = File::options()
            .read(true)
            .write(true)
            .create_new(true)
            .open(&lock_path)
            .map_err(io_err)?;
        file.try_lock().map_err(|_| {
            SyncError::new(
                ErrorCode::SafetyCheckFailed,
                "Could not lock execution slot",
            )
        })?;
        // Clean up the manifest alongside the lock file via a wrapper drop.
        Ok(WriteLockGuard {
            file: Some(file),
            path: lock_path,
        })
    }

    /// Revalidate expiry, approval binding, cross-process write locks, filter
    /// decisions and live filesystem state before execution.
    pub fn revalidate(
        &self,
        plan_id: &str,
        filter_options: &FilterOptions,
        now_unix_s: i64,
        require_approval_override: bool,
        cancel: &CancellationToken,
    ) -> Result<ValidatedPlan, SyncError> {
        cancel.check()?;
        let stored = self.load(plan_id)?;
        let plan = &stored.plan;
        if plan.is_expired(now_unix_s) {
            return Err(SyncError::new(
                ErrorCode::StalePlan,
                format!("Plan {plan_id} expired. Run compare and create a new plan."),
            ));
        }

        let approval = self.load_approval(plan_id)?;
        let must_approve = plan.requires_approval || require_approval_override;
        if let Some(ref record) = approval {
            if record.action_digest != stored.action_digest {
                return Err(SyncError::new(
                    ErrorCode::StalePlan,
                    format!("Approval for {plan_id} does not match the current plan actions"),
                ));
            }
        } else if must_approve {
            return Err(SyncError::new(
                ErrorCode::SafetyCheckFailed,
                format!("Plan {plan_id} requires explicit approval before execution"),
            ));
        }

        // Acquire cross-process write locks before re-scanning so no concurrent
        // writer can race between revalidation and execution.
        let lock = self.acquire_write_lock(&plan.profile)?;

        let base = plan
            .profile
            .folders
            .first()
            .and_then(|p| p.left.parent())
            .filter(|p| p.is_absolute())
            .ok_or_else(|| {
                SyncError::new(
                    ErrorCode::SafetyCheckFailed,
                    "Stored plan roots must be resolved absolute paths",
                )
            })?;
        let options = FilterOptions {
            data_dir: Some(self.data_dir.clone()),
            ..filter_options.clone()
        };
        let scan = RunRequest {
            profile: plan.profile.clone(),
            excluded_pairs: BTreeSet::new(),
        }
        .scan(base, &options, cancel, |_| {})?;
        let report = scan.compare(CompareOptions::default(), cancel, |_| {})?;
        report.scan().require_complete()?;

        // Check every pair and entry against the saved snapshot. Any added,
        // removed, modified, or differently filtered entry invalidates the plan.
        for (pair, _diffs) in report.pairs() {
            let expected_for_pair: BTreeMap<_, _> = plan
                .items
                .iter()
                .filter(|item| item.expected.key.pair_id == pair.pair_id)
                .map(|item| (&item.expected.key.relative_path, &item.expected))
                .collect();

            if pair.root_exclusion.is_some() {
                if !expected_for_pair.is_empty() {
                    return Err(SyncError {
                        code: ErrorCode::StalePlan,
                        message: "Filter rules changed: root is now protected".into(),
                        location: Some(ErrorLocation {
                            pair_id: pair.pair_id,
                            side: None,
                            relative_path: None,
                        }),
                    });
                }
                continue;
            }

            if pair.entries.len() != expected_for_pair.len() {
                return Err(SyncError {
                    code: ErrorCode::StalePlan,
                    message: format!(
                        "Folder contents or ignore rules changed since plan {plan_id} was created"
                    ),
                    location: Some(ErrorLocation {
                        pair_id: pair.pair_id,
                        side: None,
                        relative_path: None,
                    }),
                });
            }

            let mut planned_bypasses: Vec<_> = plan
                .applied_bypasses
                .iter()
                .filter(|b| b.pair_id == pair.pair_id)
                .cloned()
                .collect();
            planned_bypasses.sort();
            planned_bypasses.dedup();
            let mut live_bypasses = pair.applied_bypasses.clone();
            live_bypasses.sort();
            live_bypasses.dedup();
            if live_bypasses != planned_bypasses {
                return Err(SyncError {
                    code: ErrorCode::StalePlan,
                    message: format!(
                        "Ignore rules or file bypasses changed since plan {plan_id} was created"
                    ),
                    location: Some(ErrorLocation {
                        pair_id: pair.pair_id,
                        side: None,
                        relative_path: None,
                    }),
                });
            }

            for live in &pair.entries {
                let Some(expected) = expected_for_pair.get(&live.key.relative_path) else {
                    return Err(SyncError {
                        code: ErrorCode::StalePlan,
                        message: format!(
                            "Unexpected path {} appeared after planning",
                            live.key.relative_path.as_path().display()
                        ),
                        location: Some(ErrorLocation {
                            pair_id: pair.pair_id,
                            side: None,
                            relative_path: Some(live.key.relative_path.clone()),
                        }),
                    });
                };
                if !outcomes_match(&expected.left, &live.left)
                    || !outcomes_match(&expected.right, &live.right)
                {
                    return Err(SyncError {
                        code: ErrorCode::StalePlan,
                        message: format!(
                            "Path {} changed since plan {plan_id} was created",
                            live.key.relative_path.as_path().display()
                        ),
                        location: Some(ErrorLocation {
                            pair_id: pair.pair_id,
                            side: None,
                            relative_path: Some(live.key.relative_path.clone()),
                        }),
                    });
                }
            }
        }

        Ok(ValidatedPlan {
            plan: stored.plan,
            action_digest: stored.action_digest,
            approval,
            _lock: lock,
        })
    }

    fn plan_path(&self, plan_id: &str) -> PathBuf {
        self.plans_dir.join(format!("{plan_id}.json"))
    }

    fn approval_path(&self, plan_id: &str) -> PathBuf {
        self.plans_dir.join(format!("{plan_id}.approval.json"))
    }

    /// Where versions up to 0.1.1 stored plans. These are never executed, because
    /// they were planned under different rules.
    fn legacy_plan_path(&self, plan_id: &str) -> PathBuf {
        self.data_dir.join("plans").join(format!("{plan_id}.json"))
    }

    fn lock_plans(&self) -> Result<File, SyncError> {
        store_lock::acquire(&self.data_dir, cache::PLANS_LOCK).map_err(io_err)
    }
}

fn older_version(plan_id: &str) -> SyncError {
    SyncError::new(
        ErrorCode::StalePlan,
        format!(
            "Plan {plan_id} was created by a different CleanSync version. Run compare and create a new plan."
        ),
    )
}

pub fn now_unix_s() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as i64)
}

fn collect_locked_roots(profile: &Profile) -> Result<Vec<LockedRoot>, SyncError> {
    let both_writable = !matches!(profile.mode, SyncMode::Update | SyncMode::Mirror);
    let mut roots = Vec::with_capacity(profile.folders.len() * 2);
    for pair in &profile.folders {
        roots.push(LockedRoot {
            path: resolve_lock_path(&pair.left, Side::Left)?,
            writable: both_writable,
        });
        roots.push(LockedRoot {
            path: resolve_lock_path(&pair.right, Side::Right)?,
            writable: true,
        });
    }
    Ok(roots)
}

fn outcomes_match(expected: &ScanOutcome, live: &ScanOutcome) -> bool {
    match (expected, live) {
        (ScanOutcome::Present { state: a }, ScanOutcome::Present { state: b }) => {
            a.kind == b.kind
                && a.size_bytes == b.size_bytes
                && a.modified_unix_ns == b.modified_unix_ns
                && a.blake3 == b.blake3
        }
        (ScanOutcome::Missing, ScanOutcome::Missing) => true,
        (ScanOutcome::Excluded { exclusion: a }, ScanOutcome::Excluded { exclusion: b }) => a == b,
        _ => false,
    }
}

pub(crate) fn validate_plan_id(plan_id: &str) -> Result<(), SyncError> {
    let valid = plan_id.starts_with("plan_")
        && plan_id.len() > 5
        && plan_id.len() <= 80
        && plan_id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-');
    if !valid {
        return Err(SyncError::new(
            ErrorCode::InvalidArguments,
            format!("Invalid plan ID: {plan_id}"),
        ));
    }
    Ok(())
}

fn write_atomic<T: Serialize>(dir: &Path, target: &Path, value: &T) -> Result<(), SyncError> {
    let bytes = serde_json::to_vec_pretty(value)
        .map_err(|e| SyncError::new(ErrorCode::Unexpected, e.to_string()))?;
    let mut staged = NamedTempFile::new_in(dir).map_err(io_err)?;
    staged.write_all(&bytes).map_err(io_err)?;
    staged.as_file().sync_all().map_err(io_err)?;
    staged.persist(target).map_err(|e| io_err(e.error))?;
    Ok(())
}

fn io_err(error: io::Error) -> SyncError {
    let code = match error.kind() {
        io::ErrorKind::PermissionDenied | io::ErrorKind::ReadOnlyFilesystem => {
            ErrorCode::PermissionDenied
        }
        io::ErrorKind::NotFound => ErrorCode::PathUnavailable,
        _ => ErrorCode::Unexpected,
    };
    SyncError::new(code, error.to_string())
}
