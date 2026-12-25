# CleanSync CLI & External Scheduling Guide

CleanSync runs headlessly whenever a subcommand is passed. It never opens a window, never checks for updates, and resolves portable storage from `.usrdata` beside the executable (or an explicit absolute `--data-dir`) regardless of the working directory.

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
cleansync scan ./source --summary --json
cleansync scan ./source --limit 50 --cursor <CURSOR> --json
cleansync explain --root ./source node_modules/package.json --json
cleansync explain --root ./source preview.log --bypass 'preview.log::.gitignore::*.log' --json
cleansync compare ./source ./backup --method blake3 --filter differences --limit 50 --json
cleansync verify ./source ./backup --method blake3 --json
```

### Planning & Execution
```sh
cleansync plan ./source ./backup --mode mirror --json
cleansync plan show <PLAN_ID> --action delete --limit 20 --json
cleansync plan approve <PLAN_ID> --digest <ACTION_DIGEST> --json
cleansync apply <PLAN_ID> --copy-concurrency auto --verify --non-interactive --json
cleansync sync --profile "Projects" --dry-run --non-interactive --json
cleansync sync --profile "Projects" --non-interactive --json
```

### Profiles, Jobs, History & Config
```sh
cleansync profile create "Projects" /data/src /data/dst --mode update --copy-concurrency auto
cleansync profile list --json
cleansync profile show "Projects" --json
cleansync profile update "Projects" --rename "Projects Backup" --copy-concurrency 4
cleansync profile bypass add "Projects Backup" --path preview.log --rule-source .gitignore --pattern "*.log"
cleansync profile bypass remove "Projects Backup" --path preview.log
cleansync profile duplicate "Projects Backup" "Projects Copy"
cleansync profile export "Projects Backup" ./projects-backup.toml
cleansync profile import ./projects-backup.toml
cleansync profile delete "Projects Copy"

cleansync jobs list --limit 20 --json
cleansync jobs status <JOB_ID> --json
cleansync jobs cancel <JOB_ID> --json
cleansync history list --profile "Projects Backup" --limit 20 --json
cleansync history show <JOB_ID> --json

cleansync config get copy_concurrency --json
cleansync config set copy_concurrency 4 --json
cleansync config set batch_files 64 --json
cleansync doctor --non-interactive --json
cleansync schema
cleansync version --json
```

### Sync Logs

Each run writes `<data-dir>/logs/runs/<JOB_ID>.log`. It lists every folder and file created, updated, recycled, permanently deleted, skipped or failed, and planned work a cancelled or failed run did not finish. The file is written when the run ends, so a crash leaves none. Dry runs do not write one. Turn logs off with `cleansync config set keep_sync_logs false`.

### Copy Limits

`copy_concurrency` sets how many files are copied at once on one drive. `auto` uses 4 when both drives are SSDs, and 1 for hard disks and drives that do not report their type. Many USB adapters do not.

A number for the run (`--copy-concurrency`) comes first, then the profile, then `config set`. A profile on `auto` follows `config set`. Use `--copy-concurrency auto` to ignore both for one run.

### Live Progress

The CLI does not report live progress. `apply` and `sync` print one result when the run ends. `--jsonl` puts that result on one line and does not stream updates.

`jobs status` and `history show` read the saved record, so `progress` is always `null`. A running job lives in another process. Its saved record shows `running`, and its counts stay at 0 until the run ends.

The MCP server reports live progress for the jobs it runs. See [Live Progress](mcp-guide.md#live-progress) in the MCP guide for the fields.

## External Scheduling

CleanSync intentionally has no built-in daemon, tray watcher, or scheduler. Use your OS scheduler to invoke the portable executable once per run in the foreground with stdin closed.

### Windows Task Scheduler
- **Program/script:** `D:\Tools\CleanSync\cleansync.exe`
- **Arguments:** `sync --profile "Projects" --non-interactive --json`
- **Start in:** Any directory (portable state resolves beside `cleansync.exe`).

### Linux `systemd` Timer / Service
```ini
[Service]
Type=oneshot
ExecStart=/opt/cleansync/cleansync sync --profile "Projects" --non-interactive --json
StandardInput=null
```

### Cron (Linux / macOS)
```cron
0 2 * * * /opt/cleansync/cleansync sync --profile "Projects" --non-interactive --json </dev/null >>/var/log/cleansync-cron.jsonl 2>>/var/log/cleansync-cron.err
```

### Unattended Safety Guarantees
- **Closed stdin:** Works cleanly when stdin is `/dev/null` or `NUL`.
- **Foreground exit:** Flushes the final JSON payload and exits; leaves no detached child processes.
- **Unapproved deletions:** `sync --non-interactive` never infers approval and fails with exit code `7` (`safety_check_failed`) without modifying files.
- **No Recycle Bin:** Removable and network drives normally have none. `plan` warns, and `apply` and `sync` fail with exit code `7` before changing any file. Skip the deletions or create a new plan with `--deletion-policy permanent`.
- **Offline drives:** Missing sources fail with exit code `4` (`path_unavailable`) without creating destinations or deleting files.
- **Overlapping runs:** Concurrent writers targeting overlapping roots fail with exit code `7` (`safety_check_failed`).
