//! Live transfer progress shared by the desktop monitor, CLI and MCP.

use std::{
    collections::{HashMap, VecDeque},
    path::PathBuf,
};

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::{
    Action, ActionEvent, ActionOutcome, ActiveTransfer, DeletionPolicy, EntryKey, PairId, Phase,
    Plan, ScanOutcome, Side, plan_store::now_unix_s,
};

const MAX_ACTIVITY_ENTRIES: usize = 200;
const WINDOW_SECS: usize = 60;
/// Files are saved in groups, so their rate needs a longer view than bytes do.
const ENTRY_RATE_SECS: u64 = 10;
const FILE_RATE_SECS: u64 = 3;
const MIN_EVIDENCE_MS: u64 = 2_000;
const WORK_CELL_SECS: u64 = 3;
/// Two minutes, so one group of small files cannot dominate the estimate.
const WORK_CELLS: u64 = 40;
/// Puts files and bytes on a similar scale while estimating.
const FILE_UNIT: f64 = 2. * 1024. * 1024.;
/// Assumed most per file until finished files show otherwise.
const FILE_SECS: f64 = 0.02;

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct ActivityItem {
    pub elapsed_ms: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recorded_at_unix_s: Option<i64>,
    pub path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub full_path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pair_id: Option<PairId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub side: Option<Side>,
    /// `Created`, `Updated`, `Recycled`, `Permanently deleted`, `Skipped` or `Failed`.
    pub action: String,
    pub error: Option<String>,
}

#[derive(
    Clone, Copy, Debug, Default, Eq, Ord, PartialEq, PartialOrd, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum TransferStage {
    #[default]
    Copying,
    Deleting,
    Finalizing,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum StageStatus {
    Pending,
    Current,
    Finished,
    /// The run moved on before every entry had an outcome.
    Stopped,
}

/// Entry totals for one stage. Finalizing has no entries of its own.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct StageProgress {
    pub stage: TransferStage,
    pub status: StageStatus,
    pub entries_processed: u64,
    pub entries_total: u64,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum OperationKind {
    /// Flushing finished files to the drive before they replace their targets.
    Saving,
    Verifying,
    Recycling,
    DeletingPermanently,
    SavingHistory,
    UpdatingBaseline,
}

/// What the run is doing now, apart from the files in `active_files`. While
/// paused during deletion, this is the entry that comes next.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct CurrentOperation {
    pub kind: OperationKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub full_path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pair_id: Option<PairId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub side: Option<Side>,
    /// Files in the group being saved.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub files: Option<u64>,
}

/// Confirmed results so far.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct OutcomeTotals {
    pub files_created: u64,
    pub files_updated: u64,
    pub folders_created: u64,
    pub recycled: u64,
    pub permanently_deleted: u64,
}

/// Snapshot consumed by the transfer monitor, the CLI and MCP job status.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct TransferSnapshot {
    pub job_id: String,
    /// Coarse state kept for older clients. Prefer `stage`.
    pub phase: Phase,
    /// All work has stopped at a safe point.
    pub paused: bool,
    /// Successful entries only. See `entries_processed` for overall progress.
    pub items_completed: u64,
    pub items_total: u64,
    pub bytes_completed: u64,
    pub bytes_total: u64,
    pub remaining_items: u64,
    pub skipped_items: u64,
    pub error_count: u64,
    /// Excludes paused time.
    pub elapsed_active_ms: u64,
    pub current_bytes_per_sec: u64,
    /// Based on bytes alone. Prefer `stage_eta_seconds`.
    pub eta_seconds: Option<u64>,
    #[serde(default)]
    pub effective_copy_limit: usize,
    /// Bytes per second for the last 60 active seconds, newest last.
    pub samples_60s: Vec<u64>,
    pub active_files: Vec<ActiveTransfer>,
    pub recent_activity: Vec<ActivityItem>,
    #[serde(default)]
    pub stage: TransferStage,
    /// Stages with work, in order. Finalizing is always last.
    #[serde(default)]
    pub stages: Vec<StageProgress>,
    /// Entries that succeeded, failed or were skipped.
    #[serde(default)]
    pub entries_processed: u64,
    /// Stays at 99 or below until the run is finished and saved.
    #[serde(default)]
    pub percent: u8,
    /// Every entry has an outcome and the run is saved.
    #[serde(default)]
    pub completed: bool,
    #[serde(default)]
    pub totals: OutcomeTotals,
    /// Files copied per second. Zero outside the copying stage.
    #[serde(default)]
    pub files_per_sec: f64,
    /// Entries deleted per second. Zero outside the deleting stage.
    #[serde(default)]
    pub entries_per_sec: f64,
    /// Files copied or entries deleted per second in the current stage, for the
    /// last 60 active seconds, newest last.
    #[serde(default)]
    pub entry_samples_60s: Vec<u64>,
    /// Time left in the current stage. Absent while there is too little to go on.
    #[serde(default)]
    pub stage_eta_seconds: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub current: Option<CurrentOperation>,
}

