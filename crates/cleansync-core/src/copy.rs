//! Safe staged copying with timestamp preservation, optional read-only
//! verification, destination identity and free-space preflight, bounded
//! concurrency per device and deterministic fault injection.

use std::{
    collections::{HashMap, HashSet},
    fs::{self, File},
    io::{self, Read, Write},
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use uuid::Uuid;

use crate::{
    Action, AdaptiveConfig, AdaptiveCoordinator, AdaptiveDecisionEvent,
    COPY_BUFFER_RESERVATION_BYTES, CancellationToken, CopyConcurrency, DeviceBudget, DeviceClass,
    DeviceId, DirectedPair, EndpointDevice, EndpointResolver, EntryKey, EntryKind, ErrorCode,
    ErrorLocation, PairController, PairId, Plan, PlanItem, ResourceLimits, ScanOutcome, Side,
    SyncError, WindowObservation, WorkloadClass, validate_copy_concurrency,
};

pub const STAGING_PREFIX: &str = ".cleansync-stage-";
const CHUNK_BYTES: usize = 256 * 1024;
const MAX_TRANSIENT_RETRIES: usize = 2;

/// OS-provided volume/device identity for a destination root or existing ancestor.
#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub struct VolumeIdentity(pub String);

/// Writable handle to a staged temporary file beside the target.
pub trait StagedFile: Send {
    fn path(&self) -> &Path;
    fn write_all(&mut self, buf: &[u8]) -> io::Result<()>;
    fn flush_and_sync(&mut self) -> io::Result<()>;
    fn set_modified(&mut self, mtime: SystemTime) -> io::Result<()>;
}

/// Filesystem adapter enabling fault injection without filling disks or
/// disconnecting real hardware.
pub trait CopyBackend: Send + Sync {
    fn volume_identity(&self, root: &Path) -> Result<VolumeIdentity, SyncError>;
    fn available_space(&self, dir: &Path) -> Result<Option<u64>, SyncError>;
    fn create_dir_all(&self, path: &Path) -> io::Result<()>;
    fn open_read(&self, path: &Path) -> io::Result<Box<dyn Read + Send>>;
    fn read_modified(&self, path: &Path) -> io::Result<Option<SystemTime>>;
    fn create_staged(&self, target_dir: &Path) -> io::Result<Box<dyn StagedFile>>;
    fn verify_staged(
        &self,
        staged_path: &Path,
        expected_blake3: &[u8; 32],
        cancel: &CancellationToken,
    ) -> Result<(), SyncError>;
    fn replace_target(&self, staged_path: &Path, target_path: &Path) -> io::Result<()>;
    fn remove_staged(&self, staged_path: &Path) -> io::Result<()>;
}

/// Real OS copy backend.
#[derive(Clone, Copy, Debug, Default)]
pub struct OsCopyBackend;

struct OsStagedFile {
    path: PathBuf,
    file: File,
}

impl StagedFile for OsStagedFile {
    fn path(&self) -> &Path {
        &self.path
    }

    fn write_all(&mut self, buf: &[u8]) -> io::Result<()> {
        self.file.write_all(buf)
    }

    fn flush_and_sync(&mut self) -> io::Result<()> {
        self.file.flush()?;
        self.file.sync_all()
    }

    fn set_modified(&mut self, mtime: SystemTime) -> io::Result<()> {
        self.file.set_modified(mtime)
    }
}

impl CopyBackend for OsCopyBackend {
    fn volume_identity(&self, root: &Path) -> Result<VolumeIdentity, SyncError> {
        let existing = existing_ancestor(root).ok_or_else(|| {
            SyncError::new(
                ErrorCode::PathUnavailable,
                format!("Destination mount is unavailable: {}", root.display()),
            )
        })?;
        os_volume_identity(&existing)
    }

    fn available_space(&self, dir: &Path) -> Result<Option<u64>, SyncError> {
        let existing = existing_ancestor(dir).ok_or_else(|| {
            SyncError::new(
                ErrorCode::PathUnavailable,
                format!("Destination mount is unavailable: {}", dir.display()),
            )
        })?;
        os_available_space(&existing)
    }

    fn create_dir_all(&self, path: &Path) -> io::Result<()> {
        fs::create_dir_all(path)
    }

    fn open_read(&self, path: &Path) -> io::Result<Box<dyn Read + Send>> {
        let meta = fs::symlink_metadata(path)?;
        if meta.file_type().is_symlink() || is_reparse_point(&meta) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Refusing to copy through a symbolic link or junction",
            ));
        }
        Ok(Box::new(File::open(path)?))
    }

    fn read_modified(&self, path: &Path) -> io::Result<Option<SystemTime>> {
        Ok(fs::symlink_metadata(path)?.modified().ok())
    }

    fn create_staged(&self, target_dir: &Path) -> io::Result<Box<dyn StagedFile>> {
        let name = format!("{STAGING_PREFIX}{}.tmp", Uuid::new_v4().simple());
        let path = target_dir.join(name);
        let file = File::options().write(true).create_new(true).open(&path)?;
        Ok(Box::new(OsStagedFile { path, file }))
    }

    fn verify_staged(
        &self,
        staged_path: &Path,
        expected_blake3: &[u8; 32],
        cancel: &CancellationToken,
    ) -> Result<(), SyncError> {
        let mut reader = File::open(staged_path).map_err(|e| map_io_error(e, None))?;
        let mut hasher = blake3::Hasher::new();
        let mut buf = vec![0u8; CHUNK_BYTES];
        loop {
            cancel.check()?;
            let n = reader.read(&mut buf).map_err(|e| map_io_error(e, None))?;
            if n == 0 {
                break;
            }
            hasher.update(&buf[..n]);
        }
        if hasher.finalize().as_bytes() != expected_blake3 {
            return Err(SyncError::new(
                ErrorCode::VerificationFailed,
                format!(
                    "Post-copy verification failed for {}",
                    staged_path.display()
                ),
            ));
        }
        Ok(())
    }

    fn replace_target(&self, staged_path: &Path, target_path: &Path) -> io::Result<()> {
        os_replace(staged_path, target_path)
    }

    fn remove_staged(&self, staged_path: &Path) -> io::Result<()> {
        match fs::remove_file(staged_path) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(e),
        }
    }
}

