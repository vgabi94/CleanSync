//! What the operating system reports about the drive behind a path. Every query
//! works without elevated rights and answers "unknown" when in doubt.

use std::path::Path;

use crate::DeviceClass;

/// Drives that do not say what they are count as `Unknown`. Many USB adapters
/// do not.
pub(crate) fn device_class(path: &Path) -> DeviceClass {
    match spins(path) {
        Some(true) => DeviceClass::Hdd,
        Some(false) => DeviceClass::Ssd,
        None => DeviceClass::Unknown,
    }
}

/// `\\?\Volume{guid}` of the volume holding an existing path, NUL-terminated
/// and without a trailing backslash. `None` for network shares.
#[cfg(windows)]
pub(crate) fn volume_name(path: &Path) -> Option<Vec<u16>> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::{
        GetVolumeNameForVolumeMountPointW, GetVolumePathNameW,
    };
    let canonical = std::fs::canonicalize(path).ok()?;
    let wide: Vec<u16> = canonical.as_os_str().encode_wide().chain([0]).collect();
    let mut mount = vec![0u16; wide.len().max(260) + 1];
    let mut name = [0u16; 64];
    // SAFETY: Both inputs are NUL-terminated and both buffers outlive the calls.
    let found = unsafe {
        GetVolumePathNameW(wide.as_ptr(), mount.as_mut_ptr(), mount.len() as u32) != 0
            && GetVolumeNameForVolumeMountPointW(
                mount.as_ptr(),
                name.as_mut_ptr(),
                name.len() as u32,
            ) != 0
    };
    let len = name.iter().position(|c| *c == 0)?;
    let name = name[..len].strip_suffix(&[u16::from(b'\\')])?;
    found.then(|| name.iter().copied().chain([0]).collect())
}

#[cfg(windows)]
fn open_volume(path: &Path) -> Option<std::fs::File> {
    use std::{
        ffi::OsString,
        fs::File,
        os::windows::{ffi::OsStringExt, fs::OpenOptionsExt},
    };
    let name = volume_name(path)?;
    File::options()
        .access_mode(0)
        .open(OsString::from_wide(name.strip_suffix(&[0])?))
        .ok()
}

/// Scheduling only. Partitions on one drive share its queue. A device
/// number can be recycled, so it must never replace a volume safety check.
#[cfg(windows)]
pub(crate) fn disk_id(path: &Path) -> Option<String> {
    use std::{os::windows::io::AsRawHandle, ptr};
    use windows_sys::Win32::System::{
        IO::DeviceIoControl,
        Ioctl::{IOCTL_STORAGE_GET_DEVICE_NUMBER, STORAGE_DEVICE_NUMBER},
    };
    let volume = open_volume(path)?;
    let mut reply = STORAGE_DEVICE_NUMBER::default();
    let mut returned = 0;
    // SAFETY: A synchronous query with no input and a live, sized output.
    let ok = unsafe {
        DeviceIoControl(
            volume.as_raw_handle(),
            IOCTL_STORAGE_GET_DEVICE_NUMBER,
            ptr::null(),
            0,
            (&raw mut reply).cast(),
            size_of_val(&reply) as u32,
            &mut returned,
            ptr::null_mut(),
        )
    };
    (ok != 0 && returned as usize >= size_of_val(&reply) && reply.DeviceNumber != u32::MAX)
        .then(|| format!("disk:{}:{}", reply.DeviceType, reply.DeviceNumber))
}

#[cfg(windows)]
fn spins(path: &Path) -> Option<bool> {
    use std::{os::windows::io::AsRawHandle, ptr};
    use windows_sys::Win32::System::{
        IO::DeviceIoControl,
        Ioctl::{
            DEVICE_SEEK_PENALTY_DESCRIPTOR, IOCTL_STORAGE_QUERY_PROPERTY, PropertyStandardQuery,
            STORAGE_PROPERTY_QUERY, StorageDeviceSeekPenaltyProperty,
        },
    };
    let volume = open_volume(path)?;
    let query = STORAGE_PROPERTY_QUERY {
        PropertyId: StorageDeviceSeekPenaltyProperty,
        QueryType: PropertyStandardQuery,
        AdditionalParameters: [0],
    };
    let mut reply = DEVICE_SEEK_PENALTY_DESCRIPTOR::default();
    let mut returned = 0;
    // SAFETY: The handle is open and both buffers match the sizes passed.
    let ok = unsafe {
        DeviceIoControl(
            volume.as_raw_handle(),
            IOCTL_STORAGE_QUERY_PROPERTY,
            (&raw const query).cast(),
            size_of_val(&query) as u32,
            (&raw mut reply).cast(),
            size_of_val(&reply) as u32,
            &mut returned,
            ptr::null_mut(),
        )
    };
    (ok != 0 && returned as usize >= size_of_val(&reply)).then_some(reply.IncursSeekPenalty)
}

#[cfg(target_os = "linux")]
fn block_device(path: &Path) -> Option<std::path::PathBuf> {
    use std::{fs, os::unix::fs::MetadataExt};
    let dev = fs::metadata(path).ok()?.dev();
    let (major, minor) = (libc::major(dev), libc::minor(dev));
    let mut device = fs::canonicalize(format!("/sys/dev/block/{major}:{minor}")).ok()?;
    if device.join("partition").exists() {
        device.pop();
    }
    Some(device)
}

#[cfg(target_os = "linux")]
pub(crate) fn disk_id(path: &Path) -> Option<String> {
    Some(block_device(path)?.to_string_lossy().into_owned())
}

#[cfg(target_os = "linux")]
fn spins(path: &Path) -> Option<bool> {
    let answer = std::fs::read_to_string(block_device(path)?.join("queue/rotational")).ok()?;
    match answer.trim() {
        "0" => Some(false),
        "1" => Some(true),
        _ => None,
    }
}

#[cfg(not(any(windows, target_os = "linux")))]
pub(crate) fn disk_id(_: &Path) -> Option<String> {
    None
}

#[cfg(not(any(windows, target_os = "linux")))]
fn spins(_: &Path) -> Option<bool> {
    None
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;

    #[test]
    fn asks_the_volume_and_treats_silence_as_unknown() {
        let here = std::env::current_dir().unwrap();
        let name = String::from_utf16(&volume_name(&here).unwrap()).unwrap();
        assert!(
            name.starts_with(r"\\?\Volume{") && name.ends_with("}\0"),
            "{name}"
        );
        assert_eq!(volume_name(&here.join("missing")), None);
        assert_eq!(device_class(&here.join("missing")), DeviceClass::Unknown);
    }
}
