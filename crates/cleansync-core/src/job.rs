use std::sync::{
    Arc, Condvar, Mutex,
    atomic::{AtomicBool, AtomicUsize, Ordering},
};

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::{PairId, RelativePath, Side};

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ErrorCode {
    Unexpected,
    InvalidArguments,
    PermissionDenied,
    PathUnavailable,
    Conflict,
    PartialCompletion,
    SafetyCheckFailed,
    Cancelled,
    VerificationFailed,
    StalePlan,
}

/// A missing relative path indicates a problem with the root or pair itself.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct ErrorLocation {
    pub pair_id: PairId,
    pub side: Option<Side>,
    pub relative_path: Option<RelativePath>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct SyncError {
    pub code: ErrorCode,
    pub message: String,
    pub location: Option<ErrorLocation>,
}

impl SyncError {
    pub fn new(code: ErrorCode, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
            location: None,
        }
    }
}

impl std::fmt::Display for SyncError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for SyncError {}

/// One token per job. Workers check clones between safe steps. A request
/// carries no other data and cannot be reset while workers still hold it.
#[derive(Clone, Debug, Default)]
pub struct CancellationToken(Arc<Control>);

#[derive(Debug, Default)]
struct Control {
    cancelled: AtomicBool,
    paused: AtomicBool,
    /// Threads changing files, and how many of those are stopped right now.
    working: AtomicUsize,
    idle: AtomicUsize,
    lock: Mutex<()>,
    wake: Condvar,
}

impl CancellationToken {
    pub fn cancel(&self) {
        let _guard = self.0.lock.lock().unwrap();
        self.0.cancelled.store(true, Ordering::Release);
        self.0.wake.notify_all();
    }

    pub fn is_cancelled(&self) -> bool {
        self.0.cancelled.load(Ordering::Acquire)
    }

    pub fn set_paused(&self, paused: bool) {
        let _guard = self.0.lock.lock().unwrap();
        self.0.paused.store(paused, Ordering::Release);
        if !paused {
            self.0.wake.notify_all();
        }
    }

    pub fn is_paused(&self) -> bool {
        self.0.paused.load(Ordering::Acquire)
    }

    /// True once a requested pause has actually stopped every worker.
    pub fn is_settled(&self) -> bool {
        let idle = self.0.idle.load(Ordering::Acquire);
        self.is_paused()
            && !self.is_cancelled()
            && idle > 0
            && idle >= self.0.working.load(Ordering::Acquire)
    }

    /// Hold on every thread that changes files.
    pub(crate) fn work(&self) -> CountGuard<'_> {
        CountGuard::new(&self.0.working)
    }

    /// Hold while such a thread waits without touching files.
    pub(crate) fn idle(&self) -> CountGuard<'_> {
        CountGuard::new(&self.0.idle)
    }

    pub fn check(&self) -> Result<(), SyncError> {
        if self.is_paused() {
            let _idle = self.idle();
            let _guard = self
                .0
                .wake
                .wait_while(self.0.lock.lock().unwrap(), |_| {
                    self.is_paused() && !self.is_cancelled()
                })
                .unwrap();
        }
        if self.is_cancelled() {
            Err(SyncError {
                code: ErrorCode::Cancelled,
                message: "Job cancelled".into(),
                location: None,
            })
        } else {
            Ok(())
        }
    }
}

pub(crate) struct CountGuard<'a>(&'a AtomicUsize);

impl<'a> CountGuard<'a> {
    fn new(count: &'a AtomicUsize) -> Self {
        count.fetch_add(1, Ordering::AcqRel);
        Self(count)
    }
}

impl Drop for CountGuard<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::AcqRel);
    }
}

/// Format a Unix timestamp (seconds since 1970-01-01 UTC) as local wall-clock `HH:MM:SS`.
pub fn format_local_hms(unix_s: i64) -> String {
    let [_, _, _, hour, min, sec] = local_time(unix_s);
    format!("{hour:02}:{min:02}:{sec:02}")
}

/// Format a Unix timestamp as local `YYYY-MM-DD HH:MM:SS`.
pub fn format_local_datetime(unix_s: i64) -> String {
    let [year, month, day, ..] = local_time(unix_s);
    format!("{year:04}-{month:02}-{day:02} {}", format_local_hms(unix_s))
}

/// Local year, month, day, hour, minute and second. Falls back to UTC.
fn local_time(unix_s: i64) -> [i32; 6] {
    #[cfg(windows)]
    {
        #[repr(C)]
        struct WinTm {
            tm_sec: i32,
            tm_min: i32,
            tm_hour: i32,
            tm_mday: i32,
            tm_mon: i32,
            tm_year: i32,
            tm_wday: i32,
            tm_yday: i32,
            tm_isdst: i32,
        }
        unsafe extern "C" {
            fn _localtime64_s(tm: *mut WinTm, timer: *const i64) -> i32;
        }
        let mut tm = WinTm {
            tm_sec: 0,
            tm_min: 0,
            tm_hour: 0,
            tm_mday: 0,
            tm_mon: 0,
            tm_year: 0,
            tm_wday: 0,
            tm_yday: 0,
            tm_isdst: 0,
        };
        let rc = unsafe { _localtime64_s(&mut tm, &unix_s) };
        if rc == 0 {
            return [
                tm.tm_year + 1900,
                tm.tm_mon + 1,
                tm.tm_mday,
                tm.tm_hour,
                tm.tm_min,
                tm.tm_sec.clamp(0, 59),
            ];
        }
    }
    #[cfg(unix)]
    {
        let mut tm: libc::tm = unsafe { std::mem::zeroed() };
        let t = unix_s as libc::time_t;
        let ptr = unsafe { libc::localtime_r(&t, &mut tm) };
        if !ptr.is_null() {
            return [
                tm.tm_year + 1900,
                tm.tm_mon + 1,
                tm.tm_mday,
                tm.tm_hour,
                tm.tm_min,
                tm.tm_sec.clamp(0, 59),
            ];
        }
    }
    let secs = unix_s.rem_euclid(86_400) as i32;
    // Days to civil date, counting years from March so leap days come last.
    let days = unix_s.div_euclid(86_400) + 719_468;
    let era = days.div_euclid(146_097);
    let doe = days.rem_euclid(146_097);
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    [
        year as i32,
        month as i32,
        (doy - (153 * mp + 2) / 5 + 1) as i32,
        secs / 3600,
        secs % 3600 / 60,
        secs % 60,
    ]
}
