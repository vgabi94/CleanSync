//! Safe staged copying with timestamp preservation, optional read-only
//! verification, destination identity and free-space preflight, bounded
//! concurrency per device and deterministic fault injection.

use std::{
    collections::{BTreeMap, HashMap, HashSet},
    fs::{self, File},
    io::{self, Read, Write},
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering},
    },
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use uuid::Uuid;

use crate::{
    Action, ActionEvent, ActionOutcome, COPY_BUFFER_RESERVATION_BYTES, CancellationToken,
    CopyConcurrency, DEFAULT_GLOBAL_WORKERS, DeviceBudget, DeviceClass, DeviceId, EndpointDevice,
    EntryKey, EntryKind, ErrorCode, ErrorLocation, PairId, Plan, PlanItem, ResourceLimits,
    ScanOutcome, Side, SyncError, validate_copy_concurrency,
};

mod adaptive;
mod pipeline;
mod read_ahead;
use crate::budget::Reservation;
use adaptive::{Controller, Sample, Window};
use pipeline::CommitQueue;
use read_ahead::ReadAhead;

pub const STAGING_PREFIX: &str = ".cleansync-stage-";
const CHUNK_BYTES: usize = 1024 * 1024;
const PREALLOCATE_MIN_BYTES: u64 = 64 * 1024;
const MAX_TRANSIENT_RETRIES: usize = 2;
/// Files each worker saves together unless the app setting says otherwise.
pub const DEFAULT_BATCH_FILES: usize = 32;
pub const MAX_BATCH_FILES: usize = 1024;
/// Staged files stay open, and Unix often allows only 256 per process.
#[cfg(not(windows))]
const UNIX_BATCH_FILES: usize = 16;
/// Lets the drive combine and reorder flushes it cannot share.
const FLUSH_THREADS: usize = 8;
/// Fixed concurrency keeps the original synchronous grouping policy.
const FIXED_GROUP_BYTES: u64 = 64 * adaptive::MIB;

/// OS-provided volume/device identity for a destination root or existing ancestor.
#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub struct VolumeIdentity(pub String);

/// Writable handle to a staged temporary file beside the target.
pub trait StagedFile: Send {
    fn path(&self) -> &Path;
    /// Hint the expected final size so the filesystem can pre-allocate extents
    /// without changing logical file length.
    fn preallocate(&mut self, _size: u64) -> io::Result<()> {
        Ok(())
    }
    fn write_all(&mut self, buf: &[u8]) -> io::Result<()>;
    fn flush_and_sync(&mut self) -> io::Result<()>;
    /// Send cached data and metadata to the device without waiting for the
    /// device's own cache, so that one later `flush_and_sync` on the volume
    /// covers it. False means the filesystem cannot, and nothing was done.
    fn write_back(&mut self) -> io::Result<bool> {
        Ok(false)
    }
    fn set_modified(&mut self, mtime: SystemTime) -> io::Result<()>;
}

/// Filesystem adapter enabling fault injection without filling disks or
/// disconnecting real hardware.
pub trait CopyBackend: Send + Sync {
    fn volume_identity(&self, root: &Path) -> Result<VolumeIdentity, SyncError>;
    /// Optional physical scheduling identity, independent of volume checks.
    fn disk_id(&self, _root: &Path) -> Option<String> {
        None
    }
    fn device_class(&self, _root: &Path) -> DeviceClass {
        DeviceClass::Unknown
    }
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
    /// Send cached directory entries to the device without waiting for the
    /// device's own cache, so one later `sync_names` on the same volume covers
    /// them. False means the filesystem cannot, and nothing was done.
    fn write_back_names(&self, _dir: &Path) -> io::Result<bool> {
        Ok(false)
    }
    /// Wait until the names of `entries`, all inside `dir`, are on the disk.
    fn sync_names(&self, dir: &Path, entries: &[&Path]) -> io::Result<()>;
}

