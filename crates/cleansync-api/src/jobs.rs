//! Job coordinator, transfer monitor telemetry (frame 09) and safe plan execution.

use std::{
    collections::{BTreeMap, HashMap, VecDeque},
    path::Path,
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
    },
    time::Instant,
};

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::{
    Action, ActiveTransfer, CancellationToken, CopyBackend, CopyConcurrency, CopyOptions,
    DeletionPolicy, EntryKey, ErrorCode, FilterOptions, HistoryStore, IssueSeverity, JobState,
    PairId, Phase, PlanStore, RemoveOptions, RunIssue, RunOutcome, RunRecord, ScanOutcome, Side,
    SyncError, TrashAdapter, ValidatedPlan, execute_copies, execute_deletions,
    plan_store::now_unix_s, preflight_destinations, validate_copy_concurrency,
};

const MAX_ACTIVITY_ENTRIES: usize = 200;
const GRAPH_WINDOW_SECS: usize = 60;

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

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct ActivityItem {
    pub elapsed_ms: u64,
    pub path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub full_path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pair_id: Option<PairId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub side: Option<Side>,
    pub action: String,
    pub error: Option<String>,
}

/// Snapshot consumed by frame 09 (Transfer monitor), CLI JSONL and MCP job status.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct TransferSnapshot {
    pub job_id: String,
    pub phase: Phase,
    pub paused: bool,
    pub items_completed: u64,
    pub items_total: u64,
    pub bytes_completed: u64,
    pub bytes_total: u64,
    pub remaining_items: u64,
    pub skipped_items: u64,
    pub error_count: u64,
    pub elapsed_active_ms: u64,
    pub current_bytes_per_sec: u64,
    pub eta_seconds: Option<u64>,
    #[serde(default)]
    pub effective_copy_limit: usize,
    /// Bounded 60-second aggregate throughput history (bytes/sec per second, newest last).
    pub samples_60s: Vec<u64>,
    pub active_files: Vec<ActiveTransfer>,
    pub recent_activity: Vec<ActivityItem>,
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

/// Bounded aggregate + per-worker telemetry tracker with pause exclusion and
/// stall-aware ETA calculation.
pub struct TransferTracker {
    job_id: String,
    phase: Phase,
    paused: bool,
    pause_started_ms: Option<u64>,
    paused_total_ms: u64,
    start_ms: u64,
    items_completed: u64,
    items_total: u64,
    bytes_completed: u64,
    bytes_total: u64,
    skipped_items: u64,
    error_count: u64,
    /// Per active-second bucket: (active_second, bytes_in_that_second)
    buckets: VecDeque<(u64, u64)>,
    active: BTreeMap<String, ActiveTransfer>,
    recent: VecDeque<ActivityItem>,
}

impl TransferTracker {
    pub fn new(job_id: String, items_total: u64, bytes_total: u64, now_ms: u64) -> Self {
        Self {
            job_id,
            phase: Phase::Transferring,
            paused: false,
            pause_started_ms: None,
            paused_total_ms: 0,
            start_ms: now_ms,
            items_completed: 0,
            items_total,
            bytes_completed: 0,
            bytes_total,
            skipped_items: 0,
            error_count: 0,
            buckets: VecDeque::with_capacity(GRAPH_WINDOW_SECS + 1),
            active: BTreeMap::new(),
            recent: VecDeque::with_capacity(MAX_ACTIVITY_ENTRIES),
        }
    }

    pub fn set_phase(&mut self, phase: Phase) {
        self.phase = phase;
    }

    pub fn set_paused(&mut self, paused: bool, now_ms: u64) {
        if paused && !self.paused {
            self.paused = true;
            self.pause_started_ms = Some(now_ms);
        } else if !paused && self.paused {
            if let Some(started) = self.pause_started_ms.take() {
                self.paused_total_ms = self
                    .paused_total_ms
                    .saturating_add(now_ms.saturating_sub(started));
            }
            self.paused = false;
        }
    }

    pub fn active_elapsed_ms(&self, now_ms: u64) -> u64 {
        let total = now_ms.saturating_sub(self.start_ms);
        let current_pause = self
            .pause_started_ms
            .map_or(0, |s| now_ms.saturating_sub(s));
        total.saturating_sub(self.paused_total_ms.saturating_add(current_pause))
    }

