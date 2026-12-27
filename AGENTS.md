# CleanSync Agent Guide

CleanSync ships as two portable executables that share the same Rust engine: `cleansync` (desktop GUI) and `cleansync-cli` (headless CLI and MCP stdio server). Keep them in the same folder so they share profiles, settings and history. The desktop app updates both together, with user approval.

## MCP Server Setup

Register `cleansync-cli` directly in your MCP client configuration:

```json
{
  "mcpServers": {
    "cleansync": {
      "command": "/absolute/path/to/cleansync-cli",
      "args": ["mcp", "serve"]
    }
  }
}
```

For read-only installation locations, pass `--data-dir` with an absolute writable directory:

```json
{
  "mcpServers": {
    "cleansync": {
      "command": "/absolute/path/to/cleansync-cli",
      "args": ["mcp", "serve", "--data-dir", "/absolute/path/to/data"]
    }
  }
}
```

## Safety Model & Policy

- **Default read-only:** Out of the box, `[mcp]` in `settings.toml` defaults to `access = "read_only"`, `allow_delete = false`, `allow_profile_changes = false`, `allow_disable_gitignore = false`, `require_approval_for_deletes = true`.
- **No self-escalation:** MCP tools cannot edit `settings.toml`, expand their own permissions, or approve their own restricted plans. Only a human using the desktop UI or CLI (`cleansync-cli plan approve`) can grant approvals or update `[mcp]` permissions.
- **Live policy rechecks:** Policy is reloaded from `settings.toml` on every write request, including plans created before a policy change.
- **Audit trail:** Every MCP tool invocation (allowed or denied) is appended to `<data-dir>/logs/mcp-audit.jsonl`.
- **Protected paths & file bypasses:** `.gitignore` rules are respected by default. Ignored paths are protected on both sides and are never deleted in Mirror mode. Single-file bypasses (temporary `bypass` overrides or saved `filters.bypasses`) require `mcp.allow_disable_gitignore = true` (and `mcp.allow_profile_changes = true` to persist) and are rechecked live at plan creation and execution; a saved profile never elevates agent permissions.

## Standard Agent Workflow

1. Call `get_capabilities` to discover the version, effective `access` level, and available tools.
2. Inspect folders or saved profiles with `list_profiles`, `get_profile`, `scan_folder`, `compare_folders`, and `explain_ignore`.
3. Create an immutable, expiring plan with `create_sync_plan`.
4. Inspect planned changes and deletions with `get_sync_plan` and `list_changes` (paginated under a 128 KiB JSON budget).
5. If `requires_approval` is true, present the plan summary and `action_digest` to a human for approval (`cleansync-cli plan approve <plan_id> --digest <digest>` or desktop review).
6. Apply the approved plan with `apply_sync_plan` (or test preflight first with `dry_run: true`).
7. Monitor or inspect outcomes with `get_job_status`, `cancel_job`, `get_sync_history`, and `verify_sync`.

## Available MCP Tools (15)

| Group | Tools |
|---|---|
| Discovery & inspection | `get_capabilities`, `scan_folder`, `compare_folders`, `explain_ignore`, `verify_sync` |
| Planning | `create_sync_plan`, `get_sync_plan`, `list_changes` |
| Execution | `apply_sync_plan`, `get_job_status`, `cancel_job` |
| Profiles & history | `list_profiles`, `get_profile`, `save_profile`, `get_sync_history` |

Machine-readable JSON Schemas for every tool are published in [`schemas/`](schemas/).

## Client Disconnect Behavior

- CleanSync serves MCP over standard input and output (`rmcp` stdio transport). Stdout carries JSON-RPC frames only.
- Sending `notifications/cancelled` signals cooperative cancellation to the active request token.
- Closing stdin (client disconnect / EOF) cancels in-flight inspection or transfer tokens cleanly, waits for workers to exit at safe file boundaries without leaving partial targets, releases cross-process write locks, and exits cleanly with no detached background processes.

- Installing an update from the desktop app stops `cleansync-cli` commands and MCP servers running from the same folder. An active sync postpones the update. Reconnect afterwards.

## CLI Exit Codes

| Code | Identifier | Meaning |
|---|---|---|
| 0 | `success` | Completed cleanly (including comparisons with differences or zero-action reruns) |
| 1 | `unexpected` | Unexpected internal error |
| 2 | `invalid_arguments` | Invalid CLI flag, path, concurrency value, or cursor |
| 3 | `permission_denied` | Insufficient OS or MCP policy permission |
| 4 | `path_unavailable` | Missing root, offline drive, or unknown ID |
| 5 | `conflict` | Conflicting inspection request |
| 6 | `partial_completion` | Incomplete scan or execution with item failures |
| 7 | `safety_check_failed` | Missing approval, busy overlapping root lock, or preflight safety block |
| 8 | `cancelled` | Operation cancelled or timed out |
| 9 | `verification_failed` | Content verification mismatch or missing destination |
| 10 | `stale_plan` | Plan expired or live files/rules changed since planning |

## Development Verification

Always use `--release` for builds, tests, and lints so Cargo reuses `target/release` and does not populate `target/debug`. Windows MSVC `.pdb` files are disabled in `.cargo/config.toml`.

```sh
cargo fmt --all --check
cargo clippy --locked --workspace --all-targets --release -- -D warnings
cargo test --locked --workspace --release
cargo build --locked --workspace --release
cargo run --locked --release --bin cleansync -- --version
cargo run --locked --release --bin cleansync-cli -- --version
```