/// Counts per active second, oldest first.
#[derive(Default)]
struct Buckets(VecDeque<(u64, u64)>);

impl Buckets {
    fn add(&mut self, sec: u64, amount: u64, keep: usize) {
        match self.0.back_mut() {
            Some(last) if last.0 == sec => last.1 = last.1.saturating_add(amount),
            _ => self.0.push_back((sec, amount)),
        }
        while self.0.len() > keep {
            self.0.pop_front();
        }
    }

    fn samples(&self, now_sec: u64) -> Vec<u64> {
        let mut out = vec![0; WINDOW_SECS];
        for &(sec, amount) in &self.0 {
            let age = now_sec.saturating_sub(sec) as usize;
            if age < WINDOW_SECS {
                out[WINDOW_SECS - 1 - age] = amount;
            }
        }
        out
    }

    /// Average per second over the last `secs`, but never before `since_ms`.
    fn rate(&self, now_ms: u64, since_ms: u64, secs: u64) -> f64 {
        let first = (now_ms / 1000 + 1).saturating_sub(secs);
        let sum: u64 = self
            .0
            .iter()
            .filter(|(sec, _)| *sec >= first)
            .map(|(_, n)| n)
            .sum();
        let span = now_ms.saturating_sub(since_ms.max(first * 1000)).max(1000);
        sum as f64 * 1000. / span as f64
    }
}

/// Copying work per few active seconds: finished files and bytes, oldest first.
#[derive(Default)]
struct WorkLog(VecDeque<(u64, u64, u64)>);

impl WorkLog {
    fn add(&mut self, sec: u64, files: u64, bytes: u64) {
        let cell = sec / WORK_CELL_SECS;
        match self.0.back_mut() {
            Some(last) if last.0 == cell => {
                last.1 += files;
                last.2 = last.2.saturating_add(bytes);
            }
            _ => self.0.push_back((cell, files, bytes)),
        }
        while self.0.len() > WORK_CELLS as usize {
            self.0.pop_front();
        }
    }

    /// Seconds for the remaining files and bytes. Small files cost time per file
    /// and large ones per byte, so neither speed alone fits a mixed run. This
    /// finds the two costs that best explain the recent cells, leaning on an
    /// average when the cells cannot tell them apart.
    fn seconds_left(&self, active_ms: u64, files_left: u64, bytes_left: u64) -> Option<f64> {
        let now = active_ms as f64 / 1000.;
        let first = (active_ms / 1000 / WORK_CELL_SECS + 1).saturating_sub(WORK_CELLS);
        let (mut files, mut bytes) = (0., 0.);
        let (mut ff, mut bb, mut fb, mut tf, mut tb, mut cells) = (0., 0., 0., 0., 0., 0.);
        for &(cell, f, b) in self.0.iter().filter(|c| c.0 >= first) {
            let (f, b) = (f as f64 * FILE_UNIT, b as f64);
            let secs = (now - (cell * WORK_CELL_SECS) as f64).min(WORK_CELL_SECS as f64);
            files += f;
            bytes += b;
            ff += f * f;
            bb += b * b;
            fb += f * b;
            tf += secs * f;
            tb += secs * b;
            cells += 1.;
        }
        let span = now - (first * WORK_CELL_SECS) as f64;
        if files + bytes <= 0. || span <= 0. {
            return None;
        }
        let per_unit = span / (files + bytes);
        let per_file = per_unit.min(FILE_SECS / FILE_UNIT);
        let pull = (ff + bb) / cells;
        let (ff, bb) = (ff + pull, bb + pull);
        let (tf, tb) = (tf + pull * per_file, tb + pull * per_unit);
        let det = ff * bb - fb * fb;
        let file_cost = ((tf * bb - tb * fb) / det).clamp(per_file / 20., per_file * 20.);
        let byte_cost = ((ff * tb - fb * tf) / det).clamp(per_unit / 20., per_unit * 20.);
        // The two costs must add up to the time that actually passed.
        let scale = span / (file_cost * files + byte_cost * bytes);
        let left = file_cost * files_left as f64 * FILE_UNIT + byte_cost * bytes_left as f64;
        Some(left * scale)
    }
}

