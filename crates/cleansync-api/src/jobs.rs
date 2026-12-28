//! Job coordinator, transfer monitor telemetry (frame 09) and safe plan execution.

use std::{
    collections::HashMap,
    path::Path,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};

use crate::{
    Action, ActionEvent, CancellationToken, CopyBackend, CopyConcurrency, CopyOptions,
    DeletionPolicy, EntryKey, ErrorCode, FilterOptions, HistoryStore, IssueSeverity, JobState,
    OperationKind, PairId, Plan, PlanStore, PortableState, RemoveOptions, RunIssue, RunOutcome,
    RunRecord, Side, SyncError, TransferSnapshot, TransferStage, TransferTracker, TrashAdapter,
    ValidatedPlan, execute_copies, execute_deletions, plan_store::now_unix_s, planned_copy_limit,
    preflight_destinations, resolve_copy_concurrency, run_log::write_run_log,
    validate_copy_concurrency,
};

/// Snapshots copy the whole activity list, which costs more than a tiny file.
const PROGRESS_INTERVAL_MS: u64 = 100;

/// Monotonic millisecond clock, injectable for deterministic transfer rate tests.
pub trait MonotonicClock: Send + Sync {
    fn now_ms(&self) -> u64;
}

pub struct SystemClock {
    origin: Instant,
}

impl Default for SystemClock {
    fn default() -> Self {
        Self {
            origin: Instant::now(),
        }
    }
}

impl MonotonicClock for SystemClock {
    fn now_ms(&self) -> u64 {
        self.origin.elapsed().as_millis() as u64
    }
}

/// Thread-safe registry tracking live jobs within a server or desktop process
/// so status queries and cancellation requests reach running transfers.
#[derive(Clone, Default)]
pub struct ActiveJobRegistry {
    jobs: Arc<Mutex<HashMap<String, ActiveJobEntry>>>,
}

#[derive(Clone)]
struct ActiveJobEntry {
    plan_id: String,
    started_at_unix_s: i64,
    cancel: CancellationToken,
    snapshot: Arc<Mutex<TransferSnapshot>>,
}

impl ActiveJobRegistry {
    pub fn register(
        &self,
        job_id: String,
        plan_id: String,
        started_at_unix_s: i64,
        cancel: CancellationToken,
        initial: TransferSnapshot,
    ) {
        self.jobs.lock().unwrap().insert(
            job_id,
            ActiveJobEntry {
                plan_id,
                started_at_unix_s,
                cancel,
                snapshot: Arc::new(Mutex::new(initial)),
            },
        );
    }

    pub fn update(&self, job_id: &str, snap: TransferSnapshot) {
        if let Some(entry) = self.jobs.lock().unwrap().get(job_id) {
            *entry.snapshot.lock().unwrap() = snap;
        }
    }

    pub fn remove(&self, job_id: &str) {
        self.jobs.lock().unwrap().remove(job_id);
    }

    pub fn snapshot(&self, job_id: &str) -> Option<(String, i64, TransferSnapshot)> {
        let map = self.jobs.lock().unwrap();
        let entry = map.get(job_id)?;
        Some((
            entry.plan_id.clone(),
            entry.started_at_unix_s,
            entry.snapshot.lock().unwrap().clone(),
        ))
    }

    pub fn cancel(&self, job_id: &str) -> bool {
        if let Some(entry) = self.jobs.lock().unwrap().get(job_id) {
            entry.cancel.cancel();
            true
        } else {
            false
        }
    }

    pub fn list_ids(&self) -> Vec<(String, String, i64)> {
        self.jobs
            .lock()
            .unwrap()
            .iter()
            .map(|(id, e)| (id.clone(), e.plan_id.clone(), e.started_at_unix_s))
            .collect()
    }
}