#[cfg(windows)]
fn win_write_back(file: &File) -> io::Result<bool> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::{
        Wdk::Storage::FileSystem::NtFlushBuffersFileEx,
        Win32::Foundation::{
            RtlNtStatusToDosError, STATUS_INVALID_DEVICE_REQUEST, STATUS_INVALID_PARAMETER,
            STATUS_NOT_IMPLEMENTED, STATUS_NOT_SUPPORTED,
        },
        Win32::System::IO::IO_STATUS_BLOCK,
    };
    // From ntifs.h.
    const FLUSH_FLAGS_NO_SYNC: u32 = 2;
    let mut status = IO_STATUS_BLOCK::default();
    // SAFETY: The handle is open for writing and the status block outlives
    // the synchronous call. No parameters are defined for this flag.
    let result = unsafe {
        NtFlushBuffersFileEx(
            file.as_raw_handle(),
            FLUSH_FLAGS_NO_SYNC,
            std::ptr::null(),
            0,
            &mut status,
        )
    };
    match result {
        0.. => Ok(true),
        STATUS_INVALID_DEVICE_REQUEST
        | STATUS_INVALID_PARAMETER
        | STATUS_NOT_IMPLEMENTED
        | STATUS_NOT_SUPPORTED => Ok(false),
        // A failed write-back can be the only indication of deferred I/O
        // failure. Do not mask it with a later successful flush.
        // SAFETY: RtlNtStatusToDosError takes a status value, no pointers.
        code => Err(io::Error::from_raw_os_error(
            unsafe { RtlNtStatusToDosError(code) } as i32,
        )),
    }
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

    #[cfg(windows)]
    fn preallocate(&mut self, size: u64) -> io::Result<()> {
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::Storage::FileSystem::{
            FILE_ALLOCATION_INFO, FileAllocationInfo, SetFileInformationByHandle,
        };
        let Ok(allocation_size) = i64::try_from(size) else {
            return Ok(());
        };
        let info = FILE_ALLOCATION_INFO {
            AllocationSize: allocation_size,
        };
        // SAFETY: Valid writable handle and initialized `FILE_ALLOCATION_INFO` struct.
        let ok = unsafe {
            SetFileInformationByHandle(
                self.file.as_raw_handle(),
                FileAllocationInfo,
                (&raw const info).cast(),
                size_of_val(&info) as u32,
            )
        };
        if ok == 0 {
            Err(io::Error::last_os_error())
        } else {
            Ok(())
        }
    }

    #[cfg(target_os = "linux")]
    fn preallocate(&mut self, size: u64) -> io::Result<()> {
        use std::os::unix::io::AsRawFd;
        let Ok(len) = libc::off_t::try_from(size) else {
            return Ok(());
        };
        // SAFETY: Valid open file descriptor and non-negative length.
        let rc =
            unsafe { libc::fallocate(self.file.as_raw_fd(), libc::FALLOC_FL_KEEP_SIZE, 0, len) };
        if rc != 0 {
            Err(io::Error::last_os_error())
        } else {
            Ok(())
        }
    }

    fn write_all(&mut self, buf: &[u8]) -> io::Result<()> {
        self.file.write_all(buf)
    }

    fn flush_and_sync(&mut self) -> io::Result<()> {
        self.file.flush()?;
        self.file.sync_all()
    }

    #[cfg(windows)]
    fn write_back(&mut self) -> io::Result<bool> {
        win_write_back(&self.file)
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

    fn disk_id(&self, root: &Path) -> Option<String> {
        crate::drive::disk_id(&existing_ancestor(root)?)
    }

    fn device_class(&self, root: &Path) -> DeviceClass {
        existing_ancestor(root).map_or(DeviceClass::Unknown, |p| crate::drive::device_class(&p))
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

    #[cfg(windows)]
    fn write_back_names(&self, dir: &Path) -> io::Result<bool> {
        use std::os::windows::fs::OpenOptionsExt;
        use windows_sys::Win32::Storage::FileSystem::FILE_FLAG_BACKUP_SEMANTICS;
        let Ok(handle) = File::options()
            .write(true)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
            .open(dir)
        else {
            return Ok(false);
        };
        win_write_back(&handle)
    }

    fn sync_names(&self, dir: &Path, entries: &[&Path]) -> io::Result<()> {
        let mut options = File::options();
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            use windows_sys::Win32::Storage::FileSystem::FILE_FLAG_BACKUP_SEMANTICS;
            options.write(true).custom_flags(FILE_FLAG_BACKUP_SEMANTICS);
        }
        #[cfg(not(windows))]
        options.read(true);
        if options.open(dir).and_then(|d| d.sync_all()).is_ok() {
            return Ok(());
        }
        // Not every filesystem can flush a folder. Flushing a file covers its
        // own name.
        entries
            .iter()
            .filter(|p| p.is_file())
            .try_for_each(|p| File::options().write(true).open(p)?.sync_all())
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
    /// Small files saved together. Defaults to `DEFAULT_BATCH_FILES`.
    pub batch_files: Option<usize>,
    /// Optional shared admission budget across jobs/pairs.
    pub budget: Option<Arc<DeviceBudget>>,
    /// Global resource ceilings when constructing a job-local budget.
    pub resource_limits: ResourceLimits,
}

impl std::fmt::Debug for CopyOptions {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CopyOptions")
            .field("expected_volumes", &self.expected_volumes)
            .field("concurrency", &self.concurrency)
            .field("verify_after_copy", &self.verify_after_copy)
            .field("batch_files", &self.batch_files)
            .field("has_budget", &self.budget.is_some())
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
    /// Cancelled part way. Copies listed above already reached the destination.
    pub cancelled: bool,
    pub timings: CopyTimings,
}

/// Time spent per step, summed over workers.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct CopyTimings {
    /// Waiting for source data, after any read-ahead.
    pub read_ms: u64,
    pub write_ms: u64,
    pub flush_ms: u64,
    pub rename_ms: u64,
}

#[derive(Default)]
struct Clocks {
    read: AtomicU64,
    write: AtomicU64,
    flush: AtomicU64,
    rename: AtomicU64,
}

fn timed<T>(clock: &AtomicU64, work: impl FnOnce() -> T) -> T {
    let start = Instant::now();
    let out = work();
    clock.fetch_add(start.elapsed().as_nanos() as u64, Ordering::Relaxed);
    out
}

impl Clocks {
    fn add(&self, batch: &Self) {
        for (total, part) in [
            (&self.read, &batch.read),
            (&self.write, &batch.write),
            (&self.flush, &batch.flush),
            (&self.rename, &batch.rename),
        ] {
            total.fetch_add(part.load(Ordering::Relaxed), Ordering::Relaxed);
        }
    }