struct LiveCopy {
    order: u64,
    side: Side,
    bytes: u64,
    /// Waiting for its group to be saved.
    written: bool,
    started_ms: u64,
    recent: Buckets,
}

struct ItemInfo {
    updated: bool,
    permanent: bool,
    size: u64,
}

/// Turns confirmed events into totals, rates and estimates. Paused time does not
/// count anywhere.
pub struct TransferTracker {
    job_id: String,
    items: HashMap<EntryKey, ItemInfo>,
    roots: HashMap<PairId, (PathBuf, PathBuf)>,
    copy_limit: usize,
    stage: TransferStage,
    stage_started_ms: u64,
    cancelling: bool,
    completed: bool,
    pause_started_ms: Option<u64>,
    paused_total_ms: u64,
    start_ms: u64,
    copy_total: u64,
    delete_total: u64,
    copy_processed: u64,
    delete_processed: u64,
    items_completed: u64,
    skipped_items: u64,
    error_count: u64,
    totals: OutcomeTotals,
    bytes_completed: u64,
    bytes_total: u64,
    /// Sizes of skipped and failed files, which will not be copied.
    bytes_dropped: u64,
    work: WorkLog,
    bytes: Buckets,
    entries: Buckets,
    live: HashMap<EntryKey, LiveCopy>,
    next_order: u64,
    current: Option<CurrentOperation>,
    recent: VecDeque<ActivityItem>,
}

impl TransferTracker {
    pub fn new(
        job_id: String,
        copy_total: u64,
        delete_total: u64,
        bytes_total: u64,
        now_ms: u64,
    ) -> Self {
        Self {
            job_id,
            items: HashMap::new(),
            roots: HashMap::new(),
            copy_limit: 1,
            stage: match (copy_total, delete_total) {
                (0, 0) => TransferStage::Finalizing,
                (0, _) => TransferStage::Deleting,
                _ => TransferStage::Copying,
            },
            stage_started_ms: 0,
            cancelling: false,
            completed: false,
            pause_started_ms: None,
            paused_total_ms: 0,
            start_ms: now_ms,
            copy_total,
            delete_total,
            copy_processed: 0,
            delete_processed: 0,
            items_completed: 0,
            skipped_items: 0,
            error_count: 0,
            totals: OutcomeTotals::default(),
            bytes_completed: 0,
            bytes_total,
            bytes_dropped: 0,
            work: WorkLog::default(),
            bytes: Buckets::default(),
            entries: Buckets::default(),
            live: HashMap::new(),
            next_order: 0,
            current: None,
            recent: VecDeque::new(),
        }
    }

    /// Freeze totals at the approved plan's create, update and delete actions.
    pub fn for_plan(job_id: String, plan: &Plan, now_ms: u64) -> Self {
        let counts = plan.counts();
        let mut tracker = Self::new(
            job_id,
            (counts.total_changes() - counts.delete) as u64,
            counts.delete as u64,
            plan.transfer_bytes,
            now_ms,
        );
        for pair in &plan.profile.folders {
            tracker
                .roots
                .insert(pair.id, (pair.left.clone(), pair.right.clone()));
        }
        for item in &plan.items {
            let source = match item.action {
                Action::Create { target } | Action::Update { target } => match target {
                    Side::Left => &item.expected.right,
                    Side::Right => &item.expected.left,
                },
                Action::Delete { target, .. } => match target {
                    Side::Left => &item.expected.left,
                    Side::Right => &item.expected.right,
                },
                _ => continue,
            };
            let info = ItemInfo {
                updated: matches!(item.action, Action::Update { .. }),
                permanent: matches!(
                    item.action,
                    Action::Delete {
                        method: DeletionPolicy::Permanent,
                        ..
                    }
                ),
                size: match source {
                    ScanOutcome::Present { state } => state.size_bytes,
                    _ => 0,
                },
            };
            tracker.items.insert(item.expected.key.clone(), info);
        }
        tracker
    }

    pub fn set_copy_limit(&mut self, limit: usize) {
        self.copy_limit = limit;
    }

