//! Windows recycling must be confirmed by the per-item Shell callback.
//! A successful PerformOperations alone also covers permanent deletes.
use std::{
    fs, io,
    os::windows::ffi::OsStrExt,
    path::Path,
    sync::{
        Arc, OnceLock,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    time::Duration,
};

use windows::Win32::{
    Foundation::{E_ABORT, S_OK},
    System::Com::{
        CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx,
        CoUninitialize,
    },
    UI::Shell::{
        FOF_NO_UI, FOFX_EARLYFAILURE, FOFX_RECYCLEONDELETE, FileOperation, IFileOperation,
        IFileOperationProgressSink, IFileOperationProgressSink_Impl, IShellItem,
        SHCreateItemFromParsingName, TSF_DELETE_RECYCLE_IF_POSSIBLE,
    },
};
use windows_core::{HRESULT, PCWSTR, Ref, implement};
use windows_sys::Win32::{
    Storage::FileSystem::{GetDriveTypeW, GetVolumePathNameW},
    System::{
        Registry::{HKEY, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, RRF_RT_REG_DWORD, RegGetValueW},
        WindowsProgramming::{DRIVE_FIXED, DRIVE_REMOTE, DRIVE_REMOVABLE},
    },
};

use super::{RecycleItem, changed, look};
use crate::{CancellationToken, ErrorCode, RecycleStep, SyncError, TrashOutcome, drive};

fn blocked(message: impl Into<String>) -> SyncError {
    SyncError::new(ErrorCode::SafetyCheckFailed, message)
}

fn check_type(path: &Path, kind: u32) -> Result<(), SyncError> {
    let reason = match kind {
        DRIVE_FIXED => return Ok(()),
        DRIVE_REMOVABLE => "a removable drive",
        DRIVE_REMOTE => "a network drive",
        _ => "an unsupported volume",
    };
    Err(blocked(format!(
        "{} is on {reason}, where Windows normally deletes files permanently instead of recycling them. Skip these deletions, or choose permanent deletion and review a new plan.",
        path.display()
    )))
}

fn shell_path(path: &Path) -> Result<Vec<u16>, SyncError> {
    let canonical = fs::canonicalize(path).map_err(|e| {
        blocked(format!(
            "Cannot resolve {} for recycling: {e}",
            path.display()
        ))
    })?;
    let wide: Vec<_> = canonical.as_os_str().encode_wide().chain([0]).collect();
    let mut mount = vec![0u16; wide.len().max(260) + 1];
    // SAFETY: Both buffers live through the calls. The path and returned volume
    // root are NUL-terminated. Resolve mounted volumes, not just drive letters.
    unsafe {
        if GetVolumePathNameW(wide.as_ptr(), mount.as_mut_ptr(), mount.len() as u32) == 0 {
            return Err(blocked(format!(
                "Cannot identify the volume for {}. Recycling blocked.",
                path.display()
            )));
        }
        check_type(path, GetDriveTypeW(mount.as_ptr()))?;
    }
    // Shell parsing needs an ordinary absolute DOS path. Never reinterpret
    // extended UNC or device paths as relative paths, or round-trip via UTF-8.
    let dos = wide.strip_prefix(&[92, 92, 63, 92]).unwrap_or(&wide);
    if dos.get(1..3) != Some(&[58, 92]) {
        return Err(blocked(
            "Only local drive paths can be sent to the Recycle Bin.",
        ));
    }
    Ok(dos.to_vec())
}

pub(super) fn check_volume(root: &Path) -> Result<(), SyncError> {
    shell_path(root).map(drop)
}

fn registry_number(hive: HKEY, key: &str, value: &str) -> Option<u32> {
    let wide = |text: &str| -> Vec<u16> { text.encode_utf16().chain([0]).collect() };
    let mut number = 0u32;
    let mut size = size_of::<u32>() as u32;
    // SAFETY: Both names are NUL-terminated and `size` matches the buffer.
    let status = unsafe {
        RegGetValueW(
            hive,
            wide(key).as_ptr(),
            wide(value).as_ptr(),
            RRF_RT_REG_DWORD,
            std::ptr::null_mut(),
            (&raw mut number).cast(),
            &mut size,
        )
    };
    (status == 0).then_some(number)
}

/// Windows permanently deletes what does not fit in the bin, and a folder would
/// lose everything at once. Stay at half the size the user set, and do without
/// whole folders when that size is unknown.
pub(super) fn whole_folder_limit(root: &Path) -> Option<u64> {
    const EXPLORER: &str = r"Software\Microsoft\Windows\CurrentVersion\Explorer";
    const POLICY: &str = r"Software\Microsoft\Windows\CurrentVersion\Policies\Explorer";
    for hive in [HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE] {
        for rule in ["NoRecycleFiles", "RecycleBinSize"] {
            if registry_number(hive, POLICY, rule).is_some() {
                return None;
            }
        }
    }
    let volume = String::from_utf16(&drive::volume_name(root)?).ok()?;
    let id = volume.trim_end_matches('\0').split_once("Volume")?.1;
    let key = format!(r"{EXPLORER}\BitBucket\Volume\{id}");
    let number = |value| registry_number(HKEY_CURRENT_USER, &key, value);
    if number("NukeOnDelete").unwrap_or(0) != 0 {
        return None;
    }
    Some(u64::from(number("MaxCapacity")?) * 1024 * 1024 / 2)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Receipt {
    /// Paused or cancelled first, so nothing happened to it.
    Held,
    Blocked,
    Changed,
    Failed(HRESULT),
    Recycled,
    Permanent,
}

/// `COPYENGINE_S_DONT_PROCESS_CHILDREN`, the usual status for a recycled item.
const ITEM_DONE: HRESULT = HRESULT(0x0027_0008);

fn receipt(status: HRESULT, has_bin_item: bool) -> Receipt {
    if status.is_ok() && has_bin_item {
        Receipt::Recycled
    } else if status == S_OK || status == ITEM_DONE {
        Receipt::Permanent
    } else {
        // Includes success codes such as "ignored", which delete nothing.
        Receipt::Failed(status)
    }
}

/// One item in a batch and what Windows reported about it.
struct Entry {
    item: RecycleItem,
    started: AtomicBool,
    receipt: OnceLock<Receipt>,
}

impl Entry {
    fn new(item: RecycleItem) -> Self {
        Self {
            item,
            started: AtomicBool::new(false),
            receipt: OnceLock::new(),
        }
    }
}

#[implement(IFileOperationProgressSink)]
struct RecycleSink {
    index: usize,
    entry: Arc<Entry>,
    cancel: CancellationToken,
    steps: mpsc::Sender<(usize, bool)>,
}

#[allow(non_snake_case)]
impl IFileOperationProgressSink_Impl for RecycleSink_Impl {
    fn PreDeleteItem(&self, flags: u32, _: Ref<IShellItem>) -> windows_core::Result<()> {
        // An error here cancels this entry and everything queued after it.
        // Pausing also stops here. Blocking instead would hold up the Shell.
        let refusal = if self.cancel.is_cancelled() || self.cancel.is_paused() {
            Receipt::Held
        } else if flags & TSF_DELETE_RECYCLE_IF_POSSIBLE.0 as u32 == 0
            // A second call means that Windows wants to take a folder apart.
            || self.entry.started.swap(true, Ordering::AcqRel)
        {
            Receipt::Blocked
        // Later items wait for earlier ones, so look again just before each.
        } else if !self.entry.item.is_unchanged() {
            Receipt::Changed
        } else {
            let _ = self.steps.send((self.index, false));
            return Ok(());
        };
        let _ = self.entry.receipt.set(refusal);
        Err(E_ABORT.into())
    }

    fn PostDeleteItem(
        &self,
        _: u32,
        _: Ref<IShellItem>,
        status: HRESULT,
        new_item: Ref<IShellItem>,
    ) -> windows_core::Result<()> {
        // PostDeleteItem documents a null new item for a permanent deletion.
        let _ = self.entry.receipt.set(receipt(status, !new_item.is_null()));
        let _ = self.steps.send((self.index, true));
        Ok(())
    }

    fn StartOperations(&self) -> windows_core::Result<()> {
        Ok(())
    }
    fn FinishOperations(&self, _: HRESULT) -> windows_core::Result<()> {
        Ok(())
    }
    fn PreRenameItem(&self, _: u32, _: Ref<IShellItem>, _: &PCWSTR) -> windows_core::Result<()> {
        Ok(())
    }
    fn PostRenameItem(
        &self,
        _: u32,
        _: Ref<IShellItem>,
        _: &PCWSTR,
        _: HRESULT,
        _: Ref<IShellItem>,
    ) -> windows_core::Result<()> {
        Ok(())
    }
    fn PreMoveItem(
        &self,
        _: u32,
        _: Ref<IShellItem>,
        _: Ref<IShellItem>,
        _: &PCWSTR,
    ) -> windows_core::Result<()> {
        Ok(())
    }
    fn PostMoveItem(
        &self,
        _: u32,
        _: Ref<IShellItem>,
        _: Ref<IShellItem>,
        _: &PCWSTR,
        _: HRESULT,
        _: Ref<IShellItem>,
    ) -> windows_core::Result<()> {
        Ok(())
    }
    fn PreCopyItem(
        &self,
        _: u32,
        _: Ref<IShellItem>,
        _: Ref<IShellItem>,
        _: &PCWSTR,
    ) -> windows_core::Result<()> {
        Ok(())
    }
    fn PostCopyItem(
        &self,
        _: u32,
        _: Ref<IShellItem>,
        _: Ref<IShellItem>,
        _: &PCWSTR,
        _: HRESULT,
        _: Ref<IShellItem>,
    ) -> windows_core::Result<()> {
        Ok(())
    }
    fn PreNewItem(&self, _: u32, _: Ref<IShellItem>, _: &PCWSTR) -> windows_core::Result<()> {
        Ok(())
    }
    fn PostNewItem(
        &self,
        _: u32,
        _: Ref<IShellItem>,
        _: &PCWSTR,
        _: &PCWSTR,
        _: u32,
        _: HRESULT,
        _: Ref<IShellItem>,
    ) -> windows_core::Result<()> {
        Ok(())
    }
    fn UpdateProgress(&self, _: u32, _: u32) -> windows_core::Result<()> {
        Ok(())
    }
    fn ResetTimer(&self) -> windows_core::Result<()> {
        Ok(())
    }
    fn PauseTimer(&self) -> windows_core::Result<()> {
        Ok(())
    }
    fn ResumeTimer(&self) -> windows_core::Result<()> {
        Ok(())
    }
}

struct Apartment;
impl Drop for Apartment {
    fn drop(&mut self) {
        // SAFETY: Balanced with the successful CoInitializeEx on this same thread.
        unsafe { CoUninitialize() }
    }
}

/// Combine the Shell's report with what is actually on disk. `None` means the
/// entry was never attempted.
fn outcome(entry: &Entry) -> Option<Result<TrashOutcome, SyncError>> {
    let name = entry.item.path.display();
    let gone = matches!(
        fs::symlink_metadata(&entry.item.path),
        Err(e) if e.kind() == io::ErrorKind::NotFound
    );
    Some(match (entry.receipt.get(), gone) {
        (None | Some(Receipt::Held), false) => return None,
        (Some(Receipt::Recycled), true) => Ok(TrashOutcome::Recycled),
        (Some(Receipt::Permanent), true) => Ok(TrashOutcome::UnexpectedPermanentDeletion),
        (Some(Receipt::Recycled | Receipt::Permanent), false) => Err(blocked(format!(
            "Windows reported success, but {name} is still there."
        ))),
        (Some(Receipt::Blocked), _) => Err(blocked(
            "Windows did not offer recycling. CleanSync blocked permanent deletion.",
        )),
        (Some(Receipt::Changed), _) => Err(changed(&entry.item.path)),
        (Some(Receipt::Failed(hr)), _) => Err(blocked(format!(
            "Windows did not confirm recycling ({hr:?}). Check the original location and Recycle Bin."
        ))),
        (None | Some(Receipt::Held), true) => Err(blocked(format!(
            "{name} is gone, but Windows did not confirm recycling. Check the Recycle Bin."
        ))),
    })
}

pub(super) fn recycle(path: &Path) -> Result<TrashOutcome, SyncError> {
    let mut result = Err(blocked("Windows did not confirm recycling."));
    let item = RecycleItem {
        path: path.to_owned(),
        seen: look(path).map_err(|e| blocked(format!("Cannot read {}: {e}", path.display())))?,
    };
    recycle_batch(&[item], &CancellationToken::default(), &mut |_, step| {
        if let RecycleStep::Finished(outcome) = step {
            result = outcome;
        }
    });
    result
}

/// Starting a Shell operation costs far more than adding an entry to one.
pub(super) fn recycle_batch(
    items: &[RecycleItem],
    cancel: &CancellationToken,
    report: &mut dyn FnMut(usize, RecycleStep),
) {
    let mut entries = Vec::with_capacity(items.len());
    let mut unusable = None;
    for item in items {
        match shell_path(&item.path) {
            Ok(wide) => entries.push((wide, Arc::new(Entry::new(item.clone())))),
            Err(err) => {
                unusable = Some(err);
                break;
            }
        }
    }
    let mut reported = vec![false; entries.len()];
    let operation = if entries.is_empty() {
        Ok(())
    } else {
        // Windows holds its thread until the whole batch ends, so listen here.
        let (steps, received) = mpsc::channel();
        std::thread::scope(|scope| {
            let (entries, cancel) = (&entries, &cancel);
            let shell = scope.spawn(move || run_operation(entries, cancel, steps));
            loop {
                match received.recv_timeout(Duration::from_millis(50)) {
                    Ok((index, false)) => report(index, RecycleStep::Started),
                    Ok((index, true)) => {
                        // Anything unusual waits until Windows is done with it.
                        if let Some(Ok(TrashOutcome::Recycled)) = outcome(&entries[index].1) {
                            reported[index] = true;
                            report(index, RecycleStep::Finished(Ok(TrashOutcome::Recycled)));
                        }
                    }
                    Err(mpsc::RecvTimeoutError::Timeout) if !shell.is_finished() => {}
                    Err(_) => break,
                }
            }
            shell
                .join()
                .unwrap_or_else(|panic| std::panic::resume_unwind(panic))
        })
    };

    let held = cancel.is_cancelled()
        || entries
            .iter()
            .any(|(_, e)| e.receipt.get() == Some(&Receipt::Held));
    let mut stopped = false;
    for (index, (_, entry)) in entries.iter().enumerate() {
        if reported[index] {
            continue;
        }
        let result = match outcome(entry) {
            Some(result) => result,
            // Windows can stop without naming a cause. Report that on the entry
            // it had reached instead of leaving the rest unexplained.
            None if !stopped && !held => {
                let reason = operation.as_ref().err().map_or_else(
                    || "Windows did not confirm recycling".into(),
                    |e| e.to_string(),
                );
                Err(blocked(format!("{reason}. The item is still there.")))
            }
            None => continue,
        };
        stopped |= !matches!(result, Ok(TrashOutcome::Recycled));
        report(index, RecycleStep::Finished(result));
    }
    if let Some(err) = unusable
        && !held
        && !stopped
    {
        report(entries.len(), RecycleStep::Finished(Err(err)));
    }
}

fn run_operation(
    entries: &[(Vec<u16>, Arc<Entry>)],
    cancel: &CancellationToken,
    steps: mpsc::Sender<(usize, bool)>,
) -> windows_core::Result<()> {
    // SAFETY: Every path is absolute and NUL-terminated and outlives the call.
    // Items, sinks and the operation stay on this thread and are released
    // before COM shuts down.
    unsafe {
        CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok()?;
        let _apartment = Apartment;
        let shell: IFileOperation = CoCreateInstance(&FileOperation, None, CLSCTX_INPROC_SERVER)?;
        shell.SetOperationFlags(FOF_NO_UI | FOFX_EARLYFAILURE | FOFX_RECYCLEONDELETE)?;
        for (index, (wide, entry)) in entries.iter().enumerate() {
            let item: IShellItem = SHCreateItemFromParsingName(PCWSTR(wide.as_ptr()), None)?;
            let sink: IFileOperationProgressSink = RecycleSink {
                index,
                entry: entry.clone(),
                cancel: cancel.clone(),
                steps: steps.clone(),
            }
            .into();
            shell.DeleteItem(&item, &sink)?;
        }
        shell.PerformOperations()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn item(path: &Path) -> RecycleItem {
        RecycleItem {
            path: path.to_owned(),
            seen: look(path).unwrap(),
        }
    }

    #[test]
    fn refuses_unsupported_volumes_without_deleting_anything() {
        let path = Path::new("example");
        for kind in [DRIVE_REMOVABLE, DRIVE_REMOTE, 0] {
            assert!(check_type(path, kind).is_err());
        }
        assert!(check_type(path, DRIVE_FIXED).is_ok());
        assert!(check_volume(&std::env::current_dir().unwrap()).is_ok());
    }

    #[test]
    fn requires_a_successful_per_item_bin_receipt() {
        assert_eq!(receipt(E_ABORT, true), Receipt::Failed(E_ABORT));
        assert_eq!(receipt(S_OK, false), Receipt::Permanent);
        assert_eq!(receipt(S_OK, true), Receipt::Recycled);
        // Seen on Windows 11 for an ordinary recycled file.
        assert_eq!(receipt(ITEM_DONE, true), Receipt::Recycled);
        assert_eq!(receipt(ITEM_DONE, false), Receipt::Permanent);
        let ignored = HRESULT(0x0027_0005);
        assert_eq!(receipt(ignored, false), Receipt::Failed(ignored));

        // The report must also agree with what is on disk.
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("item.txt");
        let entry = |receipt: Option<Receipt>| {
            fs::write(&path, b"data").unwrap();
            let entry = Entry::new(item(&path));
            if let Some(receipt) = receipt {
                entry.receipt.set(receipt).unwrap();
            }
            entry
        };
        assert!(outcome(&entry(None)).is_none());
        assert!(outcome(&entry(Some(Receipt::Held))).is_none());
        for claimed in [Receipt::Recycled, Receipt::Permanent] {
            assert!(outcome(&entry(Some(claimed))).unwrap().is_err());
        }
        let missing = |receipt| {
            let entry = entry(receipt);
            fs::remove_file(&path).unwrap();
            outcome(&entry).unwrap()
        };
        assert!(missing(None).is_err());
        assert!(missing(Some(Receipt::Failed(E_ABORT))).is_err());
        assert_eq!(
            missing(Some(Receipt::Permanent)).unwrap(),
            TrashOutcome::UnexpectedPermanentDeletion
        );
        assert_eq!(
            missing(Some(Receipt::Recycled)).unwrap(),
            TrashOutcome::Recycled
        );
    }

    #[test]
    fn rechecks_each_entry_just_before_windows_recycles_it() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("item.txt");
        let folder = dir.path().join("folder");
        fs::write(&file, b"data").unwrap();
        fs::create_dir(&folder).unwrap();
        let recycle = TSF_DELETE_RECYCLE_IF_POSSIBLE.0 as u32;
        let ask = |path: &Path, flags, cancel: &CancellationToken, change: &dyn Fn()| {
            let entry = Arc::new(Entry::new(item(path)));
            change();
            let sink: IFileOperationProgressSink = RecycleSink {
                index: 0,
                entry: entry.clone(),
                cancel: cancel.clone(),
                steps: mpsc::channel().0,
            }
            .into();
            // SAFETY: Call our own sink only. It never dereferences the item.
            let allowed = unsafe { sink.PreDeleteItem(flags, None) }.is_ok();
            (allowed, entry.receipt.get().copied())
        };
        let live = CancellationToken::default();
        assert_eq!(ask(&file, recycle, &live, &|| {}), (true, None));
        assert_eq!(ask(&folder, recycle, &live, &|| {}), (true, None));
        assert_eq!(
            ask(&file, 0, &live, &|| {}),
            (false, Some(Receipt::Blocked))
        );
        let edit = || fs::write(&file, b"edited since").unwrap();
        assert_eq!(
            ask(&file, recycle, &live, &edit),
            (false, Some(Receipt::Changed))
        );
        let fill = || fs::write(folder.join("new.txt"), b"new").unwrap();
        assert_eq!(
            ask(&folder, recycle, &live, &fill),
            (false, Some(Receipt::Changed))
        );
        // A full folder is fine if it is just as it was checked.
        assert_eq!(ask(&folder, recycle, &live, &|| {}), (true, None));
        let edit_inside = || fs::write(folder.join("new.txt"), b"edited").unwrap();
        assert_eq!(
            ask(&folder, recycle, &live, &edit_inside),
            (false, Some(Receipt::Changed))
        );
        // Entries stopped by a pause or cancellation are not failures.
        let held = (false, Some(Receipt::Held));
        let paused = CancellationToken::default();
        paused.set_paused(true);
        assert_eq!(ask(&file, recycle, &paused, &|| {}), held);
        let cancelled = CancellationToken::default();
        cancelled.cancel();
        assert_eq!(ask(&file, recycle, &cancelled, &|| {}), held);
    }

    /// Runs the real Shell operation, which must stop before its first entry.
    #[test]
    fn a_stopped_batch_ends_without_touching_or_blaming_any_entry() {
        let dir = tempfile::tempdir().unwrap();
        let paths: Vec<PathBuf> = (0..3)
            .map(|i| dir.path().join(format!("{i}.txt")))
            .collect();
        for path in &paths {
            fs::write(path, b"data").unwrap();
        }
        let items: Vec<_> = paths.iter().map(|p| item(p)).collect();
        for pause in [true, false] {
            let cancel = CancellationToken::default();
            if pause {
                cancel.set_paused(true);
            } else {
                cancel.cancel();
            }
            let mut steps = Vec::new();
            recycle_batch(&items, &cancel, &mut |index, step| {
                steps.push((index, step))
            });
            assert!(steps.is_empty(), "{steps:?}");
            assert!(paths.iter().all(|p| p.exists()));
        }
    }
}
