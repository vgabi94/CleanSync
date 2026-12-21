use serde::{Deserialize, Serialize};

use crate::{DeletionPolicy, Profile, ScanEntry, Side, SyncError};

/// Target is the side that will change. Copies read from the opposite side.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Action {
    Create {
        target: Side,
    },
    Update {
        target: Side,
    },
    Delete {
        target: Side,
        method: DeletionPolicy,
    },
    Unchanged,
    Skip,
    Conflict,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct PlanItem {
    pub expected: ScanEntry,
    pub action: Action,
}

/// Preview snapshot with only the included pairs and effective settings.
/// Execution must load and revalidate the stored plan and its separate approval.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct Plan {
    pub plan_id: String,
    pub expires_at_unix_s: i64,
    pub profile: Profile,
    pub items: Vec<PlanItem>,
    pub transfer_bytes: u64,
    pub requires_approval: bool,
    pub warnings: Vec<SyncError>,
}