/// Coalesces ordinary updates and delivers every snapshot in order.
struct Publisher<'a> {
    job_id: &'a str,
    tracker: Mutex<TransferTracker>,
    clock: &'a dyn MonotonicClock,
    cancel: &'a CancellationToken,
    registry: Option<&'a ActiveJobRegistry>,
    on_progress: &'a (dyn Fn(TransferSnapshot) + Send + Sync),
    /// Held while delivering, so an older snapshot never follows a newer one.
    last_ms: Mutex<Option<u64>>,
    stopped: AtomicBool,
}

impl Publisher<'_> {
    fn event(&self, event: ActionEvent) {
        let changed = {
            let mut tracker = self.tracker.lock().unwrap();
            let now = self.clock.now_ms();
            let changed = self.sync_controls(&mut tracker, now);
            tracker.apply(event, now);
            changed
        };
        if changed {
            self.publish_now();
        } else {
            self.publish_soon();
        }
    }

    fn change(&self, change: impl FnOnce(&mut TransferTracker, u64)) {
        {
            let mut tracker = self.tracker.lock().unwrap();
            let now = self.clock.now_ms();
            self.sync_controls(&mut tracker, now);
            change(&mut tracker, now);
        }
        self.publish_now();
    }

    /// Match the user's pause and cancel requests. Returns whether they changed.
    fn sync_controls(&self, tracker: &mut TransferTracker, now: u64) -> bool {
        let paused = tracker.set_paused(self.cancel.is_settled(), now);
        let cancelling = tracker.set_cancelling(self.cancel.is_cancelled());
        paused || cancelling
    }

    fn publish_now(&self) {
        self.deliver(&mut self.last_ms.lock().unwrap());
    }

    fn publish_soon(&self) {
        // Another thread is already delivering. The ticker covers the rest.
        let Ok(mut last) = self.last_ms.try_lock() else {
            return;
        };
        let now = self.clock.now_ms();
        if last.is_none_or(|at| now.saturating_sub(at) >= PROGRESS_INTERVAL_MS) {
            self.deliver(&mut last);
        }
    }

    fn deliver(&self, last: &mut Option<u64>) {
        let now = self.clock.now_ms();
        *last = Some(now);
        let snapshot = self.tracker.lock().unwrap().snapshot(now);
        if let Some(registry) = self.registry {
            registry.update(self.job_id, snapshot.clone());
        }
        (self.on_progress)(snapshot);
    }

    /// Keeps time, stalls and pauses visible while no events arrive.
    fn tick_until_stopped(&self) {
        while !self.stopped.load(Ordering::Acquire) {
            std::thread::park_timeout(Duration::from_millis(PROGRESS_INTERVAL_MS));
            let (changed, paused) = {
                let mut tracker = self.tracker.lock().unwrap();
                let now = self.clock.now_ms();
                let changed = self.sync_controls(&mut tracker, now);
                (changed, tracker.is_paused())
            };
            if changed {
                self.publish_now();
            } else if !paused {
                self.publish_soon();
            }
        }
    }
}

struct StopTicker<'a>(&'a Publisher<'a>, std::thread::Thread);

impl Drop for StopTicker<'_> {
    fn drop(&mut self) {
        self.0.stopped.store(true, Ordering::Release);
        self.1.unpark();
    }
}

#[derive(Clone, Debug, Default)]
pub struct ExecuteOptions {
    pub profile_id: Option<String>,
    pub dry_run: bool,
    pub allow_permanent: bool,
    pub require_approval_override: bool,
    pub concurrency: Option<CopyConcurrency>,
    pub verify_after_copy: Option<bool>,
    pub now_unix_s: Option<i64>,
    pub filter_options: FilterOptions,
}

/// Copy settings after combining this run, the profile and the app settings.
struct Tuning {
    concurrency: CopyConcurrency,
    batch_files: Option<usize>,
    keep_sync_logs: bool,
}

