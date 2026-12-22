//! Adaptive parallel copy controller with deterministic measurement windows,
//! single-step probing, plateau preference, stall backoff, endpoint-serialized
//! probing and structured diagnostic decision events.

use std::collections::{HashMap, HashSet};

use serde::{Deserialize, Serialize};

use crate::{
    CopyConcurrency, DeviceBudget, DeviceClass, DeviceId, EndpointDevice,
    MAX_FIXED_COPY_CONCURRENCY,
};

pub const ADAPTIVE_CONTROLLER_VERSION: u32 = 1;
pub const DEFAULT_WINDOW_MS: u64 = 3_000;
pub const DEFAULT_WARMUP_MS: u64 = 1_000;
pub const DEFAULT_MIN_GAIN_RATIO: f64 = 0.05;
pub const DEFAULT_COOLDOWN_MS: u64 = 15_000;
pub const DEFAULT_BACKOFF_DROP_RATIO: f64 = 0.15;
pub const DEFAULT_NOISE_SPREAD_RATIO: f64 = 0.35;
pub const DEFAULT_AUTO_MAX_LIMIT: usize = 8;
pub const DEFAULT_CACHE_TTL_SECS: i64 = 30 * 86_400;
pub const TINY_FILE_MAX_BYTES: u64 = 64 * 1024;
pub const LARGE_FILE_MIN_BYTES: u64 = 1024 * 1024;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AdaptiveConfig {
    pub window_ms: u64,
    pub warmup_ms: u64,
    pub min_gain_ratio: f64,
    pub cooldown_ms: u64,
    pub backoff_drop_ratio: f64,
    pub noise_spread_ratio: f64,
    pub max_auto_limit: usize,
    pub cache_ttl_secs: i64,
    pub controller_version: u32,
}

