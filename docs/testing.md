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
| N01 | [Release check](../.github/workflows/ci.yml) | Both release executables report a CleanSync version. | Windows, Linux, macOS |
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
| N05 | `desktop_reflows_without_changing_the_comparison` | Six target window sizes at three scales retain equal path widths, toolbar size, comparison totals and the expected sidebar state. | Windows, Linux, macOS |
| N05 | `drawer_has_the_same_profiles_and_independent_log_buttons` | Both layouts expose the eight named examples, seven log actions, History, Settings and About. | Windows, Linux, macOS |
| N05 | `tabs_and_folder_expansion_preserve_counts` | Tab counts are 8, 14, 2 and 6. Folding retains totals and excluding a pair removes its rows. | Windows, Linux, macOS |
| N05 | `virtual_table_reaches_last_page_with_bounded_widgets` | A million synthetic files use an empty backing list. On first, middle and last pages at 560 points high, at most 16 rows are requested and the entire window has fewer than 300 accessibility nodes. | Windows, Linux, macOS |
| N05 | `review_controls_share_tree_and_invalidate_stale_results` | Pointer clicks switch tabs, fold and expand from opposite sides, disable both operations with no included pairs, and refresh a valid selection. | Windows, Linux, macOS |
| N05 | `drawer_log_and_settings_open_without_switching_profiles` | Opening another profile's report preserves selection. The drawer opens Settings, the stress checkbox works and About opens after widening. | Windows, Linux, macOS |
| N05 | `resize_preserves_tab_positions_and_editing_focus` | Returning to a scrolled tab after changing row height retains its place. Stacking the fields preserves focus and the full Unicode path during editing. | Windows, Linux, macOS |
| N05 | `drag_handles_resize_independently` | Dragging the pair, table and sidebar dividers changes only the intended dimension and ignores pointer motion before the press. | Windows, Linux, macOS |
| N05 | `layout_round_trip_merges_preferences_and_rejects_newer_schema` | Portable layout changes survive reopening without overwriting a concurrent opt-out or unrelated keys. Out-of-range dimensions are clamped and a newer settings schema stops the write. | Windows, Linux, macOS |
| N06 | `cli_schema_snapshot_and_version_work_without_storage` | Raw schema, JSON and JSONL match the CLI snapshot. Help and version work with blocked storage. Each error identifier has the expected exit code. | Windows, Linux, macOS |
| N06 | `doctor_checks_the_selected_portable_directory_with_closed_stdin` | With stdin closed, a Unicode override migrates settings, keeps an opt-out and reports the selected directory without touching the sync roots. | Windows, Linux, macOS |
| N06 | `structured_errors_match_exit_codes_and_preserve_invalid_settings` | Invalid commands, conflicting flags, unavailable paths, read-only migration and unsafe settings return codes 2, 4, 3 and 7 with clean JSON or JSONL. Malformed TOML stays untouched and its source line is omitted. | Windows, Linux, macOS |
| N06 | `mcp_rejects_cli_format_flags_without_writing_stdout` | Both CLI formats fail before server startup, with diagnostics confined to stderr. | Windows, Linux, macOS |
| N06 | `mcp_discovers_only_callable_tools_and_rejects_invalid_requests` | A real stdio client checks the tool snapshot, calls discovery, rejects policy arguments, unknown tools and cursors, and compares unchanged capabilities with doctor. | Windows, Linux, macOS |
| N07 | `portable_profile_preserves_pair_order_ids_and_paths` | The example loads offline. Renaming, reordering, editing paths and saving twice preserve pair UUIDs and the new order. | Windows, Linux, macOS |
| N07 | `profile_defaults_and_explicit_settings_round_trip` | Minimal and customized profiles preserve defaults, flags, ordered patterns with spaces, Unicode and both forms of the copy limit. | Windows, Linux, macOS |
| N07 | `invalid_toml_and_run_only_fields_are_rejected` | Syntax, unknown keys, approval or exclusion fields, invalid IDs, malformed roots and unsupported settings fail validation. | Windows, Linux, macOS |
| N07 | `overlapping_writes_are_rejected_on_load_save_and_selection` | Nested roots, identical destinations and cross-pair read/write collisions return a safety error with pair ID and side. | Windows, Linux, macOS |
| N07 | `windows_destination_aliases_collide_even_offline` | Different drive and UNC spellings, case, trailing dots, separators and extended prefixes cannot disguise duplicate destinations. | Windows, Linux, macOS |
| N07 | `one_way_profiles_allow_shared_sources_and_sibling_targets` | Distinct sibling destinations can share a source in Update and Mirror. Two-way and Custom protect both sides. | Windows, Linux, macOS |
| N07 | `missing_source_is_valid_offline_but_cannot_start_a_run` | A profile with a missing source round-trips offline. Resolution returns a path error and leaves the tree empty. | Windows, Linux, macOS |
| N07 | `selection_omits_offline_pairs_without_changing_saved_data` | An excluded unusable pair is skipped during resolution and included again on reload. | Windows, Linux, macOS |
| N07 | `matching_filenames_and_missing_destinations_are_safe_to_resolve` | An explicit profile base resolves relative paths, detects absolute aliases, preserves same-named files and leaves missing targets absent. | Windows, Linux, macOS |
| N07 | `directory_aliases_cannot_hide_overlap_under_missing_targets` | A Windows junction or Unix symlink reveals a nested write and duplicate missing destinations without creating them. | Windows, Linux, macOS |
| N07 | `unix_rejects_foreign_drive_roots_and_unencodable_profile_paths` | Windows drives cannot become Unix relative paths and non-UTF-8 paths fail before serialization. | Linux, macOS |
| N08 | `decisions_and_origins_match_git_even_for_tracked_paths` | Git agrees on 28 paths covering tracked files, nesting, negation, ignored parents, case, anchoring, glob syntax, Unicode and rule origins. | Windows, Linux, macOS |
| N08 | `nested_selection_inherits_only_to_nearest_repository` | A subfolder inherits applicable parent rules up to the repository boundary, including through a path with `..`. Disabling inheritance drops ancestor rules. | Windows, Linux, macOS |
| N08 | `plain_folders_protect_destination_only_entries_and_two_way_uses_either_side` | Source rules protect destination-only paths in Update and Mirror. Either side protects paths in Two-way and Custom. | Windows, Linux, macOS |
| N08 | `repository_and_global_excludes_are_opt_in_and_have_lower_precedence` | Enabling lower-priority sources preserves local overrides. | Windows, Linux, macOS |
| N08 | `worktree_uses_the_shared_info_file` | A linked worktree resolves its shared info excludes. | Windows, Linux, macOS |
| N08 | `settings_profile_and_run_overrides_are_independent_of_git_metadata` | Run overrides win over explicit profiles and inherited settings. Metadata protection remains independent. | Windows, Linux, macOS |
| N08 | `metadata_roots_stay_protected_when_git_matching_is_off` | Selecting a source or destination inside .git protects the whole pair by default. | Windows, Linux, macOS |
| N08 | `extra_patterns_preserve_spaces_report_lines_and_cannot_unprotect_git_paths` | Multiline edits preserve spacing, order and line numbers through TOML and JSON. Invalid edits are atomic and negation respects Git protection. | Windows, Linux, macOS |
| N08 | `include_lists_keep_ancestors_open_and_exclusions_win` | Nested matches remain reachable, directory includes propagate and exclusions take priority. | Windows, Linux, macOS |
| N08 | `traversal_prunes_ignored_directories_and_never_uses_partial_rules` | Ignored descendants stay unopened. Malformed rules fail in visible scopes and compiled child rules stay isolated. | Windows, Linux, macOS |
| N09 | `scans_selected_pairs_in_order_without_creating_missing_targets` | An excluded offline pair bypasses root resolution. Matching names retain pair IDs and order, and a missing destination stays absent. | Windows, Linux, macOS |
| N09 | `scanner_prunes_both_trees_and_counts_only_observed_entries` | Git rules protect destination-only paths and prune malformed child rules. Disabling matching reveals the descendants. | Windows, Linux, macOS |
| N09 | `protected_selection_is_explicit_and_never_opens_child_rules` | An inherited root exclusion protects the entire pair and records the reason. | Windows, Linux, macOS |
| N09 | `serial_and_parallel_scans_match_for_deep_unicode_and_wide_trees` | Serial and parallel observations agree across long Unicode paths, two-way filters, type conflicts and 64 sibling directories. Progress is monotonic. | Windows, Linux, macOS |
| N09 | `cancelled_scans_never_return_planning_input` | Cancellation before startup and mid-scan discards results. A fresh token allows a new scan. | Windows, Linux, macOS |
| N09 | `cancellation_at_final_progress_discards_even_an_empty_source_scan` | Cancellation at the last progress update prevents publication even with an empty source and a populated destination. | Windows, Linux, macOS |
| N09 | `vanished_subtree_keeps_peer_entries_unknown_and_blocks_planning` | A directory disappears after enumeration. Its children stay unknown on that side and completion fails. | Windows, Linux, macOS |
| N09 | `lost_roots_reject_the_whole_scan_before_publication` | Losing either root before publication returns a path error with the pair and side. | Windows, Linux, macOS |
| N09 | `invalid_nested_rules_block_completion_without_losing_siblings` | Malformed rules mark the affected side unreadable and preserve sibling results. | Windows, Linux, macOS |
| N09 | `two_way_rule_errors_identify_the_destination` | Invalid target rules identify the correct pair, side and directory at both nested and root levels. | Windows, Linux, macOS |
| N09 | `directory_links_and_loops_are_skipped_even_with_filtering_off` | Junctions or symlinks to an ancestor and outside folder stop traversal. A linked scan root is rejected. | Windows, Linux, macOS |
| N09 | `locked_rule_file_prevents_destructive_planning` | An exclusive lock on a nested rule file prevents complete coverage. | Windows |
| N09 | `unrepresentable_names_and_special_files_fail_closed` | Invalid UTF-8, a literal backslash and a socket produce errors and block completion. | Linux, macOS |
| N10 | `edit_pairs_browse_cancel_and_remove_preserve_ids` | Picker acceptance and cancellation, staged edits and removal keep pair IDs and temporary selection intact. Excluding every pair disables both actions. | Windows, Linux, macOS |
| N10 | `filters_validate_multiline_input_and_cancel_without_changing_results` | A malformed third line reports its number. Cancel preserves the original settings. Valid edits keep blank lines and negations. | Windows, Linux, macOS |
| N10 | `nested_rule_switch_preserves_rules_at_the_selected_root` | Turning off nested rules survives TOML round trips and keeps the selected root's rules active. | Windows, Linux, macOS |
| N10 | `compare_real_pairs_explain_ignored_paths_and_reset_selection` | The desktop scans real trees, skips an excluded pair, explains protection on the destination and refreshes counts after a filter change. Switching profiles resets exclusions. | Windows, Linux, macOS |
| N10 | `scan_errors_and_pair_counts_survive_resizing_and_invalidate_on_edit` | A partial scan preserves pair counts and error details through resize. Editing a path clears the result. | Windows, Linux, macOS |
| N10 | `filter_actions_remain_visible_after_resizing_at_each_scale` | Resizing a live modal between wide, minimum and compact windows keeps controls reachable at three scales. | Windows, Linux, macOS |
| N10 | `paused_scan_can_resume_or_cancel_without_stale_results` | Resuming finishes a paused scan. Cancelling wakes the worker, resets exclusions and discards results. | Windows, Linux, macOS |
| N11 | `cli_and_mcp_share_scan_and_explanation_rules` | Compare CLI and MCP summaries, pages and explanations with Unicode, ignored parents, nested negation, filter overrides and exact rule lines. | Windows, Linux, macOS |
| N11 | `profile_scan_keeps_ids_skips_offline_pairs_and_preserves_settings` | Resolve a TOML file from another directory, retain IDs for repeated paths, skip an offline pair, preserve missing targets and check setting precedence. | Windows, Linux, macOS |
| N11 | `scan_pages_are_bounded_and_can_resume_across_interfaces` | Continue a 205-row CLI scan in MCP. Reject out-of-range limits and invalid or stale cursors. | Windows, Linux, macOS |
| N11 | `byte_budget_splits_pages_without_dropping_long_paths` | Long names force a page break below the row cap with no gaps or path truncation. | Windows, Linux, macOS |
| N11 | `protected_roots_and_partial_scans_are_distinct` | Preserve root exclusions, explain hypothetical directories and report invalid nested rule data as incomplete coverage. | Windows, Linux, macOS |
| N11 | `cancellation_and_invalid_requests_leave_mcp_usable` | Check cancellation on the stdio connection, immediate timeouts, path errors, bad inputs and follow-up requests. | Windows, Linux, macOS |
| N11 | `cancellation_joins_an_active_worker` | Signal cancellation after a blocking worker starts and verify it observes the token before the request returns. | Windows, Linux, macOS |
| N12 | `four_methods_distinguish_contents_sizes_and_times_without_writes` | Compare equal-size edits, time-only changes, different sizes, one-sided and ignored paths. Check the BLAKE3 digest and unchanged tree snapshots. | Windows, Linux, macOS |
| N12 | `empty_and_chunked_reads_detect_early_and_late_differences` | Compare empty files and multiple blocks with a short tail. Check early termination and exact hash read totals. | Windows, Linux, macOS |
| N12 | `timestamp_precision_is_pair_specific_and_preserves_tick_boundaries` | Check exact and coarse precision in one run with three pairs, repeated names and a missing target. | Windows, Linux, macOS |
| N12 | `conflicting_names_and_types_block_both_sides_and_descendants` | Check case collisions, separate descendants, similar prefixes and both directions of file/folder mismatches. | Windows, Linux, macOS |
| N12 | `incomplete_and_stale_observations_never_authorize_planning` | Combine unreadable rules with removed and changed files. Preserve side-specific errors and sibling results. | Windows, Linux, macOS |
| N12 | `cancellation_before_during_and_after_content_reads_discards_results` | Check cancellation before starting, between blocks and on the last progress notification. | Windows, Linux, macOS |
| N12 | `changes_during_reads_and_lost_roots_invalidate_results` | Truncate an open target during hashing and disconnect a target before comparison. | Windows, Linux, macOS |
| N12 | `replaced_directory_links_are_never_read` | Substitute a junction or symlink after scanning. Check for zero bytes read and a protected link on rescan. | Windows, Linux, macOS |
| N12 | `normalization_and_full_case_folding_find_same_side_aliases` | Check synthetic canonical Unicode equivalents, case folds and descendants independently of host naming restrictions. | Windows, Linux, macOS |
| N12 | `timestamps_preserve_subsecond_ticks_before_and_after_epoch` | Check nanosecond and millisecond resolution, negative timestamps and extreme values. | Windows, Linux, macOS |
| N12 | `unknown_observations_and_unavailable_times_do_not_imply_equality` | Distinguish an unknown side and missing timestamps from confirmed absence and equality. | Windows, Linux, macOS |
| N13 | `comparison_dialog_applies_each_method_and_cancel_keeps_results` | Frame 03 switches between all four comparison methods, updates results after Compare and preserves the comparison on Cancel. | Windows, Linux, macOS |
| N13 | `all_review_tabs_preserve_preview_and_expose_real_details_in_both_layouts` | All four tabs work in desktop and compact layouts without changing totals, expose action icon accessibility details and open conflict and ignored dialogs. | Windows, Linux, macOS |
| N13 | `sorting_search_and_action_filter_leave_the_comparison_intact` | Column sorting, case-insensitive path search with preserved ancestors and action filtering rebuild views off the UI thread without altering comparison totals. | Windows, Linux, macOS |
| N13 | `deep_trees_share_keyboard_expansion_across_columns_and_tabs` | A 26-level tree caps indentation, shares expansion across both columns and tabs and responds to keyboard navigation. | Windows, Linux, macOS |
| N13 | `multi_pair_grouping_hides_ignored_only_folders_and_supports_keyboard_steps` | Multiple pairs group per tab with per-pair and combined counts, omit ignored-only parent folders from All files, sort by destination size and action, and step keyboard focus across icons and pair headers. Rows open no tooltips in any tab. | Windows, Linux, macOS |
| N14 | `compare_byte_budget_splits_pages_without_dropping_long_paths` | Large comparison items split pages under the 128 KiB JSON budget without gaps or truncation. | Windows, Linux, macOS |
| N14 | `cli_and_mcp_compare_match_gui_fixture_and_all_four_methods` | CLI and MCP compare outputs agree on the GUI review fixture totals, category filters and all four comparison methods without modifying files. | Windows, Linux, macOS |
| N14 | `verify_detects_mismatched_contents_missing_destination_and_preserves_ignored` | Verify passes with exit 0 when protected files exist, fails with exit 9 and identical structured payloads on same-size content corruption or missing destinations, and honors text and quiet modes. | Windows, Linux, macOS |
| N14 | `compare_and_verify_pagination_and_cursor_invalidation_work_across_interfaces` | Continue 205-entry compare and verify pages from CLI in MCP. Reject stale cursors after content, timestamp, filter, method or cross-command changes and bad limits. | Windows, Linux, macOS |
| N14 | `profile_compare_and_verify_keep_pair_ids_skip_offline_and_respect_overrides` | Multi-pair TOML compare and verify preserve persistent pair IDs and per-pair counts, skip excluded offline pairs, enforce content verification over profile metadata defaults and leave files untouched. | Windows, Linux, macOS |
| N14 | `compare_and_verify_errors_and_cancellation_match_exit_codes` | Invalid inputs, missing sources, overlapping roots, malformed nested rules, timeouts and MCP cancellations return the documented codes and keep MCP responsive. | Windows, Linux, macOS |
| N15 | `update_defaults_preserve_destination_only_and_flag_ambiguous_changes` | Update defaults preserve destination-only and newer-right files, flag equal-time changes as conflicts and compute exact byte totals; Mirror updates from source and plans Trash deletions. | Windows, Linux, macOS |
| N15 | `mirror_never_deletes_directories_with_protected_descendants_and_orders_safely` | Mirror keeps ignored trees and any ancestor directories containing protected descendants, deletes only non-protected siblings, creates top-down and deletes bottom-up. | Windows, Linux, macOS |
| N15 | `conflicts_protect_descendants_from_mirror_deletes_and_writes` | File/folder mismatches and case-colliding directory trees mark both roots and descendants as Conflict with zero writes or deletions. | Windows, Linux, macOS |
| N15 | `empty_source_large_deletes_and_permanent_policy_emit_warnings_and_require_approval` | Empty sources, deletion counts meeting the threshold and Permanent deletion policy emit safety warnings and force approval even with confirm_deletions off. | Windows, Linux, macOS |
| N15 | `incomplete_scans_unsupported_modes_and_protected_roots_fail_safely` | Incomplete scans return partial_completion, TwoWay/Custom return invalid_arguments and protected roots emit a warning with zero actions. | Windows, Linux, macOS |
| N15 | `multi_pair_plans_are_deterministic_and_preserve_pair_identity` | Repeated multi-pair plans keep matching filenames distinct by pair UUID, emit identical ordered items and action digests, and assign distinct plan IDs. | Windows, Linux, macOS |
| N16 | `plans_are_immutable_bind_approvals_and_reject_overrides_without_new_plan` | Saved plans refuse overwrite, bind approvals to exact BLAKE3 action digests, reject protected-path overrides and require a fresh plan ID on action changes without carrying approvals. | Windows, Linux, macOS |
| N16 | `revalidation_rejects_expired_plans_stale_files_and_changed_filters` | Revalidation returns stale_plan after expiry, file modification or .gitignore edits and rejects tampered stored snapshots. | Windows, Linux, macOS |
| N16 | `write_locks_block_overlapping_roots_across_processes_and_recover_after_crash` | A separate OS process holding a write lock blocks duplicate, nested and destination-as-source runs while allowing independent sibling destinations, and crash-killing the holder releases the lock cleanly. | Windows, Linux, macOS |
| N17 | `default_mcp_policy_is_read_only_and_enforces_each_access_level_and_limit` | MCP policy defaults to read_only with deletions, profile edits and disabling .gitignore denied, enforces additive/update/full_sync permissions and file/transfer caps. | Windows, Linux, macOS |
| N17 | `permission_change_between_planning_and_execution_is_rechecked_and_audited` | Live policy reload denies execution after allow_delete is revoked post-planning, enforces human approval even when confirm_deletions is off, and appends structured JSONL audit records. | Windows, Linux, macOS |
| N17 | `invalid_mcp_policy_in_settings_stops_startup` | An invalid `[mcp]` value in settings.toml fails startup with InvalidData instead of falling back. | Windows, Linux, macOS |
| N18 | `review_flow_supports_overrides_frames_01_04_14_and_explicit_approval` | Frame 04 sets mode and deletion policy, per-row skip overrides adjust totals, Frame 01 previews Recycle Bin deletions and records human approval on Synchronize (or leaves unapproved on Cancel), and Frame 14 saves MCP permissions to settings.toml. | Windows, Linux, macOS |
| N18 | `cli_and_mcp_agree_on_mirror_and_update_plans_pagination_and_approval` | CLI `plan` / `plan show` / `plan approve` and MCP `create_sync_plan` / `get_sync_plan` / `list_changes` agree on actions, paginate cross-interface, record explicit approval and leave folders untouched. | Windows, Linux, macOS |
| N18 | `adapters_agree_on_profile_plan_and_reject_invalid_plan_requests` | CLI and MCP multi-pair profile plans produce identical action digests while skipping excluded offline pairs and rejecting unknown IDs, traversal IDs and unsupported modes. | Windows, Linux, macOS |
| N19 | `real_safe_copy_preserves_timestamps_verifies_and_plans_zero_writes_on_rerun` | Staged copy creates directories top-down, preserves modification times, verifies BLAKE3 on disk, leaves no staging files and makes the next plan a no-op. | Windows, Linux, macOS |
| N19 | `injected_write_flush_verify_rename_and_cancel_failures_preserve_original_target` | Disk-full, quota, flush, verification, locked-rename and mid-write cancellation faults clean up staged files and leave the original destination intact; transient I/O retries succeed. | Windows, Linux, macOS |
| N19 | `preflight_rejects_volume_change_and_low_space_and_bounds_concurrency_per_device` | Volume-identity mismatch and insufficient free space fail preflight before writing, per-device concurrency stays within its ceiling and staging recovery removes only CleanSync temp files. | Windows, Linux, macOS |
| N19 | `groups_are_flushed_before_any_rename_on_every_filesystem` | With or without a shared device flush, every file in a group is flushed before the first rename, and the folder is flushed after the last. | Windows, Linux, macOS |
| N19 | `batch_size_is_configurable_and_bounded` | The batch size setting controls how many files are saved together and rejects values outside 1–1024. | Windows, Linux, macOS |
| N19 | `group_failures_only_report_files_that_are_not_safely_saved` | A failed shared flush renames nothing, one bad file does not affect its group, and an unconfirmed rename is never reported as copied. | Windows, Linux, macOS |
| N19 | `cancelling_keeps_finished_files_and_leaves_the_rest_alone` | Files finished before cancellation are saved and reported; the others keep their original contents. | Windows, Linux, macOS |
| N19 | `small_files_are_read_ahead_only_from_another_drive` | Read-ahead reads each file once and stays off when source and destination share a drive. | Windows, Linux, macOS |
| N20 | `recycling_works_in_batches_and_accounts_for_every_entry` | Without whole-folder support, files recycle in batches of 100 before folders, deepest first; a refusal or cancellation stops there and every entry is accounted for. | Windows, Linux, macOS |
| N32 | `edit_pairs_fit_on_one_row_and_say_whether_saving_keeps_them` | Frame 02 keeps the fields, browse and remove buttons of each pair on one row at 1120 and 520 px, and says when a missing folder stops the profile from being kept. | Windows, Linux, macOS |
| N42 | `folders_go_whole_only_when_everything_inside_is_approved_and_unchanged` | A folder moves as one item and every entry is counted. Ignored, new, edited, oversized and in-use folders fall back to smaller folders or single entries. | Windows, Linux, macOS |
| N43 | `asks_the_volume_and_treats_silence_as_unknown` | Resolves the volume behind a path and reports a missing path as unknown. | Windows |
| N20 | `rechecks_each_entry_just_before_windows_recycles_it` | Entries edited, folders filled or runs cancelled while a batch is waiting are left alone. | Windows |
| N20 | `trash_removes_bottom_up_preserves_protected_descendants_and_creates_no_archive` | Sandboxed Trash adapter removes files before empty directories, keeps protected descendants and ancestor directories intact and creates no archive folder. | Windows, Linux, macOS |
| N20 | `unavailable_trash_blocks_pair_and_never_falls_back_to_permanent_deletion` | Trash failure halts the affected pair with safety_check_failed and leaves all remaining destination files intact with zero fallback to permanent deletion. | Windows, Linux, macOS |
| N20 | `permanent_deletion_requires_explicit_permission_and_stale_or_nonempty_targets_are_protected` | Permanent deletions require allow_permanent, halted pairs skip deletions, modified targets fail with stale_plan and non-empty directories refuse removal. | Windows, Linux, macOS |
| N20 | `drives_without_a_bin_block_the_run_before_any_file_changes` | Recycling preflight fails real and dry runs with safety_check_failed before copying; explicit permanent deletion and runs without deletions proceed. | Windows, Linux, macOS |
| N20 | `an_unexpected_permanent_deletion_is_reported_and_stops_the_pair` | A lost item is reported as permanently deleted and as an error, counted once, and later deletions in the pair are skipped. | Windows, Linux, macOS |
| N20 | `approval_is_blocked_with_a_way_out_when_deletions_cannot_be_recycled` | Frame 01 disables Synchronize, explains why and links to deletion settings; choosing permanent deletion requires a new comparison. | Windows, Linux, macOS |
| N21 | `cancelled_runs_still_report_finished_copies_and_removals` | Cancelling during copying or deletion preserves every outcome that already happened. | Windows, Linux, macOS |
| N21 | `older_windows_records_are_not_presented_as_recycled` | Records without confirmation report removed_unverified instead of trashed and stay unchanged on disk. | Windows, Linux, macOS |
| N21 | `transfer_tracker_excludes_paused_time_detects_stalls_and_computes_eta` | Frame 09 telemetry tracks parallel workers and 60s throughput buckets, excludes paused time, clears ETA during stalls and records newest-first activity. | Windows, Linux, macOS |
| N21 | `history_tracks_last_sync_and_log_independently_overdue_boundary_and_recovery` | Enforces Error > Warning > Cancelled > Success precedence, 168-hour overdue boundary, dry-run non-interference, cancelled-run independence and interrupted-job recovery. | Windows, Linux, macOS |
| N21 | `execute_plan_handles_dry_run_overlap_rejection_and_partial_failure_reporting` | Executes approved plans under write locks, skips mutations on dry-run, rejects overlapping runs and reports exact copied vs failed files on partial failure. | Windows, Linux, macOS |
| N21a | `copy_concurrency_override_precedence_and_bounds_are_enforced` | Validates job > profile > app precedence, the Auto limit per drive type and the 1..=64 fixed copy ceiling. | Windows, Linux, macOS |
| N21a | `shared_device_charges_once_opposite_directions_never_deadlock_and_decreases_gate_new_work` | Same-device copies charge one slot, limit decreases gate new work without aborting active copies, opposite-direction copies never deadlock and every admission stays within ceilings. | Windows, Linux, macOS |
| N21a | `unknown_drives_share_one_slot_and_open_files_are_capped` | Shares one conservative budget for unknown endpoints and enforces global open-file ceilings with full cleanup on drop. | Windows, Linux, macOS |
| N21c | `seeded_randomized_trees_agree_across_serial_fixed_and_auto` | Runs identical seeded multi-pair fixtures in Update and Mirror across Fixed(1), Fixed(4) and Auto, proving zero data divergence, at-most-once commits with retries, protected-file survival and zero-write reruns. | Windows, Linux, macOS |
| N21c | `fault_injection_cancellation_and_recovery_preserve_data_and_reclaim_resources` | Injects hard copy failures and simulated crash artifacts under Auto, proving original targets survive, budgets stay bounded and zero-leak, interrupted records and staging files recover cleanly and follow-up sync converges. | Windows, Linux, macOS |
| N21c | `multi_pair_soak_pause_resume_cancel_and_competing_destinations` | Runs multi-pair pause/resume/cancel soak cycles and competing destination lock contention, verifying zero deadlocks, zero leaked permits and clean convergence after lock release. | Windows, Linux, macOS |
| N22 | `cli_apply_sync_dry_run_non_interactive_approval_and_zero_action_rerun` | Verifies invalid concurrency fails before scanning, non-interactive Mirror sync fails with exit 7 without approval, dry runs leave files and history untouched, approved apply executes with verification and copy limits, jobs list/status report outcomes and unchanged reruns perform zero writes. | Windows, Linux, macOS |
| N22 | `mcp_apply_sync_plan_policy_status_cancel_and_competing_jobs` | Verifies read-only MCP denies apply_sync_plan, live Update policy allows dry-run and real Auto execution, competing write locks fail with safety_check_failed and get_job_status/cancel_job report job state accurately. | Windows, Linux, macOS |
| N23 | `cli_profile_lifecycle_config_copy_concurrency_and_history` | Covers CLI profile create/update/rename/duplicate/export/delete/import, saved-name sync, config get/set copy_concurrency persistence and validation, and history list/show. | Windows, Linux, macOS |
| N23 | `mcp_profile_and_history_tools_enforce_policy` | Covers MCP list_profiles, get_profile, get_sync_history and save_profile enforcement against mcp.allow_profile_changes with CLI interoperability. | Windows, Linux, macOS |
| N23 | `profiles_settings_history_and_overdue_boundary_persist_across_restart` | Covers GUI Frame 13 saving across restart without touching copy tuning set elsewhere, Frame 02 portable profile saving, Frame 12 History from Report, exact 168-hour overdue boundary and opening real persisted reports from the sidebar Log icon. | Windows, Linux, macOS |
| N23 | `each_run_keeps_a_log_of_what_really_happened` | A finished run logs each created, updated and recycled file. A cancelled run also lists the deletions it did not reach. Dry runs and `keep_sync_logs = false` write no log. | Windows, Linux, macOS |
| N24 | `external_scheduling_from_unrelated_dir_with_closed_stdin` | Exercises unattended CLI sync from an unrelated directory with stdin closed across success, missing drive (exit 4), blocked unapproved Mirror deletion (exit 7) and concurrent write contention (exit 7). | Windows, Linux, macOS |
| N24 | `all_fifteen_mcp_tools_validated_through_live_stdio_and_disconnect` | Drives all 15 Section 8 MCP tools through a live stdio client and verifies clean server exit with zero hang on abrupt stdin disconnect. | Windows, Linux, macOS |
| N32 | `n32_profile_and_tree_controls_end_to_end` | Covers Edit profile across all tabs and narrow widths, Update file-plus / Mirror / Two-way / Custom mode icons, Expand All / Collapse All shared tree controls, disabled flat-tab and zero-folder states, search filter preservation, nearest-ancestor focus recovery after collapse, zero rescans, unchanged plan digest and O(1) FoldState million-row toggles. | Windows, Linux, macOS |
| N33 | `old_profiles_saving_reordering_root_replacement_and_validation`, `duplicate_names_across_pairs_nested_rules_precedence_and_untouched_siblings`, `missing_source_in_mirror_cannot_delete_protected_counterpart_and_two_way_keeps_opposite_side`, `stale_approvals_rule_mutation_and_mcp_policy_revocation_fail_closed`, `cli_and_mcp_bypasses_enforce_policy_and_preserve_untouched_siblings` | Covers old TOML profiles, pair reordering & root-replacement bypass invalidation, traversal/`.git` rejection, duplicate names across pairs with untouched siblings on disk, nested/same-file/include/opposite-side rule precedence, pruned parent safety, Mirror missing-source protection, stale approval & rule-mutation revalidation, CLI `--bypass` & `profile bypass`, and live MCP policy enforcement & revocation. | Windows, Linux, macOS |
| N34 | `n34_ignored_and_filters_bypass_workflow_end_to_end` | Exercises frames 05, 07, 22, 25 and 28–30 end to end: folder vs eligible file rows, one-time bypass & compare with zero premature writes, profile switch clearing temporary bypasses, failed save error retention, naming an unsaved profile to persist a bypass, restart persistence, staged removal cancelled vs applied in Filters, and byte-identical `.gitignore`. | Windows, Linux, macOS |
| N35 | `mixed_errors_metadata_warnings_both_directions_duplicate_names_and_profile_edits`, `legacy_history_records_and_issue_counts_exceeding_activity_buffer`, `n35_transfer_activity_full_path_tooltips_and_structured_reports` | Injects failed writes (with intact originals), timestamp metadata warnings, mixed outcomes, cancellation, reverse Two-way copies, duplicate filenames across pairs, Unicode paths, legacy history JSON loading, post-run profile root edits, >200 issues exceeding the activity buffer, Frame 31 focusable full-path tooltips, Frames 32–33 ordered Reports and GUI/CLI/MCP outcome parity. | Windows, Linux, macOS |
| N36 | `n36_about_dialog_and_embedded_licenses_work_from_empty_directory` | Exercises Frame 34 About dialog offline from an empty directory: actual version, copyright, GNU GPL v3.0 or later designation, embedded GPLv3 full license viewer, Third-party notices and both bundled font licenses. | Windows, Linux, macOS |
| N37 | `n37_v2_visual_matrix_keyboard_and_tooltip_verification` | Repeats the 6-size × 3-DPI × Light/Dark acceptance matrix across V2 review controls (`Edit profile`, `Expand All`, `Collapse All`) and V2 modals (Frames 28–30, 34), confirming viewport clamping, keyboard/tooltip accessibility and zero clipping. | Windows, Linux, macOS |

