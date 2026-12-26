//! Copy limits per drive type and deadlock-free shared admission budgets across source and destination endpoints.

use std::{
    collections::{HashMap, VecDeque},
    sync::{Arc, Condvar, Mutex},
};

use serde::{Deserialize, Serialize};

use crate::{CancellationToken, CopyConcurrency, ErrorCode, SyncError};

pub const MAX_FIXED_COPY_CONCURRENCY: usize = 64;
/// More gained little on the drives measured in `benchmarks/RESULTS.md`.
pub const AUTO_SSD_COPIES: usize = 4;
pub const DEFAULT_GLOBAL_WORKERS: usize = 16;
pub const DEFAULT_MAX_OPEN_FILES: usize = 64;
pub const DEFAULT_MAX_BUFFER_BYTES: usize = 64 * 1024 * 1024;
pub const COPY_BUFFER_RESERVATION_BYTES: usize = 1024 * 1024;

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DeviceClass {
    Ssd,
    Hdd,
    Unknown,
}

impl CopyConcurrency {
    /// Copies allowed at once on one drive. A copy uses a slot on both its
    /// drives, so the slower one decides.
    pub fn limit(self, class: DeviceClass) -> usize {
        match (self, class) {
            (Self::Fixed(n), _) => n.get(),
            (Self::Auto, DeviceClass::Ssd) => AUTO_SSD_COPIES,
            (Self::Auto, DeviceClass::Hdd | DeviceClass::Unknown) => 1,
        }
    }
}

