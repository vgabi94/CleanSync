# Test index

Run the workspace checks in the [README](../README.md) before handing off changes.
For the startup suite alone, run
`cargo test --locked -p cleansync-cli --test startup`.

| Task | Automated check | Assertion | Platforms in CI |
|---|---|---|---|
| N01 | `sandbox_isolates_runs_and_cleans_up` | Two test trees have independent lifetimes and file contents. | Windows, Linux, macOS |
| N01 | `version_runs_from_an_unrelated_directory` | The copied binary reports the package version on stdout and succeeds outside the executable directory. | Windows, Linux, macOS |
| N01 | `invalid_command_fails_without_modifying_files` | An invalid command returns 2, writes diagnostics to stderr and preserves an existing destination file and the sentinel. | Windows, Linux, macOS |
| N01 | [Release check](../ci/verify-release.ps1) | Cargo reports one release binary named `cleansync` and it answers `--version`. | Windows, Linux, macOS |

## Isolated fixtures

The [startup tests](../crates/cleansync-cli/tests/startup.rs) use a shared
[sandbox helper](../crates/cleansync-cli/tests/support/mod.rs). Each test
owns a fresh temporary directory containing sibling source and destination
folders, a portable application directory with private state and logs, and a
sentinel outside the synchronization roots.

Keep the sandbox alive until all child processes have exited. Launch the test
binary through `Sandbox::command()` to exercise a portable copy from a different
working directory without changing the test process's working directory.
Check the expected files and `assert_sentinel_intact()` before dropping the
sandbox. Keep destructive fixtures inside the temporary tree. Use isolated
adapters for Trash and release updates.

Extend the index with each feature. Record the task, test name, expected
result, platforms and any manual steps or unsupported cases.
