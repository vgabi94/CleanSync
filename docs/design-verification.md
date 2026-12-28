# CleanSync Design & Accessibility Verification (N30 & N37)

This report covers the original N30 desktop design (26 frames, profile drawer
`19A`, three action tooltips and responsive layout checks) and the N37 V2
verification pass covering the revised V1 screens and new V2 frames 26–34
(see the [implementation backlog](../spec/PLAN.md#13-neon-implementation-tasks)).

## Automated Acceptance Matrix

Verified by `n30_design_resize_themes_dpi_unicode_and_accessibility_acceptance`,
`n37_v2_visual_matrix_keyboard_and_tooltip_verification`, and the full 34-test
`cleansync-gui` suite on Windows x64:

- **Six target window sizes:** `760×560`, `900×540`, `980×560`, `996×540`, `1120×660`, `1440×900`
- **Three DPI scales:** `100%` (`1.0`), `150%` (`1.5`), `200%` (`2.0`)
- **Themes:** Light and Dark (`theme::light()`, `theme::dark()`)
- **Typography & Unicode:** Bundled Inter + Noto Sans fallback fonts covering Latin, accented Latin (`café/résumé`), Cyrillic (`отчёт/данные`), and CJK (`ドキュメント/設計書`) paths with embedded license notices accessible from **About**.
- **Accessibility & keyboard navigation:** AccessKit roles and explicit labels on toolbar controls, folder browse buttons, sidebar rows, independent Log buttons, action pills, tab headers, sort headers, and modal dialogs; arrow-key tree navigation & expansion (`Left`/`Right`/`Up`/`Down`/`Home`/`End`); global shortcuts (`Ctrl+N`, `Ctrl+,`, `Ctrl+H`, `Ctrl+R`, `F5`).
- **Resize invariants:** Crossing the sidebar collapse threshold (`996 pt`) and returning preserves comparison results, totals, active tab, editing focus, and scroll anchors without re-scanning; tall dialogs (`Filters`, `Synchronization`, `Settings`, `ConfirmSync`, `UpdateAvailable`) scroll internally while keeping confirmation/cancellation buttons inside viewport bounds even at `760×560 @ 200%`.

## Portable cache and profile compatibility

Frame 04 offers Update, Mirror and Two-way. Frame 13 includes the default-on cleanup checkbox. Frame 41 shows the active cache as protected on both sides, with no bypass. See [Synchronization](../spec/sync-methods.png), [Settings](../spec/update-13.png) and [Ignored cache](../spec/ignored-cache.png).

## Frame-by-Frame Verification Against `CleanSync.figcraft`

| Frame | Design Reference | Implementation Location | Status |
|---|---|---|---|
| Main | `CleanSync / Review changes` (1120×660) | `workspace.rs`, `sidebar.rs`, `table.rs` | Verified |
| 01 | `01 Confirm deletions` | `dialogs.rs` (`Dialog::ConfirmSync`) | Verified |
| 02 | `02 Folder pairs` | `editors.rs` (`Dialog::EditPairs`) | Verified |
| 03 | `03 Comparison` | `dialogs.rs` (`Dialog::Comparison`) | Verified (see deviation #1) |
| 04 | `04 Synchronization` | `dialogs.rs` (`Dialog::SyncSettings`) | Verified (Update, Mirror, Two-way) |
| 05 | `05 Filters` | `editors.rs` (`Dialog::Filters`) | Verified (multiline validation + line numbers) |
| 06 | `06 Scanning` | `scan.rs` (`Dialog::Scanning`) | Verified (Pause, Resume, Cancel) |
| 07 | `07 Ignored paths` | `scan.rs` (`Dialog::Ignored`) | Verified (rule, source file, line number) |
| 08 | `08 Conflict` | `dialogs.rs` (`Dialog::Conflict`) | Verified (Skip, Replace destination, Replace source) |
| 09 | `09 Transfer` (`Transfer monitor` 1060×526) | `monitor.rs` (`Dialog::Transferring`) | Verified (60s throughput graph, active files, Recent activity, responsive 760×560 split) |
| 10 | `10 Interrupted` | `transfer.rs` (`Dialog::Interrupted`) | Verified (Retry, View report, Done) |
| 11 | `11 Report` | `transfer.rs` (`Dialog::Report`) | Verified (totals, failures, View history, Done) |
| 12 | `12 History` | `dialogs.rs` (`Dialog::History`) | Verified (persisted runs + Report launcher) |
| 13 | `13 Settings` | `dialogs.rs` (`Dialog::Settings`) | Verified (Appearance, `.gitignore`, updates opt-out + inline manual check, MCP link) |
| 14 | `14 Agent access` | `dialogs.rs` (`Dialog::McpPolicy`) | Verified (Access level, Allow profile changes, Allow deletions) |
| 15 | `15 Typography` (asset board) | `assets/fonts/`, `theme.rs` | Verified (`embedded_faces_cover_international_paths_and_notices`) |
| 16 | `16 App icon` (asset board: 16/32/48/96/384 px) | `assets/icon/`, `build.rs` | Verified (`icon_has_transparent_edges_and_all_windows_sizes`) |
| 17 | `17 Update available` | `dialogs.rs` (`Dialog::UpdateAvailable`) | Verified (versions, GitHub notes link, Not now, Install and restart) |
| 18 | `18 Installing update` | `dialogs.rs` (`Dialog::InstallingUpdate`) | Verified (phase, progress bar, bytes, verification note, Cancel) |
| 19 | `19 Compact desktop` (760×560) | `workspace.rs`, `table.rs` | Verified |
| 19A | `19A Profile drawer` (288×560) | `lib.rs`, `sidebar.rs` | Verified (`drawer_has_the_same_profiles_and_independent_log_buttons`) |
| 20 | `20 All files` (1120×660) | `table.rs` (`Tab::All`) | Verified |
| 21 | `21 Conflicts` (1120×660) | `table.rs` (`Tab::Conflicts`) | Verified |
| 22 | `22 Ignored` (1120×660) | `table.rs` (`Tab::Ignored`) | Verified |
| 23 | `23 Compact / All files` (760×560) | `table.rs` (`Tab::All`, compact) | Verified |
| 24 | `24 Compact / Conflicts` (760×560) | `table.rs` (`Tab::Conflicts`, compact) | Verified |
| 25 | `25 Compact / Ignored` (760×560) | `table.rs` (`Tab::Ignored`, compact) | Verified |

## V2 Frame-by-Frame Verification (N32–N37)

| Frame | Design Reference | Implementation Location | Status |
|---|---|---|---|
| Revised V1 (Main, 02, 04, 19–25) | `Edit profile`, Frame 02 `.gitignore` toggle, distinct Update/Mirror/Two-way mode icons, `Expand All` / `Collapse All` | `workspace.rs`, `controls.rs`, `editors.rs`, `dialogs.rs`, `review.rs`, `table.rs` | Verified (`n32_profile_and_tree_controls_end_to_end`, `n37_v2_visual_matrix_keyboard_and_tooltip_verification`) |
| 26–27 | Tree expand/collapse states (desktop & compact icon-only degradation, disabled flat/empty states) | `workspace.rs`, `review.rs`, `table.rs` | Verified (`n32`, `n37`) |
| 28–29 | `Ignored file` one-time & saved bypass modal (`Bypass and compare`, `Save and compare`, unsaved profile name prompt) | `scan.rs`, `dialogs.rs`, `table.rs` | Verified (`n34_ignored_and_filters_bypass_workflow_end_to_end`, `n37`) |
| 30 | `Filters` modal with `Saved bypasses` list and staged `Remove` | `editors.rs`, `dialogs.rs` | Verified (`n34`, `n37`, refreshed `docs/screenshots/filters.png`) |
| 31 | `Transfer` modal `Recent activity` focusable full-path tooltips and failure reasons | `transfer.rs` | Verified (`n35_transfer_activity_full_path_tooltips_and_structured_reports`) |
| 32–33 | Structured `Report` dialogs (severity summary, scrollable **Files needing attention** ordering Errors before Warnings, **Run notices**, pinned `View history` + `Close`) | `transfer.rs`, `dialogs.rs`, `sidebar.rs` | Verified (`n35`) |
| 34 | `About CleanSync` (embedded 48×48 icon, actual version, copyright, GNU GPL v3.0 or later, offline full GPL viewer, Third-party notices) | `dialogs.rs`, `theme.rs`, `lib.rs` | Verified (`n36_about_dialog_and_embedded_licenses_work_from_empty_directory`, `n37`) |

## V3 Transfer Progress (N38–N41)

Rendered images of frames 35–40 were compared with the design at 1120×660 and 760×560. Frame 38 is only a transition: the report opens as soon as the run is saved.

Intentional differences:

- Sizes use KiB, MiB and GiB, like the review and report. The frames show MB and GB.
- Chart steps follow the data.
- Below about 730 points wide, activity moves under progress in one scrolling body with a fixed footer.
- The finalizing summary also lists created folders, permanent deletions, skipped entries and errors when there are any.

## README Gallery Refresh & Privacy Audit (N37)

All five gallery screenshots in `docs/screenshots/` (`review.png`, `all-files.png`,
`ignored.png`, `filters.png`, `comparison.png`) were recaptured from the V2
release binary (`target/release/cleansync.exe`) against an isolated synthetic
fixture and visually inspected at full resolution to confirm:

- V2 controls (`Edit profile`, `Expand All` / `Collapse All`, clean relative `.gitignore` rule sources, eligible file `Bypass rule` links vs folder `>`, and `Saved bypasses` in Filters) render cleanly in Light and Dark themes across wide (`1450×875`) and compact (`988×725`) captures.
- Zero private paths, personal usernames, or temporary host paths appear anywhere in the committed screenshots.
- All relative Markdown links across `README.md`, `AGENTS.md`, `spec/PLAN.md`, and `docs/*.md` resolve to existing files (`0` broken links).

## Recorded Intentional Deviations & Remaining Platform Checks

1. **Frame 03 (symbolic links)**: There is no option to follow links. The dialog states `"Symbolic links and junctions are always skipped."` per the v1 safety invariant that protects links and directory junctions from loop traversal or out-of-root writes.
2. **Frame 08 (`Both copies changed`)**: For structural conflicts that cannot safely be overwritten (`TypeMismatch`, `NameCollision`, `Inaccessible`, `Unknown`), `Replace destination` and `Replace source` are intentionally disabled while `Skip this file` remains active.
3. **Native Linux & macOS visual runs**: Headless egui layout, AccessKit, theme, and DPI tests are cross-platform and run cleanly on Windows x64; native Linux (Wayland/X11) and macOS desktop window/picker verification remains pending. CI runs the headless tests on all three systems, but opens no visible window.