    pub fn is_paused(&self) -> bool {
        self.pause_started_ms.is_some()
    }

    /// Returns whether anything changed.
    pub fn set_paused(&mut self, paused: bool, now_ms: u64) -> bool {
        if paused == self.is_paused() {
            return false;
        }
        if paused {
            self.pause_started_ms = Some(now_ms);
        } else if let Some(started) = self.pause_started_ms.take() {
            self.paused_total_ms += now_ms.saturating_sub(started);
        }
        true
    }

    /// Returns whether anything changed.
    pub fn set_cancelling(&mut self, cancelling: bool) -> bool {
        std::mem::replace(&mut self.cancelling, cancelling) != cancelling
    }

    /// Move to a stage. Its rates and chart start from nothing.
    pub fn set_stage(&mut self, stage: TransferStage, now_ms: u64) {
        // Whatever is still here never replaced its target.
        for (_, copy) in self.live.drain() {
            self.bytes_completed = self.bytes_completed.saturating_sub(copy.bytes);
        }
        if stage != self.stage {
            self.stage = stage;
            self.stage_started_ms = self.active_elapsed_ms(now_ms);
            self.bytes = Buckets::default();
            self.entries = Buckets::default();
        }
        self.current = None;
    }

    /// Name the step being run while finalizing.
    pub fn set_step(&mut self, kind: OperationKind) {
        self.current = Some(CurrentOperation {
            kind,
            path: None,
            full_path: None,
            pair_id: None,
            side: None,
            files: None,
        });
    }

    /// Call after the final record and any baseline are on disk.
    pub fn complete(&mut self) {
        self.completed = self.processed() >= self.copy_total + self.delete_total;
        self.current = None;
    }

    pub fn active_elapsed_ms(&self, now_ms: u64) -> u64 {
        self.pause_started_ms
            .unwrap_or(now_ms)
            .min(now_ms)
            .saturating_sub(self.start_ms)
            .saturating_sub(self.paused_total_ms)
    }

    fn processed(&self) -> u64 {
        self.copy_processed + self.delete_processed
    }

    fn full_path(&self, key: &EntryKey, side: Side) -> Option<String> {
        let (left, right) = self.roots.get(&key.pair_id)?;
        let root = match side {
            Side::Left => left,
            Side::Right => right,
        };
        Some(root.join(key.relative_path.as_path()).display().to_string())
    }

    fn operation(&self, kind: OperationKind, key: &EntryKey, side: Side) -> CurrentOperation {
        CurrentOperation {
            kind,
            path: Some(key.relative_path.as_path().display().to_string()),
            full_path: self.full_path(key, side),
            pair_id: Some(key.pair_id),
            side: Some(side),
            files: None,
        }
    }

    fn discard_bytes(&mut self, key: &EntryKey) {
        if let Some(copy) = self.live.remove(key) {
            self.bytes_completed = self.bytes_completed.saturating_sub(copy.bytes);
        }
    }

    pub fn apply(&mut self, event: ActionEvent, now_ms: u64) {
        let active_ms = self.active_elapsed_ms(now_ms);
        let sec = active_ms / 1000;
        match event {
            ActionEvent::Started { key, side } | ActionEvent::Next { key, side }
                if self.stage == TransferStage::Deleting =>
            {
                let kind = if self.items.get(key).is_some_and(|i| i.permanent) {
                    OperationKind::DeletingPermanently
                } else {
                    OperationKind::Recycling
                };
                self.current = Some(self.operation(kind, key, side));
            }
            ActionEvent::Next { .. } => {}
            ActionEvent::Started { key, side } => {
                self.discard_bytes(key);
                self.next_order += 1;
                self.live.insert(
                    key.clone(),
                    LiveCopy {
                        order: self.next_order,
                        side,
                        bytes: 0,
                        written: false,
                        started_ms: active_ms,
                        recent: Buckets::default(),
                    },
                );
            }
            ActionEvent::Bytes { key, bytes } => {
                self.bytes_completed = self.bytes_completed.saturating_add(bytes);
                self.bytes.add(sec, bytes, WINDOW_SECS);
                self.work.add(sec, 0, bytes);
                if let Some(copy) = self.live.get_mut(key) {
                    copy.bytes = copy.bytes.saturating_add(bytes);
                    copy.recent.add(sec, bytes, FILE_RATE_SECS as usize);
                }
            }
            ActionEvent::Written { key } => {
                if let Some(copy) = self.live.get_mut(key) {
                    copy.written = true;
                }
            }
            ActionEvent::Saving { files } => {
                self.set_step(OperationKind::Saving);
                if let Some(current) = &mut self.current {
                    current.files = Some(files as u64);
                }
            }
            ActionEvent::Verifying { key, side } => {
                self.current = Some(self.operation(OperationKind::Verifying, key, side));
            }
            ActionEvent::Finished { key, side, outcome } => {
                self.finish(key, side, outcome, active_ms);
            }
        }
    }

