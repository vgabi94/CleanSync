# CleanSync project plan

**Status** V3 transfer progress ([N38–N41](#v3-transfer-progress-tasks)) is implemented and checked on Windows x64. All tests and release builds also pass in CI on Linux x86_64 and macOS aarch64 ([CI run](https://github.com/vgabi94/CleanSync/actions/runs/51805247272)). The desktop app has not been opened by hand on either.

CleanSync is a Rust desktop utility for comparing and synchronizing folders, inspired by [FreeFileSync](https://freefilesync.org/). It respects .gitignore by default and lets users disable filtering. Humans and AI agents can use the same engine through the desktop app, CLI and MCP server.

| Design review | [Editable FigCraft file](CleanSync.figcraft) and frame exports |
|---|---|
| Main view | [Mirror](review.png) · [Compact](compact.png) · [02 Edit profile](dialog2.png) · [04 Sync methods](sync-methods.png) · [26 Update](update-mode.png) · [27 Collapsed](collapsed-tree.png) |
| Ignore rules | [22 Ignored](review-ignored.png) · [28 Bypass once](bypass-once.png) · [29 Save bypass](bypass-save.png) · [30 Saved bypasses](filters-bypasses.png) |
| Transfer progress | [09 / 35 Copying](transfer.png) · [36 Deleting](transfer-deleting.png) · [37 Finalizing](transfer-finalizing.png) · [38 Completed](transfer-complete.png) · [39 Paused](transfer-paused.png) · [40 Compact](transfer-compact.png) |
| Activity and reports | [11 Complete](report-complete.png) · [31 Full path](activity-tooltip.png) · [32 Warnings](report-warnings.png) · [33 Errors and warnings](report-issues.png) |
| Licensing | [34 About](about.png) · [GPL text](../LICENSE) |

## 1. Priorities and scope

1. Preserve user data, especially after failures and interrupted operations.
2. Keep the UI responsive during large scans, comparisons and transfers.
3. Make operations easy to preview, understand and automate.
4. Keep idle CPU and memory usage low.
5. Provide a clean, compact interface with minimal animation.

Ship two self-contained executables per supported OS and architecture (Windows, Linux, macOS): `cleansync` for the desktop app and `cleansync-cli` for commands and MCP. They work from the same folder and are updated together. Accept filesystem paths exposed by the OS. A mounted share or external disk needs no special source type. Direct cloud and FTP clients are out of scope.

### Implementation instructions for agents

Read this plan and inspect [CleanSync.figcraft](CleanSync.figcraft) before UI work. Both are tracked in Git. Keep private captures under the ignored `spec/verification/` directory. Follow the task dependencies in section 13. Keep each change testable and record acceptance evidence. Use temporary test trees only. Run the checks in [AGENTS.md](../AGENTS.md). Report platform gaps and benchmark results. Do not mark a milestone complete based on a single OS run.

## 2. Architecture

Build the desktop app and the CLI as separate binaries over the shared API, with MCP as a library used by the CLI. The CLI is a console program without graphics dependencies, so shells wait for it and get its output and exit code. Embed assets and bundle SQLite. Keep settings, profiles, logs, Two-way baselines and history in `.usrdata` beside the executable by default. Store plans, approvals, locks and temporary metadata in the sibling `.cache` folder. Enable [automatic cleanup](../docs/cli-guide.md#cache-cleanup) by default and let users disable it in Settings or the CLI. Allow --data-dir for read-only locations. Never silently redirect to OS profile folders. Test launch from a different working directory, GUI startup without a stray console, CLI redirection and MCP pipes on each OS.

GUI (egui), CLI (clap) and MCP (rmcp) share the application API and Rust core. All interfaces use the same validation, filtering, planning and execution logic. CLI and MCP work without a running GUI. The MCP server calls the Rust API directly. CleanSync has no built-in scheduler, folder watcher, tray process or resident service. Closing the desktop app exits after handling active work.

### Proposed Cargo workspace

| Crate | Responsibility |
|---|---|
| cleansync-core | Traversal, filtering, comparison, planning, file operations, verification and sync history |
| cleansync-api | Shared request and response types, job coordination, permissions and error codes |
| cleansync-gui | Desktop application, tables, dialogs, themes and progress |
| cleansync-cli | Command parsing, output formatting and MCP entry point |
| cleansync-mcp | MCP tools, schemas, transport and access policy |

Keep documentation in docs/, machine-readable contracts in schemas/, test data in fixtures/ and performance scenarios in benchmarks/. Include README.md, AGENTS.md and an agent usage guide.

### Proposed dependencies

| Area | Rust libraries |
|---|---|
| Desktop UI | egui, eframe |
| CLI and MCP | clap, [rmcp](https://github.com/modelcontextprotocol/rust-sdk) |
| Traversal and filtering | ignore, walkdir where needed |
| Bounded parallel work and events | rayon, crossbeam-channel |
| Content comparison | blake3 |
| Persistent state | rusqlite |
| Serialization and profiles | serde, serde_json, toml |
| Logging and errors | tracing, thiserror, anyhow |

## 3. Desktop experience

The main workflow is to choose a profile with one or more folder pairs, compare all included pairs, inspect proposed changes, adjust individual actions, synchronize and review the report. Comparison never modifies either folder.

- Use the editable FigCraft frames as references. Embed IBM Plex Sans Regular and Bold with its license. Test fallback glyphs for international paths. Use functional checkbox, radio, dropdown and folder picker widgets and vector icons with accessible names. Never simulate controls with text characters.
- Size dialogs to content. Start at 444 logical pixels for standard dialogs and 588 for the pairs editor, with 24 px side padding. Center button text, size each button to its label plus horizontal padding, and right-align the action group. Align values to the right edge. Allow scrolling on small displays. Compare rendered screenshots at 100%, 150% and 200% scale.
- Frame 02 edits multiple source and destination rows in one profile. Support adding, removing and browsing pairs. Say whether Save profile keeps the changes, because a pair without both folders is not written to disk. Show pair count and group changes by pair with per-pair and combined totals. Keep the Settings cog in the sidebar, with a History button and clock icon directly above it. Directly below it, add an About button with a circled information icon. Show version and license information on activation.
- List every pair inline in the main view. Use compact 28 px path fields, browse icons and a left-hand Exclude checkbox per row. Allow resizing and scrolling for long lists. Show the included count and dim excluded pairs while keeping the checkbox usable.
- Exclude is temporary and unchecked by default. Omit checked pairs from scanning, planning, totals, execution and sync-state updates. Changing the selection invalidates the current preview and approval. Disable Compare and Synchronize if all pairs are excluded. Freeze the selection during execution.
- Preserve exclusions through comparison and review. Reset after the run ends or the user switches profiles. Never save these choices in a profile or carry them into separate CLI or MCP runs. Test that an excluded offline pair is never accessed and the next run includes it by default.
- Use system light/dark preferences, neutral backgrounds, a blue accent, readable typography and crisp icons.
- Provide resizable panels, sortable columns, search, keyboard shortcuts, native folder dialogs, drag-and-drop and high-DPI support.
- Use icon-only row actions. Show a green plus for create, blue pencil for update, red trash can for delete, orange warning for conflicts and gray for unchanged or ignored. Provide accessible names stating the operation, affected side and actual deletion method. Rows show no tooltips in any tab. Keep direction in the mode button for Mirror. For mixed directions, disambiguate each row with a directional badge.
- Show progress, throughput, ETA, pause, cancellation and a final report with actionable errors.
- Virtualize rows and run scanning, sorting, hashing and file transfers off the UI thread.

### Review controls and profile editing

- On every desktop and compact tab, **Edit profile** opens frame 02 with the selected profile name and all folder pairs. Preserve unsaved edits until Save or Cancel. Keep the included-pair count beside the link.
- In the mode button and [frame 04](sync-methods.png), use a file with a plus for [Update](update-mode.png), a right arrow for Mirror and opposing arrows for Two-way. Keep the dropdown chevron separate and retain the mode name and button width. Update copies new or changed files and keeps destination extras. Row actions retain the pencil for replacements.
- Order the controls below the pairs as **Filters**, **Time and size** (or the current comparison method), **Expand All**, **Collapse All**. Use outward and inward chevrons with text, focus states and accessible names. Keep the group together when wrapping. At narrow widths collapse the two tree buttons to labeled tooltips and icons before wrapping. Keep the click targets usable.
- **Expand All** opens every level of the current comparison tree across included pairs. **Collapse All** returns to top-level folders and files as in [frame 27](collapsed-tree.png). Keep pair headers visible. Share folder state between both columns, Changes and All files. Keep search and action filters, highlight and scroll anchor where possible. Move focus to the nearest visible ancestor when a selected row disappears. Disable both on flat tabs and when there are no folders.
- Use the comparison already in memory. An expand/collapse operation must preserve approvals, totals and selected actions, avoid filesystem reads and keep row rendering virtualized. Rebuild large indexes off the UI thread and discard stale results after a newer action or comparison.

### Comparison tabs

Use four individually focusable tabs with count badges, a tinted selected background and an underline. The main view and frame 19 open on Changes. Frames 20–22 show the other tabs at desktop width and 23–25 show them at compact width. Changing tabs only changes visibility. Preserve the comparison, approvals, plan totals and per-tab scroll position. Never rescan or apply operations just because a tab changed.

- **Changes** lists the eight planned actions in the example. Exclude unresolved conflicts from the action total.
- **All files** includes eight changes, four identical entries with a gray equals icon and two conflicts. Count compared paths once across the pair. Structural folder rows and ignored paths do not inflate this count.
- **Conflicts** shows the problem, source and destination types and a Resolve action per path. The mock illustrates both directions of a file/folder collision. Protect unresolved paths and descendants. Show an empty state for zero conflicts.
- **Ignored** lists six excluded paths with the matching rule and its origin. Show **Bypass rule** on eligible files in [desktop](review-ignored.png) and [compact](compact-ignored.png) layouts. Activating a row opens its explanation and any applicable bypass controls. A pruned directory counts once and opens [frame 07](ignored-folder.png). Do not enumerate its contents to populate the badge.

### Profile sidebar and last run log

Use the main frame and frame 19A (the compact profile drawer). Keep the column headers fixed above a scrollable list. Pin History, Settings and About below it. Each row presents the profile name, right-aligned Last sync value and a centered Log icon. Truncate long names first and expose the full name on focus or hover.

- **Last sync** uses short durations such as 12 min or 2 days without a trailing word. It shows elapsed time since the last completed synchronization, including completed runs with warnings or errors. A completed sync with no changes counts. Compare, verify, dry runs, cancelled attempts and failures before synchronization completes do not advance this timestamp.
- Store UTC completion times. Compare unrounded elapsed time against 168 hours. At exactly seven days keep the usual text color. Only after seven days render the age bold red, even on a selected row. Expose the local date and time and overdue state on focus or hover. Refresh while open and after sleep without scanning the filesystem.
- **Log** shows the most recent sync attempt with a final report. Use a green circle with a white check for success, an amber triangle with an exclamation mark for warnings, and a red circle with a white cross for errors. Errors take precedence over warnings. Use a neutral stopped symbol for cancellation without errors. A failed attempt can update Log without changing Last sync. Show Never and a neutral dash when there is no history.
- Keep a readable log for each run under `logs/runs`, on by default and controlled in Settings. List every item created, updated, recycled, deleted, skipped, failed or left undone. Link it from the report with **Open log**. Show the local start time of each run in History.
- Provide accessible names and tooltips with outcome, time and counts. Activating a log opens that run's report through history. Do not select or run a different profile. Keep the two columns independent. An old successful run still has a green check.
- Persist the profile ID, run ID, outcome, timestamps and counts in local SQLite history for GUI, CLI and MCP profile runs. Keep reporting separate from two-way sync baselines. Refresh from committed results, including external runs and restarts. Profile renames retain history. Duplicates start with no history.

**Mock examples and tests**

| Profile | Last sync | Log |
|---|---|---|
| Project backup | 12 min | Success |
| Documents | 2 days | Warning |
| Photos | 4 days | Error |
| Work | Exactly 7 days, normal | Success |
| Archive | 9 days, red | Success |
| Music | 14 days, red | Warning |
| Video | 21 days, red | Error |
| Local export | Never | No log |

Use a controlled clock to test one second before, at and one second after the threshold, including a daylight saving transition. Verify that a newer clean run clears the old warning or error, and that dry runs leave both columns untouched.

### Transfer monitor (frames 09, 31 and 35–40)

Use **Synchronizing {profile name}** as the title. Remove the source, direction arrow and destination from the header for every profile, including single-pair runs. Directly below the title, show **Copying**, **Deleting** and **Finalizing** in execution order. Omit empty phases. Use a check for finished phases, a filled marker and bold label for the current phase and an outline for pending phases. Keep verification visible as current work when it runs.

**Overall progress** counts processed entries across all included pairs. Freeze the denominator at the approved plan’s create, update and delete actions, including directories. Count each action once on confirmed success, failure or skip. Exclude retries, unchanged entries and pre-existing plan exclusions. Keep skipped and error totals visible. Byte totals and individual file bars show progress within large copies.

Round the processed fraction to the nearest percent and cap both the displayed number and the overall bar at 99% while work is pending. A run with no actions goes straight to its result. Only show 100% once all actions have outcomes and finalization succeeds. Send interrupted, cancelled and failed runs to the appropriate interruption or report view without a green success state.

| Phase | What the user sees |
|---|---|
| [Copying](transfer.png) | Show copied bytes, MB/s, completed files/s, copy ETA and elapsed time. Plot aggregate MB/s. Below the chart show each active file once with relative path, speed, percent and bar. Reserve the row area and scroll overflow so the footer stays fixed. |
| [Deleting](transfer-deleting.png) | Keep the copied byte total. Switch the chart to entries/s and show deletion rate, successful removal count, deletion ETA and elapsed time. Replace the active file rows with the current relative path, actual removal method, processed deletion count and phase bar. Distinguish recycling from permanent deletion. |
| [Finalizing](transfer-finalizing.png) | Replace the chart and ETA with the operation summary, elapsed time and the actual current step, such as saving history or updating the two-way baseline. Retire Cancel and Pause once cancellation is no longer possible. |
| [Completed](transfer-complete.png) | On clean completion show the final totals and transition directly to frame 11. Never add a delay to display this frame. Route warnings and errors to frames 32 and 33. |

For example, the mock has 1,950 copy actions and 1,050 deletions. After 1,284 copies the overall bar reads 43%. After all copies and 714 deletions it reads 89%, with 336 entries remaining. All 10 GB have already been copied at that point. These figures are illustrative.

- Use a monotonic clock, one-second samples and a bounded 60-second chart with a zero baseline, time ticks and a latest sample marker. Reset samples on a unit change. Show numeric values independently of the chart. Estimate the current phase from remaining work and smoothed active throughput. Use entry rate for deletions. For copying, fit a cost per file and a cost per byte to the last two minutes, so a run of small files does not make the remaining large files look slow, or the reverse. Show **Estimating** when evidence is insufficient. During a stall plot zero, suppress stale estimates and retain the current operation.
- Keep **Recent activity** on the right throughout the run. Show outcomes as they happen, newest first, with local time including seconds, action and filename. Include recycled, permanently deleted, failed and skipped entries. Preserve frame 31 tooltips. Bound the activity list independently of the full report. Pin Cancel and Pause or Resume below it. Keep remaining, skipped and error counts in the left footer.
- Acknowledge [Paused](transfer-paused.png) at a safe boundary. Freeze active elapsed time, chart and counts, suppress ETA and expose Resume. Exclude paused time from rate calculations. Keep cancellation reachable while paused.
- Center the 1060 × 526 logical-point dialog at 1120 × 660. At [760 × 560](transfer-compact.png), allow 16-point margins, a 440-point left pane and a 288-point right pane. Reduce ticks and truncate long names with accessible full text. Preserve both footers, controls and phase labels. Clamp to smaller work areas and scroll the body as needed.

### Activity paths and final reports

- Keep large deletion, empty source and permanent deletion prompts in plan review and dry runs. Exclude these prompts from completed run warnings, including when reading older reports. Recycling many items successfully must never turn a clean result into a warning in the report, History or sidebar. When a permanent deletion actually occurred, retain a past-tense warning that it bypassed the Recycle Bin or Trash. Preserve actual failures, skipped conflicts and metadata warnings.
- Say an item was recycled only when Windows confirms it reached the Recycle Bin. Removable and network drives normally have none, so frame 01 disables Synchronize, explains why and links to the deletion settings. The CLI and MCP add the same reason to the plan warnings and refuse to apply it before any file changes. If Windows still deletes an item permanently, report that as an error and stop further deletions for the pair. Older reports without confirmation say the items were removed but not verified as recycled.
- In [frame 11](report-complete.png), show created and updated counts, transferred bytes and duration. Report confirmed removals below the summary in the past tense. For example, “1,050 items were moved to the Recycle Bin.” Report permanent deletions separately. Omit zero counts and never infer successful removals from the approved plan, even when a run ends early.
- In [frame 31](activity-tooltip.png), hovering or focusing any **File** cell in Recent activity shows the full absolute path, even when the filename fits. Use the actual affected side for that operation, including reverse copies, deletions and failed writes. Resolve the pair and side from the run snapshot. Keep the path available after a delete or disconnect. Wrap long paths within the viewport, include the failure reason when present and expose the same information to assistive technology.
- Keep frame 10 for interrupted transfers and frame 11 for clean completion. After handling interruptions, show the final Report. [Frame 32](report-warnings.png) shows a completed copy with a warning. [Frame 33](report-issues.png) shows a failed update and a successful copy with a warning. Errors take precedence in the heading and sidebar icon. Preserve cancellation as a separate outcome with any recorded issues still visible.
- Include counts by severity and a scrollable **Files needing attention** list. Show errors first, then warnings. Each entry has a severity icon and label, operation, affected path, explanation and recovery advice when known. Distinguish a failed transfer from a completed copy with a metadata warning. Only claim the original is intact when the executor confirms it. Use a separate run-level section for issues without a file. Show counts from final outcomes and avoid double counting retries.
- Save structured issue data with the run, including pair ID, relative path, side, operation, severity, code and message where known. Retain the original roots or resolved paths. Reopening from History or the sidebar Log must reproduce the report even after profile edits. Read older records with missing fields gracefully. Keep the final issue list independent of the bounded Recent activity buffer. Pin Close and View history outside the scroll area.

### Responsive desktop layout

Treat sizes below as initial design targets in egui logical points. Measure the live content rectangle, font metrics and native scale factor on every layout pass. Use panels, available space, layout rules and virtualized rows. Do not copy absolute layer positions or scale a screenshot. The FigCraft main frame at 1120 x 660 and frame 19 at 760 x 560 are reference states of one window. Frames 15 and 16 are static asset boards.

- **Sidebar.** Start at 288 points, allow dragging between 256 and 380 and manual collapse. Reserve at least 708 points for the workspace. When the sidebar would leave too little room (below 996 points at default width), use frame 19. Its menu opens frame 19A with the same profile columns, History, Settings and About. Restore the preferred sidebar width when space returns. Preserve a manual collapse.
- **Toolbar.** Keep Compare, mode and Synchronize together on the right. Let the title use remaining width. Move the actions to a second line when their measured widths no longer fit. Keep the included-pair count beside Edit profile. Place a left-aligned Filters button with a funnel icon below the pair rows in both layouts. It opens frame 05, which contains Respect .gitignore and Saved bypasses. Omit the checkbox from the main view.
- **Pairs.** Reserve space for Exclude, the direction icon, browse buttons and gaps. Split remaining space equally between source and destination. Below 180 points per field, stack the fields with explicit labels. Keep the checkbox associated with both fields. Cap the resizable pair area so the comparison remains usable. Scroll additional pairs independently.
- **Paths.** In display mode shorten long paths in the middle, retaining the root and final name where possible. Show the complete path on hover and keyboard focus. Editing, copying, accessible names and filesystem operations always use the full path.
- **Toolbar icons.** Keep the three buttons at 130 logical points each. Fit the magnifier, directional Mirror arrow and sync symbol inside the existing buttons, preserving labels and the separate mode chevron. Omit repeated arrows between folder fields for a single profile-wide direction.
- **Compact tree.** Use 26-point rows (25 in compact mode), 15-point indentation per level, folder disclosure chevrons and file icons. Share one expansion state across aligned source and destination trees. Leave missing counterparts blank. Expanding either side updates both without changing plan counts. Virtualize the flattened visible rows. Preserve ancestors during filtering. Keep full paths in accessible names. Cap indentation for deep trees to preserve filenames.
- **Results.** Fill remaining height between controls and the status bar. Keep header and rows aligned under resize, sorting and scrolling. Default both name columns to equal shares after reserving size and action columns. Support draggable column boundaries. Use a single horizontal scroll area when minimum widths cannot fit. Never hide deletion actions.
- **Status and dialogs.** Pin the summary below the scroll area. Wrap or compact secondary statistics before hiding important counts or progress. Center dialogs, clamp to the available work area with 16-point margins, and scroll the body while keeping confirmation and cancellation reachable. Preserve input and focus through resize.
- **Persistence.** Save preferred window bounds, split sizes and column widths in portable settings. Clamp restored bounds to the current monitor. Recompute layout on DPI changes. Keep keyboard navigation and selection stable. Resizing must never restart a scan or change the synchronization plan.

**Resize acceptance tests.** Exercise 760 x 560, 900 x 540, 980 x 560, 996 x 540, 1120 x 660 and 1440 x 900 at 100%, 150% and 200% when the display permits. Drag across the collapse threshold and back with a long profile name, deep Unicode paths, multiple excluded pairs and a running comparison. Check equal path widths within one point, reachable actions, aligned columns and no overlapping controls. Test a dialog taller than the work area. Capture evidence for compact and expanded states. FigCraft constraints demonstrate resizing within each state. Automatic switching, dragging, scrolling, tooltips and persistence require runtime tests.

### Application updates from GitHub Releases

- Frame 13 adds an app-wide Check for updates at startup preference in portable settings. Default to on when unset. Preserve an explicit opt-out across upgrades. Keep Check for updates available manually even when the preference is off. Disable it only during an active check or install. Never check on CLI or MCP launch.
- When enabled, check once after the first GUI paint on a worker with a finite timeout. Avoid blocking the UI. Show frame 17 only for a newer compatible stable release. Up-to-date, offline and rate-limited startup checks stay quiet. Disabling checks suppresses any pending startup prompt.
- When disabled, make no startup update request and show no update dialog. A manual check displays progress, up-to-date status, errors or a newer version inline in Settings. Include release notes and an explicit Install and restart action. Keep manual progress inline when disabled. Manual checks never change the preference.
- Use the official repository configured at build time and the [GitHub latest release endpoint](https://docs.github.com/en/rest/releases/releases#get-the-latest-release). Compare semantic versions, ignoring drafts, prereleases, equal versions and downgrades. Match the exact OS, architecture and packaging target. The mock versions and download size are examples.
- Show installed and offered versions, a GitHub release notes link, Not now and Install and restart. Dismissal leaves the binary untouched. Only download the binary after consent. Download and replace the desktop app and the CLI together. State before consent that running CLI commands and AI connections will be stopped. Show progress and allow cancellation before replacement (frame 18). Defer installation while any instance has active jobs. After verification, stop CLI processes started from the installation folder. Replace nothing if one cannot be stopped. Recheck consent if the target version changes.
- Publish one archive per platform holding both executables, and one `SHA256SUMS.txt` listing every archive, in the same GitHub release. Download only over HTTPS from GitHub hosts. Verify the archive checksum before unpacking, and extract only the two expected executables. Reject a missing or mismatched checksum and an incomplete archive. This trusts the GitHub account that publishes the release. There is no separate signature.
- Stage next to the executable, preserve executable permissions, portable settings, profiles and history, and coordinate exclusive replacement across processes. On Windows use a temporary helper copy that waits for process exit. Restart the GUI only after successful replacement. Restore both previous binaries if either fails to start. Clean up temporary files after a successful launch. No installed service or permanent helper. For read-only locations leave the installation intact and offer the official release page.
- Test with local release fixtures, including disabled startup with zero requests, manual checks with no dialog, offline and rate-limited checks, decline, cancellation, incompatible builds, wrong checksums, locked files, active sync, restart failure and successful upgrades on all supported platforms.

## 4. Git ignore behavior

**An ignored path is protected. Its absence from a scan must never trigger deletion.**

- Enable .gitignore automatically, including outside Git repositories. Allow global, profile and per-run overrides.
- Support nested rules, wildcards, recursive globs, negation, directory-only patterns and anchored paths. Follow [Git pattern semantics](https://git-scm.com/docs/gitignore), including limits on re-including children of excluded directories.
- Inherit applicable parent rules up to the repository root when a subfolder is selected. Make inheritance configurable.
- Read nested .gitignore files by default. Turning off read_nested_rules skips rule files below the selection while keeping rules at the selection and any inherited rules.
- Apply source rules to both sides in Update and Mirror. In Two-way, protect anything ignored by either side.
- Evaluate destination-only paths against source rules before scheduling deletions. Never recursively delete a parent containing protected descendants.
- Recycle a folder as one item only when everything inside is approved for deletion and unchanged. List it again just before the move. Keep it under half the size the user set for that drive's Recycle Bin, because Windows permanently deletes what does not fit. If any check fails or Windows refuses the folder, recycle its entries one by one. Report every entry inside. Never remove a whole folder permanently.
- Synchronize .gitignore itself unless excluded. Exclude .git metadata separately by default.
- Offer global Git excludes and .git/info/exclude as opt-in settings.
- Default to path-based matching even for tracked files. Consider a Git-index-aware option later.
- Explain exclusions with the matching pattern, rule file and line number. Skip excluded trees during normal scans. Expand ignored details on demand.
- Frame 05 uses a multiline Extra exclusions text box. Parse one pattern per line, preserve ordering and spaces, ignore blank lines, report invalid patterns by line number and round-trip the list through TOML, CLI and MCP. Allow additional include and exclude patterns. Label the include list "Only sync these". Define precedence explicitly and test it before release.

### Bypass one ignore rule for a file

1. From **Ignored**, open **Bypass rule**. [Frame 28](bypass-once.png) shows the pair, exact relative file path, matched pattern and source. **Save bypass in this profile’s filters** starts unchecked. **Bypass and compare** applies to this run. Cancel leaves the comparison and profile untouched. Never edit a Git rule file.
2. With the box checked, [frame 29](bypass-save.png) offers **Save and compare**. Persist the exception atomically in that profile's filters. Prompt to name an unsaved profile first. A failed save keeps the dialog open with the error. Show the empty state in [frame 05](filters.png) and each saved pair, path, rule and **Remove** action in [frame 30](filters-bypasses.png). Stage removals until Apply filters. Cancel discards them.
3. Store the stable pair ID, normalized relative path, rule origin, side and matching pattern. Use exact file identity within the pair, never a new glob. For example, bypassing `*.log` for `preview.log` leaves `server.log` and every other pair untouched. Carry the rule through pair reordering. Invalidate it on root replacement, pair removal or a changed rule. Profiles with no bypass list keep existing behavior.
4. Skip only the explicitly matched Git or extra-exclusion rule for this file, then evaluate the remaining rules normally. Keep any independent exclusion, include restriction or opposite-side protection in force and explain the remaining reason. Never bypass excluded pairs, directories, pruned parents, Git metadata protection, unsafe paths, links, unreadable paths or conflicts. If the source disappears, the bypass cannot authorize deletion of the protected counterpart. Recheck the live file and rule before execution.
5. Any effective change invalidates the old comparison, plan and approval. Compare again and require normal review before execution. Show the bypass in the explanation and plan. Keep a temporary bypass across this comparison and tab switches, then clear it on cancellation, completion, profile change or a new independent run. Include the effective bypass set in plan identity and stale-plan validation.
6. Route saved and temporary rules through the shared engine. Keep CLI and MCP schemas, profile inspection, dry runs and explanations consistent. An agent must have explicit filter-override permission to introduce or use a bypass and profile-write permission to persist one. Apply the existing MCP policy at plan creation and execution, fail closed with a clear reason and retain human approval for restricted operations. A saved profile must never elevate agent permissions.

**Filter precedence**

1. A per-run respect_gitignore choice overrides the explicit profile value, then the app setting, then the built-in default of true. Keep absent profile values absent on save so they continue to inherit changes.
2. Protect .git metadata independently, including a selection inside .git. When Git matching is enabled, use the last matching line in the nearest applicable .gitignore, then parent files, repository info excludes and global excludes in that order. In plain folders start at the selected folder. Never reopen an excluded parent for a negated child.
3. Use source rules for Update and Mirror. In Two-way, protect a path when either side excludes it. A negation applies only to its own side.
4. Apply the profile exclude list, then the optional include list. Use Git-style patterns in order. A negation can undo an earlier match within its list. Neither list can restore a Git-protected path. Include matched directories and their descendants, and traverse unmatched directories to reach included children.
5. Report the winning file or profile list, pattern and one-based line for rule matches. Return a separate reason for metadata and for missing an active include list. Fail on invalid or unreadable applicable rules. Default to case-insensitive patterns on Windows and macOS and case-sensitive patterns on Linux. Per-volume and repository case overrides are outside N08.
6. Protect the running instance’s cache, legacy runtime files and live logs on both sides of the pair. Show the [reason in the inspector](ignored-cache.png) without a bypass. Keep saved profiles eligible for backup.

For example, if the source ignores node_modules/, Mirror must preserve an existing destination node_modules/ directory.

## 5. Comparison and synchronization

| Mode | Behavior |
|---|---|
| Update, default | Copy source-only and newer source files. Preserve destination-only files and flag ambiguous changes for review. |
| Mirror | Make the destination match the source within the included paths. Preview deletions and replacements. |
| Two-way | Use previous successful sync state to propagate changes and deletions. Flag independent edits and edit/delete conflicts. |

Evaluate the old and new paths of a moved file independently in every mode. Do not read file contents to infer moves. Preserve legacy Custom profiles on disk and report that the mode is unsupported.

Start with size and modification time. Offer size-only, BLAKE3 content hashing and byte-by-byte comparison. Account for timestamp precision, case collisions and file/directory type changes. Distinguish identical, different, ignored, inaccessible and unknown paths.

Store relative paths, sizes, timestamps, optional hashes and successful outcomes in SQLite. On a first two-way run or missing history, require reconciliation before inferring deletions. Advance history only for verified successful operations.

## 6. Safe execution

[FreeFileSync synchronization settings](https://freefilesync.org/manual.php?topic=synchronization-settings) inform the sync modes. CleanSync does not implement file versioning, archive folders, retention or restore commands. History is operation metadata only. The numbered steps below are CleanSync requirements. In particular persistent expiring plans, approval binding and stale-plan rejection are our agent safeguards. Do not assume FreeFileSync uses this exact sequence.

1. Validate paths, drive availability, overlapping roots, permissions and available space.
2. Build an immutable, expiring plan containing roots, filters, proposed operations, expected file state, transfer size and warnings.
3. Preview destructive actions. Require approval according to policy and bind approval to the specific plan.
4. Revalidate roots, rules, permissions and affected paths before execution. Reject stale plans. Prevent concurrent writers on overlapping roots across processes.
5. Copy to a temporary file beside the target, preserve timestamps, optionally verify content and replace safely. Save small files in groups, using the same steps on every filesystem: flush all contents, rename, then flush the folders. Contents must reach the disk before any file in the group is renamed. Do not choose behavior by format name. Leave the original intact until replacement succeeds. Do not retain archived copies after replacement.
6. Record outcomes, clean up temporary files safely and report failures, skipped items and remaining work.

Block destructive actions after incomplete scans or unavailable drives. Warn on empty sources and unusually large deletion counts. Skip symlinks and junctions by default. Support retry, skip and cancellation between safe steps.

Default deletions to the OS Recycle Bin or Trash. Frame 01 lists affected destinations, file sizes, other changes and the actual deletion method before Synchronize. For unsupported volumes or trash failures, block deletion and report the affected pair. Never silently fall back to permanent deletion. Permanent deletion requires explicit selection and a clear warning. Automated runs must stop and flag any unapproved destructive action. Overwrites have no built-in undo.

### Destination checks and failure handling

Leave flash wear leveling, thermal management and low-level I/O scheduling to the storage stack. Hardware support varies. CleanSync does not poll SMART or temperature sensors, estimate drive life, install a monitoring service, or request administrative privileges. Omit write-rate caps, configurable free-space reserves and cross-job disk-space reservations from v1. Keep Auto and fixed concurrency for throughput and responsiveness.

Implement these checks once in the existing planner and executor for all interfaces and both copy directions.

- Confirm the destination is still the planned volume or share before destructive actions and after reconnect. Use OS identity information when available. Stop and require a fresh comparison if the target changes or a disconnected target cannot be identified. Never silently recreate a missing mount as a local folder.
- Compare the estimated staging requirement with space available to the caller when known. Account for the original file remaining in place until replacement. Do not rely on future deletions or Trash to make space. A preflight estimate cannot guarantee space at write time.
- Skip unchanged payloads. Stage a replacement once on the target filesystem. Verify read-only when requested. Check write, flush and replacement results. On full disk, quota error, disconnect, hard I/O error or verification failure, stop affected work and dependent deletions. Limit retries to transient errors. Keep the original until commit and report partial or uncertain outcomes accurately.
- Reuse the normal job status, CLI exit codes and MCP errors. Keep this failure handling independent of copy limits. Never generate extra writes to measure speed.

## 7. CLI contract

~~~powershell
cleansync-cli scan ./source --json --limit 50
cleansync-cli scan --profile ./projects.toml --summary --json
cleansync-cli explain --root ./source node_modules/package.json --json
cleansync-cli compare "D:\Projects" "E:\Backup" --json --summary
cleansync-cli compare ./source ./backup --no-gitignore
cleansync-cli explain ./source/node_modules/package.json
cleansync-cli plan ./source ./backup --mode mirror --json
cleansync-cli plan show plan_8f23a1 --action delete --limit 20 --json
cleansync-cli apply plan_8f23a1 --non-interactive --json
cleansync-cli sync --profile Projects --dry-run
cleansync-cli verify ./source ./backup
~~~

The example plan ID stands for the ID returned by the planning command. Non-interactive execution fails if required approval is missing. The sync shortcut uses the same planning and safety checks as explicit plan and apply.

| Commands | Purpose |
|---|---|
| scan, compare, explain, verify | Inspect paths, differences, exclusions and integrity |
| plan, plan show, apply, sync | Preview, inspect and execute changes |
| profile list/show/create/update/delete/import/export | Manage portable profiles |
| jobs list/status/cancel, history list/show | Inspect work and outcomes |
| config get/set, doctor, schema, version | Configure, diagnose and discover capabilities |
| mcp serve | Start the MCP server over standard input and output |

Support --json, --jsonl, --quiet, --no-color, --non-interactive, --dry-run, --summary, --limit, --cursor, --include, --exclude, --no-gitignore and --timeout where applicable. Keep machine output on stdout and diagnostics on stderr. Version schemas and provide stable error identifiers.

~~~json
{
  "schema_version": 1,
  "success": true,
  "plan_id": "plan_8f23a1",
  "operations": {"create": 124, "update": 32, "delete": 3},
  "transfer_bytes": 448790528,
  "requires_approval": true,
  "warnings": [],
  "errors": []
}
~~~

Proposed exit codes: 0 success, 1 unexpected error, 2 invalid arguments, 3 permission denied, 4 unavailable path, 5 conflict, 6 partial completion, 7 safety check failed, 8 cancelled, 9 verification failed, 10 stale plan. A successful comparison can report differences with exit code 0.

### External scheduling

External tools such as Windows Task Scheduler, cron or systemd timers own timing, triggers and retries. They invoke the portable executable once per run. Example CLI contract for a saved profile named Projects:

~~~powershell
cleansync-cli sync --profile "Projects" --non-interactive --json
~~~

- Configure the scheduler with an absolute executable path and an account that can access the profile and both endpoints. Resolve portable state relative to the executable regardless of the working directory. Support an explicit absolute --data-dir.
- Run in the foreground without a window or prompts. Wait for completion, flush the final JSON result and exit with the documented status. No detached worker. A scheduler can capture stdout and stderr separately.
- Fail with a structured error on missing approval, unavailable drives or overlapping writes. Use exit code 7 for a busy destination or a required approval. Never infer approval from --non-interactive.
- Test from an unrelated working directory with stdin closed. Cover success, missing drives, concurrent launches and blocked deletion. Verify the process exits, no extra process remains and the caller receives the expected JSON and exit code.

## 8. MCP and agent workflows

Use the [MCP stdio transport](https://modelcontextprotocol.io/specification/latest/basic/transports). Ship the server inside the CLI executable. Reserve MCP stdout for protocol messages.

~~~json
{
  "mcpServers": {
    "cleansync": {
      "command": "cleansync",
      "args": ["mcp", "serve"]
    }
  }
}
~~~

### Proposed tools

| Group | Tools |
|---|---|
| Discovery and inspection | get_capabilities, scan_folder, compare_folders, explain_ignore, verify_sync |
| Planning | create_sync_plan, get_sync_plan, list_changes |
| Execution | apply_sync_plan, get_job_status, cancel_job |
| Profiles and history | list_profiles, get_profile, save_profile, get_sync_history |

Return summaries by default, compact path/action lists on request and full metadata only when needed. Use stable cursors tied to a comparison or plan. Long-running calls return job IDs with progress and cancellation. Provide typed inputs, structured errors and tool descriptions.

Typical agent workflow: discover permissions, compare a profile, create a plan, inspect deletions, obtain any required approval, apply that exact plan, monitor progress and verify results.

### Proposed MCP policy

Default to read-only. Additive access permits new files, Update permits overwrites, and Full sync permits authorized deletions. Example of an explicitly configured Update policy:

~~~toml
[mcp]
access = "update"
allow_delete = false
allow_profile_changes = false
allow_disable_gitignore = false
max_files_per_operation = 10000
max_transfer_mb = 5000
require_approval_for_deletes = true
~~~

Frame 14 controls MCP access levels, profile changes and deletions. CLI and MCP use the filesystem permissions of the account running CleanSync. Neither requires a list of permitted folders. Recheck action permissions before applying a plan, including plans created before a policy change. Keep policy outside agent-editable profiles. Audit operations. An agent cannot approve its own restricted action or expand its permissions through MCP. MCP restrictions govern the server only. Agents with independent shell access also need appropriate OS permissions.

## 9. Portable profiles

~~~toml
name = "Projects Backup"
mode = "mirror"
comparison = "time_and_size"

[[folders]]
id = "1276fb05-7834-45e6-bd5b-e628337ba801"
left = 'D:\Projects'
right = 'E:\Backup\Projects'

[[folders]]
id = "7eb39824-6c47-4b79-9d7d-6a71cb8d0402"
left = 'D:\Docs'
right = 'E:\Backup\Docs'

[filters]
respect_gitignore = true
exclude_git_directory = true
use_global_gitignore = false
exclude = ["*.tmp", "Thumbs.db", "desktop.ini"]

[safety]
deletion_policy = "trash"
confirm_deletions = true
verify_after_copy = false

[performance]
parallel_scanning = true
copy_concurrency = "auto"
~~~

Treat the ordered folders array as a core requirement from the first scanning milestone. Give each pair a stable identity in plans, errors, history and agent results. Validate cross-pair collisions and overlapping writes before execution. Test two pairs with identical relative paths and a missing destination. Support duplicate/import/export, recent profiles and direct opening from the desktop. Keep machine-specific state and approvals separate from portable profiles.

## 10. Performance and validation

### Parallel copying

**Goal.** Copy quickly on fast drives without making slow ones seek. Use one rule in the Rust engine for GUI, CLI and MCP jobs. Never create probe files or run a benchmark on user data.

On 24 December 2026 this rule replaced the adaptive controller from N21b. Drive types were never detected in real runs, so that controller always stayed at one copy.

#### Configuration and device limits

- **Copies per device** defaults to Auto and has no control in the desktop app. Accept the TOML value `"auto"` or a positive integer in `performance.copy_concurrency`. Expose the same choices in the CLI and MCP request schemas. Reject invalid or unsupported values before scanning and report the supported range.
- **Auto** starts with up to four writers on an SSD and one on a hard disk or an unidentified drive. A copy uses a slot on both drives. Share the slot across partitions when Windows reports the same storage device number or Linux reports the same parent block device. Keep volume identity checks independent of scheduling.
- Keep one controller per destination device for each run. Start with byte targets of 64 MiB for SSD, 32 MiB for HDD and 16 MiB for unidentified storage. Start with file targets of 256, 128 and 64 respectively, subject to all resource and configured limits. Adjust byte targets between 4 and 128 MiB. A slow destination can reduce the target and SSD writer count. Require three fast groups before increasing them. Exclude source waits from decisions to reduce destination throughput.
- When the endpoints have distinct identities and the destination is not a known HDD, Auto can stage one group while the previous group commits. Keep both device slots until outstanding work settles. Fall back to inline commits under resource pressure. Drain on root changes and before leaving the copy stage. A hard failure prevents publication of the next staged batch. Keep verification and replacement in the same order in both paths.
- Stream large files sequentially. Where supported, request intermediate write-back at adaptive intervals without adding a full sync at each interval. Always perform the normal final commit. A fixed concurrency number disables adaptive scheduling and uses the 64 MiB grouping threshold.
- **A number** sets the limit for every drive. The failure handling in section 6 applies in both modes. A value of 1 serializes copies sharing a device. Independent devices may still work in parallel.
- **The most specific number wins**, in every interface: the run, then the profile, then the app setting. A profile left on Auto follows the app setting. An explicit Auto for one run overrides both.
- **Drive type** comes from the operating system without elevated rights: the seek penalty property on Windows and `queue/rotational` on Linux. macOS, network shares, and drives or USB adapters that do not answer count as unidentified.
- **Files per batch** sets the maximum number of small files saved together, from 1 to 1024 and 32 by default. It has no control in the desktop app. Store it as `performance.batch_files` in the app settings and apply it to GUI, CLI and MCP runs. Unix uses at most 16. The shared handle budget can end a group earlier. With the default 64 handles, allow up to 30 files per group when overlapping two batches.
- Keep scan workers separate from copy workers. If a volume cannot be identified, share one conservative budget across the affected paths.
- Budget both source reads and destination writes across pairs and concurrent jobs. Reserve both slots together, charging a shared device once. Queue fairly when either endpoint is full. Enforce global worker, memory and open-file ceilings in both modes. Release reservations on every exit path. Never let a task hold one device while waiting for the other.
- Parallelize independent files. Keep each individual file sequential. Preserve plan dependencies, directory creation and removal order, verification, locks, approvals, exclusions and safe replacement. On I/O failure, follow section 6.
- Surface the effective limit in transfer diagnostics, CLI results and MCP job status.

See [FreeFileSync per-device performance settings](https://freefilesync.org/manual.php?topic=performance) for context.

### Parallel copy test plan

**Deterministic tests run in CI.** Let test backends report the drive type. Log each admission and release to verify the ceiling at every step. After a decrease, assert no new copy starts until capacity is available.

| Scenario | Required result |
|---|---|
| SSD, hard disk and unidentified drives | Auto starts at 4, 1 and 1. |
| Empty plan, zero-byte files, one large file, short job | No division by zero, artificial delays or extra work. |
| Unknown devices, shared source, shared destination and opposite directions | Account for both endpoints without double-charging. Assert every ceiling, fair progress and no deadlock. |
| Fixed values, invalid input and override precedence | Respect the same limit across interfaces. Invalid settings fail early. |

**Integration and stress tests.** Use isolated temporary directory trees and a fault-injecting filesystem adapter. Run the same plan from identical initial snapshots with serial, fixed parallel and Auto settings. Compare independent content hashes, paths, timestamps within filesystem precision, protected files, final statuses and persisted sync history. An unchanged second run must plan no writes. Exercise Update, Mirror and Two-way modes.

- Generate randomized file trees, pair graphs and completion orders. Cover both throughput-limited and latency-limited workloads. Cover deep paths, many empty files, giant files, nested ignore rules and deletions beside protected entries. Verify every approved operation runs at most once to completion, even after retries.
- Inject full disks, disconnects, permission failures, locked targets, source changes, cancellation and process interruption during staging and replacement. Verify original targets survive failed replacements, no unintended deletion occurs, partial work is reported, and locks, slots and temporary files are reclaimed on recovery.
- Run a prolonged multi-pair soak with repeated pause, cancel and restart. Track peak memory, handles, live workers, cancellation feedback, UI latency and fairness. Fail on deadlocks, leaked capacity, unbounded growth, incorrect accounting or data divergence. Exercise concurrent GUI, CLI and MCP jobs, including competing requests for the same destination.

**Hardware benchmarks and acceptance.** Use disposable fixtures on Windows, Linux and macOS. Cover HDD, SATA SSD, NVMe, removable storage and a high-latency mounted share as available. Include same-device, separate-device and shared-bottleneck transfers. Record missing hardware as untested. Keep real storage timing out of deterministic CI assertions.

- Compare Auto with fixed 1, 2, 3, 4, 8 and 16 where supported. Use tiny-file trees, sustained large transfers, mixed batches and changing bandwidth. Separate cold and warm filesystem caches. Hold verification and durability settings constant. Randomize run order and repeat each comparable case at least five times.
- Record hardware, filesystem, OS, data set, cache conditions, settings, per-run elapsed time, files/s, MiB/s, latency percentiles, CPU, peak memory and handles. Include finalization in elapsed time. Report medians and spread against serial and the fastest safe fixed setting. Repeat high-variance cases before drawing conclusions.
- **Initial performance targets.** For sustained, repeatable workloads, aim for median Auto elapsed time within 10% of the fastest safe fixed setting and no more than 5% slower than serial. Investigate misses per workload. Document exceptions and use the conservative fallback for unproven device classes. Never trade correctness or responsiveness for speed.
- Save the reproducible benchmark commands, fixture generator, traces and results under `benchmarks/`. Require a passing correctness suite and recorded benchmark evidence before promoting tuned defaults. Report simulated results separately from physical device measurements.

### General performance targets

Use bounded worker pools tuned for SSDs, HDDs and network shares. Batch UI events, avoid unnecessary file-list copies, hash only when needed and avoid idle redraws.

| Measurement | Initial target to benchmark |
|---|---|
| Startup on a modern SSD | Under 500 ms |
| Idle CPU and memory | Under 1% CPU and 60 MB RAM |
| Normal scrolling | 60 FPS |
| Virtualized comparison | 1 million entries without UI freezes |
| Cancellation feedback | Under 100 ms, even if pending I/O takes longer |
| Transfer throughput | Approach native copying on equivalent workloads |

Benchmark against FreeFileSync on the same hardware and datasets. Record cold and warm runs, memory peaks, scan time and transfer throughput. Count skipped directory roots separately from individually observed ignored files.

### Whole-app test strategy

Build tests alongside each feature, starting at N01. Use Rust unit tests for decision logic, integration tests against real temporary filesystems, and end-to-end tests that drive each public interface. Share fixture builders and expected results across adapters. Keep test-only dependencies, fake clocks, injected failures and fixture generators out of the shipped application.

#### Test environment and evidence

- Each test owns a unique temporary directory for sources, targets, portable state and logs. Keep a sentinel outside the selected roots but inside the sandbox. Never run destructive tests on user data, real update endpoints or the developer's installed executable. Redirect Trash operations to a test adapter except for disposable OS integration environments.
- Define expected paths, operations, file contents and untouched entries independently of the implementation. Compare pre-run and post-run manifests, including empty directories, protected descendants, expected metadata tolerances, portable state and leftover staging files. Check outcomes as well as messages and exit codes.
- Use small deterministic fixtures, seeded generated trees and an injectable clock. Inject filesystem errors at specific stages instead of filling a real disk or unplugging hardware. Retain the seed, action trace and minimal failing case. Keep large benchmarks separate and bounded.
- Maintain a requirement-to-test index in the repository with section or task ID, test name, platform and whether automated or manual. Keep CI runnable without private verification files. Use sanitized synthetic examples for screenshots and logs.

#### Coverage by subsystem

| Area | Required tests and observable outcomes |
|---|---|
| Startup and portability | Launch the desktop app, and the CLI with commands and MCP stdio. Check executable-relative state, alternate working directory, read-only media, --data-dir, missing settings and clean shutdown. CLI and MCP must never open windows or check for updates. |
| Profiles, config and SQLite | Round-trip multiple pairs, reorder, rename, duplicate, import and export. Restart after a settings change and a schema migration. Test malformed TOML, interrupted saves, database contention and corrupt state. Never treat missing history as proof of deletion. |
| Scanning and filters | Compare patterns with git check-ignore fixtures. Cover nested and inherited rules, negation, custom filters, explanations, overrides, plain folders and excluded offline pairs. Ensure unreadable subtrees never trigger mirror deletions. |
| Filesystem differences | Exercise Unicode and non-UTF-8 paths where supported, case and normalization collisions, timestamp precision, long paths, links, junctions, loops, locked files, network mounts and overlapping roots. Detect unsupported operations explicitly. |
| Comparison, planning and approval | Cover every comparison method and sync mode, empty folders, type conflicts, action overrides, expired or changed plans, dry runs, cancellation and revoked permissions. Compare and plan must leave the synchronized trees untouched. |
| Execution and recovery | Exercise create, replace, delete, Trash unavailable, permission denial, quota, short writes, failed flush or rename, failed verification, missing mounts and a replacement drive at the same path. Interrupt a child process before and after commit and restart it. Verify originals, committed files, cleanup and partial results. |
| Two-way | Test initial baselines, independent edits, delete versus modify, moves involving duplicate files and partial success. Unresolved paths remain untouched. Repeating a completed sync without changes schedules zero writes. |
| Jobs and concurrency | Test serial, fixed and Auto using the parallel copy suite above. Include overlapping processes, progress and ETA, pause, resume, cancellation, retry, skip, shutdown and job-history consistency. Verify locks release on failure. |
| Desktop GUI | Drive real egui interactions with click and keyboard input against fixture state. Cover all tabs, collapsible trees, profiles, per-run exclusions, dialogs, destructive confirmation, conflict resolution, transfer controls, settings, log icons and the seven-day boundary. Check focus, accessibility, light and dark themes, resizing and DPI. Test native dialogs and window behavior on each OS. |
| CLI | Run the compiled executable as a subprocess. Cover every command group, help, schema, invalid options, JSON and JSONL, stderr separation, timeouts, pagination, exit codes, non-interactive approval failure and external scheduling with stdin closed. |
| MCP | Use a real stdio client for initialization, discovery and every tool in section 8. Validate schemas, default read-only behavior, permission changes, pagination, invalid arguments, job cancellation and disconnect. Verify denied requests leave files and policy untouched. |
| Updates and packaging | Use local release archives to test opt-out with zero requests, manual checks, no update available, missing or wrong checksums, incomplete archives, platform mismatch, interrupted download, busy jobs, rollback and relaunch with existing user data. Smoke-test packaged binaries without build tools or installed fonts. |

#### End-to-end reference scenarios

1. **Everyday backup.** Create a two-pair profile in the GUI, exclude one pair for one run and compare. Check all four tabs preserve the plan. Apply Update and inspect the report. Restart, confirm exclusions reset, run the saved profile through the CLI, then verify the resulting files and history through MCP.
2. **Interface parity.** Restore identical fixtures for GUI, CLI and MCP with equivalent permissions. Compare normalized plans and final manifests for each mode, excluding volatile IDs and timestamps. Include a protected destination-only subtree, a changed file and a conflict. Independently assert expected operations so shared bugs cannot pass by agreement.
3. **Unsafe Mirror.** Disconnect a simulated source, replace a destination at the same path, change a file after preview and revoke approval in separate runs. Require an actionable failure, zero unauthorized writes or deletes and a fresh comparison where needed.
4. **Interrupted transfer.** Pause, resume and cancel a multi-file copy. Repeat with failed storage operations and a killed process. Inspect results after reopening the app. A new approved run must reconcile safely without duplicating committed work.
5. **Upgrade and recovery.** Start with a prior-version profile and history, install a local test release into a disposable executable directory, reopen and run a no-op sync. Repeat with failed restart and check rollback preserves state.

#### CI and release gates

- **Each change:** run formatting, Clippy, workspace tests, deterministic controller traces, headless GUI interactions, CLI and MCP contract tests and small filesystem fixtures. Build and test on Windows, Linux and macOS. Add a regression test with every bug fix.
- **Scheduled or pre-release:** run larger generated cases, crash recovery, concurrency soak, visual comparisons and hardware benchmarks on suitable runners. Report unsupported environments as untested. Keep timing noise out of ordinary correctness tests.
- **Release:** run all five scenarios against packaged artifacts on each supported OS. Record artifact version, test command, platform, result and evidence. Track skipped and flaky tests explicitly. Block release on data loss, unauthorized operations, broken approvals, corrupted profiles, failed rollback or any unresolved failure in a required workflow.

## 11. Delivery roadmap

| Phase | Deliverable and completion check |
|---|---|
| 1. Foundation | Cargo workspace, shared API, CLI help/schema, MCP handshake and GUI prototype with a million synthetic rows |
| 2. Scanning | All interfaces scan folders and explain Git exclusions against shared fixtures |
| 3. Comparison | Read-only comparisons, filters, paginated results and responsive desktop review |
| 4. Planning | Immutable plans, action overrides, stale-plan rejection and agent access controls |
| 5. Execution — v0.1 | Update and Mirror, safe replacement, destination checks, adaptive and fixed copy limits, trash handling, verification, progress and cancellation through all interfaces |
| 6. Profiles — v0.2 | Multiple folder pairs, portable profiles, job history, agent documentation and portable builds for each OS |
| 7. Advanced sync — v0.3 | Two-way history, conflict resolution and network-share testing |
| 8. Application updates | Signed release assets, startup preference, manual checks, consent, portable replacement and rollback tests |
| 9. Stable release — v1.0 | Performance benchmarks, recovery tests, single-binary smoke tests and complete documentation |

## 12. Decisions and release checks

- [x] Review whole-app test results and outstanding platform gaps. Review adaptive copy traces and hardware results. Record validated probe thresholds, resource limits, cache lifetime and conservative fallbacks.
- [x] Verify the desktop, CLI and MCP on each platform. *(Windows x64 by hand and in CI. Linux and macOS in CI only.)*
- [x] Verify Update is the default and unsupported trash operations never cause permanent deletion.
- [x] Apply ignore patterns to tracked files by default. Decide whether Git-index awareness belongs in v1. *(Path-based matching ships in v1; Git-index awareness deferred post-v1.)*
- [x] Confirm source-controlled ignore rules for one-way sync and protection from either side for two-way sync.
- [x] Choose how users approve destructive agent plans and how long plans remain valid. *(Human CLI `plan approve` or desktop approval bound by BLAKE3 action digest; 15-minute default expiry.)*
- [x] Define how active MCP jobs cancel safely when the client disconnects. *(Cooperative cancellation on stdin EOF or `notifications/cancelled`, clean worker exit at file boundaries, lock release, no detached processes.)*
- [x] Use [GNU GPL v3.0 or later](../LICENSE) (`GPL-3.0-or-later`) and `Copyright (C) 2026 Gabriel-Eugen Vaduva.` Keep the standard GPL text intact. All five Rust packages inherit the author and license from the workspace. Keep bundled font notices separate.
- [x] Present five native screenshots in the [README gallery](../README.md#screenshots) with a large review view and two pairs of linked images. Use real builds with synthetic folders and update captures as the UI ships.
- [ ] Select minimum supported OS versions.
- [x] Create the public GitHub repository `vgabi94/CleanSync`.
- [ ] Install an update from one published release to the next.

## 13. Neon implementation tasks

### How to use this backlog

1. Pick an unchecked task whose listed dependencies are complete. Sections 1–10 define behavior, section 11 groups releases and section 12 tracks decisions. Task numbers identify work across handoffs.
2. Before editing, read the relevant sections and inspect the existing implementation. For UI work, open the named frame in [CleanSync.figcraft](CleanSync.figcraft). Frame numbers refer to names, not layer IDs. The main frame is named **CleanSync / Review changes**.
3. Every feature task includes automated tests for normal and failure paths from section 10. Keep each task independently testable. Implement common behavior once in core or API. GUI, CLI and MCP adapters must not independently decide which files to modify. Never test destructive operations on real user folders.
4. Run the checks in section 1 plus the task-specific tests. Check a box only when its acceptance criteria pass. Record the task ID, changed files, commands, results, tested OS and remaining gaps. Leave platform checks pending where evidence is missing.
5. Track the plan, editable design and public frame exports together. Keep only private verification files under `spec/verification/`. Record completion evidence in the task handoff below.

**Scope limits.** Ship two executables per OS and architecture. No file versioning, built-in scheduling, folder watching, tray service or MCP folder allowlist. Keep automatic update checks enabled by default for GUI starts only.

### Phase 1. Foundation

- [x] **N01 · Bootstrap the workspace** — Create the five crates from section 2, one executable target, a lockfile and Windows, Linux and macOS CI. Set up the isolated fixture harness and CI checks from section 10. Verify a clean build and a single application binary per target. Document local build and test commands.
- [x] **N02 · Define the shared API** (N01) — Model profiles, stable pair IDs, relative paths, scan outcomes, actions, plans, progress, errors and cancellation. Add fixtures for two pairs with matching relative filenames. Verify serialization preserves pair identity and distinguishes excluded, missing and unreadable paths.
- [x] **N03 · Implement portable startup** (N02) — Route no arguments to egui, commands to clap and mcp serve to rmcp. Resolve .usrdata and --data-dir, initialize logging and migrate settings safely. Test launch from another working directory, read-only storage, CLI help and an MCP handshake without GUI or stdout noise.
- [x] **N04 · Build the visual foundation** (N03) — Use frames 15 and 16. Embed IBM Plex Sans, fallback glyphs, license notices and the approved dimensional folder icon. Implement light and dark styling, compact controls and vector icons. Verify installed fonts and external asset files are unnecessary.
- [x] **N05 · Prototype the main window** (N04) — Implement both responsive states and the switch in section 3 using the main frame and frame 19. Show all eight sidebar examples from section 3 in the main view and drawer 19A. Build the profile sidebar, toolbar, resizable pair area, tabs, status bar and virtualized comparison table. Include Settings and About with accessible icons. Demonstrate scrolling one million synthetic rows without allocating a widget per file.
- [x] **N06 · Establish machine contracts** (N03) — Implement version, schema, doctor, structured errors, JSON and JSONL output, MCP capabilities and tool discovery. Test schema snapshots, exit codes and stdout separation. Advertise only working tools.

### Phase 2. Scanning and filters

- [x] **N07 · Model multi-pair profiles** (N02) — Parse and validate the TOML in section 9. Round-trip ordered pairs, filter options and defaults. Detect overlapping writes and duplicate destinations. Keep temporary exclusions out of saved profiles.
- [x] **N08 · Implement ignore matching** (N07) — Cover every rule in section 4. Document filter precedence and test against Git fixtures, including nested negation, ignored parents, tracked files, repositories selected below their root, plain folders and filtering disabled. Return rule origin and line number.
- [x] **N09 · Build the scanner** (N08) — Traverse included pairs with bounded workers, cancellation, progress and ignored-tree pruning. Handle Unicode, long paths, inaccessible entries, unavailable roots and link loops. Prove excluded offline pairs are never opened and an interrupted scan cannot authorize deletion.
- [x] **N10 · Connect scan and filter controls** (N05, N09) — Wire the main view and frames 02, 05, 06 and 07. Test adding, browsing, removing and reordering pairs, multiline exclusions, per-run Exclude, count changes, all-excluded state and reset. Verify errors point to the invalid line.
- [x] **N11 · Expose scanning to agents** (N06, N09) — Implement scan and explain through CLI and MCP. Compare outputs on the same fixtures, including overrides and ignored paths. Check cancellation and bounded result sizes.

### Phase 3. Read-only comparison

- [x] **N12 · Compare file trees** (N09) — Implement the four comparison methods in section 5. Classify source-only, destination-only, changed, identical, protected and ambiguous items. Test timestamp precision, case collisions and file versus directory mismatches. Verify comparison leaves both trees unchanged.
- [x] **N13 · Review differences in the GUI** (N10, N12) — Wire frame 03 and replace synthetic rows with actual results. Test all four tabs in both layouts, unchanged sync totals when switching, synchronized tree expansion, deep nesting, keyboard navigation and icon tooltips. Group by pair, show per-pair and combined counts, and implement sort, search, filters and ignored details. Keep expensive work off the UI thread.
- [x] **N14 · Expose comparisons and verification** (N11, N12) — Connect CLI compare and verify and their MCP equivalents. Test compact summaries, stable pagination, cursor invalidation, mismatched contents and exit codes. Compare results with the GUI fixture.

### Phase 4. Planning and permissions

- [x] **N15 · Build Update and Mirror plans** (N12) — Default to Update. Generate deterministic ordered actions, byte totals, conflicts and warnings. Test destination-only files, protected descendants, empty sources and incomplete scans. Never plan a recursive deletion that would remove ignored data.
- [x] **N16 · Persist and revalidate plans** (N03, N15) — Store immutable snapshots with expiry and approval state. Bind approvals to the exact action set. Changing actions or pair selection requires a new plan. Test stale files, changed filters, expired plans and cross-process write locks.
- [x] **N17 · Enforce MCP policy** (N06, N16) — Implement section 8 access levels, default read-only, action limits, profile and deletion permissions, audit records and policy rechecks. Test a permission change between planning and execution. MCP cannot grant itself access or approve its own restricted actions.
- [x] **N18 · Wire the review flow** (N13, N16, N17) — Implement frames 01, 04 and 14. Support overrides, clear deletion method and destination, explicit approval and cancellation. Expose CLI plan and plan show plus MCP create_sync_plan, get_sync_plan and list_changes. Verify all adapters agree on actions for equivalent inputs.

### Phase 5. Execution and v0.1

- [x] **N19 · Implement safe copying** (N16) — Stage beside the target, preserve timestamps, optionally verify, then replace safely. Bound concurrent copies per device. Inject disk-full, locked-file, verification and interruption failures. Test destination identity and free-space preflight, quota, flush and rename failures. Prove the old target survives a failed replacement.
- [x] **N20 · Implement guarded removal** (N19) — Use platform Trash or Recycle Bin by default. Require explicit permission for permanent deletion. Test unavailable trash, protected descendants and stale targets. No silent fallback or archive creation.
- [x] **N21 · Coordinate jobs** (N20) — Provide aggregate and per-worker progress samples for frame 09. Implement pause, resume, retry, skip, cancellation, progress, history and recovery of interrupted job metadata. Reject overlapping runs. Verify partial failures report exactly which files changed. Persist per-profile completion time and most recent log independently. Test warning and error precedence and cancelled runs.
- [x] **N21a · Implement device budgets and fixed copy limits** (N19, N21) — Build the endpoint resolver and shared admission logic in section 10. Test aliasing, manual overrides, unknown devices, lock ordering, fairness and resource cleanup.
- [x] **N21b · Implement adaptive copy control** (N21a) — Implement measurement windows, probes, backoff, persisted hints and decision events. Use an injectable clock and replay the deterministic trace matrix in CI. Keep timing decisions independent of the sync plan.
- [x] **N21c · Stress-test adaptive execution** (N21b) — Compare serial, fixed and Auto results in isolated trees. Run seeded concurrency, fault injection, cancellation, recovery and soak tests from section 10. Record failing seeds and resource measurements. Require zero data divergence.
- [x] **N22 · Connect execution to all interfaces** (N14, N18, N21c) — Wire Auto, fixed limits and file-operation errors through GUI, CLI and MCP. Test competing jobs across interfaces and verify that the same configuration produces the same decisions on identical replay traces. Implement the frame 09 transfer monitor and graph from section 3, frames 10–11, CLI apply, sync, dry runs and jobs commands, and MCP apply, status and cancellation tools. Test non-interactive approval failure, a successful run and an unchanged second run with zero actions. Verify no file modifications during dry runs.

### Phase 6. Profiles and v0.2

- [x] **N23 · Finish profile and settings workflows** (N22) — Complete frames 02, 12 and 13, About, recent profiles, duplication, import, export, drag-and-drop and keyboard shortcuts. Connect the Copies per device selector in frame 13 to the shared configuration and test Auto and fixed settings across restarts. Wire CLI profile, history and config commands and MCP profile and history tools. Verify profile portability and persistence after restart. Wire Last sync and Log to persisted results, test the 168-hour boundary, and open the correct report from each icon.
- [x] **N24 · Document unattended use** (N23) — Add README, AGENTS.md, CLI and MCP guides, schemas and examples. Run section 7 scheduling tests from an unrelated directory with stdin closed. Validate all section 8 tools through an actual stdio client and document disconnect behavior.

### Phase 7. Advanced sync and v0.3

- [x] **N25 · Persist two-way baselines** (N21, N23) — Store per-pair successful outcomes in SQLite. Test first run, missing history, partial success, protected files on either side, one-sided deletion and simultaneous edits. Never infer deletion solely from missing history.
- [x] **N26 · Resolve conflicts and customize actions** (N25) — Complete frames 04 and 08, two-way and Custom modes, conflict resolution and rename detection across interfaces. Test ambiguous renames, edit versus delete, and a disconnected share. Unresolved actions must never overwrite data.

### Phase 8. Application updates

- [x] **N27 · Check GitHub releases** (N23) — Wire frame 13 and frame 17 to the update preference and release client in section 3. Test default-on, explicit opt-out, manual inline results, no CLI or MCP requests, unsupported targets, offline startup and dismissal with no download.
- [x] **N28 · Install verified releases** (N27) — Implement frame 18, checksum verification, consent, staging, restart and rollback. Use local release archives to test invalid downloads, cancellation, busy jobs, read-only installs and restart failures. Confirm settings and profiles survive. Keep live publishing separate from fixture tests.

### Phase 9. Release validation and v1.0

- [x] **N28a · Validate the whole application** (N24, N26, N28) — Consolidate the tests delivered with each feature. Run the five end-to-end scenarios in section 10, check coverage against every subsystem and fix gaps. Record failures, skipped environments and reproducible evidence in the test index.

- [x] **N29 · Measure performance** (N22, N26) — Run section 10 benchmarks and record hardware, workload, worker counts, throughput, memory, UI latency and cold versus warm results. Repeat adaptive correctness tests for advanced modes. Use disposable targets with explicit write budgets. Run the hardware matrix in section 10 and compare Auto against serial and fixed limits. Publish reproducible local results, document gaps and set defaults from held-out measurements.
- [x] **N30 · Verify design and accessibility** (N24, N26, N28) — Run the resize acceptance tests in section 3. Compare the UI and assets with the 26 design frames, profile drawer 19A and three action tooltip overlays. Check keyboard navigation, focus, accessible labels, international filenames, long paths, light and dark themes, resizing and the three scale factors in section 3. Record intentional deviations.
- [x] **N31 · Validate release artifacts** (N28a, N29, N30) — Run section 10 release tests and section 1 checks on all supported platforms. Smoke-test GUI, CLI and MCP from each standalone binary in a clean environment. Verify icons, notices, release metadata and signatures. Attach results and outstanding risks before marking the release ready.

### V2 follow-up tasks

Use the revised V1 frames for the main windows and standard dialogs. The **V2 · Review and reports** page adds nine states. N30 and N31 document the earlier build. Verify these changes separately.

- [x] **N32 · Profile and tree controls** (N13, N23) — Implement section 3 and frames 02, 04, 19–27 plus the main review. Test all tabs, keyboard activation, disabled states, filtering, shared expansion, focus after collapse, narrow widths and repeated toggles during a million-row comparison. Assert unchanged plan identity and no rescans.
- [x] **N33 · File bypass model and policy** (N08, N16, N21, N23, N26) — Implement section 4 in core, API, profile storage, CLI and MCP. Update schemas and agent docs. Test old profiles, saving and removal, duplicate names across pairs, nested rules, exclusion precedence, missing sources in Mirror, traversal attempts, stale approvals and policy revocation. Verify every untouched sibling on disk.
- [x] **N34 · Ignored and Filters workflow** (N32, N33) — Implement frames 05, 07, 22, 25 and 28–30. Exercise one-time and saved runs end to end, including restart, failed saves, cancelled removal, profile switching and a new comparison with no writes until approval. Verify the original ignore files remain byte-identical.
- [x] **N35 · Transfer paths and issue history** (N22, N23, N26) — Implement frames 09–11 and 31–33. Inject failed writes, metadata warnings, mixed outcomes and cancellation. Check both directions, duplicate filenames in different pairs, keyboard tooltips, long Unicode paths, old history records, changed profile roots and more issues than the activity buffer holds. Verify GUI, CLI and MCP agree on final outcomes.
- [x] **N36 · About and license notices** (N04, N31) — Implement [frame 34](about.png). Display the actual version, copyright and GPL designation. Embed the project license for offline viewing in the single executable and keep third-party notices accessible. Test from an empty directory on each supported platform.
- [x] **N37 · Visual and release checks** (N32–N36) — Repeat the N30 matrix for the changed screens. Check keyboard navigation and tooltips, refresh the README gallery from the new build, inspect each image for private data and verify relative links. Record build, test and platform evidence before marking these tasks complete.

### V3 transfer progress tasks

Use the **V3 · Transfer progress** page and section 3. Preserve the approved plan, deletion policy and copy concurrency settings. These tasks change progress reporting and controls.

- [x] **N38 · Stream confirmed action outcomes** (N21, N35) — In `cleansync-core`, report action start and outcome from the copy and removal loops. Publish copy success after required verification and destination replacement. Include zero-byte files and directories. Report recycle, permanent removal, skip and failure as each happens, with pair, side and path. Honor pause and cancellation between deletions. Preserve completed outcomes on interruption. Test with a fake trash adapter and delayed or failed replacement.
- [x] **N39 · Track overall and phase progress** (N38) — In `cleansync-api/src/jobs.rs`, consume each outcome once. Remove end-of-batch activity replay. Publish phase changes, pause acknowledgments and terminal states immediately. Coalesce ordinary updates to at most 10 per second while preserving counters and bounded recent activity. Track finalization through history and any required baseline writes. Test rounding, empty phases, retries, parallel completions, skipped pairs and finalization failures with a simulated clock.
- [x] **N40 · Share rates and status across clients** (N39) — Add phase totals, explicit rate units, files/s, entries/s and phase ETA to shared snapshots. Preserve existing byte fields and document compatibility for CLI JSONL and MCP job status. Update affected schemas and guides. Test clock stalls, fast bursts, pause/resume, phase resets, zero-byte and deletion-only jobs. Compare live snapshots with the final record.
- [x] **N41 · Implement the desktop monitor** (N40) — Update `cleansync-gui/src/transfer.rs` and sample states for frames 09, 31 and 35–40. Remove the path pair from the header. Implement the phase markers, counters, chart, current deletion, live activity, pause controls and report transition. Test both layouts, light and dark themes, keyboard focus, long names and fixed footer positions with zero, one and several active copies.

### Speed tasks

- [x] **N42 · Recycle whole folders** (N20, N38) — Implement the whole-folder rule in section 4. Test ignored, new and edited files at any depth, a folder that is too large and one that is in use. Check the drive once per batch in permanent mode while still checking each entry just before it goes.
- [x] **N43 · Simple copy limits** (N21a) — Replace the adaptive controller with the drive type rule in section 10. Apply one precedence rule to GUI, CLI and MCP.

### Packaging tasks

- [x] **N44 · Separate desktop and CLI executables** (N28, N31) — Build `cleansync` and `cleansync-cli`. Install or roll back both together. Stop running CLI commands and MCP servers before replacement, and restart the desktop app afterwards.
- [x] **N45 · Checksum-based releases** (N28, N44) — Replace the signed manifest with one archive per platform and a shared `SHA256SUMS.txt`. Add a release workflow that builds, tests and publishes them from a version tag.

### Decisions that affect implementation

Use section 12 to track unresolved choices. Continue independent work while a decision is open. N27 and N28 can use fixtures until the official repository is available. Confirm supported OS versions before publishing.

### Task handoff record

For each completed or blocked task, record the following in the handoff. Keep the checklist in this document as the progress index.

| Task ID | Status | Changed files | Verification and OS | Remaining issues or next task |
|---|---|---|---|---|
| N01 | Bootstrap complete, native CI pending | Cargo.toml, Cargo.lock, crates/cleansync-*, .github/workflows/ci.yml, ci/verify-release.ps1, README.md, docs/testing.md | Windows x64 on Rust 1.100.1 passed cargo fmt --all --check, cargo clippy --locked --workspace --all-targets -- -D warnings, cargo test --locked --workspace (3 passed) and the release check from a clean copy without spec/. A second bin failed the check as expected. Cross-built release and test binaries for Linux x86_64 musl and macOS ARM64. Verified one application binary per target. | Native Linux and macOS execution pending on CI. N02 can start. |
| N02 | Shared API complete, native CI pending | Cargo.toml, Cargo.lock, crates/cleansync-core, crates/cleansync-api, fixtures/two-pair-plan.json, .github/workflows/ci.yml, removed ci/ script, README.md, docs/testing.md | Windows x64 on Rust 1.100.1 passed cargo fmt --all --check, cargo clippy --locked --workspace --all-targets -- -D warnings, cargo test --locked --workspace (10 contract and 3 startup tests) and the inline release build and version checks in ci.yml. A second binary in a temporary workspace correctly failed the release check. The fixture keeps identical relative names distinct by pair UUID through reordering and JSON round trips. | Native Linux and macOS tests pending in CI. N03 can start. N07 must preserve saved pair UUIDs. N09 must surface unsupported relative paths as incomplete scans, including non-UTF-8 names and literal backslashes on Unix. |
| N03 | Portable startup complete, native CI pending | Cargo.toml, Cargo.lock, crates/cleansync-api, crates/cleansync-cli, crates/cleansync-gui, crates/cleansync-mcp, README.md, docs/testing.md | Windows x64 on Rust 1.100.1 passed cargo fmt --all --check, cargo clippy --locked --workspace --all-targets -- -D warnings, cargo test --locked --workspace (21 passed), cargo build --locked --workspace --release and the inline version check. Tested a copied GUI-subsystem executable from a different directory with default and alternate storage, one window and clean shutdown. Denying writes to the temporary install directory produced exit 3 and no stdout. An absolute override restored the MCP handshake. | Native Linux and macOS builds, tests and desktop smoke checks pending. N04 can start. The desktop currently shows the portable folder. N06 adds discovery. N27 will use the default-on check_for_updates_on_startup preference from settings.toml schema 1. |
| N04 | Visual foundation complete, native CI pending | Cargo.toml, Cargo.lock, assets/fonts, assets/icon, crates/cleansync-gui, crates/cleansync-cli/Cargo.toml, crates/cleansync-cli/build.rs, README.md, docs/testing.md | Windows x64 passed cargo fmt --all --check, cargo clippy --locked --workspace --all-targets -- -D warnings, cargo test --locked --workspace (25 passed), debug and release builds and the inline version check. Tested a standalone release with Windows UI Automation, both native folder pickers and both license views. Inspected spec/N04-1.png, N04-1.5.png and N04-2.png at 100%, 150% and 200%. Headless tests cover both themes at all three scales with bundled fonts only. | Native Linux and macOS checks pending. Fallback covers common Chinese and Japanese characters with partial Unicode coverage. N05 replaces the transient folder-pair preview with the responsive review window. Preserve the embedded font notices for About. |
| N05 | Responsive main window prototype complete, native CI pending | Cargo.lock, crates/cleansync-api/src/{lib,portable}.rs, crates/cleansync-gui/Cargo.toml and src/, README.md, docs/testing.md, spec/N05-*.png | Windows x64 passed cargo fmt --all --check, cargo clippy --locked --workspace --all-targets -- -D warnings, cargo build --locked --workspace, cargo test --locked --workspace (34 passed), cargo build --locked --workspace --release and the inline version check. Tested six sizes at 100%, 150% and 200%, drag handles, editing through resize and tab scroll restoration. The first, middle and last pages of the million-file sample requested at most 16 rows per frame at 560 points high. Inspected native captures including N05-main.png, N05-compact.png, N05-drawer.png, N05-large.png, N05-dark.png and N05-small.png. Windows UI Automation verified collapse, restart, restore and the million-file option on a standalone release copy. | Linux and macOS native runs pending. Portable settings restore window size, splits and manual collapse. The window opens centered. Profiles, history and comparison results are synthetic. N10 connects real filters and folder editing, N23 connects persisted history. N06 is next. |
| N06 | CLI contracts and MCP discovery complete, native CI pending | Cargo.toml, Cargo.lock, crates/cleansync-core, crates/cleansync-api, crates/cleansync-cli, crates/cleansync-mcp, schemas/cli-v1.json, schemas/mcp-get-capabilities-v1.json, README.md, docs/testing.md | Windows x64 passed cargo fmt --all --check, cargo clippy --locked --workspace --all-targets -- -D warnings, cargo build --locked --workspace, cargo test --locked --workspace (39 passed), cargo build --locked --workspace --release and the inline version check. Tested CLI snapshots, closed stdin, stdout separation, codes 0, 2, 3, 4 and 7, and MCP requests over real pipes including invalid inputs. Independently validated 12 release CLI responses and the release get_capabilities result with Test-Json. | Native Linux and macOS checks pending. CLI schema version 1 covers version, help, schema, doctor and structured errors. Doctor checks normal portable startup and may create or migrate settings. The sole MCP tool is read-only get_capabilities. Extend the schemas and both discovery surfaces as commands become functional. N07 is next. |
| N07 | Multi-pair profile model complete, native CI pending | Cargo.toml, Cargo.lock, crates/cleansync-core/Cargo.toml, crates/cleansync-core/src/profile.rs and profile/roots.rs, crates/cleansync-api/src/lib.rs and tests/profiles.rs, fixtures/two-pair-profile.toml, README.md, docs/testing.md | Windows x64 on Rust 1.100.1 passed cargo fmt --all --check, cargo clippy --locked --workspace --all-targets -- -D warnings, cargo build --locked --workspace, cargo test --locked --workspace (49 passed, including 10 N07 tests), cargo build --locked --workspace --release and the inline version check. Tested the section 9 TOML, UUIDs through edits, defaults, custom options, malformed input, temporary exclusions and offline validation. Native temporary directories covered missing roots, matching names and Windows junction collisions. | Linux and macOS native runs pending, including Unix symlink and non-UTF-8 tests. Resolve relative roots against the profile directory after applying exclusions. Run preparation checks existing ancestors without creating destinations. Recheck volume identity, permissions and collisions before writes in later tasks. N08 adds pattern matching. Profile management and UI wiring remain in later tasks. |
| N08 | Ignore matching complete, native CI pending | Cargo.toml, Cargo.lock, crates/cleansync-core, crates/cleansync-api, crates/cleansync-gui/src/tests.rs, README.md, docs/testing.md | Windows x64 on Rust 1.100.1 passed cargo fmt --all --check, cargo clippy --locked --workspace --all-targets -- -D warnings, cargo build --locked --workspace, cargo test --locked --workspace (59 passed, including 10 N08 tests), cargo build --locked --workspace --release and the inline version check. Matched decisions and exclusion origins for 28 paths against Git 2.54.0.windows.1 check-ignore --verbose --no-index. Covered tracked paths, nested rules, ignored parents, selections through .., plain folders, worktrees, destination-only protection, overrides, validation and multiline TOML and JSON round trips. | Native Linux and macOS pending. See section 4 for case handling. N09 should build a DirectoryFilter per resolved pair, check root_exclusion before traversal, share child scopes and preserve excluded and failed outcomes. N10 connects GUI controls, N11 exposes scan and explain through CLI and MCP, N15 protects ignored descendants during planning. |
| N09 | Read-only scanner complete, native CI pending | Cargo.toml, Cargo.lock, crates/cleansync-core/Cargo.toml and src/{lib,filter,filter/git,profile/roots,scan,scan/scanner,scan/scanner/directory,scan/scanner/listing}.rs, crates/cleansync-api/src/lib.rs and tests/scanner.rs, README.md, docs/testing.md | Windows x64 on Rust 1.100.1 passed cargo fmt --all --check, cargo clippy --locked --workspace --all-targets -- -D warnings, cargo build --locked --workspace, cargo test --locked --workspace (71 passed, including 12 N09 tests), cargo build --locked --workspace --release and the inline version check. Repeated the scanner suite 12 times. Covered serial and parallel equivalence, long Unicode paths, excluded offline pairs, missing targets, ignored trees, junction loops, locked rules, disappearing folders and roots, and cancellation before, during and at the end of traversal. | Native Linux and macOS pending, including Unix names and sockets. Network and physical drive tests and tuning remain pending. Run RunRequest::scan off the UI thread in N10 and expose it in N11. Use ScanReport::require_complete for destructive planning, preserve root_exclusion, links, ignored descendants and type conflicts. N12 handles comparisons and collisions. N15 tests deletion plans. Revalidate before writes. |
| N10 | Desktop scan and filter controls complete, native CI pending | Cargo.lock, crates/cleansync-core/src/{filter,filter/git,job,profile,scan/scanner,scan/scanner/directory,scan/scanner/listing}.rs, crates/cleansync-api/tests/ignore.rs, crates/cleansync-gui/Cargo.toml and src/, README.md, docs/testing.md, spec/N10-0.png through N10-7.png | Windows x64 on Rust 1.100.1 passed cargo fmt --all --check, cargo clippy --locked --workspace --all-targets -- -D warnings, cargo build --locked --workspace, cargo test --locked --workspace (78 passed), cargo build --locked --workspace --release and the inline version check. Tested picker responses, adding, removing and reordering pairs, exclusions and reset, invalid line numbers, nested rules, background scan, pause, resume, cancellation, partial errors, counts and ignored details. Inspected native captures of frames 02, 05, 06, 07 and the scan tabs. Short-window filter layout checked at 100%, 150% and 200%. | Native Linux and macOS pending. Picker tests injected acceptance and cancellation. Session profiles use the portable data directory for relative paths until disk profile management in N23. Compare shows the All files inventory and Ignored explanations. N11 exposes scans to agents. N12 and N13 add comparison, changes, conflicts and tree review. Synchronization remains disabled for real scans. |
| N11 | CLI and MCP inspection complete, native CI pending | Cargo.toml, Cargo.lock, crates/cleansync-core/src/{lib,profile,scan,scan/scanner}.rs, crates/cleansync-api and crates/cleansync-cli manifests and inspection modules, CLI output, startup and integration tests, crates/cleansync-mcp/src/lib.rs, schemas/, README.md, docs/testing.md | Windows x64 on Rust 1.100.1 passed cargo fmt --all --check, cargo clippy --locked --workspace --all-targets -- -D warnings, cargo build --locked --workspace, cargo test --locked --workspace (85 passed, 7 new), cargo build --locked --workspace --release and the inline version check. Validated CLI and MCP results with Test-Json. Covered CLI and stdio parity, overrides, pruned trees, nested rules, TOML pair IDs, protected roots, incomplete coverage, byte and row caps, stale cursors, timeouts, worker cancellation and client cancellation. | Native Linux and macOS and manual Ctrl+C pending. scan_folder and explain_ignore are read-only foreground requests. Scans accept one path or a TOML file, default to summaries and return up to 200 rows per page within 128 KiB of compact result JSON. Each continuation rescans and checks the visible inventory. Pass the original folder as root for point explanations. N14 adds comparison pagination. Persistent job tracking and named profile management remain separate tasks. |
| N12 | Read-only comparison engine complete, native CI pending | Cargo.toml, Cargo.lock, crates/cleansync-core/Cargo.toml and src/{lib,compare,compare/content,compare/tests,scan,scan/scanner,scan/scanner/listing}.rs, crates/cleansync-api/src/lib.rs and tests/comparison.rs, README.md, docs/testing.md | Windows x64 on Rust 1.100.1 passed cargo fmt --all --check, cargo clippy --locked --workspace --all-targets -- -D warnings, cargo build --locked --workspace, cargo test --locked --workspace (96 passed, 11 new), cargo build --locked --workspace --release and the inline version check. Repeated cargo test --locked -p cleansync-api --test comparison eight times. Checked all four methods, unchanged trees, file/folder mismatches, case and normalization aliases, missing and coarse times, pruned and inaccessible paths, changed files, a substituted junction, lost roots and cancellation. | Native Linux and macOS, physical volumes, network shares and performance benchmarks pending. Use ScanReport::compare on a worker thread for N13 and N14. CompareOptions defaults to exact recorded nanoseconds and accepts known pair-specific precision without probing devices. Name aliases require review even on case-sensitive volumes. For N15 require report.scan().require_complete(), preserve protected roots and descendants, and handle Changed with newer = None without inferring which side is newer. |
| N13 | Desktop comparison review complete, native CI pending | crates/cleansync-gui/src/{lib,dialogs,review,sample,scan,table,workspace,tests,tests/review,tests/scanning}.rs, README.md, docs/testing.md, spec/N13-0.png through N13-10.png | Windows x64 passed cargo fmt --all --check, cargo clippy --locked --workspace --all-targets -- -D warnings, cargo build --locked --workspace, cargo test --locked --workspace (101 passed, 5 new N13 tests), cargo build --locked --workspace --release and the inline version check. Covered frame 03 comparison methods and Cancel, all four tabs in desktop and compact layouts without changing totals, icon accessibility names and tooltips, background sorting/search/action filters, 26-level shared tree expansion, ignored-only parent folder hiding, multi-pair grouping with per-pair and combined counts, and keyboard navigation across rows and group headers. Inspected native captures N13-0.png through N13-10.png across wide, compact, modal and dark states. | Native Linux and macOS checks pending. Symbolic links and junctions remain skipped with Follow symbolic links disabled in frame 03. Synchronization remains disabled until planning and execution (N15–N22). N14 is next, exposing comparisons and verification through CLI and MCP. |
| N14 | CLI and MCP comparison and verification complete, native CI pending | crates/cleansync-core/src/{compare,profile,scan}.rs, crates/cleansync-api/src/inspection.rs and inspection/{compare,page}.rs, crates/cleansync-cli/src/{main,inspection,output}.rs and tests/{comparison,startup}.rs, crates/cleansync-mcp/src/lib.rs, schemas/{cli-v1,mcp-compare-folders-v1,mcp-verify-sync-v1}.json, README.md, docs/testing.md | Windows x64 passed cargo fmt --all --check, cargo clippy --locked --workspace --all-targets -- -D warnings, cargo test --locked --workspace (107 passed, 6 new N14 tests), cargo build --locked --workspace --release and the inline version check. Validated release CLI and MCP compare/verify outputs (positive and negative cases) with Test-Json against Draft 2020-12 schemas. Covered GUI fixture parity, all four comparison methods, content verification (blake3 and byte_by_byte) with exit 0 on match and exit 9 on mismatch or missing destination, ignored-file preservation, 128 KiB byte-budgeted cross-interface pagination, cursor invalidation on content/timestamp/filter/method/cross-command changes, multi-pair TOML profiles with offline pair exclusions, and exit codes 0, 2, 4, 6, 7, 8 and 9. | Native Linux and macOS checks and manual Ctrl+C testing remain pending. compare_folders and verify_sync are read-only foreground tools sharing the single-inspection concurrency guard. N15 is next, building deterministic Update and Mirror sync plans in core. |
| N15 | Update and Mirror planning complete, native CI pending | crates/cleansync-core/src/{lib,plan,profile}.rs, crates/cleansync-api/src/lib.rs and tests/planning.rs, docs/testing.md | Windows x64 passed cargo fmt --all --check, cargo clippy --locked --workspace --all-targets -- -D warnings, cargo test --locked --workspace (113 passed, 6 new N15 tests), cargo build --locked --workspace --release and the inline version check. Covered Update defaults, Mirror deletions, protected-descendant ancestor preservation, file/folder and case-collision descendant protection, top-down create and bottom-up delete ordering, empty-source and large-deletion warnings, permanent-deletion warnings, incomplete scan rejection, unsupported mode rejection, protected roots and deterministic multi-pair action digests. | Native Linux and macOS checks pending. Two-way and Custom planning remain in N25/N26. N16 is next, persisting immutable plans, approval binding, revalidation and cross-process write locks. |
| N16 | Plan persistence, revalidation and write locks complete, native CI pending | crates/cleansync-core/src/{lib,plan,profile,profile/roots}.rs, crates/cleansync-api/src/{lib,plan_store}.rs and tests/plan_store.rs, docs/testing.md | Windows x64 passed cargo fmt --all --check, cargo clippy --locked --workspace --all-targets -- -D warnings, cargo test --locked --workspace (116 passed, 3 new N16 tests), cargo build --locked --workspace --release and the inline version check. Covered atomic immutable plan storage, BLAKE3 action-digest approval binding, derived override plans requiring new IDs and blocking protected-path overrides, expiry, stale file and .gitignore revalidation, tamper detection, and cross-process overlapping write locks with crash recovery after killing a child lock holder. | Native Linux and macOS checks pending. N17 is next, enforcing MCP policy, limits, audit logging and live policy rechecks. |
| N17 | MCP policy enforcement and audit logging complete, native CI pending | crates/cleansync-api/src/{lib,policy,portable}.rs and tests/mcp_policy.rs, crates/cleansync-mcp/src/lib.rs, crates/cleansync-cli/src/{main,output}.rs and tests/startup.rs, schemas/{cli-v1,mcp-get-capabilities-v1}.json, docs/testing.md | Windows x64 passed cargo fmt --all --check, cargo clippy --locked --workspace --all-targets -- -D warnings, cargo test --locked --workspace (119 passed, 3 new N17 tests plus live stdio policy/audit checks), cargo build --locked --workspace --release and the inline version check. Covered default read_only access, additive/update/full_sync permissions, allow_delete, allow_profile_changes, allow_disable_gitignore, file and MB limits, external human approval requirement, live policy reload between planning and execution, invalid [mcp] startup rejection, and JSONL audit logging under logs/mcp-audit.jsonl. | Native Linux and macOS checks pending. N18 is next, wiring frames 01, 04 and 14 plus CLI/MCP planning tools. |
| N18 | Review, approval and planning flow complete, native CI pending | crates/cleansync-core/src/profile.rs, crates/cleansync-api/src/inspection.rs and inspection/plan.rs, crates/cleansync-cli/src/{main,inspection,output}.rs and tests/{planning,startup}.rs, crates/cleansync-mcp/src/lib.rs, crates/cleansync-gui/src/{lib,dialogs,review,sample,scan,table,workspace}.rs and tests/{review,scanning}.rs, schemas/{cli-v1,mcp-create-sync-plan-v1,mcp-get-sync-plan-v1,mcp-list-changes-v1}.json, docs/testing.md | Windows x64 passed cargo fmt --all --check, cargo clippy --locked --workspace --all-targets -- -D warnings, cargo test --locked --workspace (122 passed, 3 new N18 tests), cargo build --locked --workspace --release and the inline version check. Verified frames 01 (Confirm deletions), 04 (Synchronization) and 14 (MCP permissions), per-row skip overrides, explicit human approval and cancellation, CLI plan/plan show/plan approve, MCP create_sync_plan/get_sync_plan/list_changes, cross-interface cursor pagination and identical action digests across adapters. | Native Linux and macOS checks pending. File transfer execution starts in N19. |
| N19 | Safe staged copying complete, native CI pending | crates/cleansync-core/Cargo.toml and src/{lib,copy}.rs, crates/cleansync-api/src/lib.rs and tests/copy.rs, docs/testing.md | Windows x64 passed cargo fmt --all --check, cargo clippy --locked --workspace --all-targets -- -D warnings, cargo test --locked --workspace (125 passed, 3 new N19 tests), cargo build --locked --workspace --release and the inline version check. Verified real staged replacement with timestamp preservation, BLAKE3 verification and zero-write rerun, plus fault-injected disk-full, quota, flush, verification, mid-copy volume swap, locked-rename, transient retry, mid-write cancellation, volume/free-space preflight, per-device concurrency ceilings and orphan staging cleanup. | Native Linux and macOS checks pending. N20 is next, implementing guarded Trash and permanent removal. |
| N20 | Guarded removal complete, native CI pending | crates/cleansync-core/Cargo.toml and src/{lib,remove}.rs, crates/cleansync-api/src/lib.rs and tests/remove.rs, docs/testing.md | Windows x64 passed cargo fmt --all --check, cargo clippy --locked --workspace --all-targets -- -D warnings, cargo test --locked --workspace (128 passed, 3 new N20 tests), cargo build --locked --workspace --release and the inline version check. Verified sandboxed Trash removal in bottom-up order, protected-descendant preservation, pair halting without fallback when Trash is unavailable, explicit allow_permanent permission for permanent deletions, halted-pair skipping, stale-target rejection and non-empty directory protection with zero archive creation. | Native Linux and macOS checks pending. N21 is next, coordinating jobs, progress/throughput samples, history and recovery. |
| N21 | Job coordination, telemetry and history complete, native CI pending | crates/cleansync-api/src/{lib,history,jobs}.rs and tests/jobs.rs, docs/testing.md | Windows x64 passed cargo fmt --all --check, cargo clippy --locked --workspace --all-targets -- -D warnings, cargo test --locked --workspace (131 passed, 3 new N21 tests), cargo build --locked --workspace --release and the inline version check. Verified frame 09 aggregate/per-worker progress samples, pause exclusion, stall handling, ETA estimation, independent Last sync and Log persistence, 168-hour overdue boundary, interrupted-job recovery, dry runs, overlapping-run rejection and exact partial-failure reporting. | Native Linux and macOS checks pending. N21a is next, building device endpoint resolution and shared admission budgets. |
| N21a | Device budgets and fixed copy limits complete, native CI pending | crates/cleansync-core/src/{lib,budget}.rs, crates/cleansync-api/src/lib.rs and tests/budgets.rs, docs/testing.md | Windows x64 passed cargo fmt --all --check, cargo clippy --locked --workspace --all-targets -- -D warnings, cargo test --locked --workspace (134 passed, 3 new N21a tests), cargo build --locked --workspace --release and the inline version check. Verified copy concurrency override precedence and range validation, shared-device single-charge admission, deadlock-free opposite-direction concurrency, limit-decrease gating, UNC share grouping, conservative unknown-device sharing and global worker/file/buffer ceilings. | Native Linux and macOS checks pending. N21b is next, implementing adaptive copy control with deterministic trace replay. |
| N21b | Adaptive copy control complete, native CI pending | crates/cleansync-core/src/{lib,adaptive}.rs, crates/cleansync-api/src/{lib,adaptive_store}.rs and tests/adaptive.rs, docs/testing.md | Windows x64 passed cargo fmt --all --check, cargo clippy --locked --workspace --all-targets -- -D warnings, cargo test --locked --workspace (138 passed, 4 new N21b deterministic trace matrix tests), cargo build --locked --workspace --release and the inline version check. Verified 320/485/540/545 MiB/s plateau convergence, exact 5% gain and 15s cooldown boundaries, noisy/stall backoff and recovery, TinyFiles files/s vs byte rates, distorted/draining/workload-change resets, shared-endpoint probe serialization, HDD/unknown capping, manual cache isolation and TTL/host/device/corrupt hint validation. | Native Linux and macOS checks pending. N21c is next, wiring adaptive budgets into execution and running seeded concurrency, fault-injection and soak stress tests. |
| N21c | Adaptive execution stress tests complete, native CI pending | crates/cleansync-core/src/{budget,copy}.rs, crates/cleansync-api/src/jobs.rs and tests/adaptive_stress.rs, docs/testing.md | Windows x64 passed cargo fmt --all --check, cargo clippy --locked --workspace --all-targets -- -D warnings, cargo test --locked --workspace (141 passed, 3 new N21c stress tests), cargo build --locked --workspace --release and the inline version check. Wired shared DeviceBudget and AdaptiveCoordinator into execute_copies. Verified zero data divergence across Fixed(1), Fixed(4) and Auto on seeded multi-pair Update and Mirror trees, at-most-once commits with retries, zero-write reruns, hard-fault target survival, crash recovery and staging cleanup, pause/resume/cancel soak cycles and competing destination lock rejection. | Native Linux and macOS checks pending. N22 is next, connecting execution across GUI, CLI and MCP. |
| N22 | Execution wired across GUI, CLI and MCP, native CI pending | crates/cleansync-core/src/{profile,scan}.rs, crates/cleansync-api/src/{lib,history,jobs,inspection,inspection/execute}.rs, crates/cleansync-cli/src/{main,inspection,output}.rs and tests/{execution,startup}.rs, crates/cleansync-mcp/src/lib.rs, crates/cleansync-gui/src/{lib,dialogs,transfer,tests/scanning,tests/review}.rs, schemas/{cli-v1,mcp-get-capabilities-v1,mcp-apply-sync-plan-v1,mcp-get-job-status-v1,mcp-cancel-job-v1}.json, docs/testing.md | Windows x64 passed cargo fmt --all --check, cargo clippy --locked --workspace --all-targets -- -D warnings, cargo test --locked --workspace (143 passed, 2 new N22 CLI/MCP execution tests plus live GUI Frame 09/11 transfer verification), cargo build --locked --workspace --release and the inline version check. Implemented GUI Frame 09 transfer monitor with 60s throughput graph, Frame 10 Interrupted and Frame 11 Report, CLI apply/sync/jobs list/status/cancel with --dry-run and --copy-concurrency, and MCP apply_sync_plan/get_job_status/cancel_job under live policy and cross-process locks. | Native Linux and macOS checks pending. N23 is next, finishing persistent profiles, Frame 12/13 settings/history workflows and CLI/MCP profile & history tools. |
| N23 | Profile, settings and history workflows complete, native CI pending | crates/cleansync-core/src/profile.rs, crates/cleansync-api/src/{lib,portable,profiles_store,inspection,inspection/execute,inspection/plan,inspection/profiles}.rs, crates/cleansync-cli/src/{main,inspection,output}.rs and tests/{profiles_workflow,startup}.rs, crates/cleansync-mcp/src/lib.rs, crates/cleansync-gui/src/{lib,dialogs,editors,sample,sidebar,transfer,tests,tests/review}.rs, schemas/{cli-v1,mcp-list-profiles-v1,mcp-get-profile-v1,mcp-save-profile-v1,mcp-get-sync-history-v1}.json, docs/testing.md | Windows x64 passed cargo fmt --all --check, cargo clippy --locked --workspace --all-targets -- -D warnings, cargo test --locked --workspace (146 passed, 3 new N23 CLI/MCP/GUI tests), cargo build --locked --workspace --release and the inline version check. Verified portable ProfileStore with stable IDs across renames, duplicate fresh IDs, import/export, Frame 13 Copies per device persistence across restart, Frame 12 History, sidebar live Last sync with exact 168h overdue boundary and Log report opening, keyboard shortcuts, drag-and-drop, CLI profile/history/config commands and all 15 Section 8 MCP tools. | Native Linux and macOS checks pending. N24 is next, documenting unattended CLI scheduling and MCP workflows with live validation tests. |
| N24 | Unattended CLI scheduling and MCP docs complete, native CI pending | README.md, AGENTS.md, docs/{cli-guide,mcp-guide,testing}.md, crates/cleansync-cli/tests/unattended.rs | Windows x64 passed cargo fmt --all --check, cargo clippy --locked --workspace --all-targets -- -D warnings, cargo test --locked --workspace (148 passed, 2 new N24 unattended tests), cargo build --locked --workspace --release and the inline version check. Verified external scheduling from an unrelated working directory with stdin closed (success, offline source exit 4, unapproved Mirror exit 7, concurrent write contention exit 7) and validated all 15 Section 8 MCP tools and abrupt stdin disconnect handling over live stdio. | Native Linux and macOS checks pending. N25 is next, implementing per-pair two-way sync baselines and bidirectional execution. |
| N25 | Two-way baselines and bidirectional execution complete, native CI pending | crates/cleansync-core/src/{baseline,copy,lib,plan,remove}.rs, crates/cleansync-api/src/{baseline_store,inspection/plan,jobs,lib}.rs, crates/cleansync-api/tests/{planning,two_way_baselines}.rs, crates/cleansync-cli/tests/planning.rs, docs/testing.md | Windows x64 passed cargo fmt --all --check, cargo clippy --locked --workspace --all-targets -- -D warnings, cargo test --locked --workspace (152 passed, 4 new N25 baseline tests), cargo build --locked --workspace --release and the inline version check. Verified durable per-pair JSON baselines under baselines/ (atomic locked writes, zero external C deps), safe first-run without inferred deletions, bidirectional edits/deletions, simultaneous edit and edit-vs-delete conflicts, .gitignore protection on both sides, partial-failure baseline isolation and zero-write reruns. | Native Linux and macOS checks pending. N26 is next, adding Custom mode, conflict resolution UI/CLI/MCP and rename detection. |
| N26 | Conflict resolution, Custom rules and rename detection complete, native CI pending | crates/cleansync-core/src/{lib,plan,profile}.rs, crates/cleansync-api/src/{lib,inspection,inspection/{compare,execute,plan,profiles}}.rs, crates/cleansync-api/tests/{adaptive_stress,conflicts_and_custom,copy,jobs,mcp_policy,plan_store,planning,remove,two_way_baselines}.rs, crates/cleansync-cli/src/inspection.rs, crates/cleansync-cli/tests/{execution,planning,unattended}.rs, crates/cleansync-gui/src/{dialogs,lib,review,sample,scan,table,workspace,tests/review}.rs, schemas/, docs/testing.md | Windows x64 passed cargo fmt --all --check, cargo clippy --locked --workspace --all-targets -- -D warnings, cargo test --locked --workspace (156 passed, 4 new N26 tests), cargo build --locked --workspace --release and the inline version check. Verified Custom mode per-category rules, Frame 04 Custom selectors, Frame 08 Conflict resolution dialog, directional preview icons, CLI plan resolve, MCP create_sync_plan custom_rules/resolutions, unambiguous 1:1 BLAKE3 rename detection, ambiguous rename conflict escalation, disconnected share safety and zero overwrite on unresolved conflicts. | Native Linux and macOS checks pending. N27 is next, implementing GitHub release checking and GUI Frames 13 & 17. |
| N27 | GitHub release checking and Frames 13/17 complete, native CI pending | crates/cleansync-api/src/{lib,updates}.rs, crates/cleansync-api/tests/updates.rs, crates/cleansync-gui/src/{dialogs,lib,tests/review}.rs, docs/testing.md | Windows x64 passed cargo fmt --all --check, cargo clippy --locked --workspace --all-targets -- -D warnings, cargo test --locked --workspace (159 passed, 3 new N27 tests), cargo build --locked --workspace --release and the inline version check. Verified SemVer comparison, draft/prerelease filtering, OS/arch asset matching, unsupported targets, HTTP rate-limit and offline handling against a local HTTP fixture server, default-on startup check, explicit opt-out making zero requests, quiet offline startup, Frame 13 manual inline status, Frame 17 dismissal with zero downloads and zero CLI/MCP startup requests. | Native Linux and macOS checks pending. N28 is next, implementing signed release verification, Frame 18 progress, staged replacement and rollback. |
| N28 | Verified release install, Frame 18 and rollback complete, native CI pending | crates/cleansync-api/Cargo.toml, crates/cleansync-api/src/{lib,update_install}.rs, crates/cleansync-api/tests/update_install.rs, crates/cleansync-gui/src/{dialogs,lib,tests/review}.rs, docs/testing.md | Windows x64 passed cargo fmt --all --check, cargo clippy --locked --workspace --all-targets -- -D warnings, cargo test --locked --workspace (162 passed, 3 new N28 tests), cargo build --locked --workspace --release and the inline version check. Verified anchored signed manifest verification, expiry, consent recheck, BLAKE3 digest/size validation, cancellation cleanup, busy-job and cross-process write-lock deferral, staging beside executable, automatic rollback on failed restart, orphan backup cleanup, Frame 18 progress UI and full survival of portable settings and profiles. | Native Linux and macOS checks pending. N28a is next, validating the whole application against all five Section 10 end-to-end scenarios. |
| N28a | Whole-application validation complete, native CI pending | crates/cleansync-cli/tests/e2e_scenarios.rs, docs/testing.md | Windows x64 passed cargo fmt --all --check, cargo clippy --locked --workspace --all-targets -- -D warnings, cargo test --locked --workspace (167 passed, 5 new Section 10 E2E scenarios), cargo build --locked --workspace --release and the inline version check. Verified Everyday backup (GUI/API->CLI->MCP), Interface parity with independent filesystem manifests, Unsafe Mirror guards (offline source, missing approval, post-preview mutation, live MCP policy revocation), Interrupted transfer recovery & reconciliation, and Upgrade + failed-restart rollback using the real compiled binary. Recorded the complete 12-subsystem coverage matrix in docs/testing.md. | Native Linux and macOS checks pending. N29 is next, measuring startup, idle, 1M virtualization, cancellation, and serial/fixed/Auto transfer benchmarks. |
| N29 | Performance measurement and advanced-mode parity complete, multi-hardware matrix pending | benchmarks/{run_benchmarks.ps1,RESULTS.md}, crates/cleansync-api/tests/adaptive_stress.rs, docs/testing.md | Windows x64 (Ryzen 7 5800H, 15.4 GB RAM, NTFS NVMe) passed cargo fmt --all --check, cargo clippy --locked --workspace --all-targets -- -D warnings, cargo test --locked --workspace (168 passed, including seeded TwoWay/Custom serial/fixed/Auto parity), cargo build --locked --workspace --release and benchmarks/run_benchmarks.ps1 (-Repeats 5). Recorded 23.6 ms CLI startup, 29.2 ms portable doctor startup, 10.0-15.5 MB peak RAM, 28.8 ms cancel latency, 28.4 ms 500-file+pruned scan, 568.7 MiB/s large-file throughput at Fixed(4) and conservative Auto fallback on unprivileged Unknown devices. | Untested hardware (HDD, SATA SSD, USB, SMB/NFS, cold-cache, Linux, macOS, FreeFileSync comparison) documented honestly in benchmarks/RESULTS.md. N30 is next, verifying responsive design, themes, DPI scales and accessibility. |
| N30 | Design and accessibility verification complete, native Linux/macOS visual runs pending | crates/cleansync-gui/src/tests/review.rs, docs/{design-verification,testing}.md | Windows x64 passed cargo fmt --all --check, cargo clippy --locked --workspace --all-targets -- -D warnings, cargo test --locked --workspace (169 passed, including full 6-size x 3-DPI x light/dark + Unicode + tall-dialog acceptance test), cargo build --locked --workspace --release and the inline version check. Audited all 26 FigCraft frames, profile drawer 19A and 3 action tooltip overlays in docs/design-verification.md with intentional deviations documented. | Native Linux (Wayland/X11) and macOS visual verification pending CI. N31 is next, validating standalone release artifacts and completing Section 12 readiness checks. |
| N31 | Release artifact validation complete on Windows x64; Linux/macOS CI and publish governance pending | docs/{release-readiness,testing}.md | Windows x64 passed cargo fmt --all --check, cargo clippy --locked --workspace --all-targets -- -D warnings, cargo test --locked --workspace (169 passed), cargo build --locked --workspace --release, cargo run --locked --release -- --version, single-bin target check (["cleansync"], 20.24 MB stripped LTO) and isolated standalone binary smoke test (CLI sync/verify/.gitignore/doctor + live 15-tool MCP stdio from an unrelated directory without repo or assets/). | All N01–N31 implementation and validation tasks complete on Windows x64. Remaining pre-public-release items documented in docs/release-readiness.md: native Linux/macOS CI runs, extended hardware matrix benchmarks, final license/OS matrix and official GitHub release signing key. |
| N32 | Profile and tree controls complete on Windows x64; native Linux/macOS CI pending | crates/cleansync-gui/src/{controls,dialogs,editors,review,table,workspace,tests,tests/review,tests/scanning}.rs, docs/testing.md, spec/PLAN.md | Windows x64 passed cargo fmt --all --check, cargo clippy --locked --workspace --all-targets -- -D warnings, cargo test --locked --workspace (170 passed, including n32_profile_and_tree_controls_end_to_end), cargo build --locked --workspace --release and cargo run --locked --release -- --version. Verified Edit profile link and Frame 02 respect_gitignore, distinct Update file-plus / Mirror / Two-way / Custom icons in toolbar & Frame 04, Expand All / Collapse All with narrow icon-only degradation, disabled flat/empty states, shared tree expansion, nearest-ancestor focus recovery on collapse, unchanged plan digest with zero rescans and O(1) FoldState toggles. | Native Linux and macOS checks pending CI. N33 is next, implementing the file bypass model and policy across core, API, CLI and MCP. |
| N33 | File bypass model and policy complete on Windows x64; native Linux/macOS CI pending | crates/cleansync-core/src/{lib,profile,filter,filter/git,filter/rules,scan,scan/scanner,scan/scanner/directory,plan}.rs, crates/cleansync-api/src/{lib,plan_store,policy,profiles_store,inspection,inspection/{compare,execute,plan,profiles}}.rs, crates/cleansync-api/tests/bypasses.rs, crates/cleansync-cli/src/inspection.rs, crates/cleansync-cli/tests/bypasses.rs, crates/cleansync-mcp/src/lib.rs, schemas/, AGENTS.md, docs/{cli-guide,mcp-guide,testing}.md, spec/PLAN.md | Windows x64 passed cargo fmt --all --check, cargo clippy --locked --workspace --all-targets -- -D warnings, cargo test --locked --workspace (175 passed, including 5 new N33 API/CLI/MCP bypass suites), cargo build --locked --workspace --release and cargo run --locked --release -- --version. Regenerated schemas/cli-v1.json and all 15 schemas/mcp-*-v1.json. Verified legacy profiles, pair reorder preservation & root-change invalidation, duplicate names across pairs with untouched siblings on disk, nested/same-file/include/Two-way opposite-side precedence, pruned-parent & .git/traversal rejection, Mirror missing-source protection, stale approval/rule revalidation, and fail-closed MCP policy & revocation. | Native Linux and macOS checks pending CI. N34 is next, implementing the Ignored and Filters bypass workflow in the desktop GUI (frames 05, 07, 22, 25 and 28–30). |
| N34 | Ignored and Filters bypass workflow complete on Windows x64; native Linux/macOS CI pending | crates/cleansync-gui/src/{dialogs,editors,lib,sample,scan,sidebar,table,transfer,workspace,tests/review}.rs, docs/testing.md, spec/PLAN.md | Windows x64 passed cargo fmt --all --check, cargo clippy --locked --workspace --all-targets -- -D warnings, cargo test --locked --workspace (176 passed, including n34_ignored_and_filters_bypass_workflow_end_to_end), cargo build --locked --workspace --release and cargo run --locked --release -- --version. Verified Frames 05, 07, 22, 25 and 28–30: eligible file Bypass rule rows vs pruned folder Frame 07, one-time & saved bypass flows, unsaved profile naming, failed-save error retention, restart persistence, staged removal in Filters with Cancel/Apply, temporary bypass reset on switch/completion/fresh compare, zero writes until approval and byte-identical .gitignore. | Native Linux and macOS checks pending CI. N35 is next, implementing Transfer full-path tooltips and structured issue history reports (frames 09–11 and 31–33). |
| N35 | Transfer paths and structured issue history complete on Windows x64; native Linux/macOS CI pending | crates/cleansync-core/src/copy.rs, crates/cleansync-api/src/{lib,history,jobs,inspection/execute}.rs, crates/cleansync-api/tests/{adaptive_stress,issue_history,jobs}.rs, crates/cleansync-cli/tests/e2e_scenarios.rs, crates/cleansync-gui/src/{dialogs,sample,sidebar,transfer,tests/review}.rs, schemas/, docs/testing.md, spec/PLAN.md | Windows x64 passed cargo fmt --all --check, cargo clippy --locked --workspace --all-targets -- -D warnings, cargo test --locked --workspace (179 passed, including 3 new N35 API/GUI tests), cargo build --locked --workspace --release and cargo run --locked --release -- --version. Regenerated schemas/cli-v1.json and MCP schemas. Verified Frame 31 focusable full-path tooltips in Recent activity across both directions & duplicate pair names, timestamp metadata warnings vs intact-original failed writes, >200 issues persisted independent of the activity buffer, legacy JSON record loading, preserved paths after profile root edits, Frames 32–33 ordered Reports and GUI/CLI/MCP outcome parity. | Native Linux and macOS checks pending CI. N36 is next, implementing Frame 34 About dialog and embedded GPL-3.0-or-later license viewing. |
| N36 | About dialog and embedded GPL/third-party notices complete on Windows x64; native Linux/macOS CI pending | crates/cleansync-gui/src/{dialogs,lib,theme,tests/review}.rs, docs/testing.md, spec/PLAN.md | Windows x64 passed cargo fmt --all --check, cargo clippy --locked --workspace --all-targets -- -D warnings, cargo test --locked --workspace (180 passed, including n36_about_dialog_and_embedded_licenses_work_from_empty_directory), cargo build --locked --workspace --release and cargo run --locked --release -- --version. Verified Frame 34 About dialog with embedded CleanSync icon, actual version, platform label, copyright, GNU General Public License v3.0 or later designation, offline embedded GPLv3 text viewer, Third-party notices and both bundled font licenses from an empty directory. | Native Linux and macOS checks pending CI. N37 is next, running the V2 visual, accessibility, gallery and release verification pass. |
| N37 | V2 visual, accessibility, gallery and release checks complete on Windows x64; native Linux/macOS CI pending | crates/cleansync-gui/src/{scan,tests/review}.rs, docs/screenshots/{review,all-files,ignored,filters,comparison}.png, docs/{design-verification,release-readiness,testing}.md, spec/PLAN.md | Windows x64 passed cargo fmt --all --check, cargo clippy --locked --workspace --all-targets -- -D warnings, cargo test --locked --workspace (181 passed, including n37_v2_visual_matrix_keyboard_and_tooltip_verification across 6 sizes x 3 DPI x Light/Dark), cargo build --locked --workspace --release (single bin ["cleansync"], 20.94 MB stripped LTO), cargo run --locked --release -- --version, isolated standalone binary smoke test (CLI doctor/sync/verify + live 15-tool MCP stdio), relative Markdown link check (0 broken links across 8 files), and full-resolution visual/privacy inspection of all 5 refreshed README gallery PNGs (clean relative .gitignore sources, zero private paths). | All V2 follow-up tasks N32–N37 complete on Windows x64. Native Linux and macOS CI checks and extended hardware benchmarks remain documented in docs/release-readiness.md. |
| N38 | Confirmed outcome events complete on Windows x64 | crates/cleansync-core/src/{event,copy,remove,remove/windows_bin,job,budget,lib}.rs, crates/cleansync-api/tests/{live_progress,copy,remove,adaptive_stress}.rs | Windows x64 passed fmt, Clippy, the workspace tests (218 passed) and the release build. A throwaway run recycled 30 files through the real Recycle Bin, paused after 10 and resumed the rest. | Native Linux and macOS runs pending. |
| N39 | Overall and stage progress complete on Windows x64 | crates/cleansync-api/src/{progress,jobs,lib}.rs, crates/cleansync-api/tests/{live_progress,jobs,truthful_deletions}.rs | Windows x64 passed fmt, Clippy, the workspace tests (218 passed) and the release build. Simulated clocks cover rounding, rates and coalescing. | Native Linux and macOS runs pending. |
| N40 | Shared progress fields complete on Windows x64 | crates/cleansync-api/src/{progress,lib,inspection/execute}.rs, schemas/{cli-v1,mcp-get-job-status-v1}.json, docs/{cli,mcp}-guide.md | Windows x64 passed fmt, Clippy, the workspace tests (218 passed) and the release build. Older snapshots still load. | The CLI prints only a final result, so live progress reaches the desktop app and MCP. |
| N41 | Transfer monitor complete on Windows x64 | crates/cleansync-gui/src/{monitor,transfer,dialogs,controls,lib}.rs, crates/cleansync-gui/src/tests/{monitor,review}.rs, docs/{design-verification,testing}.md | Windows x64 passed fmt, Clippy, the workspace tests (218 passed) and the release build. Rendered images were compared with frames 35–40. | Not yet watched during a real sync in the app window. |
| N42 | Whole-folder recycling complete on Windows x64 | crates/cleansync-core/src/{remove,remove/windows_bin,drive}.rs, crates/cleansync-api/tests/remove.rs | Windows x64 passed fmt, Clippy, the workspace tests (216 passed) and the release build. Real Recycle Bin runs with throwaway files took 0.38 s for 200 files in 5 whole folders and 1.5 s one by one. A folder with a locked file fell back to single entries. | Hard disks, Linux and macOS untested. |
| N43 | Simple copy limits complete on Windows x64 | crates/cleansync-core/src/{budget,copy,drive}.rs, crates/cleansync-api/src/{jobs,portable}.rs, crates/cleansync-gui/src/transfer.rs, crates/cleansync-api/tests/{budgets,copy_stress}.rs, crates/cleansync-cli/tests/execution.rs | Windows x64 passed fmt, Clippy, the workspace tests (216 passed) and the release build. Auto chose 4 on an NVMe SSD. | Hard disk and USB detection, Linux and macOS untested. |
| N44 | Two executables and joint updates complete on Windows x64 | crates/cleansync-gui/{src/main.rs,build.rs,tests/startup.rs}, crates/cleansync-cli/src/main.rs, crates/cleansync-api/src/{cli_process,update_install,updates,portable}.rs, .github/workflows/ci.yml, docs, schemas | Windows x64 passed fmt, Clippy, the workspace tests and the release build. A real MCP server was stopped during an update from local signed files. | Stopping processes on Linux and macOS is not compiled or run yet. |
| N45 | Checksum-based updates complete on Windows x64 | .github/workflows/release.yml, crates/cleansync-api/src/{updates,update_install}.rs, crates/cleansync-api/tests/{updates,update_install}.rs, crates/cleansync-api/tests/support/release.rs, docs | Windows x64 passed fmt, Clippy, the workspace tests (221 passed) and the release build. The HTTPS transport downloaded a 13 MB file from a public GitHub release, and its SHA-256 matched. | The release workflow has not run. No live release list has been read (GitHub answered with its rate limit), and no update from a real CleanSync release has been tested. Linux and macOS are not compiled yet. |
