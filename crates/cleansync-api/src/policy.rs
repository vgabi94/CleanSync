//! MCP access policy enforcement, live rechecks and structured audit logging.
//! Policy lives in portable `settings.toml` under `[mcp]`, outside agent-editable profiles.

use std::{
    fs::{self, File},
    io::{self, BufRead, BufReader, Write},
    path::{Path, PathBuf},
};

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use toml_edit::{DocumentMut, Item, Table, value};

use crate::{
    CancellationToken, ErrorCode, FilterOptions, Plan, PlanApproval, PlanStore, PortableState,
    SyncError, ValidatedPlan, plan_store::now_unix_s,
};

pub const DEFAULT_MAX_FILES_PER_OPERATION: u64 = 10_000;
pub const DEFAULT_MAX_TRANSFER_MB: u64 = 5_000;

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum McpAccess {
    #[default]
    ReadOnly,
    Additive,
    Update,
    FullSync,
}

impl McpAccess {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::ReadOnly => "read_only",
            Self::Additive => "additive",
            Self::Update => "update",
            Self::FullSync => "full_sync",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "read_only" => Some(Self::ReadOnly),
            "additive" => Some(Self::Additive),
            "update" => Some(Self::Update),
            "full_sync" => Some(Self::FullSync),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct McpPolicy {
    pub access: McpAccess,
    pub allow_delete: bool,
    pub allow_profile_changes: bool,
    pub allow_disable_gitignore: bool,
    pub max_files_per_operation: u64,
    pub max_transfer_mb: u64,
    pub require_approval_for_deletes: bool,
}

impl Default for McpPolicy {
    fn default() -> Self {
        Self {
            access: McpAccess::ReadOnly,
            allow_delete: false,
            allow_profile_changes: false,
            allow_disable_gitignore: false,
            max_files_per_operation: DEFAULT_MAX_FILES_PER_OPERATION,
            max_transfer_mb: DEFAULT_MAX_TRANSFER_MB,
            require_approval_for_deletes: true,
        }
    }
}

impl McpPolicy {
    pub(crate) fn read_from_doc(doc: &DocumentMut) -> io::Result<Self> {
        let mut policy = Self::default();
        let Some(item) = doc.get("mcp") else {
            return Ok(policy);
        };
        let table = item
            .as_table_like()
            .ok_or_else(|| invalid_settings("expected [mcp] table"))?;
        if let Some(access) = table.get("access") {
            let raw = access
                .as_str()
                .ok_or_else(|| invalid_settings("expected string mcp.access"))?;
            policy.access = McpAccess::parse(raw)
                .ok_or_else(|| invalid_settings(format!("unsupported mcp.access {raw}")))?;
        }
        let read_bool = |key: &str, default: bool| -> io::Result<bool> {
            match table.get(key) {
                None => Ok(default),
                Some(v) => v
                    .as_bool()
                    .ok_or_else(|| invalid_settings(format!("expected boolean mcp.{key}"))),
            }
        };
        let read_u64 = |key: &str, default: u64| -> io::Result<u64> {
            match table.get(key) {
                None => Ok(default),
                Some(v) => {
                    let n = v
                        .as_integer()
                        .ok_or_else(|| invalid_settings(format!("expected integer mcp.{key}")))?;
                    u64::try_from(n).map_err(|_| {
                        invalid_settings(format!("expected non-negative integer mcp.{key}"))
                    })
                }
            }
        };
        policy.allow_delete = read_bool("allow_delete", policy.allow_delete)?;
        policy.allow_profile_changes =
            read_bool("allow_profile_changes", policy.allow_profile_changes)?;
        policy.allow_disable_gitignore =
            read_bool("allow_disable_gitignore", policy.allow_disable_gitignore)?;
        policy.require_approval_for_deletes = read_bool(
            "require_approval_for_deletes",
            policy.require_approval_for_deletes,
        )?;
        policy.max_files_per_operation =
            read_u64("max_files_per_operation", policy.max_files_per_operation)?;
        policy.max_transfer_mb = read_u64("max_transfer_mb", policy.max_transfer_mb)?;
        Ok(policy)
    }