## N03 desktop smoke test

On each supported desktop OS, copy the `cleansync` release executable into a fresh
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

## N05 desktop review

Run the GUI tests above and `cargo test --locked -p cleansync-api --lib`.
The original review tree, overdue ages, example logs, exclusions and the
million-row virtualization check are headless test fixtures. The running
desktop starts with an empty profile. Use the N10 and N13 procedures below
for real folder comparisons.

The bounded-row test measures virtualization, not native frame timing or
disk throughput. No real log lookup or synchronization is exercised.

## N06 machine contracts

Run `cargo test --locked -p cleansync-cli --tests`. The tests use the compiled
executable and isolate its data directory. They compare parsed JSON against
[the CLI schema](../schemas/cli-v1.json) and
the MCP definitions for [discovery](../schemas/mcp-get-capabilities-v1.json),
[scan](../schemas/mcp-scan-folder-v1.json),
[compare](../schemas/mcp-compare-folders-v1.json),
[explain](../schemas/mcp-explain-ignore-v1.json) and
[verify](../schemas/mcp-verify-sync-v1.json).
When the wire format changes, review the schema diff and compatibility before
updating the snapshots. Generate CLI schema data with `cleansync-cli schema`.
Each MCP snapshot is the corresponding tool object returned in `tools/list`.