#[derive(Clone, Default)]
pub struct CopyOptions {
    /// Expected volume identities captured before execution (keyed by pair ID).
    pub expected_volumes: HashMap<PairId, VolumeIdentity>,
    /// Override concurrency limit; defaults to `plan.profile.performance.copy_concurrency`.
    pub concurrency: Option<CopyConcurrency>,
    /// Override post-copy verification; defaults to `plan.profile.safety.verify_after_copy`.
    pub verify_after_copy: Option<bool>,
    /// Optional shared admission budget across jobs/pairs.
    pub budget: Option<Arc<DeviceBudget>>,
    /// Optional endpoint resolver (defaults to backend volume identity).
    pub resolver: Option<Arc<dyn EndpointResolver>>,
    /// Adaptive tuning configuration used when `concurrency` is `Auto`.
    pub adaptive_config: AdaptiveConfig,
    /// Global resource ceilings when constructing a job-local budget.
    pub resource_limits: ResourceLimits,
}

impl std::fmt::Debug for CopyOptions {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CopyOptions")
            .field("expected_volumes", &self.expected_volumes)
            .field("concurrency", &self.concurrency)
            .field("verify_after_copy", &self.verify_after_copy)
            .field("has_budget", &self.budget.is_some())
            .field("has_resolver", &self.resolver.is_some())
            .field("adaptive_config", &self.adaptive_config)
            .field("resource_limits", &self.resource_limits)
            .finish()
    }
}

#[derive(Clone, Debug, Default)]
pub struct CopyReport {
    pub created_dirs: Vec<EntryKey>,
    pub copied_files: Vec<EntryKey>,
    pub skipped: Vec<EntryKey>,
    pub failed: Vec<(EntryKey, SyncError)>,
    pub metadata_warnings: Vec<(EntryKey, Side, SyncError)>,
    pub bytes_copied: u64,
    pub halted_pairs: HashSet<PairId>,
    pub effective_limit: usize,
    pub adaptive_events: Vec<AdaptiveDecisionEvent>,
}

