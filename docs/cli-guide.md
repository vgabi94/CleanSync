# CleanSync CLI & External Scheduling Guide

`cleansync-cli` runs headlessly. The desktop app is the separate `cleansync` executable. The CLI never opens a window, never checks for updates, and resolves portable storage from `.usrdata` beside the executable (or an explicit absolute `--data-dir`) regardless of the working directory.

## Global Flags

- `--data-dir <ABSOLUTE_DIR>` — Override portable storage directory.
- `--json` — Emit one pretty-printed versioned JSON envelope to stdout.
- `--jsonl` — Emit one compact JSON line to stdout.
- `--quiet` — Suppress normal text output while keeping machine results and errors.
- `--no-color` — Plain output (already the default).
- `--non-interactive` — Guarantee no prompts or windows; never implies approval.

Stdout carries machine output only; diagnostics and plain-text errors go to stderr. Full response schema: [`../schemas/cli-v1.json`](../schemas/cli-v1.json).

## Command Reference

### Inspection
```sh
cleansync-cli scan ./source --summary --json
cleansync-cli scan ./source --limit 50 --cursor <CURSOR> --json
cleansync-cli explain --root ./source node_modules/package.json --json
cleansync-cli explain --root ./source preview.log --bypass 'preview.log::.gitignore::*.log' --json
cleansync-cli compare ./source ./backup --method blake3 --filter differences --limit 50 --json
cleansync-cli verify ./source ./backup --method blake3 --json
```

### Planning & Execution
```sh
cleansync-cli plan ./source ./backup --mode mirror --json
cleansync-cli plan show <PLAN_ID> --action delete --limit 20 --json
cleansync-cli plan approve <PLAN_ID> --digest <ACTION_DIGEST> --json
cleansync-cli apply <PLAN_ID> --copy-concurrency auto --verify --non-interactive --json
cleansync-cli sync --profile "Projects" --dry-run --non-interactive --json
cleansync-cli sync --profile "Projects" --non-interactive --json
```

### Profiles, Jobs, History & Config
```sh
cleansync-cli profile create "Projects" /data/src /data/dst --mode update --copy-concurrency auto
cleansync-cli profile list --json
cleansync-cli profile show "Projects" --json
cleansync-cli profile update "Projects" --rename "Projects Backup" --copy-concurrency 4
cleansync-cli profile bypass add "Projects Backup" --path preview.log --rule-source .gitignore --pattern "*.log"
cleansync-cli profile bypass remove "Projects Backup" --path preview.log
cleansync-cli profile duplicate "Projects Backup" "Projects Copy"
cleansync-cli profile export "Projects Backup" ./projects-backup.toml
cleansync-cli profile import ./projects-backup.toml
cleansync-cli profile delete "Projects Copy"

cleansync-cli jobs list --limit 20 --json
cleansync-cli jobs status <JOB_ID> --json
cleansync-cli jobs cancel <JOB_ID> --json
cleansync-cli history list --profile "Projects Backup" --limit 20 --json
cleansync-cli history show <JOB_ID> --json

cleansync-cli config get copy_concurrency --json
cleansync-cli config set copy_concurrency 4 --json
cleansync-cli config set batch_files 32 --json
cleansync-cli doctor --non-interactive --json
cleansync-cli schema
cleansync-cli version --json
```

### Cache cleanup

Run `cleansync-cli config get auto_cleanup` to check the setting. Use `cleansync-cli config set auto_cleanup false` to disable automatic cleanup or `cleansync-cli config set auto_cleanup true` to re-enable it.

CleanSync checks at startup and when saving plans after ten minutes of activity. Plans expire after 15 minutes by default. An expired plan cannot run, and the cleaner leaves it available for inspection for an additional hour. The cleaner removes orphaned approvals, abandoned temporary files and stale run locks. It also checks the previous portable layout. Turning cleanup off does not extend plan validity or prevent normal lock release and crash recovery.

