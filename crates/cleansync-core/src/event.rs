//! Live reports from the copy and removal loops.

use crate::{EntryKey, Side, SyncError};

/// Events arrive from several threads. Every action gets at most one
/// `Finished`. Actions without one were never completed.
#[derive(Clone, Copy, Debug)]
pub enum ActionEvent<'a> {
    /// Work began. Sent again when a copy starts over, which discards the bytes
    /// reported so far.
    Started { key: &'a EntryKey, side: Side },
    /// A pause is about to stop work before this entry.
    Next { key: &'a EntryKey, side: Side },
    /// More of the temporary file was written.
    Bytes { key: &'a EntryKey, bytes: u64 },
    /// The temporary file is complete but has not replaced its target yet.
    Written { key: &'a EntryKey },
    /// A group of written files is being flushed to the drive.
    Saving { files: usize },
    /// A written file is being read back and compared.
    Verifying { key: &'a EntryKey, side: Side },
    Finished {
        key: &'a EntryKey,
        side: Side,
        outcome: ActionOutcome<'a>,
    },
}

/// Confirmed results only. Nothing here is inferred from the plan.
#[derive(Clone, Copy, Debug)]
pub enum ActionOutcome<'a> {
    /// The new file replaced its target.
    Copied {
        bytes: u64,
    },
    CreatedFolder,
    /// The OS confirmed the item reached the Recycle Bin or Trash.
    Recycled,
    PermanentlyDeleted,
    /// The OS deleted an item permanently that it was asked to recycle.
    LostInsteadOfRecycled(&'a SyncError),
    /// Never attempted, because an earlier error stopped this folder pair.
    Skipped,
    Failed(&'a SyncError),
}