/// Capture destination volume identities and verify free-space preflight
/// without counting future deletions or Trash as available space.
pub fn preflight_destinations(
    plan: &Plan,
    backend: &dyn CopyBackend,
    expected_volumes: &HashMap<PairId, VolumeIdentity>,
) -> Result<HashMap<PairId, VolumeIdentity>, SyncError> {
    let mut identities = HashMap::new();
    let mut required_by_volume: HashMap<VolumeIdentity, (PathBuf, u64)> = HashMap::new();

    for pair in &plan.profile.folders {
        let pair_left_writes: Vec<&PlanItem> = plan
            .items
            .iter()
            .filter(|i| {
                i.expected.key.pair_id == pair.id
                    && matches!(
                        i.action,
                        Action::Create { target: Side::Left }
                            | Action::Update { target: Side::Left }
                    )
            })
            .collect();
        if !pair_left_writes.is_empty() {
            let lvol = backend.volume_identity(&pair.left).map_err(|mut e| {
                e.location = Some(ErrorLocation {
                    pair_id: pair.id,
                    side: Some(Side::Left),
                    relative_path: None,
                });
                e
            })?;
            let left_bytes: u64 = pair_left_writes
                .iter()
                .filter_map(|item| match &item.expected.right {
                    ScanOutcome::Present { state } if state.kind == EntryKind::File => {
                        Some(state.size_bytes)
                    }
                    _ => None,
                })
                .sum();
            required_by_volume
                .entry(lvol)
                .and_modify(|(_, total)| *total = total.saturating_add(left_bytes))
                .or_insert_with(|| (pair.left.clone(), left_bytes));
        }

        let pair_writes: Vec<&PlanItem> = plan
            .items
            .iter()
            .filter(|i| {
                i.expected.key.pair_id == pair.id
                    && matches!(
                        i.action,
                        Action::Create {
                            target: Side::Right
                        } | Action::Update {
                            target: Side::Right
                        }
                    )
            })
            .collect();
        if pair_writes.is_empty() {
            continue;
        }
        let vol = backend.volume_identity(&pair.right).map_err(|mut e| {
            e.location = Some(ErrorLocation {
                pair_id: pair.id,
                side: Some(Side::Right),
                relative_path: None,
            });
            e
        })?;
        if let Some(expected) = expected_volumes.get(&pair.id)
            && *expected != vol
        {
            return Err(SyncError {
                code: ErrorCode::SafetyCheckFailed,
                message: format!(
                    "Destination volume identity changed for {}. Run a fresh comparison.",
                    pair.right.display()
                ),
                location: Some(ErrorLocation {
                    pair_id: pair.id,
                    side: Some(Side::Right),
                    relative_path: None,
                }),
            });
        }
        let pair_bytes: u64 = pair_writes
            .iter()
            .filter_map(|item| match &item.expected.left {
                ScanOutcome::Present { state } if state.kind == EntryKind::File => {
                    Some(state.size_bytes)
                }
                _ => None,
            })
            .sum();
        required_by_volume
            .entry(vol.clone())
            .and_modify(|(_, total)| *total = total.saturating_add(pair_bytes))
            .or_insert_with(|| (pair.right.clone(), pair_bytes));
        identities.insert(pair.id, vol);
    }

    for (_, (dest_path, needed)) in required_by_volume {
        if needed == 0 {
            continue;
        }
        if let Some(available) = backend.available_space(&dest_path)?
            && available < needed
        {
            return Err(SyncError::new(
                ErrorCode::SafetyCheckFailed,
                format!(
                    "Insufficient space on {} ({available} bytes available, {needed} bytes required for safe staging)",
                    dest_path.display()
                ),
            ));
        }
    }

    Ok(identities)
}

