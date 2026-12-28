# CleanSync

[![CI status](https://github.com/vgabi94/CleanSync/actions/workflows/ci.yml/badge.svg)](https://github.com/vgabi94/CleanSync/actions/workflows/ci.yml)
[![Release](https://img.shields.io/github/v/release/vgabi94/CleanSync?label=release)](https://github.com/vgabi94/CleanSync/releases)
[![License: GPL-3.0-or-later](https://img.shields.io/badge/license-GPL--3.0--or--later-blue)](LICENSE)
[![Windows, macOS and Linux](https://img.shields.io/badge/platform-Windows%20%7C%20macOS%20%7C%20Linux-555555)](#build--test)

**CleanSync** is a fast, cross-platform folder comparison and synchronization app written in Rust that respects `.gitignore` by default, with a native [egui](https://github.com/emilk/egui) desktop UI (`cleansync`), a headless command-line interface (`cleansync-cli`), and a built-in stdio [Model Context Protocol (MCP)](https://modelcontextprotocol.io) server (`cleansync-cli mcp serve`) for AI agents.

Both executables share the same sync engine, ignore rules, portable profiles, settings, and history. Preview every change in the desktop app, automate backups from your terminal or OS scheduler, or inspect and plan safely through an AI agent—keeping both binaries in the same folder.

## Screenshots

<p align="center">
  <img src="docs/screenshots/review.png" alt="CleanSync light theme showing a Mirror preview with nested folders, new files, updates, and proposed deletions" width="840" />
</p>

<p align="center">
  <img src="docs/screenshots/all-files.png" alt="Compact dark theme comparison showing matching files and proposed actions" width="416" />
  <img src="docs/screenshots/ignored.png" alt="Ignored tab showing skipped paths, matched patterns, rule sources, and bypass links" width="416" />
</p>

## Highlights

### Sync Engine & Ignore Rules
- **`.gitignore`-aware by default:** Respects nested `.gitignore` files, parent repository rules, optional `.git/info/exclude` and global Git excludes, plus per-profile extra exclusions and **Only sync these** include lists. `.git` metadata is protected separately, and ignored paths are never deleted—even in Mirror mode—with per-file ignore-rule bypasses and an **Ignored** inspector showing the exact rule file and line.
- **Sync modes & safety:** Supports **Update**, **Mirror** and **Two-way** (with per-pair baselines) across multi-pair profiles. Deletes go to the Recycle Bin / Trash by default and are verified before reporting; cross-process locks, live pre-apply revalidation, and per-run text sync logs protect against unintended writes.
- **Four comparison methods & content verification:** `Time and size` (default), `Size only`, `BLAKE3` content hash, and `Byte by byte`, plus standalone `verify` runs. Symbolic links and junctions are always skipped.
- **Fast parallel transfers:** Multi-threaded scanning, batched copying and recycling, and adaptive SSD/HDD copy concurrency (or a fixed per-device limit).

### Desktop UI
- **Fast native interface:** Hardware-accelerated `egui` window with bundled fonts (IBM Plex Sans + CJK fallback), automatic Light & Dark themes, full keyboard navigation, and a responsive layout that collapses the sidebar into a drawer on narrow windows.
- **Preview before writing:** Review **Changes**, **All files**, **Conflicts**, and **Ignored** tabs with synchronized expandable folder trees, live path search (`Ctrl/Cmd+F`), action filters, sorting, and inline conflict resolution before clicking **Synchronize**.
- **Live progress, reports & history:** Real-time transfer screen with per-file/per-MB ETA, throughput chart, pause/resume/cancel, structured completion reports with **Open log**, and a persistent **History** view.
- **In-app updates:** Checks GitHub Releases, verifies archives over HTTPS against `SHA256SUMS.txt`, updates `cleansync` and `cleansync-cli` together with rollback on failure, and restarts automatically.

### CLI, Scheduling & MCP Server
- **Headless CLI & unattended scheduling:** `cleansync-cli` runs without graphics libraries or windows, emits schema-versioned `--json` / `--jsonl` envelopes with documented exit codes (`0`–`10`), and works cleanly from Windows Task Scheduler, `systemd` timers, or `cron` with stdin closed.
- **Built-in MCP server:** `cleansync-cli mcp serve` exposes 15 JSON-RPC 2.0 tools over stdio—defaulting to `read_only` with live `[mcp]` policy rechecks, immutable expiring sync plans, human approval gates for deletions, and a JSONL audit trail (`mcp-audit.jsonl`).

## Workspace Layout

| Crate | Binary / Library | Description |
| --- | --- | --- |
| `crates/cleansync-core` | `cleansync_core` | Sync engine, Git/profile ignore matcher, comparison, planning, transfer executor, and verification |
| `crates/cleansync-api` | `cleansync_api` | Shared commands, portable storage, TOML profiles, job & history records, and updater |
| `crates/cleansync-gui` | `cleansync` | Native `egui` desktop application |
| `crates/cleansync-cli` | `cleansync-cli` | Headless CLI and MCP stdio entrypoint |
| `crates/cleansync-mcp` | `cleansync_mcp` | 15-tool Model Context Protocol server, live policy enforcement, and audit logging |

## Build & Test

Requires a recent stable Rust toolchain (edition 2024) and the host C/C++ build tools (MSVC on Windows, Xcode Command Line Tools on macOS, system C build tools on Linux). Ignore-rule parity tests also expect `git` on `PATH`; CleanSync itself runs without Git installed.

```bash
# Format, lint, and run the full workspace test suite (release profile only)
cargo fmt --all --check
cargo clippy --locked --workspace --all-targets --release -- -D warnings
cargo test --locked --workspace --release

# Build optimized release binaries (thin LTO, stripped, no PDBs, no console window for GUI on Windows)
cargo build --locked --workspace --release

# Launch the desktop app
cargo run --locked --release --bin cleansync
```

Release binaries are written to:
- `target/release/cleansync` (`.exe` on Windows)
- `target/release/cleansync-cli` (`.exe` on Windows)

See [docs/testing.md](docs/testing.md) for the test index and verification scenarios.

## Portable Mode & Data Directory

CleanSync is **portable by default** and never writes to OS application data folders (`%APPDATA%`, `%LOCALAPPDATA%`, `~/.config`, or `~/Library`). Keep `cleansync` and `cleansync-cli` in the same folder so both executables share `settings.toml`, saved profiles, history, and `logs/` (`cleansync.log`, `runs/<job_id>.log`, `mcp-audit.jsonl`):

1. `--data-dir <path>` CLI flag (absolute path to a writable directory, optional override)
2. **Default portable directory:** `<exe_dir>/.usrdata` alongside `cleansync` and `cleansync-cli`

### Backing up CleanSync

Back up `.usrdata` to keep profiles, settings, recent profiles, history, Two-way baselines and logs. CleanSync stores disposable plans, approvals, locks and temporary metadata in the sibling `.cache` folder. With an explicit data directory such as `D:\Portable\Work`, the cache is `D:\Portable\.cache-Work`. Give CleanSync write access to both locations.

The live application log and MCP audit log stay on the original machine because they change while a run is being prepared. Per-run logs remain eligible for backup.

The scanner automatically protects this instance's cache and the matching path in the other folder, including from Mirror deletions. Other applications' caches are unaffected. You can remove manual exclusions for CleanSync's old plans and locks. Compare again after upgrading to create a fresh plan.

**Automatically clean up temporary files** is on by default in Settings. It removes expired plans and abandoned temporary files while keeping saved profiles, history and logs. See the [CLI guide](docs/cli-guide.md) for timing and configuration.

### Sync behavior after upgrading

A moved file is handled at its old and new paths according to the selected mode. CleanSync no longer reads file contents to infer moves during preview. Explicit BLAKE3 comparison and verification remain available. In Two-way mode, editing a file on one side while deleting it on the other still produces a conflict.

Legacy Custom profiles are preserved on disk. Before using one, choose Update, Mirror or Two-way and review the new comparison, especially the planned deletions. No automatic mode conversion is performed.

## CLI Quick Reference

Add `--json` or `--jsonl` to any command for structured output (see [CLI & Scheduling Guide](docs/cli-guide.md) and [`schemas/cli-v1.json`](schemas/cli-v1.json)).

```bash
# Discovery & diagnostics
cleansync-cli version --json
cleansync-cli schema
cleansync-cli doctor --non-interactive --json

# Inspection & content verification
cleansync-cli scan ./source --summary --json
cleansync-cli explain --root ./source node_modules/package.json --json
cleansync-cli compare ./source ./backup --method blake3 --filter differences --limit 50 --json
cleansync-cli verify ./source ./backup --method blake3 --json

# Planning & execution
cleansync-cli plan ./source ./backup --mode mirror --json
cleansync-cli plan show <PLAN_ID> --action delete --limit 20 --json
cleansync-cli plan approve <PLAN_ID> --digest <ACTION_DIGEST> --json
cleansync-cli apply <PLAN_ID> --copy-concurrency auto --verify --non-interactive --json
cleansync-cli sync --profile "Projects" --dry-run --non-interactive --json
cleansync-cli sync --profile "Projects" --non-interactive --json

# Profiles, history & settings
cleansync-cli profile create "Projects" /data/src /data/dst --mode update
cleansync-cli profile list --json
cleansync-cli history list --profile "Projects" --limit 20 --json
cleansync-cli config set copy_concurrency 4 --json
```

## MCP Configuration for AI Agents

Point any MCP-compatible client at `cleansync-cli` with `mcp serve`:

### Claude Desktop / Cursor (`mcpServers`)

```json
{
  "mcpServers": {
    "cleansync": {
      "command": "D:\\path\\to\\cleansync-cli.exe",
      "args": ["mcp", "serve"]
    }
  }
}
```

### Claude Code

```bash
claude mcp add cleansync -- /path/to/cleansync-cli mcp serve
```

Pass `--data-dir <ABSOLUTE_DIR>` if the executables live in a read-only folder. MCP defaults to `read_only` under `[mcp]` in `settings.toml` and cannot escalate its own permissions. See [MCP Server Guide](docs/mcp-guide.md), [Agent Guide (`AGENTS.md`)](AGENTS.md), and the 15 tool schemas in [`schemas/`](schemas/).

## Development Note

AI coding agents implemented the codebase under human direction. The project author owns the product design, specification, review, and verification.