    fn finish(&mut self, key: &EntryKey, side: Side, outcome: ActionOutcome, active_ms: u64) {
        let deleting = self.stage == TransferStage::Deleting;
        if deleting {
            self.delete_processed += 1;
        } else {
            self.copy_processed += 1;
        }
        let mut error = None;
        let action = match outcome {
            ActionOutcome::Copied { bytes } => {
                let counted = self.live.remove(key).map_or(0, |c| c.bytes);
                self.bytes_completed = self.bytes_completed.saturating_sub(counted) + bytes;
                if self.items.get(key).is_some_and(|i| i.updated) {
                    self.totals.files_updated += 1;
                    "Updated"
                } else {
                    self.totals.files_created += 1;
                    "Created"
                }
            }
            ActionOutcome::CreatedFolder => {
                self.totals.folders_created += 1;
                "Created"
            }
            ActionOutcome::Recycled => {
                self.totals.recycled += 1;
                "Recycled"
            }
            ActionOutcome::PermanentlyDeleted => {
                self.totals.permanently_deleted += 1;
                "Permanently deleted"
            }
            ActionOutcome::LostInsteadOfRecycled(err) => {
                self.totals.permanently_deleted += 1;
                error = Some(err.message.clone());
                "Permanently deleted"
            }
            ActionOutcome::Skipped => "Skipped",
            ActionOutcome::Failed(err) => {
                error = Some(err.message.clone());
                "Failed"
            }
        };
        self.discard_bytes(key);
        if !deleting && matches!(outcome, ActionOutcome::Skipped | ActionOutcome::Failed(_)) {
            self.bytes_dropped += self.items.get(key).map_or(0, |i| i.size);
        }
        if !deleting && self.live.values().all(|c| !c.written) {
            self.current = None;
        }
        if matches!(outcome, ActionOutcome::Skipped) {
            self.skipped_items += 1;
        } else if error.is_some() {
            self.error_count += 1;
        } else {
            self.items_completed += 1;
            // Folders take no measurable time and would distort files per second.
            if !matches!(outcome, ActionOutcome::CreatedFolder) {
                self.entries.add(active_ms / 1000, 1, WINDOW_SECS);
                if !deleting {
                    self.work.add(active_ms / 1000, 1, 0);
                }
            }
        }
        self.recent.truncate(MAX_ACTIVITY_ENTRIES - 1);
        self.recent.push_front(ActivityItem {
            elapsed_ms: active_ms,
            recorded_at_unix_s: Some(now_unix_s()),
            path: key.relative_path.as_path().display().to_string(),
            full_path: self.full_path(key, side),
            pair_id: Some(key.pair_id),
            side: Some(side),
            action: action.to_owned(),
            error,
        });
    }

    fn stages(&self) -> Vec<StageProgress> {
        [
            (TransferStage::Copying, self.copy_processed, self.copy_total),
            (
                TransferStage::Deleting,
                self.delete_processed,
                self.delete_total,
            ),
            (TransferStage::Finalizing, 0, 0),
        ]
        .into_iter()
        .filter(|(stage, _, total)| *total > 0 || *stage == TransferStage::Finalizing)
        .map(|(stage, entries_processed, entries_total)| StageProgress {
            stage,
            status: if self.completed {
                StageStatus::Finished
            } else if stage == self.stage {
                StageStatus::Current
            } else if stage > self.stage {
                StageStatus::Pending
            } else if entries_processed >= entries_total {
                StageStatus::Finished
            } else {
                StageStatus::Stopped
            },
            entries_processed,
            entries_total,
        })
        .collect()
    }

