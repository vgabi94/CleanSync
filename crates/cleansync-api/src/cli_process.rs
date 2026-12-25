//! Finds and stops running copies of one executable, so an update can replace it.

use std::{
    io,
    path::Path,
    thread,
    time::{Duration, Instant},
};

const POLL: Duration = Duration::from_millis(50);

/// Stop every process started from exactly this file. Copies in other folders
/// and this process are left alone. Fails if one is still running afterwards.
/// Returns how many were stopped.
pub fn stop_running(exe: &Path) -> io::Result<usize> {
    let Ok(exe) = exe.canonicalize() else {
        return Ok(0);
    };
    let found = os::running(&exe)?.len();
    // Unix processes get a chance to end by themselves before being killed.
    for force in [false, true] {
        for pid in os::running(&exe)? {
            os::stop(pid, force)?;
        }
        let deadline = Instant::now() + Duration::from_secs(3);
        while Instant::now() < deadline {
            if os::running(&exe)?.is_empty() {
                return Ok(found);
            }
            thread::sleep(POLL);
        }
    }
    Err(io::Error::new(
        io::ErrorKind::TimedOut,
        "it did not stop in time",
    ))
}

#[cfg(windows)]
mod os {
    use std::{ffi::OsString, io, mem, os::windows::ffi::OsStringExt, path::Path, path::PathBuf};

    use windows_sys::Win32::{
        Foundation::{CloseHandle, ERROR_INVALID_PARAMETER, HANDLE, INVALID_HANDLE_VALUE},
        System::{
            Diagnostics::ToolHelp::{
                CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW,
                TH32CS_SNAPPROCESS,
            },
            Threading::{
                OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_TERMINATE,
                QueryFullProcessImageNameW, TerminateProcess,
            },
        },
    };

    struct Handle(HANDLE);

    impl Drop for Handle {
        fn drop(&mut self) {
            // SAFETY: The handle is valid and owned by this value.
            unsafe { CloseHandle(self.0) };
        }
    }

    fn open(pid: u32, access: u32) -> io::Result<Handle> {
        // SAFETY: OpenProcess takes no pointers and returns null on failure.
        let handle = unsafe { OpenProcess(access, 0, pid) };
        if handle.is_null() {
            Err(io::Error::last_os_error())
        } else {
            Ok(Handle(handle))
        }
    }

    fn image(pid: u32) -> Option<PathBuf> {
        let process = open(pid, PROCESS_QUERY_LIMITED_INFORMATION).ok()?;
        let mut buffer = vec![0u16; 32_768];
        let mut len = buffer.len() as u32;
        // SAFETY: `len` holds the buffer's length and receives the written length.
        let ok = unsafe { QueryFullProcessImageNameW(process.0, 0, buffer.as_mut_ptr(), &mut len) };
        (ok != 0).then(|| OsString::from_wide(&buffer[..len as usize]).into())
    }

    pub fn running(exe: &Path) -> io::Result<Vec<u32>> {
        let Some(name) = exe.file_name().map(|n| n.to_string_lossy().to_lowercase()) else {
            return Ok(Vec::new());
        };
        // SAFETY: The snapshot takes no pointers. The handle is checked before use.
        let snapshot = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) };
        if snapshot == INVALID_HANDLE_VALUE {
            return Err(io::Error::last_os_error());
        }
        let snapshot = Handle(snapshot);
        // SAFETY: PROCESSENTRY32W is plain data, for which zeroes are valid.
        let mut entry: PROCESSENTRY32W = unsafe { mem::zeroed() };
        entry.dwSize = mem::size_of::<PROCESSENTRY32W>() as u32;
        let mut found = Vec::new();
        // SAFETY: `entry` is initialized with its size and outlives both calls.
        let mut more = unsafe { Process32FirstW(snapshot.0, &mut entry) };
        while more != 0 {
            let pid = entry.th32ProcessID;
            let end = entry.szExeFile.iter().position(|c| *c == 0).unwrap_or(0);
            let entry_name = String::from_utf16_lossy(&entry.szExeFile[..end]);
            if entry_name.to_lowercase() == name
                && pid != std::process::id()
                && image(pid)
                    .and_then(|p| p.canonicalize().ok())
                    .is_some_and(|p| p == exe)
            {
                found.push(pid);
            }
            // SAFETY: As above.
            more = unsafe { Process32NextW(snapshot.0, &mut entry) };
        }
        Ok(found)
    }

    pub fn stop(pid: u32, _force: bool) -> io::Result<()> {
        let process = match open(pid, PROCESS_TERMINATE) {
            Ok(process) => process,
            // It ended by itself.
            Err(e) if e.raw_os_error() == Some(ERROR_INVALID_PARAMETER as i32) => return Ok(()),
            Err(e) => return Err(e),
        };
        // SAFETY: The handle is valid and was opened with the terminate right.
        // Failure means it is already ending. The caller checks that it is gone.
        unsafe { TerminateProcess(process.0, 1) };
        Ok(())
    }
}