The default cache is `.cache` beside `.usrdata`. A custom data directory uses a sibling named `.cache-<directory name>`. A filesystem root, or a custom data directory whose parent cannot be written, uses a `.cleansync-cache` child. A portable installation directly in the home directory uses `.cache-cleansync` to avoid the shared system cache. Use the same data directory for the GUI, CLI and MCP server and close older versions before upgrading. Choose a dedicated directory for each installation.

### Sync Logs

Each run writes `<data-dir>/logs/runs/<JOB_ID>.log`. It lists every folder and file created, updated, recycled, permanently deleted, skipped or failed, and planned work a cancelled or failed run did not finish. The file is written when the run ends, so a crash leaves none. Dry runs do not write one. Turn logs off with `cleansync-cli config set keep_sync_logs false`.

### Copy Limits

`copy_concurrency = "auto"` starts with up to four writers on an SSD and one on a hard disk or a drive that does not report its type. Both drives must have a free slot. CleanSync shares slots across partitions when the operating system identifies their common disk.

Auto adjusts the batch size during the run using the time spent reading, writing and saving each group. It can reduce SSD concurrency during slow writes and restore it after sustained fast transfers. With separate drives and a non-rotating or unidentified destination, each writer can prepare one batch while the previous batch is being saved. A fixed concurrency number keeps synchronous batches.

`batch_files` is a ceiling for small files in one group. It defaults to 32 and accepts 1 through 1024. The open-file budget, platform limits, file sizes and measured speed can end a group earlier. Large files stream in order. When supported, Auto requests intermediate write-back during a large file and still flushes the completed file before replacement.

A number for the run (`--copy-concurrency`) comes first, then the profile, then `config set`. A profile on `auto` follows `config set`. Use `--copy-concurrency auto` to ignore both for one run.

### Live Progress

The CLI does not report live progress. `apply` and `sync` print one result when the run ends. `--jsonl` puts that result on one line and does not stream updates.

`jobs status` and `history show` read the saved record, so `progress` is always `null`. A running job lives in another process. Its saved record shows `running`, and its counts stay at 0 until the run ends.

The MCP server reports live progress for the jobs it runs. See [Live Progress](mcp-guide.md#live-progress) in the MCP guide for the fields.

## External Scheduling

CleanSync intentionally has no built-in daemon, tray watcher, or scheduler. Use your OS scheduler to invoke the portable executable once per run in the foreground with stdin closed.

An update installed from the desktop app replaces the CLI as well. It waits for a running sync that uses the same data directory, and stops other commands started from the same folder.

### Windows Task Scheduler
- **Program/script:** `D:\Tools\CleanSync\cleansync-cli.exe`
- **Arguments:** `sync --profile "Projects" --non-interactive --json`
- **Start in:** Any directory (portable state resolves beside `cleansync-cli.exe`).

### Linux `systemd` Timer / Service
```ini
[Service]
Type=oneshot
ExecStart=/opt/cleansync/cleansync-cli sync --profile "Projects" --non-interactive --json
StandardInput=null
```

### Cron (Linux / macOS)
```cron
0 2 * * * /opt/cleansync/cleansync-cli sync --profile "Projects" --non-interactive --json </dev/null >>/var/log/cleansync-cron.jsonl 2>>/var/log/cleansync-cron.err
```

### Unattended Safety Guarantees
- **Closed stdin:** Works cleanly when stdin is `/dev/null` or `NUL`.
- **Foreground exit:** Flushes the final JSON payload and exits; leaves no detached child processes.
- **Unapproved deletions:** `sync --non-interactive` never infers approval and fails with exit code `7` (`safety_check_failed`) without modifying files.
- **No Recycle Bin:** Removable and network drives normally have none. `plan` warns, and `apply` and `sync` fail with exit code `7` before changing any file. Skip the deletions or create a new plan with `--deletion-policy permanent`.
- **Offline drives:** Missing sources fail with exit code `4` (`path_unavailable`) without creating destinations or deleting files.
- **Overlapping runs:** Concurrent writers targeting overlapping roots fail with exit code `7` (`safety_check_failed`).