/// Execute all `Create` and `Update` items in `plan` using staged atomic
/// replacement, bounded concurrency per destination volume, and hard-error
/// halting for affected pairs.
pub fn execute_copies(
    plan: &Plan,
    backend: &(dyn CopyBackend + Sync),
    options: &CopyOptions,
    cancel: &CancellationToken,
    on_bytes: impl Fn(&EntryKey, u64) + Send + Sync,
) -> Result<CopyReport, SyncError> {
    cancel.check()?;
    let identities = preflight_destinations(plan, backend, &options.expected_volumes)?;
    let verify = options
        .verify_after_copy
        .unwrap_or(plan.profile.safety.verify_after_copy);
    let concurrency = validate_copy_concurrency(
        options
            .concurrency
            .unwrap_or(plan.profile.performance.copy_concurrency),
    )?;
    let initial_per_device = match concurrency {
        CopyConcurrency::Auto => 1,
        CopyConcurrency::Fixed(n) => n.get(),
    };

    let pair_map: HashMap<PairId, (&Path, &Path)> = plan
        .profile
        .folders
        .iter()
        .map(|p| (p.id, (p.left.as_path(), p.right.as_path())))
        .collect();

    let resolve_endpoint = |path: &Path, fallback_vol: Option<&VolumeIdentity>| -> EndpointDevice {
        if let Some(resolver) = &options.resolver {
            return resolver.resolve(path);
        }
        if let Some(vol) = fallback_vol
            && !vol.0.is_empty()
        {
            return EndpointDevice {
                id: DeviceId::Resolved(vol.0.clone()),
                class: DeviceClass::Unknown,
            };
        }
        match backend.volume_identity(path) {
            Ok(vol) if !vol.0.is_empty() => EndpointDevice {
                id: DeviceId::Resolved(vol.0),
                class: DeviceClass::Unknown,
            },
            _ => EndpointDevice {
                id: DeviceId::UnknownShared,
                class: DeviceClass::Unknown,
            },
        }
    };

    let mut report = CopyReport {
        effective_limit: initial_per_device,
        ..CopyReport::default()
    };
    let mut file_tasks: Vec<(
        &PlanItem,
        Side,
        PathBuf,
        PathBuf,
        EndpointDevice,
        EndpointDevice,
    )> = Vec::new();

    // 1. Create directories sequentially top-down before launching file copies.
    for item in &plan.items {
        cancel.check()?;
        let (Action::Create { target } | Action::Update { target }) = item.action else {
            continue;
        };
        let (left_root, right_root) = pair_map[&item.expected.key.pair_id];
        let (src_root, dst_root, src_outcome) = match target {
            Side::Right => (left_root, right_root, &item.expected.left),
            Side::Left => (right_root, left_root, &item.expected.right),
        };
        let rel = item.expected.key.relative_path.as_path();
        let src = src_root.join(rel);
        let dst = dst_root.join(rel);
        let is_dir = matches!(
            src_outcome,
            ScanOutcome::Present { state } if state.kind == EntryKind::Directory
        );
        if is_dir {
            if let Err(err) = backend.create_dir_all(&dst) {
                let sync_err = map_io_error(
                    err,
                    Some(ErrorLocation {
                        pair_id: item.expected.key.pair_id,
                        side: Some(target),
                        relative_path: Some(item.expected.key.relative_path.clone()),
                    }),
                );
                report.halted_pairs.insert(item.expected.key.pair_id);
                report.failed.push((item.expected.key.clone(), sync_err));
            } else {
                report.created_dirs.push(item.expected.key.clone());
            }
        } else {
            let src_dev = resolve_endpoint(src_root, None);
            let dst_vol_hint = if target == Side::Right {
                identities.get(&item.expected.key.pair_id)
            } else {
                None
            };
            let dst_dev = resolve_endpoint(dst_root, dst_vol_hint);
            file_tasks.push((item, target, src, dst, src_dev, dst_dev));
        }
    }

    if file_tasks.is_empty() {
        return Ok(report);
    }

    // 2. Initialize shared admission budget + adaptive coordinator across directed pairs.
    let budget = options
        .budget
        .clone()
        .unwrap_or_else(|| DeviceBudget::new(initial_per_device, options.resource_limits));
    let mut coordinator = AdaptiveCoordinator::new();
    let mut pair_stats: HashMap<DirectedPair, (EndpointDevice, EndpointDevice, usize, u64)> =
        HashMap::new();
    for (item, target, _, _, src_dev, dst_dev) in &file_tasks {
        let src_outcome = match target {
            Side::Right => &item.expected.left,
            Side::Left => &item.expected.right,
        };
        let size = match src_outcome {
            ScanOutcome::Present { state } => state.size_bytes,
            _ => 0,
        };
        let dp = DirectedPair {
            source: src_dev.id.clone(),
            dest: dst_dev.id.clone(),
        };
        pair_stats
            .entry(dp)
            .and_modify(|(_, _, c, b)| {
                *c += 1;
                *b = b.saturating_add(size);
            })
            .or_insert_with(|| (src_dev.clone(), dst_dev.clone(), 1, size));
    }
    for (src_dev, dst_dev, count, total_bytes) in pair_stats.values() {
        let workload = WorkloadClass::classify(*count as u64, *total_bytes);
        let ctrl = PairController::new(
            src_dev.clone(),
            dst_dev.clone(),
            concurrency,
            workload,
            *count,
            options.resource_limits.max_global_workers,
            0,
            None,
            options.adaptive_config,
        );
        coordinator.register(ctrl, Some(&budget));
    }
    let coordinator = Mutex::new(coordinator);

    let max_possible_limit = match concurrency {
        CopyConcurrency::Auto => options.adaptive_config.max_auto_limit,
        CopyConcurrency::Fixed(n) => n.get(),
    };
    let worker_count = max_possible_limit
        .saturating_mul(pair_stats.len().max(1))
        .clamp(1, options.resource_limits.max_global_workers.max(1))
        .min(file_tasks.len());

    let halted = Mutex::new(report.halted_pairs.clone());
    type CopyOutcome =
        Result<(EntryKey, Side, u64, Option<SyncError>), (EntryKey, SyncError, bool)>;
    let results: Mutex<Vec<CopyOutcome>> = Mutex::new(Vec::with_capacity(file_tasks.len()));
    let next_index = AtomicUsize::new(0);
    let remaining = AtomicUsize::new(file_tasks.len());
    let cancelled = AtomicBool::new(false);
    let start_instant = std::time::Instant::now();
    let window_state: Mutex<HashMap<DirectedPair, (u64, u64, u64)>> = Mutex::new(HashMap::new());

    std::thread::scope(|scope| {
        for _ in 0..worker_count {
            scope.spawn(|| {
                loop {
                    if cancel.is_cancelled() {
                        cancelled.store(true, Ordering::Release);
                        break;
                    }
                    let idx = next_index.fetch_add(1, Ordering::Relaxed);
                    let Some((item, target, src, dst, src_dev, dst_dev)) = file_tasks.get(idx)
                    else {
                        break;
                    };
                    if halted.lock().unwrap().contains(&item.expected.key.pair_id) {
                        remaining.fetch_sub(1, Ordering::AcqRel);
                        continue;
                    }
                    let permit = match budget.acquire(
                        src_dev.id.clone(),
                        dst_dev.id.clone(),
                        2,
                        COPY_BUFFER_RESERVATION_BYTES,
                        cancel,
                    ) {
                        Ok(p) => p,
                        Err(_) => {
                            cancelled.store(true, Ordering::Release);
                            break;
                        }
                    };
                    if cancel.check().is_err() {
                        drop(permit);
                        cancelled.store(true, Ordering::Release);
                        break;
                    }
                    if halted.lock().unwrap().contains(&item.expected.key.pair_id) {
                        drop(permit);
                        remaining.fetch_sub(1, Ordering::AcqRel);
                        continue;
                    }
                    let (left_root, right_root) = pair_map[&item.expected.key.pair_id];
                    let (dst_root, expected_vol, src_outcome) = match target {
                        Side::Right => (
                            right_root,
                            identities.get(&item.expected.key.pair_id),
                            &item.expected.left,
                        ),
                        Side::Left => (left_root, None, &item.expected.right),
                    };
                    let expected_mtime = match src_outcome {
                        ScanOutcome::Present { state } => {
                            state.modified_unix_ns.and_then(unix_ns_to_time)
                        }
                        _ => None,
                    };
                    let file_res = copy_one_file(
                        backend,
                        &item.expected.key,
                        *target,
                        src,
                        dst,
                        dst_root,
                        expected_vol,
                        expected_mtime,
                        verify,
                        cancel,
                        &on_bytes,
                    );
                    let active_now = budget.active_count(&dst_dev.id);
                    drop(permit);
                    let left_over = remaining.fetch_sub(1, Ordering::AcqRel).saturating_sub(1);

                    match file_res {
                        Ok((bytes, meta_warn)) => {
                            if matches!(concurrency, CopyConcurrency::Auto) {
                                let dp = DirectedPair {
                                    source: src_dev.id.clone(),
                                    dest: dst_dev.id.clone(),
                                };
                                let now_ms = start_instant.elapsed().as_millis() as u64;
                                let mut ws = window_state.lock().unwrap();
                                let entry = ws.entry(dp.clone()).or_insert((now_ms, 0, 0));
                                entry.1 = entry.1.saturating_add(bytes);
                                entry.2 += 1;
                                let dur = now_ms.saturating_sub(entry.0);
                                if dur >= options.adaptive_config.window_ms {
                                    let (w_bytes, w_files) = (entry.1, entry.2);
                                    *entry = (now_ms, 0, 0);
                                    drop(ws);
                                    let obs = WindowObservation {
                                        now_ms,
                                        useful_bytes: w_bytes,
                                        completed_files: w_files,
                                        duration_ms: dur,
                                        backlog: left_over,
                                        active_copies: active_now.max(1),
                                        workload: WorkloadClass::classify(w_files, w_bytes),
                                        distorted: false,
                                        pressure_or_stall: false,
                                        avg_latency_ms: dur / w_files.max(1),
                                    };
                                    let _ = coordinator.lock().unwrap().observe(
                                        &dp,
                                        obs,
                                        Some(&budget),
                                    );
                                }
                            }
                            results.lock().unwrap().push(Ok((
                                item.expected.key.clone(),
                                *target,
                                bytes,
                                meta_warn,
                            )));
                        }
                        Err((err, hard_halt)) => {
                            if err.code == ErrorCode::Cancelled {
                                cancelled.store(true, Ordering::Release);
                                break;
                            }
                            if hard_halt {
                                halted.lock().unwrap().insert(item.expected.key.pair_id);
                            }
                            results.lock().unwrap().push(Err((
                                item.expected.key.clone(),
                                err,
                                hard_halt,
                            )));
                        }
                    }
                }
            });
        }
    });

    let coord = coordinator.into_inner().unwrap();
    let mut max_eff = 1usize;
    for dp in pair_stats.keys() {
        if let Some(ctrl) = coord.controller(dp) {
            max_eff = max_eff.max(ctrl.effective_limit());
            report.adaptive_events.extend(ctrl.events().iter().cloned());
        }
    }
    report.effective_limit = max_eff;

    report.halted_pairs = halted.into_inner().unwrap();
    for outcome in results.into_inner().unwrap() {
        match outcome {
            Ok((key, target, bytes, meta_warn)) => {
                report.bytes_copied = report.bytes_copied.saturating_add(bytes);
                report.copied_files.push(key.clone());
                if let Some(warn) = meta_warn {
                    report.metadata_warnings.push((key, target, warn));
                }
            }
            Err((key, err, _)) => {
                report.failed.push((key, err));
            }
        }
    }

    if cancelled.load(Ordering::Acquire) {
        return Err(SyncError::new(ErrorCode::Cancelled, "Job cancelled"));
    }
    Ok(report)
}

