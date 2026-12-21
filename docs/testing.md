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
| N03 | `desktop_is_the_default_and_mcp_requires_serve` | No arguments select the desktop. Only the complete MCP subcommand starts the server. | Windows, Linux, macOS |
| N03 | `help_works_without_writable_state` | Help and version succeed with an inaccessible data directory and leave settings untouched. | Windows, Linux, macOS |
| N03 | `bad_data_directories_do_not_fall_back` | Relative paths and blocked locations fail before MCP begins, with no fallback writes. | Windows, Linux, macOS |
| N03 | `mcp_uses_executable_relative_storage_and_clean_pipes` | An isolated first launch creates settings and logs next to the executable. Initialization and ping produce only JSON-RPC responses. EOF exits cleanly. | Windows, Linux, macOS |
| N03 | `read_only_migration_stops_and_absolute_override_works` | Migration stops on a read-only settings file. A writable absolute override succeeds and preserves the original. | Windows, Linux, macOS |
| N03 | `invalid_settings_stop_before_mcp_initialization` | Invalid, newer or mistyped settings return code 7 without rewriting the file. | Windows, Linux, macOS |
| N03 | `concurrent_migration_preserves_opt_out_and_other_settings` | Four concurrent opens preserve comments, unrelated settings and an explicit opt-out through restart. | Windows, Linux, macOS |
| N03 | `current_settings_use_defaults_without_rewriting` | Current settings with a missing preference use the enabled default and remain byte-identical. | Windows, Linux, macOS |
| N04 | `embedded_faces_cover_international_paths_and_notices` | Both font families render mixed Romanian, Ukrainian, Greek, Chinese and Japanese names from bundled bytes. Both notices are present. | Windows, Linux, macOS |
| N04 | `folder_fields_fit_and_browse_buttons_are_named` | At 100%, 150% and 200% in both system themes the fields align, stay 28 points high and fit the row. The accessibility tree identifies each browse button. | Windows, Linux, macOS |
| N04 | `vector_button_responds_to_pointer_and_keyboard` | A real icon button activates on click and on Enter after focus. | Windows, Linux, macOS |
| N04 | `icon_has_transparent_edges_and_all_windows_sizes` | Decode the window icon, check transparency and check the eight Windows icon directory entries. | Windows, Linux, macOS |

## N03 desktop smoke test

On each supported desktop OS, copy the release executable into a fresh
temporary folder and launch it without arguments from a different directory.
Expect one CleanSync window, no extra console and a data path pointing to
`.usrdata` beside the copy. Close the window and check for a successful exit,
a shutdown log entry and no files created in the working directory. Repeat
with an absolute `--data-dir` in the same temporary tree. This manual check
requires a graphical session and runs separately from headless CI.

## N04 visual and native checks

Run `cargo test --locked -p cleansync-gui --lib` for the headless checks.
For manual verification, use the isolated release copy from N03. Check the
icon in the window and in Windows Explorer. Inspect both themes at 100%,
150% and 200%. Try a mixed-script name such as `București/文書`. Check the
two native pickers, cancellation with existing text, keyboard focus,
temporary exclusion, mode selection and both scrollable font notices.
Keep screenshots in the ignored design directory.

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