For independent validation, use a JSON Schema Draft 2020-12 validator on
the results of `version`, `schema`, `doctor`, help and an invalid command in
both machine formats. Validate the successful MCP `structuredContent` against
`outputSchema` and check that `inputSchema` rejects extra arguments.

## N07 multi-pair profiles

Run `cargo test --locked -p cleansync-api --test profiles`. The
[example profile](../fixtures/two-pair-profile.toml) uses synthetic Windows
paths and only exercises parsing and offline checks. Native filesystem
checks run entirely inside temporary directories. The Windows junction
test uses the built-in `mklink /J` with fixed names in its own directory.

## N08 ignore matching

Run `cargo test --locked -p cleansync-api --test ignore` with Git on PATH.
The [ignore tests](../crates/cleansync-api/tests/ignore.rs) create temporary
trees and compare decisions and exclusion origins with
`git check-ignore --verbose --no-index`. The fixture adds a tracked file
before writing rules, isolates Git configuration and sets Git's case handling
to the matcher default for the platform. No user repository is modified.
These checks cover the matcher. N09 covers traversal and N15 covers deletion
planning.

## N09 read-only scanner

Run `cargo test --locked -p cleansync-api --test scanner`. The
[scanner tests](../crates/cleansync-api/tests/scanner.rs) use temporary roots
and trigger cancellation and directory renames from progress callbacks.
No sleeps or physical drive disconnects are needed. The Windows tests use
an exclusive file handle and directory junctions. Unix tests create symlinks,
a socket and names outside the portable path format. The suite checks that
only complete scans can produce the input required for destructive planning.
No sync operations are executed.

