# CleanSync MCP Server Guide

CleanSync embeds a standard Model Context Protocol (MCP) server inside the same executable using the stdio transport (`cleansync mcp serve`).

## Configuration

```json
{
  "mcpServers": {
    "cleansync": {
      "command": "D:\\Tools\\CleanSync\\cleansync.exe",
      "args": ["mcp", "serve"]
    }
  }
}
```

Pass `--data-dir <ABSOLUTE_DIR>` if the executable lives in a read-only location. Never pass `--json` or `--jsonl` to `mcp serve`; stdout is reserved exclusively for JSON-RPC messages.

## Access Policy (`settings.toml`)

MCP permissions live in `<data-dir>/settings.toml` under `[mcp]`, outside agent-editable profiles. The server reloads `[mcp]` live on every mutating request.

```toml
schema_version = 1

[mcp]
access = "update"                 # read_only (default) | additive | update | full_sync
allow_delete = false              # required alongside full_sync for deletions
allow_profile_changes = false     # required for save_profile
allow_disable_gitignore = false   # required to disable .gitignore or use file ignore-rule bypasses
max_files_per_operation = 10000
max_transfer_mb = 5000
require_approval_for_deletes = true
```

| Access level | Allowed mutations via `apply_sync_plan` |
|---|---|
| `read_only` (default) | None (all inspection & planning tools still work) |
| `additive` | Creates only (no overwrites, no deletions) |
| `update` | Creates and updates (no deletions) |
| `full_sync` | Creates, updates, and authorized deletions (when `allow_delete = true`) |

## Audit Log

Every MCP tool call is recorded in `<data-dir>/logs/mcp-audit.jsonl` as one JSON object per line with `timestamp_unix_s`, `tool`, `outcome` (`allowed`/`denied`), `access`, `plan_id`, `action_digest`, `error_code`, and `message`.

## Tool Catalog (15 Tools)

All tool input and output schemas are published under [`../schemas/`](../schemas/):

1. `get_capabilities` — Version, active `access` level, and callable tool names.
2. `scan_folder` — Read-only folder or profile scan with summary default and bounded cursor pagination.
3. `compare_folders` — Four-method read-only comparison with category filters and cursor pagination.
4. `explain_ignore` — Point explanation of why a path is included or ignored, with rule file and line number.
5. `verify_sync` — Read-only content verification (`blake3` or `byte_by_byte`).
6. `create_sync_plan` — Builds and persists an immutable, expiring plan without modifying files.
7. `get_sync_plan` — Reads stored plan summary, warnings, expiry, and approval state.
8. `list_changes` — Paginates planned actions filtered by action kind (`changes`, `create`, `update`, `delete`, `skip`, `conflict`, `unchanged`).
9. `apply_sync_plan` — Revalidates live files, policy, approvals, and cross-process locks, then executes (or `dry_run: true` preflights).
10. `get_job_status` — Inspects an active or completed job, including live progress snapshots while running.
11. `cancel_job` — Requests cooperative cancellation for an active job.
12. `list_profiles` — Lists saved portable profiles with `Last sync` and `Log` summaries.
13. `get_profile` — Reads a saved profile by name or stable `profile_id`.
14. `save_profile` — Creates or updates a portable profile (requires `allow_profile_changes = true`, plus `allow_disable_gitignore = true` if saving file ignore-rule bypasses).
15. `get_sync_history` — Lists recent sync runs, optionally filtered by profile.

## File Ignore-Rule Bypasses

Single-file bypasses (`filters.bypasses` in saved profiles or temporary `bypass` entries in request overrides) skip only one exact matched Git or `filters.exclude` rule for one regular file within one pair:

- **Permission required:** An agent must have `mcp.allow_disable_gitignore = true` in `settings.toml` to introduce or execute any file bypass (including bypasses stored in a human-saved profile—a saved profile never elevates agent permissions). Persisting a bypass with `save_profile` additionally requires `mcp.allow_profile_changes = true`.
- **Fail-closed rechecks:** Policy is rechecked live at plan creation (`create_sync_plan`) and execution (`apply_sync_plan`, including `dry_run: true`).
- **Safety boundaries:** Bypasses never reopen pruned directories, `.git` metadata, symlinks/junctions, missing sources in Mirror mode, independent rules, or active `include` restrictions. Human approval remains required for restricted operations.

## Cancellation & Disconnect Behavior

- **Explicit request cancellation:** Sending MCP `notifications/cancelled` for an in-flight request cancels its cooperative `CancellationToken`. Workers stop at safe boundaries (between directory reads, hash chunks, or file commits), leaving existing destination targets intact.
- **Tool cancellation:** Calling `cancel_job` signals the active job's token in the server's `ActiveJobRegistry`.
- **Client disconnect (stdin EOF):** When the MCP client closes stdin or crashes, the `rmcp` stdio transport closes cleanly, in-flight request tokens are cancelled, cross-process write locks are released as guards drop, any incomplete staging files stay isolated from live targets, and the `cleansync` process exits cleanly without leaving orphan processes.