    pub fn record_bytes(&mut self, key: &EntryKey, file_total: u64, delta: u64, now_ms: u64) {
        self.bytes_completed = self.bytes_completed.saturating_add(delta);
        let active_sec = self.active_elapsed_ms(now_ms) / 1000;
        if let Some(last) = self.buckets.back_mut()
            && last.0 == active_sec
        {
            last.1 = last.1.saturating_add(delta);
        } else {
            self.buckets.push_back((active_sec, delta));
            while self.buckets.len() > GRAPH_WINDOW_SECS {
                self.buckets.pop_front();
            }
        }
        let id = format!("{}:{}", key.pair_id, key.relative_path.as_path().display());
        let entry = self.active.entry(id).or_insert_with(|| ActiveTransfer {
            key: key.clone(),
            target: Side::Right,
            bytes_copied: 0,
            total_bytes: file_total,
        });
        entry.bytes_copied = entry.bytes_copied.saturating_add(delta).min(file_total);
    }

    pub fn finish_item(
        &mut self,
        key: &EntryKey,
        action: &str,
        skipped: bool,
        error: Option<String>,
        now_ms: u64,
    ) {
        self.finish_item_with_path(key, None, None, action, skipped, error, now_ms);
    }

    #[allow(clippy::too_many_arguments)]
    pub fn finish_item_with_path(
        &mut self,
        key: &EntryKey,
        side: Option<Side>,
        full_path: Option<String>,
        action: &str,
        skipped: bool,
        error: Option<String>,
        now_ms: u64,
    ) {
        let id = format!("{}:{}", key.pair_id, key.relative_path.as_path().display());
        self.active.remove(&id);
        if skipped {
            self.skipped_items += 1;
        } else if error.is_some() {
            self.error_count += 1;
        } else {
            self.items_completed += 1;
        }
        if self.recent.len() == MAX_ACTIVITY_ENTRIES {
            self.recent.pop_back();
        }
        self.recent.push_front(ActivityItem {
            elapsed_ms: self.active_elapsed_ms(now_ms),
            path: key.relative_path.as_path().display().to_string(),
            full_path,
            pair_id: Some(key.pair_id),
            side,
            action: action.to_owned(),
            error,
        });
    }