## N10 desktop scans

Run `cargo test --locked -p cleansync-gui scanning` and
`cargo test --locked -p cleansync-api --test ignore`. The
[desktop tests](../crates/cleansync-gui/src/tests/scanning.rs) click controls
through their accessibility bounds. They inject folder picker responses and
use a real background scanner on temporary trees.

For native checks, use an isolated portable directory. Select two temporary
folder pairs with the native pickers and exclude one offline
pair. Put a rule in the included source for a destination-only file. Check
that Compare reports the correct counts and Ignored shows the matching
pattern, file and line. Try pausing and cancelling a larger scan. Check
that a new scan cannot reuse cancelled results. Inspect frames 02, 05, 06
and 07 and resize a dialog with a long list. Check the footer and scrolling
at 100%, 150% and 200% scale.

## N11 CLI and MCP inspection

Run `cargo test --locked -p cleansync-cli --test inspection` and
`cargo test --locked -p cleansync-api --lib inspection`. The real executable
runs with a private portable directory. The client compares CLI `result`
with both the MCP structured response and its text fallback, including rule
sources, line numbers and pair identities. Keep the N06 snapshots current.

A client cancellation suppresses the response for that request. The test
sends a ping on the same connection and checks that no extra record leaks
onto stdout. A separate worker test waits for a start signal before cancelling.
For manual checks, run `cleansync-cli scan PATH --json` on a large disposable
fixture and interrupt it with Ctrl+C. Expect exit 8 and no inventory.
Use `--timeout 0` for a deterministic check without a console.

