# CleanSync Design & Accessibility Verification (N30)

This report covers the original N30 desktop design, including the 26 frames,
profile drawer `19A`, three action tooltips and responsive layout checks.
The [implementation backlog](../spec/PLAN.md#13-neon-implementation-tasks) tracks
later edits to V1 and the new V2 frames 26–34. Those changes need fresh UI verification.

## Automated Acceptance Matrix

Verified by `n30_design_resize_themes_dpi_unicode_and_accessibility_acceptance` and
the full 29-test `cleansync-gui` suite on Windows x64:

- **Six target window sizes:** `760×560`, `900×540`, `980×560`, `996×540`, `1120×660`, `1440×900`
- **Three DPI scales:** `100%` (`1.0`), `150%` (`1.5`), `200%` (`2.0`)
- **Themes:** Light and Dark (`theme::light()`, `theme::dark()`)
- **Typography & Unicode:** Bundled Inter + Noto Sans fallback fonts covering Latin, accented Latin (`café/résumé`), Cyrillic (`отчёт/данные`), and CJK (`ドキュメント/設計書`) paths with embedded license notices accessible from **About**.
- **Accessibility & keyboard navigation:** AccessKit roles and explicit labels on toolbar controls, folder browse buttons, sidebar rows, independent Log buttons, action pills, tab headers, sort headers, and modal dialogs; arrow-key tree navigation & expansion (`Left`/`Right`/`Up`/`Down`/`Home`/`End`); global shortcuts (`Ctrl+N`, `Ctrl+,`, `Ctrl+H`, `Ctrl+R`, `F5`).
- **Resize invariants:** Crossing the sidebar collapse threshold (`996 pt`) and returning preserves comparison results, totals, active tab, editing focus, and scroll anchors without re-scanning; tall dialogs (`Filters`, `Synchronization` with Custom rules, `Settings`, `ConfirmSync`, `UpdateAvailable`) scroll internally while keeping confirmation/cancellation buttons inside viewport bounds even at `760×560 @ 200%`.

## Frame-by-Frame Verification Against `CleanSync.figcraft`

| Frame | Design Reference | Implementation Location | Status |
|---|---|---|---|
| Main | `CleanSync / Review changes` (1120×660) | `workspace.rs`, `sidebar.rs`, `table.rs` | Verified |
| 01 | `01 Confirm deletions` | `dialogs.rs` (`Dialog::ConfirmSync`) | Verified |
| 02 | `02 Folder pairs` | `editors.rs` (`Dialog::EditPairs`) | Verified |
| 03 | `03 Comparison` | `dialogs.rs` (`Dialog::Comparison`) | Verified (see deviation #1) |
| 04 | `04 Synchronization` | `dialogs.rs` (`Dialog::SyncSettings`) | Verified (Update, Mirror, Two-way, Custom rules) |
| 05 | `05 Filters` | `editors.rs` (`Dialog::Filters`) | Verified (multiline validation + line numbers) |
| 06 | `06 Scanning` | `scan.rs` (`Dialog::Scanning`) | Verified (Pause, Resume, Cancel) |
| 07 | `07 Ignored paths` | `scan.rs` (`Dialog::Ignored`) | Verified (rule, source file, line number) |
| 08 | `08 Conflict` | `dialogs.rs` (`Dialog::Conflict`) | Verified (Skip, Replace destination, Replace source) |
| 09 | `09 Transfer` (`Transfer monitor` 1060×526) | `transfer.rs` (`Dialog::Transferring`) | Verified (60s throughput graph, active files, Recent activity, responsive 760×560 split) |
| 10 | `10 Interrupted` | `transfer.rs` (`Dialog::Interrupted`) | Verified (Retry, View report, Done) |
| 11 | `11 Report` | `transfer.rs` (`Dialog::Report`) | Verified (totals, failures, View history, Done) |
| 12 | `12 History` | `dialogs.rs` (`Dialog::History`) | Verified (persisted runs + Report launcher) |
| 13 | `13 Settings` | `dialogs.rs` (`Dialog::Settings`) | Verified (Appearance, Copies per device, `.gitignore`, updates opt-out + inline manual check, MCP link) |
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
| Tooltips | `Tooltip / Create`, `Tooltip / Update`, `Tooltip / Delete` | `table.rs` (`file()`) | Verified (hover + keyboard focus accessible tooltips) |

## Recorded Intentional Deviations & Remaining Platform Checks

1. **Frame 03 (`Follow symbolic links`)**: Rendered disabled with the explanation `"Symbolic links and junctions are always skipped."` per the v1 safety invariant that protects links and directory junctions from loop traversal or out-of-root writes.
2. **Frame 08 (`Both copies changed`)**: For structural conflicts that cannot safely be overwritten (`TypeMismatch`, `NameCollision`, `Inaccessible`, `Unknown`), `Replace destination` and `Replace source` are intentionally disabled while `Skip this file` remains active.
3. **Native Linux & macOS visual runs**: Headless egui layout, AccessKit, theme, and DPI tests are cross-platform and run cleanly on Windows x64; native Linux (Wayland/X11) and macOS desktop window/picker verification remains pending native CI runners.