    pub fn snapshot(&self, now_ms: u64) -> TransferSnapshot {
        let elapsed_active_ms = self.active_elapsed_ms(now_ms);
        let active_sec = elapsed_active_ms / 1000;
        let window_start = active_sec.saturating_sub((GRAPH_WINDOW_SECS - 1) as u64);
        let mut samples = vec![0u64; GRAPH_WINDOW_SECS];
        for &(sec, bytes) in &self.buckets {
            if sec >= window_start && sec <= active_sec {
                let idx = (GRAPH_WINDOW_SECS - 1) - (active_sec - sec) as usize;
                samples[idx] = bytes;
            }
        }

        // Smooth throughput over the last 5 active seconds; stall (0 bytes in last
        // 3 active seconds) plots 0 and suppresses misleading ETA.
        let recent_3s: u64 = samples[GRAPH_WINDOW_SECS - 3..].iter().sum();
        let current_bytes_per_sec = if self.paused || recent_3s == 0 {
            0
        } else {
            let span = (active_sec + 1).clamp(1, 5);
            let recent_sum: u64 = samples[GRAPH_WINDOW_SECS - span as usize..].iter().sum();
            recent_sum / span
        };

        let remaining_bytes = self.bytes_total.saturating_sub(self.bytes_completed);
        let eta_seconds = if self.paused
            || current_bytes_per_sec == 0
            || elapsed_active_ms < 500
            || remaining_bytes == 0
        {
            None
        } else {
            Some(remaining_bytes.div_ceil(current_bytes_per_sec))
        };

        let done = self.items_completed + self.skipped_items + self.error_count;
        TransferSnapshot {
            job_id: self.job_id.clone(),
            phase: if self.paused {
                Phase::Paused
            } else {
                self.phase
            },
            paused: self.paused,
            items_completed: self.items_completed,
            items_total: self.items_total,
            bytes_completed: self.bytes_completed,
            bytes_total: self.bytes_total,
            remaining_items: self.items_total.saturating_sub(done),
            skipped_items: self.skipped_items,
            error_count: self.error_count,
            elapsed_active_ms,
            current_bytes_per_sec,
            eta_seconds,
            effective_copy_limit: 1,
            samples_60s: samples,
            active_files: self.active.values().cloned().collect(),
            recent_activity: self.recent.iter().cloned().collect(),
        }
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
        let _ = preflight_destinations(plan, copy_backend, &Default::default())?;
        return Ok(RunRecord {
            schema_version: crate::SCHEMA_VERSION,
            job_id: next_job_id(start_s),
            plan_id: plan.plan_id.clone(),
            profile_id: options.profile_id.clone(),
            profile_name: plan.profile.name.clone(),
            mode: plan.profile.mode,
            started_at_unix_s: start_s,
            completed_at_unix_s: Some(options.now_unix_s.unwrap_or_else(now_unix_s)),
            state: JobState::Completed,
            outcome: RunOutcome::classify(false, 0, plan.warnings.len()),
            copied_files: Vec::new(),
            created_dirs: Vec::new(),
            trashed: Vec::new(),
            permanently_deleted: Vec::new(),
            skipped: Vec::new(),
            failed: Vec::new(),
            warnings: plan.warnings.clone(),
            bytes_copied: 0,
            dry_run: true,
            effective_copy_limit: match options
                .concurrency
                .unwrap_or(plan.profile.performance.copy_concurrency)
            {
                CopyConcurrency::Auto => 1,
                CopyConcurrency::Fixed(n) => n.get(),
            },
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
    let job_id = next_job_id(start_s);

    let counts = plan.counts();
    let total_ops = counts.total_changes() as u64;
    let initial_limit = match options
        .concurrency
        .unwrap_or(plan.profile.performance.copy_concurrency)
    {
        CopyConcurrency::Auto => 1,
        CopyConcurrency::Fixed(n) => n.get(),
    };
    let mut record = RunRecord {
        schema_version: crate::SCHEMA_VERSION,
        job_id: job_id.clone(),
        plan_id: plan.plan_id.clone(),
        profile_id: options.profile_id.clone(),
        profile_name: plan.profile.name.clone(),
        mode: plan.profile.mode,
        started_at_unix_s: start_s,
        completed_at_unix_s: None,
        state: JobState::Running,
        outcome: RunOutcome::Success,
        copied_files: Vec::new(),
        created_dirs: Vec::new(),
        trashed: Vec::new(),
        permanently_deleted: Vec::new(),
        skipped: Vec::new(),
        failed: Vec::new(),
        warnings: plan.warnings.clone(),
        bytes_copied: 0,
        dry_run: options.dry_run,
        effective_copy_limit: initial_limit,
        created_files_count: 0,
        updated_files_count: 0,
        pair_roots: plan.profile.folders.clone(),
        issues: Vec::new(),
    };

    // Dry runs validate, preflight, emit summary and touch zero files or profile history.
    if options.dry_run {
        let _ = preflight_destinations(plan, copy_backend, &Default::default())?;
        record.state = JobState::Completed;
        record.completed_at_unix_s = Some(options.now_unix_s.unwrap_or_else(now_unix_s));
        record.outcome = RunOutcome::classify(false, 0, record.warnings.len());
        return Ok(record);
    }

    let history = HistoryStore::open(data_dir)?;
    // Persist Running state BEFORE mutating destination files so crash recovery finds it.
    history.save_run(&record)?;

    let tracker = Mutex::new(TransferTracker::new(
        job_id.clone(),
        total_ops,
        plan.transfer_bytes,
        clock.now_ms(),
    ));
    if let Some(reg) = registry {
        let mut init = tracker.lock().unwrap().snapshot(clock.now_ms());
        init.effective_copy_limit = initial_limit;
        reg.register(
            job_id.clone(),
            plan.plan_id.clone(),
            start_s,
            cancel.clone(),
            init,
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
    let action_meta: BTreeMap<_, (Action, &'static str, Side)> = plan
        .items
        .iter()
        .map(|i| {
            let (label, side) = match i.action {
                cleansync_core::Action::Create { target } => ("Created", target),
                cleansync_core::Action::Update { target } => ("Updated", target),
                cleansync_core::Action::Delete { target, .. } => ("Deleted", target),
                _ => ("Copied", Side::Right),
            };
            (i.expected.key.clone(), (i.action, label, side))
        })
        .collect();
    let expected_sizes: BTreeMap<_, u64> = plan
        .items
        .iter()
        .filter_map(|i| {
            let src = match i.action {
                cleansync_core::Action::Create { target: Side::Left }
                | cleansync_core::Action::Update { target: Side::Left } => &i.expected.right,
                _ => &i.expected.left,
            };
            match src {
                ScanOutcome::Present { state } => Some((i.expected.key.clone(), state.size_bytes)),
                _ => None,
            }
        })
        .collect();
    let streamed_done = Mutex::new(std::collections::HashSet::<EntryKey>::new());

    let copy_opts = CopyOptions {
        expected_volumes: Default::default(),
        concurrency: options.concurrency,
        verify_after_copy: options.verify_after_copy,
        ..CopyOptions::default()
    };

    let expected_volumes = preflight_destinations(plan, copy_backend, &Default::default())?;
    let copy_res = execute_copies(
        plan,
        copy_backend,
        &CopyOptions {
            expected_volumes: expected_volumes.clone(),
            ..copy_opts
        },
        cancel,
        |key, delta| {
            let now = clock.now_ms();
            let mut t = tracker.lock().unwrap();
            t.set_paused(cancel.is_paused(), now);
            let total = expected_sizes.get(key).copied().unwrap_or(delta);
            t.record_bytes(key, total, delta, now);
            let id = format!("{}:{}", key.pair_id, key.relative_path.as_path().display());
            let reached_end = t
                .active
                .get(&id)
                .is_some_and(|a| a.total_bytes > 0 && a.bytes_copied >= a.total_bytes);
            if reached_end && streamed_done.lock().unwrap().insert(key.clone()) {
                let (_, label, side) =
                    action_meta
                        .get(key)
                        .copied()
                        .unwrap_or((Action::Skip, "Copied", Side::Right));
                let full = resolve_affected(key, side);
                t.finish_item_with_path(key, Some(side), Some(full), label, false, None, now);
            }
            let mut snap = t.snapshot(now);
            snap.effective_copy_limit = initial_limit;
            drop(t);
            if let Some(reg) = registry {
                reg.update(&job_id, snap.clone());
            }
            on_progress(snap);
        },
    );

    let mut cancelled = false;
    let mut halted_pairs = std::collections::HashSet::new();

    match copy_res {
        Ok(copy_report) => {
            let mut t = tracker.lock().unwrap();
            let done_set = streamed_done.lock().unwrap();
            for key in &copy_report.created_dirs {
                let side = action_meta.get(key).map_or(Side::Right, |(_, _, s)| *s);
                let full = resolve_affected(key, side);
                t.finish_item_with_path(
                    key,
                    Some(side),
                    Some(full),
                    "Created",
                    false,
                    None,
                    clock.now_ms(),
                );
            }
            for key in &copy_report.copied_files {
                let (act, label, side) = action_meta.get(key).copied().unwrap_or((
                    Action::Create {
                        target: Side::Right,
                    },
                    "Copied",
                    Side::Right,
                ));
                match act {
                    Action::Create { .. } => record.created_files_count += 1,
                    Action::Update { .. } => record.updated_files_count += 1,
                    _ => {}
                }
                if !done_set.contains(key) {
                    let full = resolve_affected(key, side);
                    t.finish_item_with_path(
                        key,
                        Some(side),
                        Some(full),
                        label,
                        false,
                        None,
                        clock.now_ms(),
                    );
                }
            }
            for (key, side, warn) in &copy_report.metadata_warnings {
                let (_, label, _) = action_meta.get(key).copied().unwrap_or((
                    Action::Create { target: *side },
                    "Created",
                    *side,
                ));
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
                let (act, _, side) = action_meta.get(key).copied().unwrap_or((
                    Action::Update {
                        target: Side::Right,
                    },
                    "Failed",
                    Side::Right,
                ));
                let side = err.location.as_ref().and_then(|l| l.side).unwrap_or(side);
                let full = resolve_affected(key, side);
                let fail_op = match act {
                    Action::Create { .. } => "Create failed",
                    Action::Update { .. } => "Update failed",
                    _ => "Copy failed",
                };
                let (hint, intact) = copy_failure_guidance(err);
                t.finish_item_with_path(
                    key,
                    Some(side),
                    Some(full.clone()),
                    "Failed",
                    false,
                    Some(err.message.clone()),
                    clock.now_ms(),
                );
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
            let mut snap = t.snapshot(clock.now_ms());
            snap.effective_copy_limit = copy_report.effective_limit;
            drop(t);
            if let Some(reg) = registry {
                reg.update(&job_id, snap.clone());
            }
            on_progress(snap);
        }
        Err(err) if err.code == ErrorCode::Cancelled => {
            cancelled = true;
        }
        Err(err) => {
            record.state = JobState::Completed;
            record.completed_at_unix_s = Some(options.now_unix_s.unwrap_or_else(now_unix_s));
            record.outcome = RunOutcome::Error;
            record.warnings.push(err.clone());
            history.save_run(&record)?;
            return Err(err);
        }
    }

    if !cancelled && counts.delete > 0 {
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
        );
        match remove_res {
            Ok(rem) => {
                let mut t = tracker.lock().unwrap();
                for key in &rem.trashed {
                    let side = action_meta.get(key).map_or(Side::Right, |(_, _, s)| *s);
                    let full = resolve_affected(key, side);
                    t.finish_item_with_path(
                        key,
                        Some(side),
                        Some(full),
                        "Deleted",
                        false,
                        None,
                        clock.now_ms(),
                    );
                }
                for key in &rem.permanently_deleted {
                    let side = action_meta.get(key).map_or(Side::Right, |(_, _, s)| *s);
                    let full = resolve_affected(key, side);
                    t.finish_item_with_path(
                        key,
                        Some(side),
                        Some(full),
                        "Deleted",
                        false,
                        None,
                        clock.now_ms(),
                    );
                }
                for key in &rem.skipped {
                    let side = action_meta.get(key).map_or(Side::Right, |(_, _, s)| *s);
                    let full = resolve_affected(key, side);
                    t.finish_item_with_path(
                        key,
                        Some(side),
                        Some(full),
                        "Deleted",
                        true,
                        None,
                        clock.now_ms(),
                    );
                }
                for (key, err) in &rem.failed {
                    let side = err
                        .location
                        .as_ref()
                        .and_then(|l| l.side)
                        .or_else(|| action_meta.get(key).map(|(_, _, s)| *s))
                        .unwrap_or(Side::Right);
                    let full = resolve_affected(key, side);
                    t.finish_item_with_path(
                        key,
                        Some(side),
                        Some(full.clone()),
                        "Failed",
                        false,
                        Some(err.message.clone()),
                        clock.now_ms(),
                    );
                    record.issues.push(RunIssue {
                        severity: IssueSeverity::Error,
                        operation: "Delete failed".into(),
                        pair_id: Some(key.pair_id),
                        relative_path: Some(key.relative_path.clone()),
                        side: Some(side),
                        resolved_path: Some(full),
                        code: Some(err.code),
                        message: err.message.clone(),
                        recovery_hint: Some(
                            "Check file permissions or Trash availability, then compare again."
                                .into(),
                        ),
                        original_intact: false,
                    });
                }
                record.trashed = rem.trashed;
                record.permanently_deleted = rem.permanently_deleted;
                record.skipped.extend(rem.skipped);
                record.failed.extend(rem.failed);
                let snap = t.snapshot(clock.now_ms());
                drop(t);
                on_progress(snap);
            }
            Err(err) if err.code == ErrorCode::Cancelled => {
                cancelled = true;
            }
            Err(err) => {
                record.warnings.push(err);
            }
        }
    }

    // Record skipped/conflict plan items for complete reporting.
    for item in &plan.items {
        if matches!(item.action, Action::Conflict) {
            record.skipped.push(item.expected.key.clone());
        }
    }

    // Add plan-level warnings (without a specific file) to structured issues.
    for warn in &plan.warnings {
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
    history.save_run(&record)?;
    if plan.profile.mode == crate::SyncMode::TwoWay && !record.dry_run {
        let baselines = crate::BaselineStore::open(data_dir)?;
        baselines.advance_from_execution(plan, &record, finish_s)?;
    }
    Ok(record)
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
        _ => (
            Some("Close any program using this file and compare again. The original is intact.".into()),
            true,
        ),
    }
}