## N12 read-only comparison

Run `cargo test --locked -p cleansync-core compare` and
`cargo test --locked -p cleansync-api --test comparison`. The real-tree tests
set modification times explicitly and compare snapshots of names, contents
and modification times. Access times may change during reads. Progress callbacks
trigger cancellation and truncation between blocks without timing assumptions.
The coarse timestamp test supplies a two-second resolution in the request.
Physical removable drives and network shares need separate coverage.

## N13 desktop comparison review

Run `cargo test --locked -p cleansync-gui --lib`. The
[review tests](../crates/cleansync-gui/src/tests/review.rs) compare real
temporary trees on background threads and drive frame 03, all four review tabs,
sorting, search, action filters, multi-pair grouping, shared tree expansion and
keyboard navigation in both desktop and compact layouts. Re-indexing runs on a
worker thread and coalesces rapid queries without blocking the UI.

For native checks, launch an isolated copy of the release binary, add two
temporary folder pairs, switch between comparison methods in **Compare files**,
and verify Changes, All files, Conflicts and Ignored in light and dark themes
at wide and compact widths. Check that switching tabs, sorting, searching and
expanding trees never alters totals or triggers file writes.

## N14 CLI and MCP comparison and verification

Run `cargo test --locked -p cleansync-cli --test comparison` and
`cargo test --locked -p cleansync-api --lib inspection`. The
[comparison CLI/MCP tests](../crates/cleansync-cli/tests/comparison.rs) run the
compiled binary and stdio MCP server against isolated trees, including the GUI
review fixture, same-size content corruption, cross-interface pagination, cursor
invalidation and exit codes 0, 2, 4, 6, 7, 8 and 9. Keep the published schemas
in `schemas/` aligned with `cleansync-cli schema` and `tools/list`.

