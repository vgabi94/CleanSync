# CleanSync Release Readiness Report (N31 & N37)

## Release Artifact Verification (Windows x64)

| Check | Result | Evidence |
|---|---|---|
| Two application binaries per target | **Pass** | `cleansync` (desktop) and `cleansync-cli` (CLI and MCP) |
| Artifact version | **Pass** | `CleanSync 0.1.0` (`target/release/cleansync.exe`, `target/release/cleansync-cli.exe`) |
| Stripped LTO release size | **18.6 MB** desktop, **9.8 MB** CLI | `19,493,376` and `10,230,784` bytes |
| Standalone CLI smoke (isolated dir, no `assets/` or repo) | **Pass** | `--version`, `--help`, `doctor --json` (creates `.usrdata` beside exe), `sync` (`.gitignore` protected), `verify` (`verified: true`) |
| Standalone MCP stdio smoke (isolated dir) | **Pass** | `initialize`, `tools/list` (15 tools), `get_capabilities` (`access: "read_only"`), clean EOF shutdown with zero stderr/stdout noise |
| Embedded icon, GPLv3 license & font notices | **Pass** | `icon_has_transparent_edges_and_all_windows_sizes`, `embedded_faces_cover_international_paths_and_notices`, `n36_about_dialog_and_embedded_licenses_work_from_empty_directory` |
| Release checksum verification & rollback | **Pass** | `cleansync-api/tests/{updates,update_install}.rs`, `scenario_5_upgrade_and_rollback_preserve_state` |
| README gallery & relative Markdown links | **Pass** | All 5 `docs/screenshots/*.png` recaptured from V2 release build and visually inspected for zero private data; 0 broken relative links across 8 docs |

## Section 1 & Section 10 Gate Results (Windows x64)

| Gate | Command | Result |
|---|---|---|
| Formatting | `cargo fmt --all --check` | Pass |
| Linting | `cargo clippy --locked --workspace --all-targets -- -D warnings` | Pass (0 warnings) |
| Full test suite | `cargo test --locked --workspace` | Pass (**221 tests passed**, 0 failed, 0 ignored) |
| Release build | `cargo build --locked --workspace --release` | Pass |
| Version check | `cargo run --locked --release --bin <name> -- --version` | Pass (`CleanSync 0.1.0`) |
| Performance benchmarks | `pwsh -File benchmarks/run_benchmarks.ps1 -Repeats 5` | Pass (see [`benchmarks/RESULTS.md`](../benchmarks/RESULTS.md)) |
| Design & accessibility | `cleansync-gui` 34-test suite (N30 + N32–N37) | Pass (see [`docs/design-verification.md`](design-verification.md)) |
| E2E scenarios 1–5 | `cargo test --locked -p cleansync-cli --test e2e_scenarios` | Pass (all 5 scenarios) |

## Section 12 Release Checklist & Remaining Risks

### Verified Engineering Checks
- Whole-app test suite (221 tests on Windows covering N01–N45), adaptive deterministic traces, and local Windows NVMe benchmarks reviewed and documented.
- `cleansync` launches the GUI. `cleansync-cli` runs commands and MCP (`mcp serve`).
- `Update` is the default sync mode; Trash failures halt the affected pair and never silently fall back to permanent deletion.
- `.gitignore` rules apply to tracked paths by default (Git-index awareness deferred post-v1).
- Source-controlled ignore rules protect destination-only paths in one-way modes; either-side ignore rules protect paths in Two-way and Custom modes.
- Destructive agent plans require human approval via CLI (`cleansync-cli plan approve <id> --digest <digest>`) or desktop UI, bound by BLAKE3 action digest with 15-minute default expiry (`DEFAULT_PLAN_LIFETIME_S = 900`).
- MCP client disconnect (EOF on stdin) or `notifications/cancelled` cooperatively cancels in-flight tokens, drains workers at safe file boundaries, releases cross-process locks, and exits cleanly with no detached processes.

### Outstanding Release Blockers / Platform Gaps Before Public v1.0 Tag
1. **Linux and macOS desktop checks:** formatting, Clippy, all tests, the release build and the version check pass in CI on Windows x64, Linux x86_64 and macOS aarch64 ([CI run](https://github.com/vgabi94/CleanSync/actions/runs/51805247272)). Nobody has opened the desktop window or folder picker on Linux or macOS yet. Intel Macs are not built or tested.
2. **Untested hardware matrix:** Rotational HDD, SATA SSD, removable USB storage, mounted SMB/NFS network shares, cold-cache transfers, and FreeFileSync side-by-side benchmarks remain documented as untested in [`benchmarks/RESULTS.md`](../benchmarks/RESULTS.md).
3. Confirm minimum supported OS versions, before v1.0. The updater reads releases from `vgabi94/CleanSync` (`DEFAULT_RELEASES_URL`). Updating from one published release to the next is untested until a second release exists.
4. **Release files:** set the version in `Cargo.toml`, then push the matching tag, such as `v0.1.0`. The [release workflow](../.github/workflows/release.yml) builds one archive per platform (`cleansync-<tag>-windows-x86_64.zip`, `cleansync-<tag>-linux-x86_64.tar.gz`, `cleansync-<tag>-macos-aarch64.tar.gz`) and one `SHA256SUMS.txt` that lists them all. Each archive holds both executables. Downloads are checked against `SHA256SUMS.txt` from the same release, so the updater trusts the GitHub account that publishes it. The project uses [GPL-3.0-or-later](../LICENSE).