    pub(crate) fn write_to_doc(self, doc: &mut DocumentMut) -> io::Result<()> {
        let entry = doc.entry("mcp").or_insert(Item::Table(Table::new()));
        let table = entry
            .as_table_like_mut()
            .ok_or_else(|| invalid_settings("expected [mcp] table"))?;
        table.insert("access", value(self.access.as_str()));
        table.insert("allow_delete", value(self.allow_delete));
        table.insert("allow_profile_changes", value(self.allow_profile_changes));
        table.insert(
            "allow_disable_gitignore",
            value(self.allow_disable_gitignore),
        );
        table.insert(
            "max_files_per_operation",
            value(
                i64::try_from(self.max_files_per_operation)
                    .map_err(|_| invalid_settings("mcp.max_files_per_operation too large"))?,
            ),
        );
        table.insert(
            "max_transfer_mb",
            value(
                i64::try_from(self.max_transfer_mb)
                    .map_err(|_| invalid_settings("mcp.max_transfer_mb too large"))?,
            ),
        );
        table.insert(
            "require_approval_for_deletes",
            value(self.require_approval_for_deletes),
        );
        Ok(())
    }

    /// Enforce MCP policy against a plan's actions, transfer size, ignore
    /// settings and external human approval.
    pub fn check_plan_execution(
        &self,
        plan: &Plan,
        approval: Option<&PlanApproval>,
        filter_options: &FilterOptions,
    ) -> Result<(), SyncError> {
        let counts = plan.counts();
        let total_changes = counts.total_changes();
        if total_changes > 0 && self.access == McpAccess::ReadOnly {
            return Err(SyncError::new(
                ErrorCode::PermissionDenied,
                "MCP access is read_only; write operations are not permitted",
            ));
        }
        if counts.update > 0 && self.access == McpAccess::Additive {
            return Err(SyncError::new(
                ErrorCode::PermissionDenied,
                "MCP additive access permits new files only; overwrites are not permitted",
            ));
        }
        if counts.delete > 0 && (self.access != McpAccess::FullSync || !self.allow_delete) {
            return Err(SyncError::new(
                ErrorCode::PermissionDenied,
                "MCP policy does not permit deletions (requires full_sync access and allow_delete = true)",
            ));
        }
        let uses_bypasses = !plan.profile.filters.bypasses.is_empty()
            || !filter_options.bypasses.is_empty()
            || !plan.applied_bypasses.is_empty();
        self.check_filter_override(
            uses_bypasses,
            !plan.profile.filters.respects_gitignore(filter_options),
        )?;
        if total_changes as u64 > self.max_files_per_operation {
            return Err(SyncError::new(
                ErrorCode::PermissionDenied,
                format!(
                    "Plan has {total_changes} operations, exceeding MCP max_files_per_operation ({})",
                    self.max_files_per_operation
                ),
            ));
        }
        let max_bytes = self.max_transfer_mb.saturating_mul(1024 * 1024);
        if plan.transfer_bytes > max_bytes {
            return Err(SyncError::new(
                ErrorCode::PermissionDenied,
                format!(
                    "Plan transfers {} bytes, exceeding MCP max_transfer_mb ({} MiB)",
                    plan.transfer_bytes, self.max_transfer_mb
                ),
            ));
        }
        let needs_approval =
            plan.requires_approval || (counts.delete > 0 && self.require_approval_for_deletes);
        if needs_approval {
            match approval {
                None => {
                    return Err(SyncError::new(
                        ErrorCode::SafetyCheckFailed,
                        format!(
                            "Plan {} requires external human approval before MCP execution",
                            plan.plan_id
                        ),
                    ));
                }
                Some(record) if record.action_digest != plan.action_digest() => {
                    return Err(SyncError::new(
                        ErrorCode::StalePlan,
                        format!(
                            "Approval for plan {} does not match its action digest",
                            plan.plan_id
                        ),
                    ));
                }
                Some(_) => {}
            }
        }
        Ok(())
    }