## N15 Update and Mirror planning

Run `cargo test --locked -p cleansync-api --test planning`. The
[planning tests](../crates/cleansync-api/tests/planning.rs) build immutable
plans from real temporary comparisons without modifying either tree. They verify
Update defaults, Mirror deletions, protected-descendant ancestor preservation,
conflict descendant protection, top-down create and bottom-up delete ordering,
empty-source and large-deletion warnings, permanent-deletion warnings, incomplete
scan rejection and deterministic multi-pair action digests.

## N16 Plan persistence, revalidation and cross-process locks

Run `cargo test --locked -p cleansync-api --test plan_store`. The
[plan store tests](../crates/cleansync-api/tests/plan_store.rs) exercise atomic
immutable plan storage under `<data-dir>/plans/`, BLAKE3 digest-bound approvals,
derived override plans with fresh IDs, live revalidation against file edits and
changed `.gitignore` rules, expired plans, tamper checks and real cross-process
write locks including crash recovery after killing the lock-holding child process.

## N17 MCP policy enforcement and auditing

Run `cargo test --locked -p cleansync-api --test mcp_policy` and
`cargo test --locked -p cleansync-cli --test startup`. The
[MCP policy tests](../crates/cleansync-api/tests/mcp_policy.rs) verify default
`read_only` access, `additive`/`update`/`full_sync` boundaries, deletion and
profile permissions, `allow_disable_gitignore`, file and transfer caps, human
approval binding, live policy reloads between planning and execution, and
append-only JSONL audit logging in `<data-dir>/logs/mcp-audit.jsonl`.

## N18 Review, approval and planning across adapters

Run `cargo test --locked -p cleansync-gui reviewing` and
`cargo test --locked -p cleansync-cli --test planning`. The tests verify
desktop frames 01 (Confirm deletions), 04 (Synchronization) and 14 (MCP
permissions), per-row skip overrides, explicit approval and cancellation, CLI
`plan` / `plan show` / `plan approve`, and MCP `create_sync_plan` /
`get_sync_plan` / `list_changes` agreement on action sets and digests.

## N19 Safe staged copying

Run `cargo test --locked -p cleansync-api --test copy`. The
[safe copy tests](../crates/cleansync-api/tests/copy.rs) exercise real staged
replacement with timestamp preservation and BLAKE3 verification plus a
fault-injecting `CopyBackend` covering disk-full, quota, flush, verification,
locked-rename, transient retry, mid-write cancellation, destination volume
identity and free-space preflight, per-device concurrency ceilings and orphan
staging cleanup. They also cover grouped saving and read-ahead.

Every filesystem uses the same steps: stage up to 128 files (16 on Unix), flush
them, rename them, then flush their folders. If the filesystem has no shared
flush, the files are flushed in parallel instead. CleanSync tries it and never
checks the format. Real exFAT and FAT32 drives remain untested. Run records in `<data-dir>/history` include `timings`, which split a run
into copying and deleting, and copying into reading, writing, flushing and
renaming. The last four are summed over workers.

## N20 Guarded removal

Run `cargo test --locked -p cleansync-api --test remove`. The
[guarded removal tests](../crates/cleansync-api/tests/remove.rs) redirect Trash
operations to an isolated sandbox adapter and verify bottom-up deletion,
protected-descendant preservation, hard pair halting when Trash fails (never
falling back to permanent deletion), explicit permission for permanent removal,
stale-target rejection and non-empty directory protection.

Run `cargo test --locked -p cleansync-api --test truthful_deletions` for the
[reporting tests](../crates/cleansync-api/tests/truthful_deletions.rs). They
check that a drive without a Recycle Bin blocks the run before any copy, that
cancelled runs keep finished copies and removals on record, that an unexpected
permanent deletion is reported once and stops the pair, and that older Windows
records are labelled unverified.