    fn timings(&self) -> CopyTimings {
        let ms = |clock: &AtomicU64| clock.load(Ordering::Relaxed) / 1_000_000;
        CopyTimings {
            read_ms: ms(&self.read),
            write_ms: ms(&self.write),
            flush_ms: ms(&self.flush),
            rename_ms: ms(&self.rename),
        }
    }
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

pub fn validate_batch_files(value: usize) -> Result<usize, SyncError> {
    if (1..=MAX_BATCH_FILES).contains(&value) {
        return Ok(value);
    }
    Err(SyncError::new(
        ErrorCode::InvalidArguments,
        format!("Files per batch must be between 1 and {MAX_BATCH_FILES}"),
    ))
}

fn endpoint(backend: &dyn CopyBackend, root: &Path) -> EndpointDevice {
    match backend.volume_identity(root) {
        Ok(vol) if !vol.0.is_empty() => EndpointDevice {
            id: DeviceId::Resolved(backend.disk_id(root).unwrap_or(vol.0)),
            class: backend.device_class(root),
        },
        _ => EndpointDevice {
            id: DeviceId::UnknownShared,
            class: DeviceClass::Unknown,
        },
    }
}

/// Copies that `execute_copies` will run at once for this plan.
pub fn planned_copy_limit(
    plan: &Plan,
    backend: &dyn CopyBackend,
    concurrency: CopyConcurrency,
) -> usize {
    let writes: HashSet<PairId> = plan
        .items
        .iter()
        .filter(|i| matches!(i.action, Action::Create { .. } | Action::Update { .. }))
        .map(|i| i.expected.key.pair_id)
        .collect();
    let limit = |root: &Path| concurrency.limit(endpoint(backend, root).class);
    plan.profile
        .folders
        .iter()
        .filter(|pair| writes.contains(&pair.id))
        .map(|pair| limit(&pair.left).min(limit(&pair.right)))
        .max()
        .unwrap_or_else(|| concurrency.limit(DeviceClass::Unknown))
        .min(DEFAULT_GLOBAL_WORKERS)
}

/// Execute all `Create` and `Update` items in `plan` using staged atomic
/// replacement, bounded concurrency per destination volume, and hard-error
/// halting for affected pairs. `on_event` hears about each copy as it happens.
pub fn execute_copies(
    plan: &Plan,
    backend: &(dyn CopyBackend + Sync),
    options: &CopyOptions,
    cancel: &CancellationToken,
    on_event: impl Fn(ActionEvent) + Send + Sync,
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
    let batch_files = validate_batch_files(options.batch_files.unwrap_or(DEFAULT_BATCH_FILES))?;
    #[cfg(not(windows))]
    let batch_files = batch_files.min(UNIX_BATCH_FILES);
    let budget = options
        .budget
        .clone()
        .unwrap_or_else(|| DeviceBudget::new(1, options.resource_limits));
    let resources = budget.resources();
    if resources.max_open_files < 2
        || resources.max_buffer_bytes < COPY_BUFFER_RESERVATION_BYTES
        || resources.max_global_workers == 0
    {
        return Err(SyncError::new(
            ErrorCode::InvalidArguments,
            "Copy budget cannot admit a single writer",
        ));
    }
    let pair_map: HashMap<PairId, (&Path, &Path)> = plan
        .profile
        .folders
        .iter()
        .map(|p| (p.id, (p.left.as_path(), p.right.as_path())))
        .collect();

    let mut new_folders: BTreeMap<(PairId, Side), Vec<(&EntryKey, PathBuf)>> = BTreeMap::new();
    let mut report = CopyReport {
        effective_limit: concurrency.limit(DeviceClass::Unknown),
        ..CopyReport::default()
    };
    let clocks = Clocks::default();
    // Looked up once per root. Asking for every file costs more than copying it.
    let mut endpoints: HashMap<(PairId, Side), (EndpointDevice, EndpointDevice)> = HashMap::new();
    let mut file_tasks: Vec<(
        &PlanItem,
        Side,
        PathBuf,
        PathBuf,
        EndpointDevice,
        EndpointDevice,
    )> = Vec::new();

    // 1. Create directories sequentially top-down before launching file copies.
    let working = cancel.work();
    for item in &plan.items {
        if cancel.check().is_err() {
            report.cancelled = true;
            break;
        }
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
            let key = &item.expected.key;
            on_event(ActionEvent::Started { key, side: target });
            if let Err(err) = backend.create_dir_all(&dst) {
                let sync_err = map_io_error(
                    err,
                    Some(ErrorLocation {
                        pair_id: item.expected.key.pair_id,
                        side: Some(target),
                        relative_path: Some(item.expected.key.relative_path.clone()),
                    }),
                );
                on_event(ActionEvent::Finished {
                    key,
                    side: target,
                    outcome: ActionOutcome::Failed(&sync_err),
                });
                report.halted_pairs.insert(key.pair_id);
                report.failed.push((key.clone(), sync_err));
            } else {
                report.created_dirs.push(key.clone());
                new_folders
                    .entry((key.pair_id, target))
                    .or_default()
                    .push((key, dst));
            }
        } else {
            let pair_id = item.expected.key.pair_id;
            let (src_dev, dst_dev) = endpoints
                .entry((pair_id, target))
                .or_insert_with(|| (endpoint(backend, src_root), endpoint(backend, dst_root)))
                .clone();
            file_tasks.push((item, target, src, dst, src_dev, dst_dev));
        }
    }

    for (&(pair_id, side), folders) in &new_folders {
        let paths: Vec<_> = folders.iter().map(|(.., dst)| dst.as_path()).collect();
        if let Err(err) = timed(&clocks.rename, || sync_names(backend, &paths)) {
            let location = Some(ErrorLocation {
                pair_id,
                side: Some(side),
                relative_path: None,
            });
            return Err(map_io_error(err, location));
        }
        for &(key, _) in folders {
            on_event(ActionEvent::Finished {
                key,
                side,
                outcome: ActionOutcome::CreatedFolder,
            });
        }
    }
    drop(working);

    if report.cancelled || file_tasks.is_empty() {
        report.timings = clocks.timings();
        return Ok(report);
    }