    pub fn check_filter_override(
        &self,
        uses_bypasses: bool,
        disables_gitignore: bool,
    ) -> Result<(), SyncError> {
        if !self.allow_disable_gitignore && uses_bypasses {
            return Err(SyncError::new(
                ErrorCode::PermissionDenied,
                "MCP policy does not allow file ignore-rule bypasses (requires mcp.allow_disable_gitignore = true)",
            ));
        }
        if !self.allow_disable_gitignore && disables_gitignore {
            return Err(SyncError::new(
                ErrorCode::PermissionDenied,
                "MCP policy does not allow disabling .gitignore filtering for synchronization",
            ));
        }
        Ok(())
    }

    pub fn check_profile_change(&self) -> Result<(), SyncError> {
        if !self.allow_profile_changes {
            return Err(SyncError::new(
                ErrorCode::PermissionDenied,
                "MCP policy does not allow creating or modifying profiles",
            ));
        }
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AuditOutcome {
    Allowed,
    Denied,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct AuditEntry {
    pub timestamp_unix_s: i64,
    pub tool: String,
    pub outcome: AuditOutcome,
    pub access: McpAccess,
    pub plan_id: Option<String>,
    pub action_digest: Option<String>,
    pub error_code: Option<ErrorCode>,
    pub message: Option<String>,
}

/// Append-only JSONL audit log under `<data-dir>/logs/mcp-audit.jsonl`.
#[derive(Clone, Debug)]
pub struct AuditLog {
    logs_dir: PathBuf,
}

impl AuditLog {
    pub fn open(data_dir: &Path) -> Result<Self, SyncError> {
        let logs_dir = data_dir.join("logs");
        fs::create_dir_all(&logs_dir)
            .map_err(|e| SyncError::new(ErrorCode::Unexpected, e.to_string()))?;
        Ok(Self { logs_dir })
    }

    pub fn record(&self, entry: &AuditEntry) -> Result<(), SyncError> {
        let lock = File::options()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(self.logs_dir.join("mcp-audit.lock"))
            .map_err(|e| SyncError::new(ErrorCode::Unexpected, e.to_string()))?;
        lock.lock()
            .map_err(|e| SyncError::new(ErrorCode::Unexpected, e.to_string()))?;
        let mut file = File::options()
            .create(true)
            .append(true)
            .open(self.logs_dir.join("mcp-audit.jsonl"))
            .map_err(|e| SyncError::new(ErrorCode::Unexpected, e.to_string()))?;
        serde_json::to_writer(&mut file, entry)
            .map_err(|e| SyncError::new(ErrorCode::Unexpected, e.to_string()))?;
        file.write_all(b"\n")
            .and_then(|()| file.flush())
            .map_err(|e| SyncError::new(ErrorCode::Unexpected, e.to_string()))
    }

    pub fn read_all(&self) -> Result<Vec<AuditEntry>, SyncError> {
        let path = self.logs_dir.join("mcp-audit.jsonl");
        let file = match File::open(&path) {
            Ok(f) => f,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(e) => return Err(SyncError::new(ErrorCode::Unexpected, e.to_string())),
        };
        let mut entries = Vec::new();
        for line in BufReader::new(file).lines() {
            let line = line.map_err(|e| SyncError::new(ErrorCode::Unexpected, e.to_string()))?;
            if line.trim().is_empty() {
                continue;
            }
            let entry: AuditEntry = serde_json::from_str(&line)
                .map_err(|e| SyncError::new(ErrorCode::SafetyCheckFailed, e.to_string()))?;
            entries.push(entry);
        }
        Ok(entries)
    }
}

/// Reload live MCP policy from `settings.toml`, enforce policy against the
/// persisted plan and its human approval, revalidate against live disks, and
/// write an audit record for both allowed and denied attempts.
pub fn authorize_mcp_plan_execution(
    data_dir: &Path,
    plan_id: &str,
    filter_options: &FilterOptions,
    now_s: i64,
    cancel: &CancellationToken,
) -> Result<ValidatedPlan, SyncError> {
    let audit = AuditLog::open(data_dir)?;
    let policy = PortableState::load_mcp_policy(data_dir).map_err(|e| {
        let code = if e.kind() == io::ErrorKind::InvalidData {
            ErrorCode::SafetyCheckFailed
        } else {
            ErrorCode::PermissionDenied
        };
        SyncError::new(code, e.to_string())
    })?;

    let store = PlanStore::open(data_dir)?;
    let stored = match store.load(plan_id) {
        Ok(s) => s,
        Err(err) => {
            let _ = audit.record(&AuditEntry {
                timestamp_unix_s: now_s,
                tool: "apply_sync_plan".into(),
                outcome: AuditOutcome::Denied,
                access: policy.access,
                plan_id: Some(plan_id.to_owned()),
                action_digest: None,
                error_code: Some(err.code),
                message: Some(err.message.clone()),
            });
            return Err(err);
        }
    };
    let approval = store.load_approval(plan_id)?;

    if let Err(err) = policy.check_plan_execution(&stored.plan, approval.as_ref(), filter_options) {
        let _ = audit.record(&AuditEntry {
            timestamp_unix_s: now_s,
            tool: "apply_sync_plan".into(),
            outcome: AuditOutcome::Denied,
            access: policy.access,
            plan_id: Some(plan_id.to_owned()),
            action_digest: Some(stored.action_digest),
            error_code: Some(err.code),
            message: Some(err.message.clone()),
        });
        return Err(err);
    }

    let require_approval = stored.plan.requires_approval
        || (stored.plan.counts().delete > 0 && policy.require_approval_for_deletes);
    match store.revalidate(plan_id, filter_options, now_s, require_approval, cancel) {
        Ok(validated) => {
            let _ = audit.record(&AuditEntry {
                timestamp_unix_s: now_s,
                tool: "apply_sync_plan".into(),
                outcome: AuditOutcome::Allowed,
                access: policy.access,
                plan_id: Some(plan_id.to_owned()),
                action_digest: Some(validated.action_digest.clone()),
                error_code: None,
                message: None,
            });
            Ok(validated)
        }
        Err(err) => {
            let _ = audit.record(&AuditEntry {
                timestamp_unix_s: now_s,
                tool: "apply_sync_plan".into(),
                outcome: AuditOutcome::Denied,
                access: policy.access,
                plan_id: Some(plan_id.to_owned()),
                action_digest: Some(stored.action_digest),
                error_code: Some(err.code),
                message: Some(err.message.clone()),
            });
            Err(err)
        }
    }
}

pub fn audit_mcp_tool(
    data_dir: &Path,
    tool: &str,
    access: McpAccess,
    result: &Result<(), SyncError>,
) {
    if let Ok(audit) = AuditLog::open(data_dir) {
        let (outcome, error_code, message) = match result {
            Ok(()) => (AuditOutcome::Allowed, None, None),
            Err(err) => (
                AuditOutcome::Denied,
                Some(err.code),
                Some(err.message.clone()),
            ),
        };
        let _ = audit.record(&AuditEntry {
            timestamp_unix_s: now_unix_s(),
            tool: tool.to_owned(),
            outcome,
            access,
            plan_id: None,
            action_digest: None,
            error_code,
            message,
        });
    }
}

fn invalid_settings(message: impl std::fmt::Display) -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        format!("settings.toml: {message}"),
    )
}
