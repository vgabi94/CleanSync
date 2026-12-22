# CleanSync

CleanSync is a Rust file synchronization project. The desktop app, CLI and MCP
server share one executable.

**Current status.** The development build includes a desktop preview, CLI
help, version output and an MCP connection with initialization and ping.
The desktop shows a **synthetic comparison**. Compare refreshes the sample
and Synchronize opens a summary. Neither action scans or changes your files.
Real comparison, synchronization, agent tools and update checks are still in
development.

## Build and run

Use stable Rust with Cargo and a native linker for the host OS. On Windows,
use the MSVC Rust toolchain with the Visual Studio C++ build tools and Windows
SDK. On macOS, install the Xcode command line tools. On Linux, install the
system C build tools.

Run these commands from the repository root.

```sh
rustup component add rustfmt clippy
cargo build --locked --workspace
cargo run --locked -- --help
cargo run --locked --bin cleansync -- --version
cargo build --locked --workspace --release
```

The application is `target/release/cleansync.exe` on Windows and
`target/release/cleansync` on Linux and macOS. Cargo also generates intermediate
libraries, dependency metadata and platform-specific debug files.

## Portable startup

Launch the executable with no arguments to open the desktop window. The
desktop uses egui with OpenGL and needs a graphical session. Use `--help`,
`--version` or `mcp serve` for headless operation. Help and version work
without opening the data folder.

By default, the desktop and MCP server use `.usrdata` beside the executable,
regardless of the current directory. For read-only installations, supply
`--data-dir` with an absolute path to a writable folder. CleanSync stops
if it cannot initialize storage in the chosen location.

For example, set the command in an MCP client to the absolute path of the
executable and supply these arguments, replacing the data path as needed.

```json
["mcp", "serve", "--data-dir", "D:\\CleanSync Data"]
```

MCP reserves stdout for protocol messages. Close stdin to stop the server.
Startup diagnostics go to stderr and normal startup events to
`logs/cleansync.log` under the data directory.

The first launch creates `settings.toml` with schema version 1. Startup update
checks default to enabled. Unversioned or version 0 TOML settings are migrated
under a lock using a same-directory temporary file, preserving explicit
opt-outs and unrelated settings. Invalid or newer settings stop startup and
leave the original file intact. The persistent `settings.lock` file can stay in
place between launches.

## Try the desktop preview

- Resize the window below 996 logical points at the default sidebar width.
  The menu beside the profile name opens the profile drawer. Click a log
  icon to inspect an example outcome without changing profiles.
- Edit paths or toggle **Exclude**, then click **Compare**. Try folding a
  folder on either side, changing tabs and opening a row in **Ignored**.
  **Filters** contains the sample Git and extra exclusion controls.
- Drag the sidebar edge, the handle below the pairs, or the divider to the
  left of the Action heading. On exit, CleanSync saves the window size,
  panel sizes, manual collapse and column split in portable settings.
  The window reopens centered. Preview profiles, paths, exclusions and
  theme overrides are temporary.
- In **Settings**, enable **Preview 1,000,000 sample files** and select
  **Done**. Scroll the table, or use **Home** and **End** to jump to the
  first and last pages. The app generates the visible rows on demand.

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
cargo run --locked --release -- --version
```

The [CI workflow](.github/workflows/ci.yml) runs these checks on Windows,
Linux and macOS. The startup tests require a binary named `cleansync`.
The release check omits `--bin` so Cargo must find a single runnable target
in the workspace. CI also checks its version output.

See the [test index](docs/testing.md) for individual scenarios and fixture rules.

## Workspace

| Package | Intended responsibility |
|---|---|
| `cleansync-core` | Filesystem operations, comparison and sync planning |
| `cleansync-api` | Shared commands, job management and results |
| `cleansync-cli` | The single `cleansync` binary, startup and CLI |
| `cleansync-gui` | Desktop interface |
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
to avoid conflating different files. Future scans must report these errors
and mark coverage incomplete.