    // 2. Share one budget across pairs and give each drive its own limit.
    let auto = concurrency == CopyConcurrency::Auto;
    let mut controllers = HashMap::new();
    let mut worker_count = 0;
    let mut most = 1;
    for (src_dev, dst_dev) in endpoints.values() {
        controllers
            .entry(dst_dev.id.clone())
            .or_insert_with(|| Mutex::new(Controller::new(dst_dev.class, batch_files)));
        let mut limit = resources.max_global_workers;
        for dev in [src_dev, dst_dev] {
            let allowed = concurrency.limit(dev.class);
            budget.set_device_limit(dev.id.clone(), allowed);
            limit = limit.min(allowed);
        }
        worker_count += limit;
        most = most.max(limit);
    }
    report.effective_limit = most;
    let worker_count = worker_count
        .clamp(1, resources.max_global_workers)
        .min(file_tasks.len());

    let halted = Mutex::new(report.halted_pairs.clone());
    type CopyOutcome = Result<(EntryKey, Side, u64, Option<SyncError>), (EntryKey, SyncError)>;
    let results: Mutex<Vec<CopyOutcome>> = Mutex::new(Vec::with_capacity(file_tasks.len()));
    let next_index = AtomicUsize::new(0);
    let cancelled = AtomicBool::new(false);
    let ctx = CopyContext {
        backend,
        verify,
        cancel,
        on_event: &on_event,
        clocks: &clocks,
        stream_window: None,
    };
    let sizes: Vec<_> = file_tasks
        .iter()
        .map(|(item, target, src, _, src_dev, dst_dev)| {
            let outcome = match target {
                Side::Right => &item.expected.left,
                Side::Left => &item.expected.right,
            };
            // Reading ahead on the drive being written would only add seeks.
            match outcome {
                ScanOutcome::Present { state } if src_dev.id != dst_dev.id => {
                    Some((src.as_path(), state.size_bytes))
                }
                _ => None,
            }
        })
        .collect();
    let ahead = ReadAhead::new(sizes);
    let skipped = Mutex::new(Vec::new());
    let skip = |key: &EntryKey, side: Side| {
        skipped.lock().unwrap().push(key.clone());
        on_event(ActionEvent::Finished {
            key,
            side,
            outcome: ActionOutcome::Skipped,
        });
    };
    let fail = |key: &EntryKey, side: Side, err: SyncError, hard_halt: bool| {
        if hard_halt {
            halted.lock().unwrap().insert(key.pair_id);
        }
        on_event(ActionEvent::Finished {
            key,
            side,
            outcome: ActionOutcome::Failed(&err),
        });
        results.lock().unwrap().push(Err((key.clone(), err)));
    };
    // Record one group's outcomes, retrying transient failures alone.
    let finish_group = |batch: Batch| {
        let Batch {
            files,
            bytes,
            clocks: local,
            handles: _handles,
        } = batch;
        let Some(first) = files.first() else {
            clocks.add(&local);
            return;
        };
        let pair = first.job.key.pair_id;
        let dest = &endpoints[&(pair, first.job.target)].1;
        let count = files.len();
        // A hard error in the previous commit invalidates speculative work.
        if halted.lock().unwrap().contains(&pair) {
            for Staged {
                job, path, file, ..
            } in files
            {
                drop(file);
                let _ = backend.remove_staged(&path);
                skip(job.key, job.target);
            }
            clocks.add(&local);
            return;
        }
        let ctx = CopyContext {
            clocks: &local,
            ..ctx
        };
        let mut success = true;
        let initial_read = local.read.load(Ordering::Relaxed);
        for (job, mut outcome) in commit_group(&ctx, files) {
            for _ in 0..MAX_TRANSIENT_RETRIES {
                if !matches!(&outcome, Err((err, hard)) if is_retryable(err, *hard)) {
                    break;
                }
                outcome = stage_file(&ctx, &job, None).and_then(|staged| {
                    commit_group(&ctx, vec![staged])
                        .pop()
                        .expect("one outcome per staged file")
                        .1
                });
            }
            success &= outcome.is_ok();
            match outcome {
                Ok((bytes, warning)) => {
                    on_event(ActionEvent::Finished {
                        key: job.key,
                        side: job.target,
                        outcome: ActionOutcome::Copied { bytes },
                    });
                    results
                        .lock()
                        .unwrap()
                        .push(Ok((job.key.clone(), job.target, bytes, warning)));
                }
                Err((err, _)) if err.code == ErrorCode::Cancelled => {
                    cancelled.store(true, Ordering::Release);
                }
                Err((err, hard_halt)) => fail(job.key, job.target, err, hard_halt),
            }
        }
        clocks.add(&local);
        if auto && success && !cancel.is_cancelled() {
            let mut controller = controllers[&dest.id].lock().unwrap();
            let previous = controller.writers;
            controller.observe(Sample {
                bytes,
                files: count,
                read: Duration::from_nanos(initial_read),
                write: Duration::from_nanos(local.write.load(Ordering::Relaxed)),
                save: Duration::from_nanos(local.flush.load(Ordering::Relaxed))
                    + Duration::from_nanos(local.rename.load(Ordering::Relaxed)),
            });
            if previous != controller.writers {
                budget.set_device_limit(dest.id.clone(), controller.writers);
            }
        }
    };