Automated tests never touch the real Recycle Bin, so repeat this manual check
after changing `remove/windows_bin.rs`: Mirror an empty change over a throwaway
folder on a fixed drive, confirm the run reports `recycled` and find each item
in the Recycle Bin. Repeat against a USB stick or network share and confirm
`apply` exits with code 7 and changes nothing.

## N21 Job coordination, telemetry and history

Run `cargo test --locked -p cleansync-api --test jobs`. The
[job tests](../crates/cleansync-api/tests/jobs.rs) use an injectable monotonic
clock and sandboxed Trash adapter to test frame 09 aggregate/per-worker progress
samples, pause exclusion, stall handling, ETA estimation, independent Last sync
and Log persistence, the 168-hour overdue boundary, interrupted-job recovery,
dry runs, overlapping-run rejection and exact partial-failure reporting.

## N21a Device budgets and fixed copy limits

Run `cargo test --locked -p cleansync-api --test budgets`. The
[budget tests](../crates/cleansync-api/tests/budgets.rs) exercise endpoint
resolution, override precedence, fixed range validation, single-charging on
shared devices, deadlock-free opposite-direction reservations, limit-decrease
gating, global worker/open-file/memory ceilings and permit cleanup.

## N25 Two-way baselines

Run `cargo test --locked -p cleansync-api --test two_way_baselines`. The
[two-way baseline tests](../crates/cleansync-api/tests/two_way_baselines.rs)
verify durable per-pair baselines under `<data-dir>/baselines/`, safe first-run
behavior (never inferring deletion from missing history and flagging differing
files as conflicts), bidirectional edits and deletions after a settled baseline,
edit-vs-delete and simultaneous-edit conflicts, `.gitignore` protection on both
sides, partial-failure isolation (advancing baseline strictly for succeeded
items), and zero-write reruns.

## N26 Conflict resolution, Custom rules and rename detection

Run `cargo test --locked -p cleansync-api --test conflicts_and_custom` and
`cargo test --locked -p cleansync-gui reviewing`. The
[conflict and custom tests](../crates/cleansync-api/tests/conflicts_and_custom.rs)
and GUI tests verify Custom mode per-category rules and TOML round-trips,
unambiguous 1:1 BLAKE3 rename/move detection, ambiguous rename conflicts in
Two-way and Custom, disconnected share rejection (`PathUnavailable`),
explicit conflict resolution across GUI Frame 08, CLI `plan resolve` and MCP
`create_sync_plan` `resolutions`, and proof that unresolved conflicts never
overwrite or delete data.

- `mirror_copies_duplicate_moves_and_removes_only_the_old_paths` checks two
  identical copies moving together alongside a unique same-size file. It
  compares direct and desktop plans, runs an approved Mirror in temporary
  folders, checks protected siblings and verifies a zero-change second pass.
- `duplicate_moves_and_type_conflicts_match_the_approval_plan` compares the
  Conflicts tab paths and counts with the confirmation plan in Mirror and
  Custom. `custom_folder_conflicts_include_all_blocked_descendants` checks
  that conflicted parent folders and blocked children stay visible.

## N27 GitHub release checking

Run `cargo test --locked -p cleansync-api --test updates` and
`cargo test --locked -p cleansync-gui reviewing`. The
[update tests](../crates/cleansync-api/tests/updates.rs) run against an isolated
local HTTP fixture server with zero external network access. They verify SemVer
ordering, draft/prerelease filtering, OS/arch matching of the release archive,
an error when `SHA256SUMS.txt` is missing, unsupported target detection, rate-limit and offline error handling, default-on desktop startup
checks, explicit opt-out making zero requests, quiet offline startup, Frame 13
manual inline status, Frame 17 `Not now` dismissal with zero downloads, and no
CLI or MCP startup update checks. A unit test limits downloads to HTTPS on
GitHub hosts.

## N28 Verified release installation and rollback

Run `cargo test --locked -p cleansync-api --test update_install` and
`cargo test --locked -p cleansync-gui reviewing`. The
[update install tests](../crates/cleansync-api/tests/update_install.rs) use
local release archives and injectable restart runners to verify SHA-256
checksums, checksum lists without the archive, archives missing either
executable, consent version binding, cancellation with zero staged residue,
active-job and cross-process write-lock deferral, atomic staging of the desktop
app and CLI, rollback of both when either fails to start, orphan `.update-bak`
cleanup, Frame 18 progress UI, restart into the new app, and preservation of portable settings and profiles.

## N28a Whole-application end-to-end validation

Run `cargo test --locked -p cleansync-cli --test e2e_scenarios`. The
[end-to-end suite](../crates/cleansync-cli/tests/e2e_scenarios.rs) exercises
all five Section 10 reference scenarios against the compiled executable, live
MCP stdio server, and portable storage:

1. **Everyday backup (`scenario_1_everyday_backup_across_gui_cli_and_mcp`)** — two-pair profile with temporary pair exclusion, Update sync, exclusion reset on CLI run, and MCP `verify_sync` + `get_sync_history`.
2. **Interface parity (`scenario_2_interface_parity_with_independent_assertions`)** — identical fixtures across API/GUI, CLI and MCP with independent filesystem manifest assertions covering protected `.gitignore` subtrees, creates, updates, conflicts and preserved destination-only files.
3. **Unsafe Mirror (`scenario_3_unsafe_mirror_blocks_unauthorized_deletions`)** — offline source (exit 4), unapproved Mirror (exit 7), post-preview mutation (exit 10), and live MCP policy revocation (`permission_denied`).
4. **Interrupted transfer (`scenario_4_interrupted_transfer_recovery_and_reconciliation`)** — crashed running-job recovery, partial reconciliation without duplication, and zero-write rerun.
5. **Upgrade and recovery (`scenario_5_upgrade_and_rollback_preserve_state`)** — real swap of both executables with `--version` restart check, a connected MCP server from the updated folder is stopped while one from another folder keeps running, no-op post-upgrade sync, and failed-restart automatic rollback preserving profiles and history.

### Subsystem Coverage Index (Section 10)

| Subsystem | Automated Test Suites | Platforms Verified | Notes |
|---|---|---|---|
| Startup & portability | `cleansync-cli/tests/startup.rs`, `cleansync-api/src/portable.rs` | Windows x64 | Linux/macOS CI pending |
| Profiles, config & state | `cleansync-api/tests/profiles.rs`, `cleansync-cli/tests/profiles_workflow.rs` | Windows x64 | Portable atomic TOML/JSON stores |
| Scanning & `.gitignore` | `cleansync-api/tests/{ignore,scanner}.rs`, `cleansync-cli/tests/inspection.rs` | Windows x64 | Verified against Git `check-ignore` |
| Filesystem differences | `cleansync-core/src/compare/tests.rs`, `cleansync-api/tests/{scanner,comparison}.rs` | Windows x64 | Unix symlink/non-UTF-8 pending CI |
| Comparison, planning & approval | `cleansync-api/tests/{comparison,planning,plan_store}.rs`, `cleansync-cli/tests/{comparison,planning}.rs` | Windows x64 | Full schema validation |
| Execution & recovery | `cleansync-api/tests/{copy,remove,jobs}.rs`, `cleansync-cli/tests/{execution,e2e_scenarios}.rs` | Windows x64 | Fault-injected + sandboxed Trash |
| Two-way & Custom | `cleansync-api/tests/{two_way_baselines,conflicts_and_custom}.rs` | Windows x64 | Includes rename ambiguity & offline shares |
| Jobs & copy limits | `cleansync-api/tests/{budgets,copy_stress}.rs` | Windows x64 | Limits, fault injection and soak |
| Desktop GUI | `cleansync-gui/src/tests.rs`, `tests/{scanning,review}.rs` | Windows x64 | Headless AccessKit + visual checks |
| CLI & unattended scheduling | `cleansync-cli/tests/{startup,inspection,comparison,planning,execution,profiles_workflow,unattended,e2e_scenarios}.rs` | Windows x64 | Closed stdin from unrelated CWD |
| MCP stdio & policy | `cleansync-api/tests/mcp_policy.rs`, `cleansync-cli/tests/{startup,inspection,comparison,planning,execution,profiles_workflow,unattended,e2e_scenarios}.rs` | Windows x64 | All 15 Section 8 tools live-tested |
| Updates & rollback | `cleansync-api/tests/{updates,update_install}.rs`, `cleansync-gui/src/tests/review.rs`, `cleansync-cli/tests/e2e_scenarios.rs` | Windows x64 | Local HTTP & archive fixtures |