#[allow(clippy::too_many_arguments)]
fn copy_one_file(
    backend: &dyn CopyBackend,
    key: &EntryKey,
    target: Side,
    src: &Path,
    dst: &Path,
    dest_root: &Path,
    expected_vol: Option<&VolumeIdentity>,
    expected_mtime: Option<SystemTime>,
    verify: bool,
    cancel: &CancellationToken,
    on_bytes: &(dyn Fn(&EntryKey, u64) + Sync),
) -> Result<(u64, Option<SyncError>), (SyncError, bool)> {
    let loc = || {
        Some(ErrorLocation {
            pair_id: key.pair_id,
            side: Some(target),
            relative_path: Some(key.relative_path.clone()),
        })
    };

    for attempt in 0..=MAX_TRANSIENT_RETRIES {
        cancel.check().map_err(|e| (e, false))?;

        let parent = dst.parent().ok_or_else(|| {
            (
                SyncError {
                    code: ErrorCode::InvalidArguments,
                    message: format!("Target path has no parent directory: {}", dst.display()),
                    location: loc(),
                },
                false,
            )
        })?;
        backend
            .create_dir_all(parent)
            .map_err(|e| classify_copy_io_error(e, loc()))?;

        // Re-check volume identity before staging/committing writes.
        if let Some(expected) = expected_vol {
            let current = backend.volume_identity(dest_root).map_err(|e| (e, true))?;
            if current != *expected {
                return Err((
                    SyncError {
                        code: ErrorCode::SafetyCheckFailed,
                        message: format!(
                            "Destination volume changed during copy for {}",
                            dest_root.display()
                        ),
                        location: loc(),
                    },
                    true,
                ));
            }
        }

        let mut staged = backend
            .create_staged(parent)
            .map_err(|e| classify_copy_io_error(e, loc()))?;
        let staged_path = staged.path().to_path_buf();

        let step: Result<(u64, Option<SyncError>), (SyncError, bool)> = (|| {
            let mut reader = backend
                .open_read(src)
                .map_err(|e| classify_copy_io_error(e, loc()))?;
            let mtime = expected_mtime.or_else(|| backend.read_modified(src).ok().flatten());
            let mut hasher = blake3::Hasher::new();
            let mut buf = vec![0u8; CHUNK_BYTES];
            let mut total = 0u64;
            loop {
                cancel.check().map_err(|e| (e, false))?;
                let n = reader
                    .read(&mut buf)
                    .map_err(|e| classify_copy_io_error(e, loc()))?;
                if n == 0 {
                    break;
                }
                staged
                    .write_all(&buf[..n])
                    .map_err(|e| classify_copy_io_error(e, loc()))?;
                hasher.update(&buf[..n]);
                total = total.saturating_add(n as u64);
                on_bytes(key, n as u64);
            }
            staged
                .flush_and_sync()
                .map_err(|e| classify_copy_io_error(e, loc()))?;
            let mut meta_warning = None;
            if let Some(ts) = mtime
                && let Err(e) = staged.set_modified(ts)
            {
                meta_warning = Some(SyncError {
                    code: ErrorCode::PartialCompletion,
                    message: format!(
                        "Copied the file but could not preserve its modification time ({e})."
                    ),
                    location: loc(),
                });
            }
            // Drop handle before verification and replacement (required on Windows!).
            drop(staged);

            if verify {
                let digest = hasher.finalize();
                backend
                    .verify_staged(&staged_path, digest.as_bytes(), cancel)
                    .map_err(|mut e| {
                        e.location = loc();
                        (e, true)
                    })?;
            }

            if let Some(expected) = expected_vol {
                let current = backend.volume_identity(dest_root).map_err(|e| (e, true))?;
                if current != *expected {
                    return Err((
                        SyncError {
                            code: ErrorCode::SafetyCheckFailed,
                            message: "Destination volume changed before replacement".into(),
                            location: loc(),
                        },
                        true,
                    ));
                }
            }

            backend
                .replace_target(&staged_path, dst)
                .map_err(|e| classify_copy_io_error(e, loc()))?;
            Ok((total, meta_warning))
        })();

        match step {
            Ok(outcome) => return Ok(outcome),
            Err((err, hard)) => {
                // Always clean up staged file; original target remains intact.
                let _ = backend.remove_staged(&staged_path);
                let retryable = !hard
                    && attempt < MAX_TRANSIENT_RETRIES
                    && matches!(err.code, ErrorCode::Unexpected)
                    && err.message.contains("transient");
                if retryable {
                    continue;
                }
                return Err((err, hard));
            }
        }
    }
    unreachable!()
}