    pub fn snapshot(&self, now_ms: u64) -> TransferSnapshot {
        let active_ms = self.active_elapsed_ms(now_ms);
        let sec = active_ms / 1000;
        let paused = self.is_paused();
        let samples_60s = self.bytes.samples(sec);

        // Smooth over 5 active seconds. Nothing in the last 3 counts as a stall.
        let stalled = samples_60s[WINDOW_SECS - 3..].iter().all(|n| *n == 0);
        let current_bytes_per_sec = if paused || stalled {
            0
        } else {
            let span = (sec + 1).min(5);
            let sum: u64 = samples_60s[WINDOW_SECS - span as usize..].iter().sum();
            sum / span
        };
        let bytes_left = self
            .bytes_total
            .saturating_sub(self.bytes_completed + self.bytes_dropped);
        let eta_seconds = (current_bytes_per_sec > 0 && active_ms >= 500 && bytes_left > 0)
            .then(|| bytes_left.div_ceil(current_bytes_per_sec));

        let entry_rate = if paused {
            0.
        } else {
            self.entries
                .rate(active_ms, self.stage_started_ms, ENTRY_RATE_SECS)
        };
        let copying = self.stage == TransferStage::Copying;
        let deleting = self.stage == TransferStage::Deleting;
        let entries_left = match self.stage {
            TransferStage::Copying => self.copy_total.saturating_sub(self.copy_processed),
            TransferStage::Deleting => self.delete_total.saturating_sub(self.delete_processed),
            TransferStage::Finalizing => 0,
        };
        let enough = active_ms.saturating_sub(self.stage_started_ms) >= MIN_EVIDENCE_MS;
        let stage_eta_seconds = if self.cancelling || paused || !enough || entries_left == 0 {
            None
        } else if deleting {
            (entry_rate > 0.).then_some(entries_left as f64 / entry_rate)
        } else {
            let idle = entry_rate == 0.
                && samples_60s[WINDOW_SECS - ENTRY_RATE_SECS as usize..]
                    .iter()
                    .all(|n| *n == 0);
            // Files are written but none is saved, so their cost is still unknown.
            let unsaved = self.totals.files_created + self.totals.files_updated == 0
                && self.live.values().any(|c| c.written);
            if idle || unsaved {
                None
            } else {
                self.work.seconds_left(active_ms, entries_left, bytes_left)
            }
        }
        .map(|secs: f64| secs.round().max(1.) as u64);

        let mut active: Vec<_> = self.live.iter().filter(|(_, c)| !c.written).collect();
        active.sort_by_key(|(_, copy)| copy.order);
        let active_files = active
            .into_iter()
            .map(|(key, copy)| {
                let total_bytes = self.items.get(key).map_or(copy.bytes, |i| i.size);
                let known = !paused && active_ms.saturating_sub(copy.started_ms) >= 500;
                ActiveTransfer {
                    key: key.clone(),
                    target: copy.side,
                    bytes_copied: copy.bytes.min(total_bytes),
                    total_bytes,
                    bytes_per_second: known.then(|| {
                        copy.recent.rate(active_ms, copy.started_ms, FILE_RATE_SECS) as u64
                    }),
                }
            })
            .collect();

        let items_total = self.copy_total + self.delete_total;
        let entries_processed = self.processed();
        let percent = if self.completed {
            100
        } else {
            ((entries_processed * 200 + items_total) / (items_total * 2).max(1)).min(99) as u8
        };
        let round = |rate: f64| (rate * 10.).round() / 10.;
        TransferSnapshot {
            job_id: self.job_id.clone(),
            phase: if paused {
                Phase::Paused
            } else if self.cancelling && self.stage != TransferStage::Finalizing {
                Phase::Cancelling
            } else {
                Phase::Transferring
            },
            paused,
            items_completed: self.items_completed,
            items_total,
            bytes_completed: self.bytes_completed,
            bytes_total: self.bytes_total,
            remaining_items: items_total.saturating_sub(entries_processed),
            skipped_items: self.skipped_items,
            error_count: self.error_count,
            elapsed_active_ms: active_ms,
            current_bytes_per_sec,
            eta_seconds,
            effective_copy_limit: self.copy_limit,
            samples_60s,
            active_files,
            recent_activity: self.recent.iter().cloned().collect(),
            stage: self.stage,
            stages: self.stages(),
            entries_processed,
            percent,
            completed: self.completed,
            totals: self.totals,
            files_per_sec: if copying { round(entry_rate) } else { 0. },
            entries_per_sec: if deleting { round(entry_rate) } else { 0. },
            entry_samples_60s: self.entries.samples(sec),
            stage_eta_seconds,
            current: self.current.clone(),
        }
    }
}