#[cfg(unix)]
mod os {
    use std::{io, path::Path, path::PathBuf};

    #[cfg(target_os = "linux")]
    fn pids() -> io::Result<Vec<u32>> {
        Ok(std::fs::read_dir("/proc")?
            .flatten()
            .filter_map(|e| e.file_name().to_str()?.parse().ok())
            .collect())
    }

    #[cfg(target_os = "linux")]
    fn image(pid: u32) -> Option<PathBuf> {
        std::fs::read_link(format!("/proc/{pid}/exe")).ok()
    }

    #[cfg(target_os = "macos")]
    fn pids() -> io::Result<Vec<u32>> {
        // SAFETY: A null buffer asks for the number of processes.
        let count = unsafe { libc::proc_listallpids(std::ptr::null_mut(), 0) };
        if count < 0 {
            return Err(io::Error::last_os_error());
        }
        // Leave room for processes that start between the two calls.
        let mut list = vec![0 as libc::pid_t; count as usize + 256];
        let bytes = std::mem::size_of_val(list.as_slice()) as libc::c_int;
        // SAFETY: `bytes` is the exact size of the writable buffer.
        let count = unsafe { libc::proc_listallpids(list.as_mut_ptr().cast(), bytes) };
        if count < 0 {
            return Err(io::Error::last_os_error());
        }
        list.truncate(count as usize);
        Ok(list
            .into_iter()
            .filter(|pid| *pid > 0)
            .map(|pid| pid as u32)
            .collect())
    }

    #[cfg(target_os = "macos")]
    fn image(pid: u32) -> Option<PathBuf> {
        use std::os::unix::ffi::OsStringExt;
        let mut buffer = vec![0u8; libc::PROC_PIDPATHINFO_MAXSIZE as usize];
        // SAFETY: The buffer is writable for the length passed with it.
        let len = unsafe {
            libc::proc_pidpath(
                pid as libc::c_int,
                buffer.as_mut_ptr().cast(),
                buffer.len() as u32,
            )
        };
        if len <= 0 {
            return None;
        }
        buffer.truncate(len as usize);
        PathBuf::from(std::ffi::OsString::from_vec(buffer))
            .canonicalize()
            .ok()
    }

    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    fn pids() -> io::Result<Vec<u32>> {
        Ok(Vec::new())
    }

    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    fn image(_pid: u32) -> Option<PathBuf> {
        None
    }

    pub fn running(exe: &Path) -> io::Result<Vec<u32>> {
        Ok(pids()?
            .into_iter()
            .filter(|pid| *pid != std::process::id() && image(*pid).is_some_and(|p| p == exe))
            .collect())
    }

    pub fn stop(pid: u32, force: bool) -> io::Result<()> {
        let signal = if force { libc::SIGKILL } else { libc::SIGTERM };
        // SAFETY: kill takes no pointers. `pid` is a listed, positive process id.
        if unsafe { libc::kill(pid as libc::pid_t, signal) } == 0 {
            return Ok(());
        }
        let error = io::Error::last_os_error();
        // It ended by itself.
        if error.raw_os_error() == Some(libc::ESRCH) {
            Ok(())
        } else {
            Err(error)
        }
    }
}