/// Remove orphaned `.cleansync-stage-*.tmp` files inside a directory tree on recovery.
pub fn cleanup_staging_files(root: &Path) -> io::Result<usize> {
    let mut removed = 0;
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let Ok(ft) = entry.file_type() else {
                continue;
            };
            if ft.is_dir() && !ft.is_symlink() {
                stack.push(path);
            } else if ft.is_file()
                && path
                    .file_name()
                    .and_then(|n| n.to_str())
                    .is_some_and(|n| n.starts_with(STAGING_PREFIX) && n.ends_with(".tmp"))
                && fs::remove_file(&path).is_ok()
            {
                removed += 1;
            }
        }
    }
    Ok(removed)
}

fn classify_copy_io_error(error: io::Error, location: Option<ErrorLocation>) -> (SyncError, bool) {
    let hard = matches!(
        error.kind(),
        io::ErrorKind::StorageFull | io::ErrorKind::QuotaExceeded | io::ErrorKind::NotFound
    ) || is_hard_os_error(&error);
    let transient = matches!(
        error.kind(),
        io::ErrorKind::Interrupted | io::ErrorKind::WouldBlock
    );
    let message = if transient {
        format!("transient I/O error: {error}")
    } else {
        error.to_string()
    };
    let code = match error.kind() {
        io::ErrorKind::PermissionDenied | io::ErrorKind::ReadOnlyFilesystem => {
            ErrorCode::PermissionDenied
        }
        io::ErrorKind::NotFound => ErrorCode::PathUnavailable,
        io::ErrorKind::StorageFull | io::ErrorKind::QuotaExceeded => ErrorCode::SafetyCheckFailed,
        _ => ErrorCode::Unexpected,
    };
    (
        SyncError {
            code,
            message,
            location,
        },
        hard,
    )
}

