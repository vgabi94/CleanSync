# CleanSync MCP Server Guide

CleanSync embeds a standard Model Context Protocol (MCP) server in `cleansync-cli`, using the stdio transport (`cleansync-cli mcp serve`).

## Configuration

```json
{
  "mcpServers": {
    "cleansync": {
      "command": "D:\\Tools\\CleanSync\\cleansync-cli.exe",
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
10. `get_job_status` — Inspects an active or completed job, including live progress snapshots while running. `trashed` counts items confirmed in the Recycle Bin or Trash; `removed_unverified` counts removals from older versions that never confirmed it.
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

## Live Progress

`get_job_status` returns `progress` while the job runs in the same server process. It is `null` for finished jobs and for jobs started by the desktop app, the CLI or another server.

`apply_sync_plan` answers only when the run ends. To follow a run, send `get_sync_history` while it is in flight, take the `job_id` of the running entry and poll `get_job_status`.

This example is shortened:

```json
{
  "phase": "transferring",
  "paused": false,
  "stage": "copying",
  "stages": [
    { "stage": "copying", "status": "current", "entries_processed": 1284, "entries_total": 1950 },
    { "stage": "deleting", "status": "pending", "entries_processed": 0, "entries_total": 1050 },
    { "stage": "finalizing", "status": "pending", "entries_processed": 0, "entries_total": 0 }
  ],
  "entries_processed": 1284,
  "items_completed": 1280,
  "items_total": 3000,
  "skipped_items": 3,
  "error_count": 1,
  "percent": 43,
  "completed": false,
  "totals": { "files_created": 900, "files_updated": 340, "folders_created": 40, "recycled": 0, "permanently_deleted": 0 },
  "bytes_completed": 6871947674,
  "bytes_total": 10737418240,
  "current_bytes_per_sec": 104857600,
  "files_per_sec": 21.4,
  "entries_per_sec": 0.0,
  "stage_eta_seconds": 37,
  "current": { "kind": "saving", "files": 32 }
}
```

### Stages and Totals

- **`stage`** is `copying`, `deleting` or `finalizing`. Copying includes creating folders.
- **`stages`** lists the stages in order. Copying and deleting appear only when the plan has work for them. Finalizing is always last and has no entries of its own.
- **`status`** is `pending`, `current`, `finished` or `stopped`. `stopped` means the run moved on before every entry had an outcome, for example after a cancellation.
- **`entries_processed`** counts entries that succeeded, failed or were skipped. **`items_completed`** counts successful entries only. Both compare with `items_total`.
- **`percent`** follows `entries_processed`, not bytes. It stays at 99 or below until the run is finished and saved.
- **`completed`** means every entry has an outcome and the run is saved. It does not mean every entry succeeded. The job leaves `progress` right after this, so a polling client will often miss it. Use the top-level `state` and `outcome` for the result.
- **`totals`** holds confirmed results: `files_created`, `files_updated`, `folders_created`, `recycled` and `permanently_deleted`.

### Rates and Time Left

| Field | Unit |
|---|---|
| `current_bytes_per_sec` | Bytes per second for all copies |
| `samples_60s` | Bytes per second, one value for each of the last 60 active seconds, newest last |
| `active_files[].bytes_per_second` | Bytes per second for that file, absent until it has run long enough and while paused |
| `files_per_sec` | Files copied per second, 0 outside copying |
| `entries_per_sec` | Entries deleted per second, 0 outside deleting |
| `entry_samples_60s` | Files copied or entries deleted per second in the current stage, one value for each of the last 60 active seconds, newest last |
| `stage_eta_seconds` | Seconds left in the current stage |

- File and entry rates count successes only. Created folders are not included.
- Rates and samples start again from zero with each stage. Paused time is excluded.
- `stage_eta_seconds` is `null` when there is too little evidence, during stalls, while paused or cancelling, and while finalizing. Do not treat `null` as zero.
- A stall shows after about 3 seconds without copied bytes. For deletions and tiny files it can take 10 seconds, because files are saved in groups.

### Current Work and Activity

- **`current`** names work that `active_files` does not show. `kind` is `saving`, `verifying`, `recycling`, `deleting_permanently`, `saving_history` or `updating_baseline`. The field is absent when there is nothing to name.
- `saving` has `files`, the number of files in the group. `verifying`, `recycling` and `deleting_permanently` have `path`, `full_path`, `pair_id` and `side`.
- **`recent_activity`** holds the last 200 outcomes, newest first. `action` is `Created`, `Updated`, `Recycled`, `Permanently deleted`, `Skipped` or `Failed`.
- `Permanently deleted` with an `error` means the item should have been recycled but was lost. It counts in both `totals.permanently_deleted` and `error_count`.
- **`paused`** is true only once all work has actually stopped, not when a pause is requested. No MCP tool pauses a job, so jobs started over MCP do not report it today.

### Compatibility

- Older fields keep their names, units and meaning. New fields are additive.
- `phase` stays `transferring` through copying, deleting and finalizing, or shows `paused` or `cancelling`. Use `stage` to tell them apart.
- `bytes_completed` no longer keeps bytes from copies that failed or started over, so it can go down. `active_files[].target` now names the real side. It used to say `right` every time.
- `eta_seconds` is still based on bytes alone. Prefer `stage_eta_seconds`.
- In `recent_activity`, `Deleted` is now `Recycled` or `Permanently deleted`. Skipped entries now say `Skipped`.
- While a job runs, the top-level `created_dirs`, `copied_files`, `trashed` and `permanently_deleted` now count confirmed results. Before, `copied_files` counted every successful entry and the others stayed at 0.

## Cancellation & Disconnect Behavior

- **Explicit request cancellation:** Sending MCP `notifications/cancelled` for an in-flight request cancels its cooperative `CancellationToken`. Workers stop at safe boundaries (between directory reads, hash chunks, or file commits), leaving existing destination targets intact.
- **Tool cancellation:** Calling `cancel_job` signals the active job's token in the server's `ActiveJobRegistry`.
- **Client disconnect (stdin EOF):** When the MCP client closes stdin or crashes, the `rmcp` stdio transport closes cleanly, in-flight request tokens are cancelled, cross-process write locks are released as guards drop, any incomplete staging files stay isolated from live targets, and the `cleansync` process exits cleanly without leaving orphan processes.
