//! Per-destination feedback. Samples contain only work for this batch, so
//! simultaneous workers never count one another's I/O or time in the queue.
use crate::{AUTO_SSD_COPIES, DeviceClass};
use std::time::Duration;

pub(super) const MIB: u64 = 1024 * 1024;
const MIN_BYTES: u64 = 4 * MIB;
const MAX_BYTES: u64 = 128 * MIB;

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Window {
    pub bytes: u64,
    pub files: usize,
}

pub(super) struct Controller {
    pub window: Window,
    pub writers: usize,
    max_writers: usize,
    file_limit: usize,
    fast: u8,
}

pub(super) struct Sample {
    pub bytes: u64,
    pub files: usize,
    pub read: Duration,
    pub write: Duration,
    pub save: Duration,
}

impl Controller {
    pub fn new(class: DeviceClass, file_limit: usize) -> Self {
        let (mib, files, writers) = match class {
            DeviceClass::Ssd => (64, 256, AUTO_SSD_COPIES),
            DeviceClass::Hdd => (32, 128, 1),
            DeviceClass::Unknown => (16, 64, 1),
        };
        Self {
            window: Window {
                bytes: mib * MIB,
                files: files.min(file_limit),
            },
            writers,
            max_writers: writers,
            file_limit,
            fast: 0,
        }
    }

    pub fn observe(&mut self, sample: Sample) {
        let elapsed = sample.read + sample.write + sample.save;
        // Don't penalize the destination for a slow source. A huge single
        // file may take minutes even at a high sustained transfer rate.
        let device = sample.write + sample.save;
        let byte_limited = sample.bytes >= self.window.bytes / 2;
        let file_limited = sample.files >= self.window.files.div_ceil(2);
        let slow = device > Duration::from_secs(2);
        if slow {
            self.fast = 0;
            let seconds = device.as_secs_f64();
            let bytes_per_sec = (sample.bytes as f64 / seconds) as u64;
            let files_per_sec = (sample.files as f64 / seconds) as usize;
            if byte_limited {
                self.window.bytes = bytes_per_sec
                    .clamp(self.window.bytes / 2, self.window.bytes)
                    .max(MIN_BYTES);
            }
            if (file_limited || !byte_limited) && sample.files > 1 {
                // A handle budget may have filled the batch early. Scale
                // from the number actually serviced in that case.
                let current = sample.files.min(self.window.files);
                self.window.files = files_per_sec.clamp(current.div_ceil(2), current);
            }
            if !byte_limited || bytes_per_sec < 32 * MIB {
                self.writers = self.writers.saturating_sub(1).max(1);
            }
        } else if elapsed < Duration::from_millis(500) && (byte_limited || file_limited) {
            self.fast += 1;
            if self.fast >= 3 {
                self.fast = 0;
                if byte_limited {
                    self.window.bytes = (self.window.bytes * 2).min(MAX_BYTES);
                }
                if file_limited {
                    self.window.files = (self.window.files * 2).min(self.file_limit);
                }
                self.writers = (self.writers + 1).min(self.max_writers);
            }
        } else {
            self.fast = 0;
        }
    }
}

/// Adjust inside a single large file, before any batch result is available.
pub(super) fn stream_limit(bytes: u64, elapsed: Duration) -> u64 {
    if elapsed > Duration::from_secs(2) {
        (bytes / 2).max(MIN_BYTES)
    } else if elapsed < Duration::from_millis(250) {
        (bytes * 2).min(MAX_BYTES)
    } else {
        bytes
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample(mib: u64, files: usize, ms: u64) -> Sample {
        Sample {
            bytes: mib * MIB,
            files,
            read: Duration::ZERO,
            write: Duration::ZERO,
            save: Duration::from_millis(ms),
        }
    }

    #[test]
    fn slow_then_fast_storage_adjusts_gradually_and_respects_caps() {
        let mut usb = Controller::new(DeviceClass::Unknown, 16);
        assert_eq!(
            usb.window,
            Window {
                bytes: 16 * MIB,
                files: 16
            }
        );
        for _ in 0..5 {
            usb.observe(sample(16, 1, 4000));
        }
        assert_eq!(
            usb.window,
            Window {
                bytes: 4 * MIB,
                files: 16
            }
        );
        for _ in 0..2 {
            usb.observe(sample(4, 16, 50));
        }
        assert_eq!(usb.window.bytes, 4 * MIB);
        for _ in 0..30 {
            usb.observe(sample(128, 16, 50));
        }
        assert_eq!(
            usb.window,
            Window {
                bytes: MAX_BYTES,
                files: 16
            }
        );
        assert_eq!(usb.writers, 1);
    }

    #[test]
    fn source_delays_do_not_throttle_the_destination() {
        let mut disk = Controller::new(DeviceClass::Hdd, 256);
        let mut slow_read = sample(32, 1, 10);
        slow_read.read = Duration::from_secs(5);
        disk.observe(slow_read);
        assert_eq!(disk.window.bytes, 32 * MIB);
        disk.observe(sample(0, 128, 4000));
        assert_eq!(
            disk.window,
            Window {
                bytes: 32 * MIB,
                files: 64
            }
        );
    }

    #[test]
    fn ssd_reduces_and_recovers_writers_without_exceeding_auto() {
        let mut ssd = Controller::new(DeviceClass::Ssd, 256);
        ssd.observe(sample(64, 1, 5000));
        assert_eq!(ssd.writers, AUTO_SSD_COPIES - 1);
        for _ in 0..9 {
            ssd.observe(sample(128, 1, 100));
        }
        assert_eq!(ssd.writers, AUTO_SSD_COPIES);
    }
}