fn map_io_error(error: io::Error, location: Option<ErrorLocation>) -> SyncError {
    classify_copy_io_error(error, location).0
}

fn is_hard_os_error(error: &io::Error) -> bool {
    #[cfg(windows)]
    {
        // ERROR_DISK_FULL (112), ERROR_HANDLE_DISK_FULL (39), ERROR_NOT_READY (21),
        // ERROR_DEV_NOT_EXIST (55), ERROR_DISK_QUOTA (1295).
        matches!(error.raw_os_error(), Some(21 | 39 | 55 | 112 | 1295))
    }
    #[cfg(unix)]
    {
        matches!(
            error.raw_os_error(),
            Some(libc::ENOSPC | libc::EDQUOT | libc::EIO | libc::ENODEV | libc::ESTALE)
        )
    }
}

fn existing_ancestor(path: &Path) -> Option<PathBuf> {
    for ancestor in path.ancestors() {
        if fs::symlink_metadata(ancestor).is_ok() {
            return Some(ancestor.to_path_buf());
        }
    }
    None
}

fn unix_ns_to_time(ns: i64) -> Option<SystemTime> {
    if ns >= 0 {
        UNIX_EPOCH.checked_add(Duration::from_nanos(ns as u64))
    } else {
        UNIX_EPOCH.checked_sub(Duration::from_nanos(ns.unsigned_abs()))
    }
}

