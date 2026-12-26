//! Loads upcoming small files while workers wait for the destination.

use std::{
    io::Read,
    path::Path,
    sync::{Arc, Condvar, Mutex, MutexGuard},
};

use super::CopyBackend;
use crate::{CancellationToken, DeviceBudget, budget::Reservation};

/// Larger files stream directly. Their cost is transfer time, not latency.
const MAX_FILE_BYTES: u64 = 4 * 1024 * 1024;
const MAX_BUFFERED_BYTES: usize = 32 * 1024 * 1024;
/// Keeps tiny files from being read long before they are written.
const MAX_FILES_AHEAD: usize = 512;

enum Slot {
    Waiting,
    Loading,
    Ready(Vec<u8>, Reservation),
    Taken,
}

struct State {
    slots: Vec<Slot>,
    buffered: usize,
    /// Highest task a worker has asked for.
    position: usize,
    workers: usize,
}

/// One reader feeding every copy worker. `None` in `files` means the task must
/// not be read ahead.
pub(super) struct ReadAhead<'a> {
    files: Vec<Option<(&'a Path, u64)>>,
    state: Mutex<State>,
    changed: Condvar,
}

/// Keeps the reader alive. It stops when the last worker drops its guard,
/// including when a worker panics.
pub(super) struct WorkerGuard<'a, 'b>(&'b ReadAhead<'a>);

impl Drop for WorkerGuard<'_, '_> {
    fn drop(&mut self) {
        self.0.lock().workers -= 1;
        self.0.changed.notify_all();
    }
}

impl<'a> ReadAhead<'a> {
    pub fn new(files: Vec<Option<(&'a Path, u64)>>) -> Self {
        let slots = files.iter().map(|_| Slot::Waiting).collect();
        let files = files
            .into_iter()
            .map(|f| f.filter(|(_, size)| *size <= MAX_FILE_BYTES))
            .collect();
        Self {
            files,
            state: Mutex::new(State {
                slots,
                buffered: 0,
                position: 0,
                workers: 0,
            }),
            changed: Condvar::new(),
        }
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn worker(&self) -> WorkerGuard<'a, '_> {
        self.lock().workers += 1;
        WorkerGuard(self)
    }

    /// The file's contents, or `None` when the worker should read it itself.
    /// Call once for every task, including skipped ones, to free its memory.
    pub fn take(&self, index: usize) -> Option<(Vec<u8>, Reservation)> {
        let mut state = self.lock();
        state.position = state.position.max(index);
        while matches!(state.slots[index], Slot::Loading) {
            state = self.changed.wait(state).unwrap_or_else(|e| e.into_inner());
        }
        let slot = std::mem::replace(&mut state.slots[index], Slot::Taken);
        let data = match slot {
            Slot::Ready(data, memory) => {
                state.buffered -= data.len();
                Some((data, memory))
            }
            _ => None,
        };
        drop(state);
        self.changed.notify_all();
        data
    }

    pub fn run(
        &self,
        backend: &dyn CopyBackend,
        cancel: &CancellationToken,
        budget: &Arc<DeviceBudget>,
    ) {
        for (index, file) in self.files.iter().enumerate() {
            let Some((path, size)) = *file else {
                continue;
            };
            let expected = size as usize;
            {
                let mut state = self.lock();
                loop {
                    if state.workers == 0 || cancel.is_cancelled() {
                        return;
                    }
                    let full = state.buffered > 0 && state.buffered + expected > MAX_BUFFERED_BYTES;
                    let taken = !matches!(state.slots[index], Slot::Waiting);
                    if taken || (!full && index <= state.position + MAX_FILES_AHEAD) {
                        break;
                    }
                    state = self.changed.wait(state).unwrap_or_else(|e| e.into_inner());
                }
                if !matches!(state.slots[index], Slot::Waiting) {
                    continue;
                }
                state.slots[index] = Slot::Loading;
            }
            // Workers repeat a failed read themselves, so errors, retries and
            // files that changed size are handled in one place.
            let loaded = budget.try_prefetch(expected + 1).and_then(|memory| {
                let _source = budget.try_reserve(1, 0)?;
                load(backend, path, size).map(|data| (data, memory))
            });
            let mut state = self.lock();
            state.slots[index] = match loaded {
                Some((data, memory)) => {
                    state.buffered += data.len();
                    Slot::Ready(data, memory)
                }
                None => Slot::Waiting,
            };
            drop(state);
            self.changed.notify_all();
        }
    }
}

fn load(backend: &dyn CopyBackend, path: &Path, size: u64) -> Option<Vec<u8>> {
    let mut data = Vec::with_capacity(size as usize + 1);
    backend
        .open_read(path)
        .ok()?
        .take(size + 1)
        .read_to_end(&mut data)
        .ok()?;
    (data.len() as u64 == size).then_some(data)
}