    let guards: Vec<_> = (0..worker_count).map(|_| ahead.worker()).collect();
    std::thread::scope(|scope| {
        scope.spawn(|| ahead.run(backend, cancel, &budget));
        for guard in guards {
            let (ctx, ahead, finish_group) = (&ctx, &ahead, &finish_group);
            let (skip, fail) = (&skip, &fail);
            let (file_tasks, pair_map, identities) = (&file_tasks, &pair_map, &identities);
            let (halted, cancelled) = (&halted, &cancelled);
            let (budget, next_index) = (&budget, &next_index);
            let controllers = &controllers;
            scope.spawn(move || {
                let _guard = guard;
                let _working = cancel.work();
                let mut batch = Batch::default();
                let mut queue = None::<CommitQueue>;
                let mut permit = None;
                let mut root = None;
                let drain = |queue: &mut Option<CommitQueue>, batch: &mut Batch| {
                    if let Some(q) = queue {
                        q.wait();
                    }
                    finish_group(std::mem::take(batch));
                };
                loop {
                    if cancel.is_paused() {
                        drain(&mut queue, &mut batch);
                        permit = None;
                    }
                    if cancel.is_cancelled() {
                        cancelled.store(true, Ordering::Release);
                        break;
                    }
                    let idx = next_index.fetch_add(1, Ordering::Relaxed);
                    let Some((item, target, src, dst, src_dev, dst_dev)) = file_tasks.get(idx)
                    else {
                        break;
                    };
                    let key = &item.expected.key;
                    let current = (key.pair_id, *target);
                    // Never cross roots with queued work or a borrowed device slot.
                    if root != Some(current) {
                        drain(&mut queue, &mut batch);
                        permit = None;
                        root = Some(current);
                    }
                    let is_halted = || halted.lock().unwrap().contains(&key.pair_id);
                    if is_halted() {
                        ahead.take(idx);
                        skip(key, *target);
                        continue;
                    }
                    let (left_root, right_root) = pair_map[&key.pair_id];
                    let (dst_root, expected_vol, src_outcome) = match target {
                        Side::Right => (
                            right_root,
                            identities.get(&key.pair_id),
                            &item.expected.left,
                        ),
                        Side::Left => (left_root, None, &item.expected.right),
                    };
                    let (expected_size, expected_mtime) = match src_outcome {
                        ScanOutcome::Present { state } => (
                            Some(state.size_bytes),
                            state.modified_unix_ns.and_then(unix_ns_to_time),
                        ),
                        _ => (None, None),
                    };
                    let job = CopyJob {
                        key,
                        target: *target,
                        src,
                        dst,
                        dest_root: dst_root,
                        expected_vol,
                        expected_size,
                        expected_mtime,
                    };
                    let can_overlap = auto
                        && src_dev.id != dst_dev.id
                        && src_dev.id != DeviceId::UnknownShared
                        && dst_dev.id != DeviceId::UnknownShared
                        && dst_dev.class != DeviceClass::Hdd;
                    let mut window = if auto {
                        controllers[&dst_dev.id].lock().unwrap().window
                    } else {
                        Window {
                            bytes: FIXED_GROUP_BYTES,
                            files: batch_files,
                        }
                    };
                    if can_overlap {
                        // Leave space for a second group, the source reader,
                        // read-ahead and verification under the same budget.
                        let per_group = resources.max_open_files.saturating_sub(3) / 2;
                        window.files = window.files.min(per_group.max(1));
                    }
                    // Reserve the next handle without waiting. If this file
                    // would exceed either bound, dispatch the completed batch
                    // first. The writer permit covers the first staged handle.
                    if !batch.files.is_empty() {
                        let fits = batch.bytes < window.bytes
                            && (!auto
                                || batch.bytes.saturating_add(expected_size.unwrap_or(0))
                                    <= window.bytes)
                            && batch.files.len() < window.files;
                        if let Some(handle) = fits.then(|| budget.try_reserve(1, 0)).flatten() {
                            batch.handles.push(handle);
                        } else {
                            if let Some(q) = &mut queue {
                                q.wait();
                            }
                            let full = std::mem::take(&mut batch);
                            // The committer needs room for verification or a retry.
                            if can_overlap
                                && !is_halted()
                                && !cancel.is_paused()
                                && !cancel.is_cancelled()
                                && budget.active_count(&dst_dev.id)
                                    <= budget.device_limit(&dst_dev.id)
                                && let Some(extra) =
                                    budget.try_reserve(2, COPY_BUFFER_RESERVATION_BYTES)
                            {
                                queue
                                    .get_or_insert_with(|| {
                                        CommitQueue::new(scope, cancel, finish_group)
                                    })
                                    .start(full, extra);
                            } else {
                                finish_group(full);
                                permit = None;
                            }
                        }
                    }
                    if permit.is_none() {
                        match budget.acquire(
                            src_dev.id.clone(),
                            dst_dev.id.clone(),
                            2,
                            COPY_BUFFER_RESERVATION_BYTES,
                            cancel,
                        ) {
                            Ok(p) => permit = Some(p),
                            Err(_) => {
                                cancelled.store(true, Ordering::Release);
                                break;
                            }
                        }
                    }
                    if cancel.check().is_err() {
                        cancelled.store(true, Ordering::Release);
                        break;
                    }
                    if is_halted() {
                        ahead.take(idx);
                        skip(key, *target);
                        if batch.files.is_empty() {
                            drain(&mut queue, &mut batch);
                            permit = None;
                        }
                        continue;
                    }
                    let local = CopyContext {
                        clocks: &batch.clocks,
                        stream_window: auto.then_some(window.bytes),
                        ..*ctx
                    };
                    let (data, _memory) = timed(&local.clocks.read, || ahead.take(idx)).unzip();
                    let volume = if batch.files.is_empty() {
                        job.check_volume(backend)
                    } else {
                        Ok(())
                    };
                    let staged = volume.and_then(|()| stage_file(&local, &job, data));
                    match staged {
                        Ok(staged) => {
                            batch.bytes = batch.bytes.saturating_add(staged.bytes);
                            batch.files.push(staged);
                        }
                        Err((err, _)) if err.code == ErrorCode::Cancelled => {
                            cancelled.store(true, Ordering::Release);
                            break;
                        }
                        Err((err, hard_halt)) => {
                            batch.handles.pop();
                            fail(key, *target, err, hard_halt);
                        }
                    }
                }
                // Cancellation still settles complete files. No worker survives the job.
                drain(&mut queue, &mut batch);
            });
        }
    });
    report.timings = clocks.timings();