fn is_reparse_point(meta: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        meta.file_attributes() & 0x0400 != 0
    }
    #[cfg(not(windows))]
    {
        let _ = meta;
        false
    }
}

fn os_replace(staged: &Path, target: &Path) -> io::Result<()> {
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        use windows_sys::Win32::Storage::FileSystem::{
            MOVEFILE_REPLACE_EXISTING, MOVEFILE_WRITE_THROUGH, MoveFileExW,
        };
        let to_wide = |p: &Path| -> Vec<u16> {
            p.as_os_str()
                .encode_wide()
                .chain(std::iter::once(0))
                .collect()
        };
        let src = to_wide(staged);
        let dst = to_wide(target);
        // SAFETY: Both pointers are valid NUL-terminated UTF-16 paths.
        let ok = unsafe {
            MoveFileExW(
                src.as_ptr(),
                dst.as_ptr(),
                MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH,
            )
        };
        if ok == 0 {
            Err(io::Error::last_os_error())
        } else {
            Ok(())
        }
    }
    #[cfg(not(windows))]
    {
        fs::rename(staged, target)
    }
}

fn os_volume_identity(path: &Path) -> Result<VolumeIdentity, SyncError> {
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        use windows_sys::Win32::Storage::FileSystem::GetVolumePathNameW;
        let canonical = fs::canonicalize(path).map_err(|e| map_io_error(e, None))?;
        let wide: Vec<u16> = canonical
            .as_os_str()
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();
        let mut buf = vec![0u16; wide.len().max(260) + 16];
        // SAFETY: Valid NUL-terminated UTF-16 input and output buffer.
        let ok = unsafe { GetVolumePathNameW(wide.as_ptr(), buf.as_mut_ptr(), buf.len() as u32) };
        if ok != 0 {
            let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
            let mount = String::from_utf16_lossy(&buf[..len]).to_lowercase();
            return Ok(VolumeIdentity(mount));
        }
        Ok(VolumeIdentity(canonical.to_string_lossy().to_lowercase()))
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let meta = fs::metadata(path).map_err(|e| map_io_error(e, None))?;
        Ok(VolumeIdentity(format!("dev:{}", meta.dev())))
    }
}

fn os_available_space(path: &Path) -> Result<Option<u64>, SyncError> {
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        use windows_sys::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;
        let wide: Vec<u16> = path
            .as_os_str()
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();
        let mut free_caller = 0u64;
        // SAFETY: Valid NUL-terminated path and writable output pointer.
        let ok = unsafe {
            GetDiskFreeSpaceExW(
                wide.as_ptr(),
                &mut free_caller,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            )
        };
        if ok == 0 {
            Ok(None)
        } else {
            Ok(Some(free_caller))
        }
    }
    #[cfg(unix)]
    {
        use std::ffi::CString;
        use std::os::unix::ffi::OsStrExt;
        let Ok(cpath) = CString::new(path.as_os_str().as_bytes()) else {
            return Ok(None);
        };
        let mut stat: libc::statvfs = unsafe { std::mem::zeroed() };
        // SAFETY: Valid C string and mutable statvfs buffer.
        let rc = unsafe { libc::statvfs(cpath.as_ptr(), &mut stat) };
        if rc == 0 {
            Ok(Some(
                (stat.f_bavail as u64).saturating_mul(stat.f_frsize as u64),
            ))
        } else {
            Ok(None)
        }
    }
}
