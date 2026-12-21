# Test index

Run the workspace checks in the [README](../README.md) before handing off changes.
For the startup suite alone, run
`cargo test --locked -p cleansync-cli --test startup`.
Run the [shared API tests](../crates/cleansync-api/tests/contracts.rs) with
`cargo test --locked -p cleansync-api --test contracts`. They read the
[two-pair fixture](../fixtures/two-pair-plan.json) in memory without touching
the paths it describes.

| Task | Automated check | Assertion | Platforms in CI |
|---|---|---|---|
| N01 | `sandbox_isolates_runs_and_cleans_up` | Two test trees have independent lifetimes and file contents. | Windows, Linux, macOS |
| N01 | `version_runs_from_an_unrelated_directory` | The copied binary reports the package version on stdout and succeeds outside the executable directory. | Windows, Linux, macOS |
| N01 | `invalid_command_fails_without_modifying_files` | An invalid command returns 2, writes diagnostics to stderr and preserves an existing destination file and the sentinel. | Windows, Linux, macOS |
| N01 | [Release check](../.github/workflows/ci.yml) | Cargo can run the single release executable without choosing a binary, and it reports a CleanSync version. | Windows, Linux, macOS |
| N02 | `matching_names_stay_distinct_after_reordering` | Reordering pairs and renaming a profile preserve both keys, their actions and the warning location. | Windows, Linux, macOS |
| N02 | `scan_states_and_rule_origin_survive_serialization` | Missing, excluded, unreadable and unknown states remain distinct. Exclusions retain their rule and line number. | Windows, Linux, macOS |
| N02 | `pair_ids_are_created_once_and_required_on_read` | New pairs get distinct IDs. Empty lists and missing, malformed or duplicate IDs fail to load. | Windows, Linux, macOS |
| N02 | `profile_defaults_and_copy_limits_use_the_documented_forms` | Defaults enable Git filtering, Update and confirmed Trash. Copy limits accept auto or a positive integer. | Windows, Linux, macOS |
| N02 | `run_selection_is_temporary_and_rejects_stale_or_empty_selections` | Exclusions affect one run. Unknown IDs and excluding every pair stop the request. | Windows, Linux, macOS |
| N02 | `malformed_selections_never_silently_run_more_pairs` | A misspelled selection field or duplicate pair added in memory fails validation. | Windows, Linux, macOS |
| N02 | `relative_paths_are_checked_on_input_and_preserve_unicode` | Native separators convert to slashes. Rooted, ambiguous and traversing paths fail to load. | Windows, Linux, macOS |
| N02 | `non_utf8_paths_are_never_lossily_merged` | A non-UTF-8 native path returns an explicit conversion error. | Linux, macOS |
| N02 | `delete_actions_keep_their_side_and_method` | Deletion requires an explicit target and method. | Windows, Linux, macOS |
| N02 | `progress_identifies_each_active_copy` | Transfer progress retains pair identity and supports an unknown ETA. | Windows, Linux, macOS |
| N02 | `cancellation_reaches_clones_and_is_isolated_by_job` | Repeated cancellation on a worker reaches the initiating job and leaves another job unaffected. | Windows, Linux, macOS |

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
