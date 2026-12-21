use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

use serde::{Deserialize, Serialize};

use crate::{PairId, RelativePath, Side};

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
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
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct ErrorLocation {
    pub pair_id: PairId,
    pub side: Option<Side>,
    pub relative_path: Option<RelativePath>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct SyncError {
    pub code: ErrorCode,
    pub message: String,
    pub location: Option<ErrorLocation>,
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
pub struct CancellationToken(Arc<AtomicBool>);

impl CancellationToken {
    pub fn cancel(&self) {
        self.0.store(true, Ordering::Relaxed);
    }

    pub fn is_cancelled(&self) -> bool {
        self.0.load(Ordering::Relaxed)
    }

    pub fn check(&self) -> Result<(), SyncError> {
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