impl Default for AdaptiveConfig {
    fn default() -> Self {
        Self {
            window_ms: DEFAULT_WINDOW_MS,
            warmup_ms: DEFAULT_WARMUP_MS,
            min_gain_ratio: DEFAULT_MIN_GAIN_RATIO,
            cooldown_ms: DEFAULT_COOLDOWN_MS,
            backoff_drop_ratio: DEFAULT_BACKOFF_DROP_RATIO,
            noise_spread_ratio: DEFAULT_NOISE_SPREAD_RATIO,
            max_auto_limit: DEFAULT_AUTO_MAX_LIMIT,
            cache_ttl_secs: DEFAULT_CACHE_TTL_SECS,
            controller_version: ADAPTIVE_CONTROLLER_VERSION,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WorkloadClass {
    TinyFiles,
    Mixed,
    LargeFiles,
}

impl WorkloadClass {
    pub fn classify(completed_files: u64, useful_bytes: u64) -> Self {
        if completed_files == 0 {
            return Self::Mixed;
        }
        let avg = useful_bytes / completed_files;
        if avg <= TINY_FILE_MAX_BYTES {
            Self::TinyFiles
        } else if avg >= LARGE_FILE_MIN_BYTES {
            Self::LargeFiles
        } else {
            Self::Mixed
        }
    }
}

#[derive(Clone, Debug, Eq, Hash, PartialEq, Serialize, Deserialize)]
pub struct DirectedPair {
    pub source: DeviceId,
    pub dest: DeviceId,
}

#[derive(Clone, Debug, Eq, Hash, PartialEq, Serialize, Deserialize)]
pub struct HintKey {
    pub machine_id: String,
    pub source: String,
    pub dest: String,
    pub workload: WorkloadClass,
    pub controller_version: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct CachedHint {
    pub limit: usize,
    pub baseline_rate: f64,
    pub saved_at_unix_s: i64,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AdaptiveReason {
    InitialConservative,
    CachedHintApplied,
    CachedHintRejected,
    DeviceClassCapped,
    ManualFixed,
    SingleFileNoWait,
    BaselineEstablished,
    ProbeStarted,
    ProbeAccepted,
    ProbeRevertedPlateau,
    CooldownActive,
    ProbeDeferredSharedEndpoint,
    WindowDiscardedDistorted,
    WorkloadChanged,
    DrainingQueue,
    BackoffSustainedDrop,
    BackoffPressureOrStall,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AdaptiveDecisionEvent {
    pub timestamp_ms: u64,
    pub pair: DirectedPair,
    pub workload: WorkloadClass,
    pub requested_mode: CopyConcurrency,
    pub previous_limit: usize,
    pub effective_limit: usize,
    pub active_copies: usize,
    pub sample_rate: f64,
    pub reason: AdaptiveReason,
}

/// One measurement window of active, non-paused transfer work.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct WindowObservation {
    pub now_ms: u64,
    pub useful_bytes: u64,
    pub completed_files: u64,
    pub duration_ms: u64,
    pub backlog: usize,
    pub active_copies: usize,
    pub workload: WorkloadClass,
    pub distorted: bool,
    pub pressure_or_stall: bool,
    pub avg_latency_ms: u64,
}

impl WindowObservation {
    pub fn sample_rate(&self) -> Option<f64> {
        if self.duration_ms == 0 {
            return None;
        }
        let secs = self.duration_ms as f64 / 1000.0;
        let rate = match self.workload {
            WorkloadClass::TinyFiles => self.completed_files as f64 / secs,
            WorkloadClass::Mixed | WorkloadClass::LargeFiles => self.useful_bytes as f64 / secs,
        };
        if rate.is_finite() { Some(rate) } else { None }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum PhaseState {
    Baseline {
        first_window: Option<f64>,
    },
    Steady {
        baseline_limit: usize,
        baseline_rate: f64,
        consecutive_drops: u8,
    },
    Probing {
        baseline_limit: usize,
        baseline_rate: f64,
        first_window: Option<f64>,
    },
}

fn eligible_max_limit(
    source: &EndpointDevice,
    dest: &EndpointDevice,
    config: &AdaptiveConfig,
    resource_ceiling: usize,
) -> usize {
    let class_cap = |c: DeviceClass| match c {
        DeviceClass::Ssd | DeviceClass::NetworkShare => config.max_auto_limit,
        DeviceClass::Hdd | DeviceClass::Unknown => 1,
    };
    let cap = class_cap(source.class)
        .min(class_cap(dest.class))
        .min(resource_ceiling)
        .max(1);
    if matches!(source.id, DeviceId::UnknownShared) || matches!(dest.id, DeviceId::UnknownShared) {
        1
    } else {
        cap
    }
}

/// Adaptive copy state machine for one directed source/destination endpoint pair.
pub struct PairController {
    config: AdaptiveConfig,
    source: EndpointDevice,
    dest: EndpointDevice,
    requested_mode: CopyConcurrency,
    total_planned_files: usize,
    max_limit: usize,
    effective_limit: usize,
    workload: WorkloadClass,
    start_ms: u64,
    active_elapsed_ms: u64,
    cooldown_until_ms: u64,
    phase: PhaseState,
    proven_limit: Option<(usize, f64)>,
    revalidating_cached: bool,
    events: Vec<AdaptiveDecisionEvent>,
}

impl PairController {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        source: EndpointDevice,
        dest: EndpointDevice,
        requested_mode: CopyConcurrency,
        initial_workload: WorkloadClass,
        total_planned_files: usize,
        resource_ceiling: usize,
        now_ms: u64,
        cached_hint: Option<CachedHint>,
        config: AdaptiveConfig,
    ) -> Self {
        let pair = DirectedPair {
            source: source.id.clone(),
            dest: dest.id.clone(),
        };
        let mut events = Vec::new();

        if let CopyConcurrency::Fixed(n) = requested_mode {
            let fixed = n
                .get()
                .clamp(1, MAX_FIXED_COPY_CONCURRENCY)
                .min(resource_ceiling.max(1));
            events.push(AdaptiveDecisionEvent {
                timestamp_ms: now_ms,
                pair,
                workload: initial_workload,
                requested_mode,
                previous_limit: fixed,
                effective_limit: fixed,
                active_copies: 0,
                sample_rate: 0.0,
                reason: AdaptiveReason::ManualFixed,
            });
            return Self {
                config,
                source,
                dest,
                requested_mode,
                total_planned_files,
                max_limit: fixed,
                effective_limit: fixed,
                workload: initial_workload,
                start_ms: now_ms,
                active_elapsed_ms: 0,
                cooldown_until_ms: 0,
                phase: PhaseState::Baseline { first_window: None },
                proven_limit: None,
                revalidating_cached: false,
                events,
            };
        }

        let max_limit = eligible_max_limit(&source, &dest, &config, resource_ceiling);
        if total_planned_files <= 1 {
            events.push(AdaptiveDecisionEvent {
                timestamp_ms: now_ms,
                pair,
                workload: initial_workload,
                requested_mode,
                previous_limit: 1,
                effective_limit: 1,
                active_copies: 0,
                sample_rate: 0.0,
                reason: AdaptiveReason::SingleFileNoWait,
            });
            return Self {
                config,
                source,
                dest,
                requested_mode,
                total_planned_files,
                max_limit: 1,
                effective_limit: 1,
                workload: initial_workload,
                start_ms: now_ms,
                active_elapsed_ms: 0,
                cooldown_until_ms: 0,
                phase: PhaseState::Baseline { first_window: None },
                proven_limit: None,
                revalidating_cached: false,
                events,
            };
        }

        if max_limit == 1 {
            events.push(AdaptiveDecisionEvent {
                timestamp_ms: now_ms,
                pair,
                workload: initial_workload,
                requested_mode,
                previous_limit: 1,
                effective_limit: 1,
                active_copies: 0,
                sample_rate: 0.0,
                reason: AdaptiveReason::DeviceClassCapped,
            });
            return Self {
                config,
                source,
                dest,
                requested_mode,
                total_planned_files,
                max_limit: 1,
                effective_limit: 1,
                workload: initial_workload,
                start_ms: now_ms,
                active_elapsed_ms: 0,
                cooldown_until_ms: 0,
                phase: PhaseState::Baseline { first_window: None },
                proven_limit: None,
                revalidating_cached: false,
                events,
            };
        }

        let (start_limit, revalidating_cached) = match cached_hint {
            Some(hint)
                if hint.limit >= 1
                    && hint.limit <= max_limit
                    && hint.baseline_rate.is_finite()
                    && hint.baseline_rate > 0.0 =>
            {
                events.push(AdaptiveDecisionEvent {
                    timestamp_ms: now_ms,
                    pair,
                    workload: initial_workload,
                    requested_mode,
                    previous_limit: 1,
                    effective_limit: hint.limit,
                    active_copies: 0,
                    sample_rate: hint.baseline_rate,
                    reason: AdaptiveReason::CachedHintApplied,
                });
                (hint.limit, true)
            }
            Some(_) => {
                events.push(AdaptiveDecisionEvent {
                    timestamp_ms: now_ms,
                    pair,
                    workload: initial_workload,
                    requested_mode,
                    previous_limit: 1,
                    effective_limit: 1,
                    active_copies: 0,
                    sample_rate: 0.0,
                    reason: AdaptiveReason::CachedHintRejected,
                });
                (1, false)
            }
            None => {
                events.push(AdaptiveDecisionEvent {
                    timestamp_ms: now_ms,
                    pair,
                    workload: initial_workload,
                    requested_mode,
                    previous_limit: 1,
                    effective_limit: 1,
                    active_copies: 0,
                    sample_rate: 0.0,
                    reason: AdaptiveReason::InitialConservative,
                });
                (1, false)
            }
        };

        Self {
            config,
            source,
            dest,
            requested_mode,
            total_planned_files,
            max_limit,
            effective_limit: start_limit,
            workload: initial_workload,
            start_ms: now_ms,
            active_elapsed_ms: 0,
            cooldown_until_ms: 0,
            phase: PhaseState::Baseline { first_window: None },
            proven_limit: None,
            revalidating_cached,
            events,
        }
    }

    pub fn effective_limit(&self) -> usize {
        self.effective_limit
    }

    pub fn is_probing(&self) -> bool {
        matches!(self.phase, PhaseState::Probing { .. })
    }

    pub fn pair(&self) -> DirectedPair {
        DirectedPair {
            source: self.source.id.clone(),
            dest: self.dest.id.clone(),
        }
    }

    pub fn workload(&self) -> WorkloadClass {
        self.workload
    }

    pub fn events(&self) -> &[AdaptiveDecisionEvent] {
        &self.events
    }

    fn record(&mut self, obs: &WindowObservation, prev: usize, rate: f64, reason: AdaptiveReason) {
        self.events.push(AdaptiveDecisionEvent {
            timestamp_ms: obs.now_ms,
            pair: self.pair(),
            workload: self.workload,
            requested_mode: self.requested_mode,
            previous_limit: prev,
            effective_limit: self.effective_limit,
            active_copies: obs.active_copies,
            sample_rate: rate,
            reason,
        });
    }

    /// Process one completed measurement window. `can_probe_endpoints` tells the
    /// controller whether its endpoints are free of any competing probe.
    /// Returns the new effective limit.
    pub fn observe(&mut self, obs: WindowObservation, can_probe_endpoints: bool) -> usize {
        if matches!(self.requested_mode, CopyConcurrency::Fixed(_))
            || self.total_planned_files <= 1
            || self.max_limit <= 1
        {
            return self.effective_limit;
        }

        // Advance active (non-paused) elapsed duration.
        self.active_elapsed_ms = self.active_elapsed_ms.saturating_add(obs.duration_ms);
        let rate = obs.sample_rate().unwrap_or(0.0);

        // 1. Pressure, timeout or stall: immediately stop probing and reduce toward 1.
        if obs.pressure_or_stall {
            let prev = self.effective_limit;
            let next = if prev > 1 { (prev / 2).max(1) } else { 1 };
            self.effective_limit = next;
            self.cooldown_until_ms = obs.now_ms.saturating_add(self.config.cooldown_ms);
            self.phase = PhaseState::Baseline { first_window: None };
            self.revalidating_cached = false;
            self.record(&obs, prev, rate, AdaptiveReason::BackoffPressureOrStall);
            return self.effective_limit;
        }

        // 2. Workload transition: reset measurement windows so unlike workloads are never compared.
        if obs.workload != self.workload {
            let prev = self.effective_limit;
            if let PhaseState::Probing { baseline_limit, .. } = self.phase {
                self.effective_limit = baseline_limit;
            }
            self.workload = obs.workload;
            self.phase = PhaseState::Baseline { first_window: None };
            self.proven_limit = None;
            self.revalidating_cached = false;
            self.record(&obs, prev, rate, AdaptiveReason::WorkloadChanged);
            return self.effective_limit;
        }

        // 3. Distorted window (cache burst, retry, pause/resume, external contention).
        if obs.distorted
            || obs.duration_ms == 0
            || (obs.useful_bytes == 0 && obs.completed_files == 0)
        {
            let prev = self.effective_limit;
            match self.phase {
                PhaseState::Probing {
                    baseline_limit,
                    baseline_rate,
                    ..
                } => {
                    self.effective_limit = baseline_limit;
                    self.phase = PhaseState::Steady {
                        baseline_limit,
                        baseline_rate,
                        consecutive_drops: 0,
                    };
                }
                PhaseState::Baseline { .. } => {
                    self.phase = PhaseState::Baseline { first_window: None };
                }
                PhaseState::Steady {
                    baseline_limit,
                    baseline_rate,
                    ..
                } => {
                    self.phase = PhaseState::Steady {
                        baseline_limit,
                        baseline_rate,
                        consecutive_drops: 0,
                    };
                }
            }
            self.record(&obs, prev, rate, AdaptiveReason::WindowDiscardedDistorted);
            return self.effective_limit;
        }

        // 4. Warm-up guard before first baseline window.
        if self.active_elapsed_ms < self.config.warmup_ms
            && obs.now_ms.saturating_sub(self.start_ms) < self.config.warmup_ms
        {
            return self.effective_limit;
        }

        // 5. Queue draining guard: cannot evaluate concurrency above remaining demand.
        if obs.backlog < self.effective_limit {
            let prev = self.effective_limit;
            match self.phase {
                PhaseState::Probing {
                    baseline_limit,
                    baseline_rate,
                    ..
                } => {
                    self.effective_limit = baseline_limit;
                    self.phase = PhaseState::Steady {
                        baseline_limit,
                        baseline_rate,
                        consecutive_drops: 0,
                    };
                }
                PhaseState::Baseline { .. } => {
                    self.phase = PhaseState::Baseline { first_window: None };
                }
                PhaseState::Steady { .. } => {}
            }
            self.record(&obs, prev, rate, AdaptiveReason::DrainingQueue);
            return self.effective_limit;
        }

        let spread_too_high = |a: f64, b: f64| {
            let hi = a.max(b);
            hi > 0.0 && ((a - b).abs() / hi) > self.config.noise_spread_ratio
        };

        match self.phase {
            PhaseState::Baseline { first_window: None } => {
                self.phase = PhaseState::Baseline {
                    first_window: Some(rate),
                };
            }
            PhaseState::Baseline {
                first_window: Some(r1),
            } => {
                if spread_too_high(r1, rate) {
                    // Noisy or bursty pair of windows: prefer fewer workers and reset baseline.
                    let prev = self.effective_limit;
                    if self.revalidating_cached && self.effective_limit > 1 {
                        self.effective_limit = 1;
                        self.revalidating_cached = false;
                        self.phase = PhaseState::Baseline { first_window: None };
                    } else {
                        self.phase = PhaseState::Baseline {
                            first_window: Some(rate),
                        };
                    }
                    self.record(&obs, prev, rate, AdaptiveReason::WindowDiscardedDistorted);
                    return self.effective_limit;
                }
                let baseline_rate = (r1 + rate) * 0.5;
                let baseline_limit = self.effective_limit;
                self.phase = PhaseState::Steady {
                    baseline_limit,
                    baseline_rate,
                    consecutive_drops: 0,
                };
                self.proven_limit = Some((baseline_limit, baseline_rate));
                self.revalidating_cached = false;
                self.record(
                    &obs,
                    baseline_limit,
                    baseline_rate,
                    AdaptiveReason::BaselineEstablished,
                );
                // Immediately evaluate probing if backlog sustains an extra copy and cooldown passed.
                self.maybe_start_probe(&obs, baseline_limit, baseline_rate, can_probe_endpoints);
            }
            PhaseState::Steady {
                baseline_limit,
                baseline_rate,
                consecutive_drops,
            } => {
                if baseline_rate > 0.0
                    && rate < baseline_rate * (1.0 - self.config.backoff_drop_ratio)
                {
                    let drops = consecutive_drops.saturating_add(1);
                    if drops >= 2 {
                        let prev = self.effective_limit;
                        self.effective_limit = prev.saturating_sub(1).max(1);
                        self.cooldown_until_ms = obs.now_ms.saturating_add(self.config.cooldown_ms);
                        self.phase = PhaseState::Baseline { first_window: None };
                        self.record(&obs, prev, rate, AdaptiveReason::BackoffSustainedDrop);
                        return self.effective_limit;
                    }
                    self.phase = PhaseState::Steady {
                        baseline_limit,
                        baseline_rate,
                        consecutive_drops: drops,
                    };
                    return self.effective_limit;
                }
                self.phase = PhaseState::Steady {
                    baseline_limit,
                    baseline_rate,
                    consecutive_drops: 0,
                };
                self.maybe_start_probe(&obs, baseline_limit, baseline_rate, can_probe_endpoints);
            }
            PhaseState::Probing {
                baseline_limit,
                baseline_rate,
                first_window: None,
            } => {
                self.phase = PhaseState::Probing {
                    baseline_limit,
                    baseline_rate,
                    first_window: Some(rate),
                };
            }
            PhaseState::Probing {
                baseline_limit,
                baseline_rate,
                first_window: Some(r1),
            } => {
                let prev = self.effective_limit;
                if spread_too_high(r1, rate) {
                    self.effective_limit = baseline_limit;
                    self.cooldown_until_ms = obs.now_ms.saturating_add(self.config.cooldown_ms);
                    self.phase = PhaseState::Steady {
                        baseline_limit,
                        baseline_rate,
                        consecutive_drops: 0,
                    };
                    self.record(&obs, prev, rate, AdaptiveReason::WindowDiscardedDistorted);
                    return self.effective_limit;
                }
                let probe_rate = (r1 + rate) * 0.5;
                let required = baseline_rate * (1.0 + self.config.min_gain_ratio);
                // Small floating-point epsilon so exact 5.00% gain meets threshold cleanly.
                if baseline_rate > 0.0 && probe_rate + 1e-9 >= required {
                    self.phase = PhaseState::Steady {
                        baseline_limit: prev,
                        baseline_rate: probe_rate,
                        consecutive_drops: 0,
                    };
                    self.proven_limit = Some((prev, probe_rate));
                    self.record(&obs, prev, probe_rate, AdaptiveReason::ProbeAccepted);
                    // Continue probing one step at a time if backlog sustains it.
                    self.maybe_start_probe(&obs, prev, probe_rate, can_probe_endpoints);
                } else {
                    self.effective_limit = baseline_limit;
                    self.cooldown_until_ms = obs.now_ms.saturating_add(self.config.cooldown_ms);
                    self.phase = PhaseState::Steady {
                        baseline_limit,
                        baseline_rate,
                        consecutive_drops: 0,
                    };
                    self.record(&obs, prev, probe_rate, AdaptiveReason::ProbeRevertedPlateau);
                }
            }
        }
        self.effective_limit
    }

    fn maybe_start_probe(
        &mut self,
        obs: &WindowObservation,
        baseline_limit: usize,
        baseline_rate: f64,
        can_probe_endpoints: bool,
    ) {
        if baseline_limit >= self.max_limit {
            return;
        }
        if obs.backlog <= baseline_limit {
            return;
        }
        if obs.now_ms < self.cooldown_until_ms {
            self.record(
                obs,
                baseline_limit,
                baseline_rate,
                AdaptiveReason::CooldownActive,
            );
            return;
        }
        if !can_probe_endpoints {
            self.record(
                obs,
                baseline_limit,
                baseline_rate,
                AdaptiveReason::ProbeDeferredSharedEndpoint,
            );
            return;
        }
        let next = baseline_limit + 1;
        self.effective_limit = next;
        self.phase = PhaseState::Probing {
            baseline_limit,
            baseline_rate,
            first_window: None,
        };
        self.record(
            obs,
            baseline_limit,
            baseline_rate,
            AdaptiveReason::ProbeStarted,
        );
    }

    /// Build a cacheable hint ONLY for successful, non-cancelled, sustained Auto
    /// runs with reliable device identities.
    pub fn export_hint(
        &self,
        machine_id: &str,
        succeeded: bool,
        cancelled: bool,
        now_unix_s: i64,
    ) -> Option<(HintKey, CachedHint)> {
        if !succeeded
            || cancelled
            || !matches!(self.requested_mode, CopyConcurrency::Auto)
            || self.total_planned_files <= 1
            || self.max_limit <= 1
        {
            return None;
        }
        let (DeviceId::Resolved(src), DeviceId::Resolved(dst)) = (&self.source.id, &self.dest.id)
        else {
            return None;
        };
        let (limit, rate) = self.proven_limit?;
        if limit == 0 || limit > self.max_limit || !rate.is_finite() || rate <= 0.0 {
            return None;
        }
        Some((
            HintKey {
                machine_id: machine_id.to_owned(),
                source: src.clone(),
                dest: dst.clone(),
                workload: self.workload,
                controller_version: self.config.controller_version,
            },
            CachedHint {
                limit,
                baseline_rate: rate,
                saved_at_unix_s: now_unix_s,
            },
        ))
    }
}

/// Stable machine-scoped identifier so a copied portable data directory never
/// inherits another machine's device tuning.
pub fn current_machine_id() -> String {
    let host = std::env::var("COMPUTERNAME")
        .or_else(|_| std::env::var("HOSTNAME"))
        .unwrap_or_else(|_| "unknown-host".into());
    let mut hasher = blake3::Hasher::new();
    hasher.update(std::env::consts::OS.as_bytes());
    hasher.update(b"|");
    hasher.update(std::env::consts::ARCH.as_bytes());
    hasher.update(b"|");
    hasher.update(host.as_bytes());
    hasher.finalize().to_hex()[..16].to_owned()
}

/// Coordinates multiple directed pairs, serializing probes that share any
/// endpoint device and pushing updated limits into a shared `DeviceBudget`.
pub struct AdaptiveCoordinator {
    controllers: HashMap<DirectedPair, PairController>,
}

impl AdaptiveCoordinator {
    pub fn new() -> Self {
        Self {
            controllers: HashMap::new(),
        }
    }

    pub fn register(&mut self, controller: PairController, budget: Option<&DeviceBudget>) {
        let pair = controller.pair();
        let limit = controller.effective_limit();
        self.controllers.insert(pair, controller);
        if let Some(budget) = budget {
            self.sync_budget(budget);
        }
        let _ = limit;
    }

    /// Observe a measurement window for `pair`, ensuring at most one active
    /// probe per physical endpoint device at a time.
    pub fn observe(
        &mut self,
        pair: &DirectedPair,
        obs: WindowObservation,
        budget: Option<&DeviceBudget>,
    ) -> Option<usize> {
        let busy_endpoints: HashSet<DeviceId> = self
            .controllers
            .iter()
            .filter(|(k, c)| *k != pair && c.is_probing())
            .flat_map(|(k, _)| [k.source.clone(), k.dest.clone()])
            .collect();
        let can_probe =
            !busy_endpoints.contains(&pair.source) && !busy_endpoints.contains(&pair.dest);
        let limit = self.controllers.get_mut(pair)?.observe(obs, can_probe);
        if let Some(budget) = budget {
            self.sync_budget(budget);
        }
        Some(limit)
    }

    pub fn controller(&self, pair: &DirectedPair) -> Option<&PairController> {
        self.controllers.get(pair)
    }

    pub fn sync_budget(&self, budget: &DeviceBudget) {
        let mut per_device: HashMap<DeviceId, usize> = HashMap::new();
        for (pair, ctrl) in &self.controllers {
            let eff = ctrl.effective_limit();
            per_device
                .entry(pair.source.clone())
                .and_modify(|v| *v = (*v).max(eff))
                .or_insert(eff);
            per_device
                .entry(pair.dest.clone())
                .and_modify(|v| *v = (*v).max(eff))
                .or_insert(eff);
        }
        for (dev, limit) in per_device {
            budget.set_device_limit(dev, limit);
        }
    }
}

impl Default for AdaptiveCoordinator {
    fn default() -> Self {
        Self::new()
    }
}