## N29 Performance benchmarks and advanced-mode parity

Run `cargo test --locked -p cleansync-api --test copy_stress` for randomized
`Update`, `Mirror`, `TwoWay` and `Custom` parity across `Fixed(1)`, `Fixed(4)`
and `Auto`. Run `pwsh -NoProfile -File benchmarks/run_benchmarks.ps1 -Repeats 5`
against a release build to reproduce local startup, cancellation, scan, memory
and transfer benchmarks on disposable directories. Published local measurements
and untested hardware gaps are recorded in [`benchmarks/RESULTS.md`](../benchmarks/RESULTS.md).

## N30 Design and accessibility verification

Run `cargo test --locked -p cleansync-gui --lib`. The
`n30_design_resize_themes_dpi_unicode_and_accessibility_acceptance` test exercises
all six target window sizes (`760×560` through `1440×900`) at 100%, 150% and 200%
DPI in both light and dark themes with long profile names, deep international
Unicode paths and tall modal dialogs. Frame-by-frame audit notes and intentional
deviations against all 26 FigCraft frames, drawer 19A and the three action tooltips
are documented in [`docs/design-verification.md`](design-verification.md).

## N31 Release artifact validation

Build the release binary with `cargo build --locked --workspace --release`, copy
only the standalone binaries into an isolated directory with no repository assets,
and verify `--version`, `--help`, `doctor --json` (`.usrdata` creation), `.gitignore`
`sync`, `verify`, and live MCP stdio (`tools/list` = 15 tools, `read_only` default,
clean EOF shutdown). Full verification results, artifact metadata and remaining
pre-publish release risks are recorded in
[`docs/release-readiness.md`](release-readiness.md).

## N32 Profile and tree controls

Run `cargo test --locked -p cleansync-gui --lib`. The
`n32_profile_and_tree_controls_end_to_end` test verifies **Edit profile** on
desktop, compact and narrow widths across all four tabs, the Update file-plus /
Mirror / Two-way / Custom mode icons in the toolbar and frame 04, **Expand All**
and **Collapse All** (including icon-only collapse at narrow widths, disabled
states on flat tabs or zero-folder comparisons, keyboard activation, shared
expansion across Changes and All files, preserved search filter and plan digest
with zero disk rescans, nearest visible ancestor focus restoration on collapse,
and O(1) `FoldState` repeated toggles).

## N33 File bypass model and policy

Run `cargo test --locked -p cleansync-api --test bypasses` and
`cargo test --locked -p cleansync-cli --test bypasses`. Covers legacy profile
compatibility, atomic bypass persistence, pair reordering preservation and
root-replacement/removal invalidation, exact file scoping across multi-pair
duplicate filenames with untouched sibling verification on disk, nested/same-file
and include/Two-way opposite-side precedence, pruned-parent and `.git`/traversal
rejection, Mirror missing-source counterpart protection, stale approvals and
`.gitignore` mutation revalidation, CLI `--bypass` / `profile bypass`, and live
MCP policy enforcement and revocation across plan creation, dry run and execution.

## N34 Ignored and Filters bypass workflow

Run `cargo test --locked -p cleansync-gui --lib`. The
`n34_ignored_and_filters_bypass_workflow_end_to_end` test drives frames 05, 07,
22, 25 and 28–30 across desktop and compact layouts: verifying pruned folders
open Frame 07 without bypass controls, eligible files open Frame 28 unchecked
by default, one-time bypass runs compare without writes and clears on profile
switch or a fresh Compare, failed profile saves keep Frame 29 open with an
error, naming an unsaved profile persists the bypass across restart, Filters
Frame 30 stages removals until Apply (discarding on Cancel), and `.gitignore`
stays byte-identical throughout.

## N35 Transfer paths and issue history

Run `cargo test --locked -p cleansync-api --test issue_history` and
`cargo test --locked -p cleansync-gui --lib`. Covers full affected-side absolute
paths in Recent activity (Frame 31) across both copy directions, duplicate
filenames in different pairs and Unicode paths with hover and keyboard focus
tooltips; timestamp-preservation metadata warnings vs failed writes with intact
originals; structured `RunIssue` persistence independent of the 200-entry
activity buffer; legacy v1 history JSON compatibility; preserved paths after
profile root edits; Frames 32–33 Reports ordering Errors before Warnings with
pinned View history and Close actions; and GUI/CLI/MCP outcome parity.

## N36 About and embedded license notices

Run `cargo test --locked -p cleansync-gui --lib`. The
`n36_about_dialog_and_embedded_licenses_work_from_empty_directory` test opens
Frame 34 from an empty temporary directory with no repository assets and
verifies the embedded app icon, actual version, copyright
notice, GNU General Public License v3.0 or later designation, offline full GPL
license viewer (`include_str!("../../../LICENSE")`), Third-party notices and
both embedded font licenses.

## N37 V2 visual, accessibility and release checks

Run `cargo test --locked -p cleansync-gui --lib` for
`n37_v2_visual_matrix_keyboard_and_tooltip_verification` covering the 6-size ×
3-DPI × Light/Dark matrix for the revised V1 controls and new V2 dialogs
(Frames 26–34). See [`docs/design-verification.md`](design-verification.md)
for the complete V2 frame audit and README gallery privacy inspection, and
[`docs/release-readiness.md`](release-readiness.md) for the standalone V2
release artifact smoke test (`20.94 MB`, 181 tests on Windows x64; native
Linux and macOS CI runs remain pending).

## N38–N41 Transfer progress

Run `cargo test --locked -p cleansync-api --test live_progress` and
`cargo test --locked -p cleansync-gui monitor`.

- [Progress tests](../crates/cleansync-api/tests/live_progress.rs) check that every action ends exactly once, and that a copy is never reported before its target holds the new contents. They cover delayed and failed replacement, skipped pairs, pausing and cancelling between deletions, simulated clocks, rates, time estimates, failed finalization and agreement with the saved record.
- [Monitor tests](../crates/cleansync-gui/src/tests/monitor.rs) check both layouts in light and dark, every state, keyboard focus, long names, fixed footers and the move to the report.
- Automated tests never touch the real Recycle Bin. Before a release, recycle a few throwaway files on Windows, pause partway and confirm the rest continue after resuming.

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