impl Tuning {
    fn load(data_dir: &Path, options: &ExecuteOptions, plan: &Plan) -> Result<Self, SyncError> {
        // These only affect speed, so unreadable settings must not stop a sync.
        let app = PortableState::load_settings(data_dir).ok();
        Ok(Self {
            concurrency: resolve_copy_concurrency(
                options.concurrency,
                plan.profile.performance.copy_concurrency,
                app.as_ref()
                    .map_or(CopyConcurrency::Auto, |s| s.copy_concurrency),
            )?,
            batch_files: app.as_ref().map(|s| s.batch_files),
            keep_sync_logs: app.is_none_or(|s| s.keep_sync_logs),
        })
    }
}

/// Revalidate and execute an approved immutable plan under cross-process write
/// locks, persisting running and final job history and streaming frame 09
/// progress snapshots.
#[allow(clippy::too_many_arguments)]
pub fn execute_plan(
    data_dir: &Path,
    plan_id: &str,
    options: &ExecuteOptions,
    copy_backend: &(dyn CopyBackend + Sync),
    trash: &dyn TrashAdapter,
    clock: &dyn MonotonicClock,
    cancel: &CancellationToken,
    on_progress: impl Fn(TransferSnapshot) + Send + Sync,
) -> Result<RunRecord, SyncError> {
    if let Some(conc) = options.concurrency {
        validate_copy_concurrency(conc)?;
    }
    let start_s = options.now_unix_s.unwrap_or_else(now_unix_s);
    let store = PlanStore::open(data_dir)?;
    if options.dry_run {
        cancel.check()?;
        let stored = store.load(plan_id)?;
        let plan = &stored.plan;
        if plan.is_expired(start_s) {
            return Err(SyncError::new(
                ErrorCode::StalePlan,
                format!("Plan {plan_id} expired. Run compare and create a new plan."),
            ));
        }
        plan.check_recycling(trash)?;
        let _ = preflight_destinations(plan, copy_backend, &Default::default())?;
        let tuning = Tuning::load(data_dir, options, plan)?;
        return Ok(RunRecord {
            schema_version: crate::SCHEMA_VERSION,
            job_id: next_job_id(start_s),
            plan_id: plan.plan_id.clone(),
            profile_id: options.profile_id.clone(),
            profile_name: plan.profile.name.clone(),
            mode: plan.profile.mode.into(),
            started_at_unix_s: start_s,
            completed_at_unix_s: Some(options.now_unix_s.unwrap_or_else(now_unix_s)),
            state: JobState::Completed,
            outcome: RunOutcome::classify(false, 0, plan.warnings.len()),
            copied_files: Vec::new(),
            created_dirs: Vec::new(),
            trashed: Vec::new(),
            recycling_confirmed: true,
            permanently_deleted: Vec::new(),
            skipped: Vec::new(),
            failed: Vec::new(),
            warnings: plan.warnings.clone(),
            bytes_copied: 0,
            dry_run: true,
            effective_copy_limit: planned_copy_limit(plan, copy_backend, tuning.concurrency),
            created_files_count: 0,
            updated_files_count: 0,
            pair_roots: plan.profile.folders.clone(),
            issues: plan
                .warnings
                .iter()
                .map(|w| RunIssue {
                    severity: IssueSeverity::Warning,
                    operation: "Run".into(),
                    pair_id: w.location.as_ref().map(|l| l.pair_id),
                    relative_path: w.location.as_ref().and_then(|l| l.relative_path.clone()),
                    side: w.location.as_ref().and_then(|l| l.side),
                    resolved_path: None,
                    code: Some(w.code),
                    message: w.message.clone(),
                    recovery_hint: None,
                    original_intact: false,
                })
                .collect(),
            timings: Default::default(),
        });
    }

    let validated = store.revalidate(
        plan_id,
        &options.filter_options,
        start_s,
        options.require_approval_override,
        cancel,
    )?;
    execute_validated_plan(
        data_dir,
        &validated,
        options,
        copy_backend,
        trash,
        clock,
        cancel,
        None,
        on_progress,
    )
}

