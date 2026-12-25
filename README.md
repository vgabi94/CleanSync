# CleanSync

[![CI status](https://github.com/vgabi94/CleanSync/actions/workflows/ci.yml/badge.svg)](https://github.com/vgabi94/CleanSync/actions/workflows/ci.yml)
[![Release](https://img.shields.io/github/v/release/vgabi94/CleanSync?label=release)](https://github.com/vgabi94/CleanSync/releases)
[![License: GPL-3.0-or-later](https://img.shields.io/badge/license-GPL--3.0--or--later-blue)](LICENSE)
[![Windows, macOS and Linux](https://img.shields.io/badge/platform-Windows%20%7C%20macOS%20%7C%20Linux-555555)](#build-and-run)

**CleanSync** compares and synchronizes folders, respects `.gitignore` by
default and shows you which files will change before you sync.

CleanSync is two portable Rust executables: `cleansync`, a native desktop app
(`egui`), and `cleansync-cli`, a headless CLI (`clap`) for scripts with an MCP
stdio server (`rmcp`) for AI agents. Both use the same sync engine and filter
rules. Keep them in the same folder to share profiles, settings and history.

- **Guides:** [Agent Guide (`AGENTS.md`)](AGENTS.md) · [CLI & Scheduling Guide](docs/cli-guide.md) · [MCP Server Guide](docs/mcp-guide.md) · [Test Index](docs/testing.md)
- **Schemas:** [`schemas/cli-v1.json`](schemas/cli-v1.json) and all 15 MCP tool definitions in [`schemas/`](schemas/).

---

## Screenshots

<p align="center">
  <a href="docs/screenshots/review.png"><img src="docs/screenshots/review.png" alt="Mirror preview showing nested folders, new files, updates and two proposed deletions" width="880" /></a>
</p>

| All files in dark mode | Ignored files and matching rules |
| :---: | :---: |
| <a href="docs/screenshots/all-files.png"><img src="docs/screenshots/all-files.png" alt="Compact comparison with matching files and proposed actions" width="420" /></a> | <a href="docs/screenshots/ignored.png"><img src="docs/screenshots/ignored.png" alt="Ignored entries with the matching pattern and its source" width="420" /></a> |

| Profile filters | Comparison methods |
| :---: | :---: |
| <a href="docs/screenshots/filters.png"><img src="docs/screenshots/filters.png" alt="Nested Git rules and extra exclusions for a project backup" width="420" /></a> | <a href="docs/screenshots/comparison.png"><img src="docs/screenshots/comparison.png" alt="Choose modification time and size, size only, content hash or byte comparison" width="420" /></a> |

---

## Build and run

Use stable Rust with Cargo and a native linker for the host OS. On Windows,
use the MSVC Rust toolchain with the Visual Studio C++ build tools and Windows
SDK. On macOS, install the Xcode command line tools. On Linux, install the
system C build tools.

Run these commands from the repository root.

```sh
rustup component add rustfmt clippy
cargo build --locked --workspace
cargo run --locked --bin cleansync
cargo run --locked --bin cleansync-cli -- --help
cargo build --locked --workspace --release
```

The desktop app is `target/release/cleansync` and the CLI is
`target/release/cleansync-cli`, both with `.exe` on Windows. Cargo also generates
intermediate libraries, dependency metadata and platform-specific debug files.

## CLI and agent discovery

Run these commands with `cleansync-cli` on your path.

```sh
cleansync-cli version --json
cleansync-cli schema
cleansync-cli doctor --non-interactive --jsonl
cleansync-cli mcp serve
```

- `version` and `--version` report the application version.
- `schema` prints the [JSON Schema for CLI results](schemas/cli-v1.json).
  With either machine format, the result contains this document in `schema`.
  Help, version and schema work without opening portable storage.
- `doctor` exercises the normal portable startup path. It can create or
  migrate settings and open the startup log. Machine output includes the OS,
  architecture, absolute data directory, settings version, update preference
  and MCP capabilities. It never scans a sync folder or contacts GitHub.

Use **one** of `--json` or `--jsonl` before or after a CLI command.
The first prints a single formatted result. The second prints one compact
JSON record per line. Each current command has one final result. Both
formats include `schema_version`, `kind`, `success`, `warnings` and `errors`.
On failure, read `errors[0].code` and the process exit status. Messages
are for people and can change. Machine results go to stdout. Plain text
errors and separate diagnostics go to stderr.

`--quiet` suppresses normal text output and preserves machine results.
`--no-color` is accepted and output is already plain by default.
`--non-interactive` requires a command and grants no permissions.

| Exit | Identifier | Exit | Identifier |
|---|---|---|---|
| 0 | `success` | 6 | `partial_completion` |
| 1 | `unexpected` | 7 | `safety_check_failed` |
| 2 | `invalid_arguments` | 8 | `cancelled` |
| 3 | `permission_denied` | 9 | `verification_failed` |
| 4 | `path_unavailable` | 10 | `stale_plan` |
| 5 | `conflict` | | |

The schema includes this mapping in `x-cleansync-exit-codes`. Codes for
comparison and transfer outcomes are reserved for later commands.

## Scan and explain from the command line

```sh
cleansync-cli scan ./source --json
cleansync-cli scan ./source --limit 50 --json
cleansync-cli scan ./source --no-gitignore --include "*.rs" --exclude "generated/" --json
cleansync-cli scan --profile ./projects.toml --exclude-pair 1276fb05-7834-45e6-bd5b-e628337ba801 --json
cleansync-cli explain ./source/node_modules/package.json
cleansync-cli explain --root ./source node_modules/package.json --json
```

- `scan` defaults to a summary. `--summary` makes this explicit.
  `entries_seen` counts observations on each side. `total_rows` counts
  relative paths per pair. A protected selection reports `root_exclusion`.
  Ignored directories appear once, with their descendants pruned.
- Use `--limit 1` through `--limit 200` for sorted rows. Pass the returned
  `next_cursor` to `--cursor` with a limit and the same inputs to continue.
  Each page rescans the folders. A change to the visible inventory invalidates
  the cursor. Restart from the beginning in that case. The compact JSON
  `result` has a 128 KiB budget before transport formatting. Pages can end
  early and an oversized single result fails explicitly.
- A single path uses the `left` field. The pair ID and `right` are null.
  `--profile` reads a TOML file and resolves relative pairs beside that
  file. Repeat `--exclude-pair` to skip pairs for one run. Profile results
  retain the configured pair IDs, order and both sides.
- `explain` checks a single path under a folder. Pass `--root` with the
  same folder used for a single-folder scan to match its rule scope.
  The default is the working directory for paths inside it and the parent
  directory for other absolute paths. Missing final components count as files
  unless you pass `--directory`. A matching exclusion reports its pattern,
  source and line. An ignored parent can explain a missing child.
- Use `--gitignore` or `--no-gitignore` to override the preference for
  one request. Repeat `--include` and `--exclude` to append ordered patterns.
  Quote globs to prevent shell expansion. These options leave settings and
  profiles unchanged.
- Use Ctrl+C or `--timeout SECONDS` for cooperative cancellation (exit 8).
  Zero cancels immediately. An in-progress filesystem call can take time to
  return. An incomplete listing fails with exit 6. Neither case returns
  a successful inventory.

## Compare and verify from the command line

```sh
cleansync-cli compare ./source ./backup --summary --json
cleansync-cli compare ./source ./backup --method blake3 --filter differences --limit 50 --json
cleansync-cli compare --profile ./projects.toml --exclude-pair 1276fb05-7834-45e6-bd5b-e628337ba801 --json
cleansync-cli verify ./source ./backup --json
cleansync-cli verify ./source ./backup --method byte-by-byte --limit 50 --json
cleansync-cli verify --profile ./projects.toml --json
```

- `compare` takes either two folders (`LEFT RIGHT`) or `--profile FILE` with
  optional `--exclude-pair UUID`. It defaults to a compact summary (`entries: []`)
  with combined and per-pair `counts` (`source_only`, `destination_only`,
  `changed`, `identical`, `protected`, `ambiguous`). A successful comparison
  exits with code `0` even when differences are found.
- Use `--method` (`time-and-size`, `size-only`, `blake3`, `byte-by-byte`;
  underscore aliases accepted) to override the profile or default `time_and_size`
  method. Use `--filter` (`differences`, `source-only`, `destination-only`,
  `changed`, `identical`, `protected`, `ambiguous`) with `--limit 1` through
  `--limit 200` and `--cursor` to page through sorted results within the
  128 KiB JSON budget. Cursors rescan and invalidate on content, timestamp,
  filter or method changes.
- `verify` checks content integrity using `blake3` (default) or `byte-by-byte`,
  even if a TOML profile configures metadata-only comparison. Protected paths
  do not fail verification. When all included paths match and every non-protected
  destination exists, `verify` returns `verified: true` with exit code `0`.
  Mismatched contents, missing destinations or conflicts return `verified: false`
  with exit code `9` (`verification_failed`), preserving the structured `result`
  so callers can inspect or paginate mismatched entries with `--limit` and `--cursor`.

## Portable startup

Launch `cleansync` to open the desktop window. The desktop uses egui with
OpenGL and needs a graphical session. `cleansync-cli` never opens a window and
runs without graphics libraries. **Install and restart** in the desktop app
updates both executables together. It waits for syncs to finish, then stops
`cleansync-cli` commands and MCP servers running from the same folder.

By default, the desktop, doctor, scan, explain and MCP server use `.usrdata` beside the executables,
regardless of the current directory. For read-only installations, supply
`--data-dir` with an absolute path to a writable folder. CleanSync stops
if it cannot initialize storage in the chosen location.

For example, set the command in an MCP client to the absolute path of
`cleansync-cli` and supply these arguments, replacing the data path as needed.

```json
["mcp", "serve", "--data-dir", "D:\\CleanSync Data"]
```

MCP reserves stdout for JSON-RPC and rejects `--json` and `--jsonl`.
After initialization, use `tools/list` to discover all 15 tools (read-only by default; see [docs/mcp-guide.md](docs/mcp-guide.md) for `[mcp]` policy configuration and disconnect behavior).

| Group | Tools |
|---|---|
| Discovery & inspection | [`get_capabilities`](schemas/mcp-get-capabilities-v1.json), [`scan_folder`](schemas/mcp-scan-folder-v1.json), [`compare_folders`](schemas/mcp-compare-folders-v1.json), [`explain_ignore`](schemas/mcp-explain-ignore-v1.json), [`verify_sync`](schemas/mcp-verify-sync-v1.json) |
| Planning | [`create_sync_plan`](schemas/mcp-create-sync-plan-v1.json), [`get_sync_plan`](schemas/mcp-get-sync-plan-v1.json), [`list_changes`](schemas/mcp-list-changes-v1.json) |
| Execution | [`apply_sync_plan`](schemas/mcp-apply-sync-plan-v1.json), [`get_job_status`](schemas/mcp-get-job-status-v1.json), [`cancel_job`](schemas/mcp-cancel-job-v1.json) |
| Profiles & history | [`list_profiles`](schemas/mcp-list-profiles-v1.json), [`get_profile`](schemas/mcp-get-profile-v1.json), [`save_profile`](schemas/mcp-save-profile-v1.json), [`get_sync_history`](schemas/mcp-get-sync-history-v1.json) |

Scan, compare, explain and verify return the same data in MCP `structuredContent`
as in the CLI's `result`. Use absolute paths when the server's working directory
is unknown. Pass `profile` instead of `path` or `left`/`right` for a TOML file.
The optional `exclude_pairs`, `include` and `exclude` fields are arrays.
Each server runs one scan, comparison or verification at a time. A second
concurrent request reports `conflict`. Use `notifications/cancelled` with the
request ID to stop work, or pass a `timeout` in seconds for a structured
`cancelled` error.
Unexpected arguments return `isError` with an `invalid_arguments` code.
Unknown tool names and invalid list cursors return JSON-RPC error `-32602`.
Close stdin to stop the server.
Startup diagnostics go to stderr and normal startup events to
`logs/cleansync.log` under the data directory.

The first launch creates `settings.toml` with schema version 1. Startup update
checks default to enabled. Unversioned or version 0 TOML settings are migrated
under a lock using a same-directory temporary file, preserving explicit
opt-outs and unrelated settings. Invalid or newer settings stop startup and
leave the original file intact. The persistent `settings.lock` file can stay in
place between launches.

## Portable sync profiles

The [two-pair TOML example](fixtures/two-pair-profile.toml) shows the format
used by the shared Rust API. In the desktop app, **Save profile** keeps your
edits for next time once every pair has both folders.

- Use `Profile::from_toml` and `Profile::to_toml` to validate and round-trip
  the ordered `[[folders]]` entries without accessing either drive. Each pair
  needs its own non-nil UUID. `FolderPair::new` creates one. Keep it when
  renaming the profile, reordering pairs or editing a path.
- Omitting settings selects Update, time and size comparison, Git ignore
  rules with parent inheritance, separate Git metadata exclusion, confirmed
  Trash deletion, parallel scanning and automatic copy concurrency. Global
  Git rules, repository-local info excludes and copy verification are opt-in.
  Supply each include or exclude pattern as a separate array entry. Order
  and whitespace are preserved. A fixed copy limit is a positive integer.
- Keep the original profile for saving. Put temporary pair IDs in
  `RunRequest::excluded_pairs` and use the selected copy for that run only.
  `into_selected_profile` validates the selection offline.
  `into_resolved_profile` also checks the filesystem. Pass the absolute
  directory containing the profile as the base for relative paths.

Update and Mirror allow a shared source with independent destinations.
Identical or nested roots that involve a write fail validation, including
destinations inside another pair's source. Two-way and Custom treat both
sides as potential write targets. Windows paths are compared conservatively
without regard to case. Run preparation checks existing paths for aliases
such as junctions. It requires the selected source to exist and checks
missing destinations through their nearest existing parent without creating
anything. These checks do not authorize a transfer. The executor must
recheck the actual volumes, paths and approved operations before writing.

## Ignore rules

The shared Rust API can filter entries during traversal and explain a single
path. For `respect_gitignore`, a temporary run override wins over the profile's
`[filters]` value, then the top-level setting in `settings.toml`, then the
built-in default of `true`. Omitting the profile key preserves inheritance
when saving. Turning Git matching off skips all Git rule files.

The matcher applies these checks in order.

1. Protect `.git` files and directories on both sides, including a selection
   inside `.git`, unless `exclude_git_directory` is false. This setting is
   independent of Git rule matching. The `.gitignore` file itself is eligible
   for sync unless a rule excludes it.
2. Apply Git rules by path, including to tracked files. Within each file the
   last matching line wins. The nearest applicable `.gitignore` wins over
   parent files, then `.git/info/exclude`, then global Git excludes. The
   last two sources are opt-in. Parent inheritance stops at the nearest
   repository root. In plain folders or with `inherit_parent_rules = false`,
   start reading `.gitignore` files at the selected folder. Turn off
   `read_nested_rules` to skip rule files below the selection while retaining
   the selected folder's rules and any inherited patterns.
3. Apply the profile's `exclude` patterns in order. A later `!` can undo an
   earlier extra exclusion. Git protection still applies.
4. If `include` contains patterns, keep only matching files and descendants
   of matching directories. A later `!` subtracts matches. Traverse unmatched
   directories to find included children. An excluded directory stops traversal
   entirely, so a rule for a child cannot reopen it.

Update and Mirror use source rules for both trees, including destination-only
paths. For example, a source rule for `node_modules/` protects that directory
on the destination even when it is missing from the source. Two-way and
Custom protect paths excluded by either side.

Use one Git-style pattern per line in Extra exclusions. Blank lines and
comments still count toward line numbers. Explanations identify the matching
file or profile list, pattern and line. Invalid profile edits leave the old
rules intact. Unreadable or invalid rule files stop matching in that scope.
Matching uses case-insensitive patterns on Windows and macOS and case-sensitive
patterns on Linux. It does not inspect individual volume or repository case
settings.

## Read-only scans

Call `RunRequest::scan` on a background thread. Pass the absolute profile
directory, `settings.filter_options(run_override)`, a job cancellation token
and a short progress callback. Excluded pairs are removed before filesystem
access. The report contains the selected, resolved profile with effective
filter settings. Keep the original profile for saving.

- Parallel scans use up to four workers per scan, limited by available CPU
  parallelism. Set `performance.parallel_scanning = false` for one worker.
  Copy concurrency has no effect on scanning.
- Progress counts observations across both sides. A name present on both
  sides counts twice in progress and forms one result row. Ignored files,
  pruned directories and skipped links have separate counts. Keep callbacks
  short and use the returned result to determine success.
- Each pair retains its UUID and profile order. Rows are sorted by relative
  path. A protected selection has a `root_exclusion`. Symlinks and Windows
  reparse points stop traversal. File and directory conflicts stay on one row.
  Scanning reads metadata and filter rules, leaves hashes unset and never
  creates a missing destination.
- Cancellation discards the result. A changed root availability check can
  also fail the scan. A partial report preserves errors for review. An
  incomplete listing leaves unobserved names `Unknown`. Use
  `ScanReport::require_complete()` before destructive planning. Only a
  successful check yields a `CompleteScan`. Protected paths still require
  preservation, and all writes require separate approval and revalidation.

## Compare a scan in Rust

Set `profile.comparison` before scanning. On a worker thread, pass the result
of `RunRequest::scan` to `scan.compare(options, &cancel, on_progress)`.
The [comparison tests](crates/cleansync-api/tests/comparison.rs) show the API
with real temporary folders.

| Method | When two files count as identical |
|---|---|
| `TimeAndSize` (default) | Same size and modification time at the selected precision |
| `SizeOnly` | Same size, even if the contents differ |
| `Blake3` | Same size and matching BLAKE3 hashes |
| `ByteByByte` | Same size and matching bytes through the last block |

The metadata methods do no payload reads. Both content methods skip files of
different sizes. They use two reusable buffers of up to 256 KiB each. Byte
comparison stops on the first differing block. Hash comparison records both
digests in the returned file states after successful reads.

- Set `CompareOptions::timestamp_precision_ns` by pair ID when the coarser
  resolution of the two filesystems is known. Times are compared in ticks
  aligned to the Unix epoch. The default compares exact recorded nanoseconds.
  CleanSync does not probe volumes or guess precision. A missing timestamp on
  equal-size files makes time-and-size comparison ambiguous.
- `ComparisonReport::rows()` yields each scan entry and its classification.
  `pairs()` preserves the selected pair order, IDs, root exclusions and errors.
  Directory rows compare the directory itself. Children have separate results.
  A changed file with `newer: None` has no proven timestamp ordering.
- Names that collide under Unicode NFC normalization and case folding require
  review on every platform, including case-sensitive volumes. Descendants
  of colliding directories also require review. File/folder mismatches stay
  on one row. Ignored paths and skipped links remain protected.
- A changed or unreadable file during content comparison invalidates
  `report.scan().require_complete()`. Other rows remain available for review.
  Cancellation discards the result. Comparisons are observations of a live
  filesystem. Future sync plans must revalidate before writing.

## Compare folders on the desktop

1. Choose a source and destination using the folder buttons or type their
   paths. Use absolute paths for clarity. Relative paths in a session profile
   resolve against the portable data directory. **Edit profile** lets you name
   the profile, add more pairs and remove them.
2. Select **Filters** to adjust Git rules or enter extra exclusions.
   Expand **Only sync these** to list include patterns and skip everything
   else. **Apply filters** reports invalid patterns by line.
   **Cancel** discards dialog edits.
3. Select the comparison method button beside **Filters** (`Time and size` by
   default) to choose between size and modification time, file size only,
   BLAKE3 content hash and byte-by-byte comparison. Symbolic links and
   junctions remain skipped.
4. Check **Exclude** beside any pair to skip it for this run. Exclusions
   stay in effect during review. Switching profiles, cancelling a scan or
   ending a failed run resets the checkboxes.
5. Click **Compare**. You can pause, resume or cancel while scanning and
   comparing. **Changes**, **All files**, **Conflicts** and **Ignored**
   preserve the comparison and totals when you switch tabs. Multiple included
   pairs are grouped with per-pair and combined counts. Folders expand and
   collapse identically across both columns and tabs. Sort by column header,
   search paths with Ctrl/Cmd+F (Esc clears), or filter by action without
   re-running the comparison. Select a conflict's **Resolve** button or an
   ignored row for details.
6. Editing paths, mode, comparison method, selection or filters clears the
   previous comparison. Compare again before choosing **Synchronize**.

When several identical files move together, **Mirror** uses the source paths
to decide which copies to create and which old destination paths to delete.
Review those deletions before approving. **Two-way** and **Custom** show
ambiguous moves in **Conflicts** during comparison and leave unresolved paths
untouched.

## Desktop layout

- Resize the window below 996 logical points at the default sidebar width.
  The menu beside the profile name opens the profile drawer.
- Drag the sidebar edge, the handle below the pairs, or the divider to the
  left of the Action heading. On exit, CleanSync saves the window size,
  panel sizes, manual collapse and column split in portable settings.
  The window reopens centered. Session profiles, paths, exclusions and
  theme overrides are temporary.
- Use **Home**, **End**, **ArrowUp**, **ArrowDown**, **ArrowLeft** and
  **ArrowRight** to navigate rows and expand or collapse shared folder trees.

## Desktop assets

The desktop follows the system theme by default. Choose Light or Dark in
**Settings → Appearance** to override it. The executable carries its fonts, notices
and window icon. No assets directory or installed fonts are required at runtime.

- [IBM Plex Sans](https://github.com/IBM/plex) Regular and Bold use the
  [SIL Open Font License 1.1](assets/fonts/IBM-Plex-OFL.txt).
- [Droid Sans Fallback Full](https://android.googlesource.com/platform/frameworks/base/+/android-14.0.0_r1/data/fonts/)
  supplies additional glyphs for Chinese and Japanese filenames under the
  [Apache 2.0 license](assets/fonts/Droid-NOTICE.txt). Glyph coverage is partial.
  Open **About** in the app to read both font notices.
- The [icon master](assets/icon/cleansync.svg) comes from the approved
  384-point FigCraft artwork. The desktop uses its [256-pixel PNG](assets/icon/cleansync.png).
  Native Windows builds also embed a [multi-size ICO](assets/icon/cleansync.ico)
  with 16, 24, 32, 48, 64, 96, 128 and 256 pixel renders.

## Build profiles

Development and test builds keep line numbers for workspace code, omit debug
info for dependencies and disable incremental compilation to save disk space.
Cargo still reuses unchanged dependencies. For faster rebuilds during a long
editing session, set `CARGO_INCREMENTAL=1` in your shell. Release builds use
thin LTO and strip symbols.

## Verify changes

```sh
cargo fmt --all --check
cargo clippy --locked --workspace --all-targets -- -D warnings
cargo test --locked --workspace
cargo build --locked --workspace --release
cargo run --locked --release --bin cleansync -- --version
cargo run --locked --release --bin cleansync-cli -- --version
```

The [CI workflow](.github/workflows/ci.yml) runs these checks on Windows,
Linux and macOS. The ignore tests need `git` on PATH to compare results
against Git. CleanSync itself runs without Git installed. CI also checks
the version output of both release executables.

See the [test index](docs/testing.md) for individual scenarios and fixture rules.

## Workspace

| Package | Intended responsibility |
|---|---|
| `cleansync-core` | Filesystem operations, comparison and sync planning |
| `cleansync-api` | Shared commands, job management and results |
| `cleansync-cli` | The `cleansync-cli` binary: commands and MCP startup |
| `cleansync-gui` | The `cleansync` binary: desktop interface |
| `cleansync-mcp` | Agent tools and stdio transport |

The [shared API](crates/cleansync-api/src/lib.rs) exposes the core types for
profiles, scan results, plan previews, errors and cancellation, along with
run selections, progress and portable startup. The build and tests run
without the local design files.

The [two-pair fixture](fixtures/two-pair-plan.json) shows how a pair UUID and
a relative path identify each item. Keep the UUID when editing or reordering
pairs. Temporary exclusions belong to the run request. A missing entry means
confirmed absence. Excluded, unreadable and unknown entries stay distinct.
The preview describes proposed actions only. It carries no execution authority.

Relative paths currently use slash-separated UTF-8. Conversion rejects
unsupported names, including non-UTF-8 names and literal backslashes on Unix,
to avoid conflating different files. The scanner reports these errors and
marks coverage incomplete.

## Development note

AI coding agents implemented the codebase under human direction. The project
author owns the product design, specification, review and verification.