#[derive(Clone, Debug, Eq, Hash, PartialEq, Serialize, Deserialize)]
pub enum DeviceId {
    Resolved(String),
    /// All unidentifiable endpoints share one conservative budget.
    UnknownShared,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct EndpointDevice {
    pub id: DeviceId,
    pub class: DeviceClass,
}

/// Validate a fixed copy concurrency ceiling (1..=64).
pub fn validate_copy_concurrency(value: CopyConcurrency) -> Result<CopyConcurrency, SyncError> {
    match value {
        CopyConcurrency::Auto => Ok(CopyConcurrency::Auto),
        CopyConcurrency::Fixed(n) if n.get() <= MAX_FIXED_COPY_CONCURRENCY => Ok(value),
        CopyConcurrency::Fixed(n) => Err(SyncError::new(
            ErrorCode::InvalidArguments,
            format!(
                "Copy concurrency {} is out of range (supported: \"auto\" or 1..={MAX_FIXED_COPY_CONCURRENCY})",
                n.get()
            ),
        )),
    }
}

/// The most specific number wins: this run, then the profile, then the app
/// setting. A profile left on Auto follows the app setting. Only an explicit
/// Auto for this run overrides both.
pub fn resolve_copy_concurrency(
    run: Option<CopyConcurrency>,
    profile: CopyConcurrency,
    app: CopyConcurrency,
) -> Result<CopyConcurrency, SyncError> {
    validate_copy_concurrency(match (run, profile) {
        (Some(run), _) => run,
        (None, CopyConcurrency::Fixed(_)) => profile,
        (None, CopyConcurrency::Auto) => app,
    })
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ResourceLimits {
    pub max_global_workers: usize,
    pub max_open_files: usize,
    pub max_buffer_bytes: usize,
}

impl Default for ResourceLimits {
    fn default() -> Self {
        Self {
            max_global_workers: DEFAULT_GLOBAL_WORKERS,
            max_open_files: DEFAULT_MAX_OPEN_FILES,
            max_buffer_bytes: DEFAULT_MAX_BUFFER_BYTES,
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum AdmissionEvent {
    Admitted {
        source: DeviceId,
        dest: DeviceId,
        source_active: usize,
        dest_active: usize,
        global_active: usize,
    },
    Released {
        source: DeviceId,
        dest: DeviceId,
        source_active: usize,
        dest_active: usize,
        global_active: usize,
    },
}

struct BudgetState {
    default_limit: usize,
    limits: HashMap<DeviceId, usize>,
    active: HashMap<DeviceId, usize>,
    global_workers: usize,
    open_files: usize,
    buffer_bytes: usize,
    next_ticket: u64,
    waiters: VecDeque<u64>,
    events: Vec<AdmissionEvent>,
}

impl BudgetState {
    fn limit_for(&self, id: &DeviceId) -> usize {
        self.limits
            .get(id)
            .copied()
            .unwrap_or(self.default_limit)
            .max(1)
    }

    fn active_for(&self, id: &DeviceId) -> usize {
        self.active.get(id).copied().unwrap_or(0)
    }

    fn can_admit(
        &self,
        source: &DeviceId,
        dest: &DeviceId,
        limits: ResourceLimits,
        files_needed: usize,
        bytes_needed: usize,
    ) -> bool {
        if self.global_workers + 1 > limits.max_global_workers
            || self.open_files + files_needed > limits.max_open_files
            || self.buffer_bytes + bytes_needed > limits.max_buffer_bytes
        {
            return false;
        }
        if source == dest {
            // Shared source/dest device is charged ONCE!
            self.active_for(source) < self.limit_for(source)
        } else {
            self.active_for(source) < self.limit_for(source)
                && self.active_for(dest) < self.limit_for(dest)
        }
    }
}

/// Shared, deadlock-free admission controller budgeting source reads,
/// destination writes, global workers, open files and buffer memory.
pub struct DeviceBudget {
    resources: ResourceLimits,
    state: Mutex<BudgetState>,
    cv: Condvar,
}

pub struct AdmissionPermit {
    budget: Arc<DeviceBudget>,
    source: DeviceId,
    dest: DeviceId,
    files_reserved: usize,
    bytes_reserved: usize,
}

/// Extra handles and buffers used within an admitted copy. Never wait for
/// these while holding a permit: a worker can always commit inline instead.
pub(crate) struct Reservation {
    budget: Arc<DeviceBudget>,
    files: usize,
    bytes: usize,
}

impl Drop for Reservation {
    fn drop(&mut self) {
        let mut state = self.budget.state.lock().unwrap();
        state.open_files -= self.files;
        state.buffer_bytes -= self.bytes;
        self.budget.cv.notify_all();
    }
}

impl Drop for AdmissionPermit {
    fn drop(&mut self) {
        let mut s = self.budget.state.lock().unwrap();
        if self.source == self.dest {
            if let Some(v) = s.active.get_mut(&self.source) {
                *v = v.saturating_sub(1);
            }
        } else {
            if let Some(v) = s.active.get_mut(&self.source) {
                *v = v.saturating_sub(1);
            }
            if let Some(v) = s.active.get_mut(&self.dest) {
                *v = v.saturating_sub(1);
            }
        }
        s.global_workers = s.global_workers.saturating_sub(1);
        s.open_files = s.open_files.saturating_sub(self.files_reserved);
        s.buffer_bytes = s.buffer_bytes.saturating_sub(self.bytes_reserved);
        let source_active = s.active_for(&self.source);
        let dest_active = s.active_for(&self.dest);
        let global_active = s.global_workers;
        s.events.push(AdmissionEvent::Released {
            source: self.source.clone(),
            dest: self.dest.clone(),
            source_active,
            dest_active,
            global_active,
        });
        self.budget.cv.notify_all();
    }
}

impl DeviceBudget {
    pub(crate) fn resources(&self) -> ResourceLimits {
        self.resources
    }

    pub(crate) fn try_reserve(self: &Arc<Self>, files: usize, bytes: usize) -> Option<Reservation> {
        self.reserve(files, bytes, 0)
    }

    /// The reader cannot consume the last writer's buffer. Only an admitted
    /// writer can consume a prefetched file and release its reservation.
    pub(crate) fn try_prefetch(self: &Arc<Self>, bytes: usize) -> Option<Reservation> {
        self.reserve(0, bytes, COPY_BUFFER_RESERVATION_BYTES)
    }

    fn reserve(self: &Arc<Self>, files: usize, bytes: usize, spare: usize) -> Option<Reservation> {
        let mut state = self.state.lock().unwrap();
        if files > self.resources.max_open_files - state.open_files
            || bytes + spare > self.resources.max_buffer_bytes - state.buffer_bytes
        {
            return None;
        }
        state.open_files += files;
        state.buffer_bytes += bytes;
        Some(Reservation {
            budget: self.clone(),
            files,
            bytes,
        })
    }

    pub fn new(default_per_device: usize, resources: ResourceLimits) -> Arc<Self> {
        Arc::new(Self {
            resources,
            state: Mutex::new(BudgetState {
                default_limit: default_per_device.max(1),
                limits: HashMap::new(),
                active: HashMap::new(),
                global_workers: 0,
                open_files: 0,
                buffer_bytes: 0,
                next_ticket: 1,
                waiters: VecDeque::new(),
                events: Vec::new(),
            }),
            cv: Condvar::new(),
        })
    }

    pub fn set_device_limit(&self, id: DeviceId, limit: usize) {
        let mut s = self.state.lock().unwrap();
        s.limits
            .insert(id, limit.clamp(1, MAX_FIXED_COPY_CONCURRENCY));
        self.cv.notify_all();
    }

    pub fn device_limit(&self, id: &DeviceId) -> usize {
        self.state.lock().unwrap().limit_for(id)
    }

    pub fn active_count(&self, id: &DeviceId) -> usize {
        self.state.lock().unwrap().active_for(id)
    }

    pub fn global_active(&self) -> usize {
        self.state.lock().unwrap().global_workers
    }

    pub fn events(&self) -> Vec<AdmissionEvent> {
        self.state.lock().unwrap().events.clone()
    }

    /// Try to reserve source and destination endpoints atomically without blocking.
    pub fn try_acquire(
        self: &Arc<Self>,
        source: DeviceId,
        dest: DeviceId,
        files_needed: usize,
        bytes_needed: usize,
    ) -> Option<AdmissionPermit> {
        let mut s = self.state.lock().unwrap();
        if !s.can_admit(&source, &dest, self.resources, files_needed, bytes_needed) {
            return None;
        }
        Some(self.commit_admission(&mut s, source, dest, files_needed, bytes_needed))
    }

    /// Fairly reserve both endpoints atomically. Never holds one device while
    /// waiting for the other; honors cancellation cleanly.
    pub fn acquire(
        self: &Arc<Self>,
        source: DeviceId,
        dest: DeviceId,
        files_needed: usize,
        bytes_needed: usize,
        cancel: &CancellationToken,
    ) -> Result<AdmissionPermit, SyncError> {
        cancel.check()?;
        let _idle = cancel.idle();
        let mut s = self.state.lock().unwrap();
        let ticket = s.next_ticket;
        s.next_ticket += 1;
        s.waiters.push_back(ticket);

        loop {
            if cancel.is_cancelled() {
                s.waiters.retain(|&t| t != ticket);
                self.cv.notify_all();
                return Err(SyncError::new(ErrorCode::Cancelled, "Job cancelled"));
            }
            // Admit if capacity is available and no earlier waiter waiting on the
            // same resources is being starved (FIFO front OR independent free endpoints).
            let can = s.can_admit(&source, &dest, self.resources, files_needed, bytes_needed);
            if can {
                s.waiters.retain(|&t| t != ticket);
                return Ok(self.commit_admission(&mut s, source, dest, files_needed, bytes_needed));
            }
            let (guard, _) = self
                .cv
                .wait_timeout(s, std::time::Duration::from_millis(15))
                .unwrap();
            s = guard;
        }
    }

    fn commit_admission(
        self: &Arc<Self>,
        s: &mut BudgetState,
        source: DeviceId,
        dest: DeviceId,
        files_needed: usize,
        bytes_needed: usize,
    ) -> AdmissionPermit {
        if source == dest {
            *s.active.entry(source.clone()).or_insert(0) += 1;
        } else {
            *s.active.entry(source.clone()).or_insert(0) += 1;
            *s.active.entry(dest.clone()).or_insert(0) += 1;
        }
        s.global_workers += 1;
        s.open_files += files_needed;
        s.buffer_bytes += bytes_needed;
        let source_active = s.active_for(&source);
        let dest_active = s.active_for(&dest);
        let global_active = s.global_workers;
        s.events.push(AdmissionEvent::Admitted {
            source: source.clone(),
            dest: dest.clone(),
            source_active,
            dest_active,
            global_active,
        });
        AdmissionPermit {
            budget: self.clone(),
            source,
            dest,
            files_reserved: files_needed,
            bytes_reserved: bytes_needed,
        }
    }
}