fn next_job_id(start_s: i64) -> String {
    static NEXT_JOB: AtomicU64 = AtomicU64::new(1);
    format!(
        "job_{}_{}_{}",
        std::process::id(),
        start_s.max(0),
        NEXT_JOB.fetch_add(1, Ordering::Relaxed)
    )
}

/// Execute an already-validated (and write-locked) plan, optionally publishing
/// live progress into an `ActiveJobRegistry`.
#[allow(clippy::too_many_arguments)]
pub fn execute_validated_plan(
    data_dir: &Path,
    validated: &ValidatedPlan,
    options: &ExecuteOptions,
    copy_backend: &(dyn CopyBackend + Sync),
    trash: &dyn TrashAdapter,
    clock: &dyn MonotonicClock,
    cancel: &CancellationToken,
    registry: Option<&ActiveJobRegistry>,
    on_progress: impl Fn(TransferSnapshot) + Send + Sync,
) -> Result<RunRecord, SyncError> {
    if let Some(conc) = options.concurrency {
        validate_copy_concurrency(conc)?;
    }
    let start_s = options.now_unix_s.unwrap_or_else(now_unix_s);
    let plan = &validated.plan;
    // Refuse the whole run while nothing has changed, not after copying.
    plan.check_recycling(trash)?;
    let job_id = next_job_id(start_s);

    let counts = plan.counts();
    let tuning = Tuning::load(data_dir, options, plan)?;
    let initial_limit = planned_copy_limit(plan, copy_backend, tuning.concurrency);
    let mut record = RunRecord {
        schema_version: crate::SCHEMA_VERSION,
        job_id: job_id.clone(),
        plan_id: plan.plan_id.clone(),
        profile_id: options.profile_id.clone(),
        profile_name: plan.profile.name.clone(),
        mode: plan.profile.mode.into(),
        started_at_unix_s: start_s,
        completed_at_unix_s: None,
        state: JobState::Running,
        outcome: RunOutcome::Success,
        copied_files: Vec::new(),
        created_dirs: Vec::new(),
        trashed: Vec::new(),
        recycling_confirmed: true,
        permanently_deleted: Vec::new(),
        skipped: Vec::new(),
        failed: Vec::new(),
        warnings: Vec::new(),
        bytes_copied: 0,
        dry_run: options.dry_run,
        effective_copy_limit: initial_limit,
        created_files_count: 0,
        updated_files_count: 0,
        pair_roots: plan.profile.folders.clone(),
        issues: Vec::new(),
        timings: Default::default(),
    };

    // Dry runs validate, preflight, emit summary and touch zero files or profile history.
    if options.dry_run {
        let _ = preflight_destinations(plan, copy_backend, &Default::default())?;
        record.warnings.clone_from(&plan.warnings);
        record.state = JobState::Completed;
        record.completed_at_unix_s = Some(options.now_unix_s.unwrap_or_else(now_unix_s));
        record.outcome = RunOutcome::classify(false, 0, record.warnings.len());
        return Ok(record);
    }

    let history = HistoryStore::open(data_dir)?;
    // Persist Running state BEFORE mutating destination files so crash recovery finds it.
    history.save_run(&record)?;

    let mut tracker = TransferTracker::for_plan(job_id.clone(), plan, clock.now_ms());
    tracker.set_copy_limit(initial_limit);
    if let Some(reg) = registry {
        reg.register(
            job_id.clone(),
            plan.plan_id.clone(),
            start_s,
            cancel.clone(),
            tracker.snapshot(clock.now_ms()),
        );
    }
    struct RegistryGuard<'a>(Option<(&'a ActiveJobRegistry, String)>);
    impl Drop for RegistryGuard<'_> {
        fn drop(&mut self) {
            if let Some((reg, id)) = &self.0 {
                reg.remove(id);
            }
        }
    }
    let _reg_guard = RegistryGuard(registry.map(|r| (r, job_id.clone())));
    let pair_roots_map: HashMap<PairId, (std::path::PathBuf, std::path::PathBuf)> = plan
        .profile
        .folders
        .iter()
        .map(|p| (p.id, (p.left.clone(), p.right.clone())))
        .collect();
    let resolve_affected = |key: &EntryKey, side: Side| -> String {
        if let Some((left, right)) = pair_roots_map.get(&key.pair_id) {
            let root = match side {
                Side::Left => left,
                Side::Right => right,
            };
            root.join(key.relative_path.as_path()).display().to_string()
        } else {
            key.relative_path.as_path().display().to_string()
        }
    };
    let actions: HashMap<&EntryKey, Action> = plan
        .items
        .iter()
        .map(|i| (&i.expected.key, i.action))
        .collect();
    // Falls back to the planned side when an error does not name one.
    let failed_side = |key: &EntryKey, err: &SyncError| {
        let named = err.location.as_ref().and_then(|l| l.side);
        named.unwrap_or(match actions.get(key) {
            Some(
                Action::Create { target }
                | Action::Update { target }
                | Action::Delete { target, .. },
            ) => *target,
            _ => Side::Right,
        })
    };
    let copy_opts = CopyOptions {
        expected_volumes: Default::default(),
        concurrency: Some(tuning.concurrency),
        verify_after_copy: options.verify_after_copy,
        batch_files: tuning.batch_files,
        ..CopyOptions::default()
    };

    let publisher = Publisher {
        job_id: &job_id,
        tracker: Mutex::new(tracker),
        clock,
        cancel,
        registry,
        on_progress: &on_progress,
        last_ms: Mutex::new(None),
        stopped: AtomicBool::new(false),
    };
    std::thread::scope(|scope| {
        let ticker = scope.spawn(|| publisher.tick_until_stopped());
        let _stop = StopTicker(&publisher, ticker.thread().clone());
        publisher.publish_now();
        let expected_volumes = preflight_destinations(plan, copy_backend, &Default::default())?;
        let copy_start = Instant::now();
        let copy_res = execute_copies(
            plan,
            copy_backend,
            &CopyOptions {
                expected_volumes: expected_volumes.clone(),
                ..copy_opts
            },
            cancel,
            |event| publisher.event(event),
        );

        let mut cancelled;
        let mut halted_pairs = std::collections::HashSet::new();

        record.timings.copy_ms = copy_start.elapsed().as_millis() as u64;
        match copy_res {
            Ok(copy_report) => {
                let steps = copy_report.timings;
                record.timings.read_ms = steps.read_ms;
                record.timings.write_ms = steps.write_ms;
                record.timings.flush_ms = steps.flush_ms;
                record.timings.rename_ms = steps.rename_ms;
                for key in &copy_report.copied_files {
                    match actions.get(key) {
                        Some(Action::Create { .. }) => record.created_files_count += 1,
                        Some(Action::Update { .. }) => record.updated_files_count += 1,
                        _ => {}
                    }
                }
                for (key, side, warn) in &copy_report.metadata_warnings {
                    let label = match actions.get(key) {
                        Some(Action::Update { .. }) => "Updated",
                        _ => "Created",
                    };
                    let full = resolve_affected(key, *side);
                    record.warnings.push(warn.clone());
                    record.issues.push(RunIssue {
                        severity: IssueSeverity::Warning,
                        operation: label.into(),
                        pair_id: Some(key.pair_id),
                        relative_path: Some(key.relative_path.clone()),
                        side: Some(*side),
                        resolved_path: Some(full),
                        code: Some(warn.code),
                        message: warn.message.clone(),
                        recovery_hint: None,
                        original_intact: false,
                    });
                }
                for (key, err) in &copy_report.failed {
                    let side = failed_side(key, err);
                    let full = resolve_affected(key, side);
                    let fail_op = match actions.get(key) {
                        Some(Action::Create { .. }) => "Create failed",
                        _ => "Update failed",
                    };
                    let (hint, intact) = copy_failure_guidance(err);
                    record.issues.push(RunIssue {
                        severity: IssueSeverity::Error,
                        operation: fail_op.into(),
                        pair_id: Some(key.pair_id),
                        relative_path: Some(key.relative_path.clone()),
                        side: Some(side),
                        resolved_path: Some(full),
                        code: Some(err.code),
                        message: err.message.clone(),
                        recovery_hint: hint,
                        original_intact: intact,
                    });
                }
                record.created_dirs = copy_report.created_dirs;
                record.copied_files = copy_report.copied_files;
                record.bytes_copied = copy_report.bytes_copied;
                record.effective_copy_limit = copy_report.effective_limit;
                record.skipped.extend(copy_report.skipped);
                record.failed.extend(copy_report.failed);
                halted_pairs = copy_report.halted_pairs;
                cancelled = copy_report.cancelled;
                publisher
                    .tracker
                    .lock()
                    .unwrap()
                    .set_copy_limit(copy_report.effective_limit);
            }
            Err(err) if err.code == ErrorCode::Cancelled => {
                cancelled = true;
            }
            Err(err) => {
                record.state = JobState::Completed;
                record.completed_at_unix_s = Some(options.now_unix_s.unwrap_or_else(now_unix_s));
                record.outcome = RunOutcome::Error;
                record.warnings.push(err.clone());
                if tuning.keep_sync_logs {
                    // The error below matters more than a missing log.
                    let _ = write_run_log(data_dir, plan, &record, Some(&err.message));
                }
                history.save_run(&record)?;
                return Err(err);
            }
        }

        if !cancelled && counts.delete > 0 {
            publisher.change(|t, now| t.set_stage(TransferStage::Deleting, now));
            let delete_start = Instant::now();
            let remove_res = execute_deletions(
                plan,
                copy_backend,
                trash,
                &RemoveOptions {
                    expected_volumes,
                    halted_pairs,
                    allow_permanent: options.allow_permanent
                        || plan.profile.safety.deletion_policy == DeletionPolicy::Permanent
                            && validated.approval.is_some(),
                },
                cancel,
                |event| publisher.event(event),
            );
            record.timings.delete_ms = delete_start.elapsed().as_millis() as u64;
            match remove_res {
                Ok(rem) => {
                    cancelled = rem.cancelled;
                    // An unexpected permanent deletion is both a removal and a failure.
                    let removed: std::collections::HashSet<&EntryKey> =
                        rem.permanently_deleted.iter().collect();
                    let lost: std::collections::HashSet<&EntryKey> = rem
                        .failed
                        .iter()
                        .map(|(k, _)| k)
                        .filter(|k| removed.contains(k))
                        .collect();
                    for (key, err) in &rem.failed {
                        let side = failed_side(key, err);
                        let full = resolve_affected(key, side);
                        let was_lost = lost.contains(key);
                        record.issues.push(RunIssue {
                            severity: IssueSeverity::Error,
                            operation: if was_lost {
                                "Permanently deleted"
                            } else {
                                "Delete failed"
                            }
                            .into(),
                            pair_id: Some(key.pair_id),
                            relative_path: Some(key.relative_path.clone()),
                            side: Some(side),
                            resolved_path: Some(full),
                            code: Some(err.code),
                            message: err.message.clone(),
                            recovery_hint: (!was_lost).then(|| {
                                "Check file permissions or Trash availability, then compare again."
                                    .into()
                            }),
                            original_intact: false,
                        });
                    }
                    record.trashed = rem.trashed;
                    record.permanently_deleted = rem.permanently_deleted;
                    record.skipped.extend(rem.skipped);
                    record.failed.extend(rem.failed);
                }
                Err(err) if err.code == ErrorCode::Cancelled => {
                    cancelled = true;
                }
                Err(err) => {
                    record.warnings.push(err);
                }
            }
        }

        // Everything below finishes quickly and must not be cut short.
        publisher.change(|t, now| {
            t.set_stage(TransferStage::Finalizing, now);
            t.set_step(OperationKind::SavingHistory);
        });

        // Record skipped/conflict plan items for complete reporting.
        for item in &plan.items {
            if matches!(item.action, Action::Conflict) {
                record.skipped.push(item.expected.key.clone());
            }
        }

        // Merge plan notices only once actual removal outcomes are known.
        for warn in &plan.warnings {
            record.warnings.push(warn.clone());
            let (pair_id, side, relative_path) = match &warn.location {
                Some(loc) => (Some(loc.pair_id), loc.side, loc.relative_path.clone()),
                None => (None, None, None),
            };
            let resolved_path = match (pair_id, &relative_path) {
                (Some(pid), Some(rel)) => Some(resolve_affected(
                    &EntryKey {
                        pair_id: pid,
                        relative_path: rel.clone(),
                    },
                    side.unwrap_or(Side::Right),
                )),
                _ => None,
            };
            record.issues.push(RunIssue {
                severity: IssueSeverity::Warning,
                operation: if relative_path.is_some() {
                    "Warning".into()
                } else {
                    "Run".into()
                },
                pair_id,
                relative_path,
                side,
                resolved_path,
                code: Some(warn.code),
                message: warn.message.clone(),
                recovery_hint: None,
                original_intact: false,
            });
        }
        record.normalize_deletion_notices();
        // Sort structured issues with Errors strictly first, then Warnings.
        record.issues.sort_by_key(|i| i.severity);

        let finish_s = options.now_unix_s.unwrap_or_else(now_unix_s);
        record.completed_at_unix_s = Some(finish_s);
        record.state = if cancelled {
            JobState::Cancelled
        } else {
            JobState::Completed
        };
        let error_total = record.failed.len().max(record.error_issue_count());
        let warning_total = record.warnings.len().max(record.warning_issue_count());
        record.outcome = RunOutcome::classify(cancelled, error_total, warning_total);
        if tuning.keep_sync_logs
            && let Err(e) = write_run_log(data_dir, plan, &record, None)
        {
            let message = format!("Could not save the log of this run: {e}");
            record
                .warnings
                .push(SyncError::new(ErrorCode::PartialCompletion, &message));
            record.issues.push(RunIssue {
                severity: IssueSeverity::Warning,
                operation: "Run".into(),
                pair_id: None,
                relative_path: None,
                side: None,
                resolved_path: None,
                code: Some(ErrorCode::PartialCompletion),
                message,
                recovery_hint: None,
                original_intact: false,
            });
            record.outcome = RunOutcome::classify(cancelled, error_total, warning_total + 1);
        }
        history.save_run(&record)?;
        if plan.profile.mode == crate::SyncMode::TwoWay && !record.dry_run {
            publisher.change(|t, _| t.set_step(OperationKind::UpdatingBaseline));
            let baselines = crate::BaselineStore::open(data_dir)?;
            baselines.advance_from_execution(plan, &record, finish_s)?;
        }
        publisher.change(|t, _| t.complete());
        Ok(record)
    })
}

fn copy_failure_guidance(err: &SyncError) -> (Option<String>, bool) {
    match err.code {
        ErrorCode::PermissionDenied => (
            Some("Close any program using this file or check permissions, then compare again. The original is intact.".into()),
            true,
        ),
        ErrorCode::VerificationFailed => (
            Some("Verification failed before replacement. Compare again and check storage health. The original is intact.".into()),
            true,
        ),
        ErrorCode::SafetyCheckFailed => (
            Some("Check available disk space and target drive connection, then compare again. The original is intact.".into()),
            true,
        ),
        ErrorCode::PathUnavailable => (
            Some("Reconnect the source or destination volume, then compare again.".into()),
            false,
        ),
        // The new file replaced the old one, but saving it was not confirmed.
        ErrorCode::PartialCompletion => (
            Some("Check the drive connection, then compare again.".into()),
            false,
        ),
        _ => (
            Some("Close any program using this file and compare again. The original is intact.".into()),
            true,
        ),
    }
}