    report.halted_pairs = halted.into_inner().unwrap();
    report.skipped = skipped.into_inner().unwrap();
    for outcome in results.into_inner().unwrap() {
        match outcome {
            Ok((key, target, bytes, meta_warn)) => {
                report.bytes_copied = report.bytes_copied.saturating_add(bytes);
                report.copied_files.push(key.clone());
                if let Some(warn) = meta_warn {
                    report.metadata_warnings.push((key, target, warn));
                }
            }
            Err(failure) => report.failed.push(failure),
        }
    }

    report.cancelled = cancel.is_cancelled() || cancelled.load(Ordering::Acquire);
    Ok(report)
}

#[derive(Default)]
struct Batch<'a> {
    files: Vec<Staged<'a>>,
    bytes: u64,
    clocks: Clocks,
    handles: Vec<Reservation>,
}

#[derive(Clone, Copy)]
struct CopyContext<'a> {
    backend: &'a dyn CopyBackend,
    verify: bool,
    cancel: &'a CancellationToken,
    on_event: &'a (dyn Fn(ActionEvent) + Send + Sync),
    clocks: &'a Clocks,
    stream_window: Option<u64>,
}

#[derive(Clone, Copy)]
struct CopyJob<'a> {
    key: &'a EntryKey,
    target: Side,
    src: &'a Path,
    dst: &'a Path,
    dest_root: &'a Path,
    expected_vol: Option<&'a VolumeIdentity>,
    expected_size: Option<u64>,
    expected_mtime: Option<SystemTime>,
}

/// A complete copy beside its target that is neither durable nor visible yet.
struct Staged<'a> {
    job: CopyJob<'a>,
    file: Box<dyn StagedFile>,
    path: PathBuf,
    bytes: u64,
    /// Present only when verification is enabled.
    digest: Option<[u8; 32]>,
    warning: Option<SyncError>,
}

/// The flag marks errors that must stop the whole pair.
type CopyError = (SyncError, bool);
type Committed<'a> = (CopyJob<'a>, Result<(u64, Option<SyncError>), CopyError>);

impl CopyJob<'_> {
    fn location(&self) -> Option<ErrorLocation> {
        Some(ErrorLocation {
            pair_id: self.key.pair_id,
            side: Some(self.target),
            relative_path: Some(self.key.relative_path.clone()),
        })
    }

    fn io_error(&self, error: io::Error) -> CopyError {
        classify_copy_io_error(error, self.location())
    }

    fn check_volume(&self, backend: &dyn CopyBackend) -> Result<(), CopyError> {
        let Some(expected) = self.expected_vol else {
            return Ok(());
        };
        let current = backend
            .volume_identity(self.dest_root)
            .map_err(|e| (e, true))?;
        if current == *expected {
            return Ok(());
        }
        Err((
            SyncError {
                code: ErrorCode::SafetyCheckFailed,
                message: format!(
                    "Destination volume changed during copy for {}",
                    self.dest_root.display()
                ),
                location: self.location(),
            },
            true,
        ))
    }
}

fn is_retryable(err: &SyncError, hard: bool) -> bool {
    !hard && err.code == ErrorCode::Unexpected && err.message.contains("transient")
}

/// Write one complete temporary file, using contents already read ahead when
/// available. Nothing reaches the target name until `commit_group`.
fn stage_file<'a>(
    ctx: &CopyContext,
    job: &CopyJob<'a>,
    mut data: Option<Vec<u8>>,
) -> Result<Staged<'a>, CopyError> {
    let mut attempt = 0;
    loop {
        match stage_once(ctx, job, data.take()) {
            Err((err, hard)) if attempt < MAX_TRANSIENT_RETRIES && is_retryable(&err, hard) => {
                attempt += 1;
            }
            outcome => return outcome,
        }
    }
}

