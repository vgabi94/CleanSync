# CleanSync

CleanSync is a Rust file synchronization project. The desktop app, CLI and MCP
server will share one executable and a common synchronization engine.

**Current status.** The workspace builds a development executable with
`--version` only. Other invocations exit with code 2. File synchronization,
the desktop window and MCP transport are still to come.

## Build and run

Use stable Rust with Cargo and a native linker for the host OS. On Windows,
use the MSVC Rust toolchain with the Visual Studio C++ build tools and Windows
SDK. On macOS, install the Xcode command line tools. On Linux, install the
system C build tools.

Run these commands from the repository root.

```sh
rustup component add rustfmt clippy
cargo build --locked --workspace
cargo run --locked --bin cleansync -- --version
cargo build --locked --workspace --release
```

The application is `target/release/cleansync.exe` on Windows and
`target/release/cleansync` on Linux and macOS. Cargo also generates intermediate
libraries, dependency metadata and platform-specific debug files.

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
```

The [CI workflow](.github/workflows/ci.yml) runs these checks on Windows,
Linux and macOS. To repeat the release check locally with PowerShell 7, run
`pwsh -NoProfile -File ./ci/verify-release.ps1`. It builds the workspace,
checks that Cargo produced exactly one application executable and runs it.

See the [test index](docs/testing.md) for individual scenarios and fixture rules.

## Workspace

| Package | Intended responsibility |
|---|---|
| `cleansync-core` | Filesystem operations, comparison and sync planning |
| `cleansync-api` | Shared commands, job management and results |
| `cleansync-cli` | The single `cleansync` binary, startup and CLI |
| `cleansync-gui` | Desktop interface |
| `cleansync-mcp` | Agent tools and stdio transport |

The four library packages are scaffolding. Add dependencies as their first
consumers land. The build and tests run without the local design files.