fn stage_once<'a>(
    ctx: &CopyContext,
    job: &CopyJob<'a>,
    data: Option<Vec<u8>>,
) -> Result<Staged<'a>, CopyError> {
    let backend = ctx.backend;
    let check = || ctx.cancel.check().map_err(|e| (e, false));
    check()?;
    (ctx.on_event)(ActionEvent::Started {
        key: job.key,
        side: job.target,
    });
    let parent = job.dst.parent().ok_or_else(|| {
        (
            SyncError {
                code: ErrorCode::InvalidArguments,
                message: format!("Target path has no parent directory: {}", job.dst.display()),
                location: job.location(),
            },
            false,
        )
    })?;
    let mut file = timed(&ctx.clocks.write, || {
        backend
            .create_dir_all(parent)
            .map_err(|e| job.io_error(e))?;
        let mut staged = backend.create_staged(parent).map_err(|e| job.io_error(e))?;
        if let Some(size) = job.expected_size
            && size >= PREALLOCATE_MIN_BYTES
        {
            // Hint only; filesystems without preallocation still write normally.
            let _ = staged.preallocate(size);
        }
        Ok(staged)
    })?;
    let path = file.path().to_path_buf();

    let mut hasher = ctx.verify.then(blake3::Hasher::new);
    let mut bytes = 0u64;
    let mut since_back = 0;
    let mut stream_window = ctx.stream_window;
    let mut write = |chunk: &[u8]| -> Result<(), CopyError> {
        // For a large stream, ask the OS to send the preceding window to
        // the device. Never add full syncs on unsupported filesystems. The
        // final mandatory flush still happens before replacement.
        if let Some(limit) = stream_window
            && since_back >= limit
        {
            let start = Instant::now();
            let supported =
                timed(&ctx.clocks.flush, || file.write_back()).map_err(|e| job.io_error(e))?;
            stream_window = supported.then(|| adaptive::stream_limit(limit, start.elapsed()));
            since_back = 0;
            check()?;
        }
        since_back += chunk.len() as u64;
        timed(&ctx.clocks.write, || file.write_all(chunk)).map_err(|e| job.io_error(e))?;
        if let Some(hasher) = &mut hasher {
            hasher.update(chunk);
        }
        bytes = bytes.saturating_add(chunk.len() as u64);
        (ctx.on_event)(ActionEvent::Bytes {
            key: job.key,
            bytes: chunk.len() as u64,
        });
        Ok(())
    };
    let written = (|| {
        if let Some(data) = data {
            return if data.is_empty() {
                Ok(())
            } else {
                write(&data)
            };
        }
        let mut reader =
            timed(&ctx.clocks.read, || backend.open_read(job.src)).map_err(|e| job.io_error(e))?;
        let mut buf = vec![0u8; CHUNK_BYTES];
        loop {
            check()?;
            let n =
                timed(&ctx.clocks.read, || reader.read(&mut buf)).map_err(|e| job.io_error(e))?;
            if n == 0 {
                return Ok(());
            }
            write(&buf[..n])?;
        }
    })()
    // Cancelling during a single-chunk file must not commit it.
    .and_then(|()| check());
    if let Err(err) = written {
        drop(file);
        let _ = backend.remove_staged(&path);
        return Err(err);
    }

    let mtime = job
        .expected_mtime
        .or_else(|| backend.read_modified(job.src).ok().flatten());
    let warning = mtime
        .and_then(|ts| timed(&ctx.clocks.write, || file.set_modified(ts)).err())
        .map(|e| SyncError {
            code: ErrorCode::PartialCompletion,
            message: format!("Copied the file but could not preserve its modification time ({e})."),
            location: job.location(),
        });
    (ctx.on_event)(ActionEvent::Written { key: job.key });
    Ok(Staged {
        job: *job,
        path,
        bytes,
        digest: hasher.map(|h| *h.finalize().as_bytes()),
        warning,
        file,
    })
}

/// Wait until new names are on the disk. Works on every filesystem: names live
/// in folders, so those are what gets flushed. All `entries` must belong to the
/// same volume so one final sync covers folders written back without a barrier.
fn sync_names(backend: &dyn CopyBackend, entries: &[&Path]) -> io::Result<()> {
    let mut grouped: BTreeMap<&Path, Vec<&Path>> = BTreeMap::new();
    for entry in entries {
        if let Some(parent) = entry.parent() {
            grouped.entry(parent).or_default().push(entry);
        }
    }
    let folders: Vec<(&Path, Vec<&Path>)> = grouped.into_iter().collect();
    let Some(last) = folders.len().checked_sub(1) else {
        return Ok(());
    };

    let sync_dir = |dir: &Path, items: &[&Path]| -> io::Result<()> {
        let mut outcome = backend.sync_names(dir, items);
        // A virus scanner can briefly lock something that just appeared.
        for delay_ms in [20, 100, 500] {
            if outcome.is_ok() {
                break;
            }
            std::thread::sleep(Duration::from_millis(delay_ms));
            outcome = backend.sync_names(dir, items);
        }
        outcome
    };

    let mut pending = Vec::new();
    for (index, (dir, items)) in folders.into_iter().enumerate() {
        // The last folder always gets a full flush, which covers the others.
        if index < last && backend.write_back_names(dir)? {
            continue;
        }
        pending.push((dir, items));
    }
    let sync = pending.pop();
    let mut first_err: Option<io::Error> = None;
    if !pending.is_empty() {
        let size = pending.len().div_ceil(FLUSH_THREADS);
        let errs: Mutex<Option<io::Error>> = Mutex::new(None);
        std::thread::scope(|scope| {
            for chunk in pending.chunks(size) {
                let errs = &errs;
                scope.spawn(move || {
                    for (dir, items) in chunk {
                        if let Err(err) = sync_dir(dir, items) {
                            let mut guard = errs.lock().unwrap();
                            if guard.is_none() {
                                *guard = Some(err);
                            }
                        }
                    }
                });
            }
        });
        first_err = errs.into_inner().unwrap();
    }
    if let Some((dir, items)) = sync
        && let Err(err) = sync_dir(dir, &items)
        && first_err.is_none()
    {
        first_err = Some(err);
    }
    match first_err {
        Some(err) => Err(err),
        None => Ok(()),
    }
}

/// Put every staged file's contents on the disk.
fn flush_group(group: &mut [Staged]) -> Vec<Option<CopyError>> {
    let last = group.len() - 1;
    let mut pending = Vec::new();
    let mut errors: Vec<Option<CopyError>> = group.iter().map(|_| None).collect();
    let mut shared = false;
    for (index, (staged, error)) in group.iter_mut().zip(&mut errors).enumerate() {
        // The last file always gets a full flush, which covers the others.
        match if index < last {
            staged.file.write_back()
        } else {
            Ok(false)
        } {
            Ok(true) => shared = true,
            Ok(false) => pending.push((staged, error)),
            Err(e) => *error = Some(staged.job.io_error(e)),
        }
    }
    // Drives without a shared flush get every flush at once instead.
    let (sync, mut rest) = {
        let sync = pending.pop();
        (sync, pending)
    };
    let flush = |(staged, error): &mut (&mut Staged, &mut Option<CopyError>)| {
        **error = staged
            .file
            .flush_and_sync()
            .err()
            .map(|e| staged.job.io_error(e));
    };
    if !rest.is_empty() {
        let size = rest.len().div_ceil(FLUSH_THREADS);
        std::thread::scope(|scope| {
            for chunk in rest.chunks_mut(size) {
                scope.spawn(move || chunk.iter_mut().for_each(flush));
            }
        });
    }
    if let Some(mut sync) = sync {
        flush(&mut sync);
    }
    // Without the shared flush, none of the group is known to be safe.
    if shared && let Some((cause, hard)) = errors[last].clone() {
        for (staged, error) in group.iter().zip(&mut errors) {
            error.get_or_insert_with(|| {
                let mut err = cause.clone();
                err.location = staged.job.location();
                (err, hard)
            });
        }
    }
    errors
}

/// Make a group of staged files durable, then rename them. The same steps run
/// on every filesystem.
///
/// Contents always reach the disk before their target name exists, so a power
/// failure can leave temporary files but never a damaged target. Every file
/// must belong to the same root.
fn commit_group<'a>(ctx: &CopyContext, mut group: Vec<Staged<'a>>) -> Vec<Committed<'a>> {
    let Some(last) = group.len().checked_sub(1) else {
        return Vec::new();
    };
    let backend = ctx.backend;
    // 1. Contents first.
    (ctx.on_event)(ActionEvent::Saving { files: last + 1 });
    let mut errors = timed(&ctx.clocks.flush, || flush_group(&mut group));

    // Handles must close before verification and renaming on Windows.
    // Closing counts as writing: that is when virus scanners read a new file.
    let group: Vec<_> = timed(&ctx.clocks.write, || {
        group
            .into_iter()
            .map(|s| (s.job, s.path, s.bytes, s.digest, s.warning))
            .collect()
    });

    // 2. Verify, then confirm the destination is still the same volume.
    for ((job, path, _, digest, _), error) in group.iter().zip(&mut errors) {
        if error.is_none()
            && let Some(digest) = digest
        {
            (ctx.on_event)(ActionEvent::Verifying {
                key: job.key,
                side: job.target,
            });
            *error = timed(&ctx.clocks.read, || {
                backend.verify_staged(path, digest, ctx.cancel)
            })
            .err()
            .map(|mut e| {
                e.location = job.location();
                (e, true)
            });
        }
    }
    if let Err((err, hard)) = group[last].0.check_volume(backend) {
        for ((job, ..), error) in group.iter().zip(&mut errors) {
            error.get_or_insert_with(|| {
                let mut err = err.clone();
                err.location = job.location();
                (err, hard)
            });
        }
    }

    // 3. Rename, then wait for the new names.
    timed(&ctx.clocks.rename, || {
        let mut renamed = Vec::new();
        for (index, ((job, path, ..), error)) in group.iter().zip(&mut errors).enumerate() {
            if error.is_none() {
                match backend.replace_target(path, job.dst) {
                    Ok(()) => renamed.push(index),
                    Err(e) => *error = Some(job.io_error(e)),
                }
            }
        }
        let targets: Vec<_> = renamed.iter().map(|&i| group[i].0.dst).collect();
        if let Err(e) = sync_names(backend, &targets) {
            for index in renamed {
                errors[index] = Some((
                    SyncError {
                        code: ErrorCode::PartialCompletion,
                        message: format!(
                            "The file was copied, but the drive did not confirm it was saved ({e})."
                        ),
                        location: group[index].0.location(),
                    },
                    true,
                ));
            }
        }
    });

    group
        .into_iter()
        .zip(errors)
        .map(|((job, path, bytes, _, warning), error)| match error {
            None => (job, Ok((bytes, warning))),
            Some(error) => {
                // The original target remains intact.
                let _ = backend.remove_staged(&path);
                (job, Err(error))
            }
        })
        .collect()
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
        // Also ERROR_CRC, ERROR_WRITE_FAULT, ERROR_IO_DEVICE and ERROR_DEVICE_NOT_CONNECTED.
        matches!(
            error.raw_os_error(),
            Some(21 | 23 | 29 | 39 | 55 | 112 | 1117 | 1167 | 1295)
        )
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

/// Does not wait for the disk. `sync_names` does that for many files at once.
fn os_replace(staged: &Path, target: &Path) -> io::Result<()> {
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        use windows_sys::Win32::Storage::FileSystem::{MOVEFILE_REPLACE_EXISTING, MoveFileExW};
        let to_wide = |p: &Path| -> Vec<u16> {
            p.as_os_str()
                .encode_wide()
                .chain(std::iter::once(0))
                .collect()
        };
        let src = to_wide(staged);
        let dst = to_wide(target);
        // SAFETY: Both pointers are valid NUL-terminated UTF-16 paths.
        let ok = unsafe { MoveFileExW(src.as_ptr(), dst.as_ptr(), MOVEFILE_REPLACE_EXISTING) };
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
