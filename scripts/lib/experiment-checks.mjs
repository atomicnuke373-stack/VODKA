// Focused checks for manual, off-device Windows validation.
// All commands and exact test filters come from this source file.
function names(module, entries) {
    return entries.map(name => module + "::" + name);
}

const core = [
    ...names("residency::tests", [
        "failed_queue_wait_keeps_fallback_and_only_deduplicates_success",
        "inclusive_gate_never_double_charges_the_fallback_to_a_hitch",
    ]),
    ...names("ownedslab::tests", [
        "search_requires_an_explicit_development_choice",
        "same_heap_boundary_fit_requires_a_clear_and_returns_the_full_range",
        "join_never_crosses_a_live_range_or_displaces_an_ordinary_fit",
        "rank_ties_follow_vector_order_and_ignore_fragmented_exact_totals",
        "join_rechecks_after_another_thread_returns_a_suffix_during_growth",
        "a_miss_can_skip_later_walks_until_a_coalesced_return_raises_the_bound",
        "rescue_preserves_growth_and_retries_a_failed_driver_allocation_once",
        "failed_first_clear_leaves_the_tail_usable_without_a_zero_source",
        "clear_creation_releases_the_lock_and_rechecks_the_old_choice",
        "reused_slot_queues_zero_and_virgin_slot_does_not",
        "slot_only_returns_after_last_ref_drop_and_coalesces_off_lock",
        "fullest_heap_first_drains_sparse_heaps_and_releases_empty_off_lock",
        "reuse_growth_rolls_back_failure_and_losing_creator_off_lock",
        "owned_and_uploaded_never_share_a_heap",
        "budget_gate_only_checks_new_heap_growth",
    ]),
    ...names("host::cache_statistics::tests", [
        "cache_observations_partition_created_objects_without_promoting_unknowns",
        "no_derived_hits_for_empty_changing_or_inconsistent_counters",
        "live_counters_cannot_establish_a_hit_even_when_they_match",
    ]),
    ...names("host::clear_batch::tests", [
        "explicit_native_only_and_no_runtime_emulation",
        "independent_group_preserves_each_destination_and_size",
        "any_conflict_or_invalid_size_declines_the_entire_batch",
    ]),
    ...names("host::tight_hashes::tests", [
        "policy_is_native_development_only",
        "accounting_tracks_flags_without_changing_the_requested_width",
        "skip_ineligible_sizes_and_remember_a_negative_probe",
        "observation_keeps_the_existing_resource_and_try_keeps_a_valid_compact_one",
        "refusal_falls_back_once_on_a_live_device_and_skips_later_attempts",
        "late_refusal_cannot_reactivate_a_removed_device",
    ]),
    ...names("pipeline::blobs::tests", [
        "queued_loads_are_not_disk_loads",
        "borrowing_a_disk_buffer_is_opt_in_and_development_only",
        "disk_attempt_keeps_exact_payload_and_a_live_owner",
        "both_disk_paths_reject_incomplete_or_mutated_entries",
        "rejected_queued_blob_retries_without_counting_a_load",
        "cache_summary_reads_cumulative_counters_without_resetting",
    ]),
    ...names("pipeline::manifest::tests", [
        "runtime_trials_preserve_the_same_warm_entries",
    ]),
    ...names("detile_gpu::tests", [
        "detile_batch_defaults_on_and_accepts_kill_switches",
        "detile_wave_batches_each_arena_once_and_preserves_mixed_writes",
        "detile_wave_reduces_many_uploads_to_three_transitions",
        "detile_wave_serializes_aliases_and_skips_non_gpu_waves",
        "scratch_pool_keeps_a_large_tail_for_the_next_mip",
    ]),
    ...names("detile_gpu::shape::tests", [
        "explicit_native_and_unmodified_only",
        "variants_keep_the_exact_guard_addressing_and_memory_operations",
        "groups_never_increase_and_each_active_block_is_written_once",
    ]),
    ...names("draw::tests", [
        "sparse_and_repeated_resets_leave_no_title_or_table_state",
        "boxed_lists_are_reused_after_reset",
    ]),
    ...names("device_test", [
        "fresh_fence_requires_exact_success_before_readback",
    ]),
];

const joint = [
    ...names("joint_gpu::tests", [
        "joint_decoder_rejects_collisions_corrupt_ranges_and_stale_slots",
        "joint_roots_never_inherit_or_omit_changed_payloads",
        "joint_transform_reuse_is_bitwise_local_and_keeps_boundaries",
    ]),
    ...names("rt::decode_pack::tests", [
        "decode_pack_forecast_matches_emission_across_jobs_eviction_and_last_hit",
        "compact_keeps_pool_and_initial_state_for_every_budget_threshold",
        "decode_pack_reclaims_pages_only_on_exact_large_repeats",
        "decode_pack_keeps_every_root_word_and_each_decoder_separate",
        "decode_pack_rejects_invalid_layouts_and_overflows_before_allocation",
        "decode_pack_preserves_pool_class_and_retries_stock_only_on_failure",
        "decode_pack_uses_independent_exact_trial_and_evidence_switches",
    ]),
    ...names("rt::joint_rt_tests", [
        "joint_decode_raw_layout_keeps_holes_and_packed_forecast_unchanged",
        "joint_decode_every_root_and_high_address_word_must_match",
    ]),
    ...names("rt", [
        "position_constants_first_bind_repeats_and_all_change_masks",
    ]),
];

const firstUse = [
    ...names("pipeline::host::tests", [
        "first_bind_lock_is_on_unless_turned_off",
        "first_bind_stripes_spread_aligned_addresses",
        "first_binds_of_one_pso_never_overlap_and_later_binds_skip_the_lock",
        "queued_binds_can_release_the_stripe_only_after_their_own_first_call",
        "a_first_bind_with_the_lock_turned_off_takes_none",
        "first_bind_trace_distinguishes_unlocked_and_ready_turns",
        "first_bind_trace_separates_busy_completed_and_still_first",
        "pso_bind_trace_requires_a_positive_microsecond_threshold",
        "pso_bind_trace_distinguishes_first_overlap_and_repeat_per_object",
    ]),
    ...names("pipeline::make::prebind::tests", [
        "full_warmup_and_disabled_modes_keep_their_meaning",
        "selected_prebind_uses_exact_blob_names_and_rejects_bad_lists",
        "selected_prebind_is_bounded_even_with_duplicate_host_objects",
        "setup_failure_cancelled_bind_and_failed_close_have_distinct_counts",
    ]),
    "pipeline::manifest::tests::handoff_keeps_override_presence_separate_but_reuses_the_control",
];

const firstUseTrial = [
    ...firstUse,
    ...names("pipeline::host::first_stripes::tests", [
        "explicit_wide_only_and_ordinary_control_identity",
        "subdividing_never_combines_previously_independent_addresses",
        "collision_and_same_object_wait_for_publication",
        "spread_splits_existing_lanes_without_merging_distinct_locks",
        "spread_keeps_the_same_object_protected_while_an_old_collision_can_bind",
    ]),
    ...names("pipeline::make::prebind::first_tests", [
        "first_use_lists_bind_the_exact_pipeline_type_and_object_name",
        "first_use_lists_reject_empty_duplicate_malformed_and_oversized_requests",
        "cancellation_before_call_can_retry_without_reopening_a_finished_or_failed_bind",
        "first_use_selection_keeps_locking_and_startup_requirements",
        "request_during_a_busy_stripe_skips_the_driver_and_reopens_only_the_cancelled_slot",
    ]),
];

const trials = [
    "host::indirect_arguments_never_cross_a_list_scratch_chunk",
    ...names("rt::decode_dispatch::tests", [
        "require_an_independent_native_decoder_and_bounded_requests",
        "group_only_a_fitting_suffix_after_counting_real_misses",
        "indirect_layout_preserves_every_word_address_and_dispatch",
        "one_invalid_or_overlapping_output_keeps_the_whole_phase_direct",
        "compact_hits_emit_only_actual_jobs_and_preserve_a_direct_tail",
    ]),
    ...names("residency::tracking::tests", [
        "explicit_native_unmodified_paging_trials_only",
        "only_exact_reusable_signals_and_bounded_misses",
        "burned_values_never_wrap_or_cross_streams",
        "only_the_latest_successful_queue_wait_covers_a_prefix",
        "delayed_publication_and_bursts_keep_every_live_hold",
        "independent_completion_orders_match_each_stream_and_each_view",
    ]),
    ...names("joint_gpu::retained::tests", [
        "explicit_native_development_only",
        "colliding_direct_slots_keep_the_newest_and_recover_older_disjoint_bytes",
        "compact_reset_preserves_storage_but_drops_every_prediction",
        "compact_refuses_a_lost_table_or_an_unusable_reservation",
        "the_hash_never_establishes_identity",
        "streaming_pauses_only_the_overflow_table_and_can_resume",
    ]),
    ...names("rt::decode_pack::tests", [
        "compact_recording_matches_forecast_with_collisions_and_a_final_overflow_hit",
    ]),
    ...names("rt::joint_rt_tests", [
        "overflow_rescues_a_real_eviction_without_reusing_storage_across_recordings",
        "recovered_addresses_always_name_an_earlier_complete_decode",
    ]),
    ...names("rt::input_writes::tests", [
        "require_native_hardware_rt_without_another_comparison",
        "first_write_and_all_change_masks_reconstruct_the_full_arguments",
        "decoder_hits_do_not_change_inputs_for_the_next_dispatch",
        "spill_hit_between_real_dispatches_does_not_advance_the_source_or_output",
    ]),
    ...names("draw::constant_scan::tests", [
        "keep_dense_slots_and_require_an_explicit_unmodified_run",
        "indexed_lookup_rechecks_hints_and_never_confers_root_validity",
        "bitwise_comparison_preserves_integer_payloads_unaligned_views_and_scalar_tails",
    ]),
    ...names("draw::pipeline_holds::tests", [
        "only_explicit_unmodified_independent_trials",
        "cold_streams_stay_empty_and_collisions_require_full_identity",
        "ordinary_reads_and_com_holds_are_unchanged_across_mixed_bindings",
        "real_state_invalidates_on_list_change_and_recording_reset",
        "separate_notes_can_only_disable_the_paired_lookup",
        "recent_roots_preserve_high_bits_and_never_imply_a_pipeline_hold",
    ]),
];

const recordReads = [
    ...names("modules::dstorage::inflate_cache::records::tests", [
        "records_require_an_admitted_file_miss_and_sufficient_budget",
        "pressure_and_bad_lengths_skip_the_optional_allocation",
        "short_records_keep_the_destination_charge_and_no_tail",
        "only_record_reads_can_take_an_initialized_spare",
    ]),
    ...names("modules::dstorage::store::tests", [
        "split_reads_require_every_header_byte_and_verified_payload",
        "split_read_failure_never_uses_a_partial_buffer_or_wrapped_offset",
        "both_readers_reject_a_damaged_segment_and_preserve_the_pinned_hit",
        "split_store_execution_hands_off_the_same_allocation_only_in_trials",
        "plain_zlib_roundtrip_stores_serves_and_skips_small_and_memory",
        "default_skips_existing_zlib_segments_but_stores_and_serves_bcpack",
        "reader_scratch_buffer_reused_and_outlier_not_retained",
        "pinned_zlib_readers_finish_after_retirement_and_same_key_replacement",
        "corrupt_record_evicted_without_affecting_other_keys",
    ]),
];
const hle = [
    ...recordReads,
    ...names("modules::dstorage::scratch::tests", [
        "simultaneous_stages_expose_only_their_prefix_and_reuse_initialized_bytes",
        "defer_only_an_empty_allocation_and_preserve_the_warm_prefix",
        "short_stream_hides_padding_and_keeps_the_pool_high_water_mark",
        "failed_checksum_returns_no_private_prefix_or_uninitialized_tail",
        "empty_and_unallocatable_targets_keep_distinct_errors",
        "short_decode_after_three_conflicts_still_transfers_storage_to_reads",
        "missing_worker_decoder_keeps_fallback_bytes_private",
        "third_conflict_replaces_the_idle_pair_and_reuses_the_initialized_prefix",
        "reuse_outliers_failed_reserve_and_nested_borrows_interrupt_conflicts",
        "streak_requires_the_same_slot_and_rounded_size",
        "a_large_idle_intermediate_becomes_the_read_buffer",
        "two_stages_share_one_retention_limit_and_outliers_leave_warm_storage_intact",
    ]),
    ...names("modules::dstorage::inflate_cache::reuse::tests", [
        "default_and_joint_modes_are_excluded",
        "search_keeps_order_and_the_first_smallest_fit",
        "same_order_capacity_reference_bits_and_released_arcs_under_churn",
        "full_shard_duplicate_never_evicts_or_replaces_the_winner",
    ]),
    ...names("modules::dstorage::inflate_cache::tests", [
        "spare_buffers_fit_closely_and_stay_within_one_workers_bound",
        "fresh_output_and_bcpack_intermediate_keep_private_prefixes",
        "combined_cache_and_scratch_leave_fallback_codec_intact",
        "shorter_verified_reread_cannot_publish_the_failed_decoders_tail",
        "only_verified_bytes_become_visible_in_reserved_output",
        "zlib_before_bcpack_exposes_only_the_inflated_bytes_on_reuse",
        "adaptive_required_scratch_releases_once_and_retries_before_failing",
        "allocation_releases_once_and_retries_once_or_returns_oom",
        "padded_short_stream_publishes_only_the_returned_prefix",
        "pressure_releases_cache_ownership_but_keeps_active_copies",
        "concurrent_misses_cannot_double_charge_or_override_a_value",
        "repeated_decode_matches_bytes_and_never_reuses_a_mutated_memory_source",
    ]),
];

const nodeSuites = [
    ["pipeline-stalls", [
        "graphics records can carry quotes and colour",
        "prefer measured API cost and exclude concurrent waiting",
        "invalid, primed and incomplete evidence fails before ranking",
        "two stalls in one run cannot stand in for two independent walks",
        "sort by coverage, lower median time and stable name",
        "require at least half of larger control sets",
        "bounded profile matches the renderer input format",
        "timing report separates the driver call from slow outer intervals",
        "never fabricate API time from old logs or invalid measurements",
        "a long guard delay alone cannot add a pipeline to the selection",
        "a variant is reported separately and never trains the base description",
        "separate acquisition from the API and other elapsed work",
        "reject misleading guard records and mixed timing inputs",
        "spread timing keeps actual API time separate even under a long wait",
        "exclude mixed guard settings before filtering and across training walks",
        "first-use lists require actual guarded driver stalls for a base object",
        "first-use selection rejects unguarded mixed primed or ambiguous training data",
        "first-use ranking counts sessions before the lower median and retains stage tags",
        "first-use ranking preserves the full 512 slot limit for mixed graphics and compute",
        "list training pairs identical blobs across direct and compute command lists",
        "unranked repeats prevent an ambiguous compute list choice across runs",
        "list training rejects malformed or missing types and primed logs",
        "a matched list comparison must actually warm at least one compute list",
        "list selection keeps stage identity at the 512 target boundary",
        "unranked binds still belong to the control session for both training modes",
    ]],
    ["presentmon", [
        "two metric formats and exact QPC deltas keep all application intervals",
        "tail rounds up and mean uses time rather than averaging instantaneous FPS",
        "no silent sample deletion and no clock, metric or identity substitutions",
        "invalid rows produce a public-safe diagnostic",
        "same interval on either side of 60 Hz is visible without display inference",
        "isolated hitches and a steady deficit need different repairs",
        "budget comparisons preserve exact means and printed boundaries",
        "raw frame starts align both metrics formats and count simultaneous calls once",
        "edge contacts retain tick uncertainty and clip both ends of the capture",
        "a missing counter stamp or damaged sequence rejects the complete trace",
        "a trace cannot substitute a translated clock, generated frame or other swap chain",
        "independent tick bitmap agrees with nested and reordered concurrent calls",
        "a logger loss notice invalidates even a contiguous empty timeline",
    ]],
    ["trial-report", [
        "separate unobserved work from fallback and actual work",
        "cumulative totals and later activity keep integer precision",
        "line boundaries and unrelated private text do not affect totals",
        "reject gaps, truncation, concatenation, losses and wrong sources",
        "each field is mandatory and cannot wrap or silently reset",
        "bad data cannot expose an input value through a diagnostic",
        "v1 ignores only valid companion summaries for the same sample",
        "reject another target or quoted record even after valid data",
        "v2 separates observation and execution across all fifteen switches",
        "each split issue contributes one complete route to call totals",
        "v2 rejects missing fields and mixed or reset runs",
        "v3 distinguishes new, reused and refused scratch from decoder work",
        "v3 counts observed placement, hints and capacity without inferring timing",
        "v3 never mixes incomplete samples with older writers",
        "v3 notices planning and refusal before the first completed command",
        "v4 separates recorded work from original pages and checks",
        "v4 never credits a refusal or an overlap wait as a faster path",
        "any snapshot mismatch invalidates the entire input even after its last sample",
        "v4 validates every unsigned total and preserves older formats separately",
        "v5 separates recorded dispatches from preparation and fallback",
        "v5 keeps routes separate even when samples split a command",
        "v5 rejects mixed versions and broken cumulative counters",
        "a bad constant upload window invalidates the complete diagnostic",
        "v6 separates proposals from actual adjacent sends and paired commands",
        "v6 refuses submission errors even outside the last sample",
        "v6 accepts every valid unsigned field and rejects resets and mixed versions",
        "v7 separates actual packed calls from empty calls and reuse",
        "v7 keeps proposed refresh windows out of live work",
        "v7 keeps existing file groups unique across retries and allocation reuse",
        "v7 validates all counters and never merges older records",
        "v8 keeps check decisions and original searches out of build shortcuts",
        "v8 keeps live build routes unique and subtracts the first diagnostic snapshot",
        "v8 rejects all build disagreements even without a warning or before a later sample",
        "v8 requires all build fields with integer totals and a single schema",
        "v9 distinguishes tiled, linear and four-vertex dispatches from generic copies",
        "v9 reports a single triangle switch for mixed choices and keeps earlier diagnostics",
        "v9 rejects missing triangle counters, invalid values, mixed versions and previous failures",
        "v10 separates position reuse, original calls, paired work and compile fallback",
        "v10 subtracts position work without dropping earlier evidence or combining shaders",
        "v10 requires a complete single schema with monotone unsigned counts and no check failure",
        "v11 distinguishes direct slice placement from disabled support and fresh slabs",
        "v11 reports deltas for joined and cached slices and retains earlier program evidence",
        "v11 rejects incompatible samples and incomplete or decreasing allocator evidence",
        "v12 distinguishes texture and snapshot work from prefix observations and capacity refusals",
        "v12 retains earlier observations and separates cumulative and interval barrier totals",
        "v12 rejects any barrier discrepancy and missing mixed duplicate or regressing fields",
        "v13 distinguishes real snapshot repairs from ordinary or already aligned batches",
        "v13 keeps exact byte deltas and the prior barrier and placement readings",
        "v13 rejects earlier discrepancies and mixed missing or decreasing repair data",
        "v14 preserves worker activity and independent first-use observations",
        "v14 rejects mismatch evidence, malformed counters and mixed formats",
        "v15 tracks compact table work separately from wide fallback and bytes",
        "v15 refuses incomplete, inconsistent or mixed counter records",
        "v16 separates shared samples, real drains and pool misses from work",
        "v16 refuses incomplete, inconsistent or mixed counter records",
        "v16 retains disqualifying texture observations across all samples",
        "v17 distinguishes heap placement and refill work from reference walks",
        "v17 refuses incomplete, inconsistent or mixed counter records",
        "v18 counts a late peer only after the destination was written",
        "v18 refuses incomplete, inconsistent or mixed counter records",
        "v19 separates scratch reuse, repacking and matching layout publications",
        "v19 refuses incomplete, inconsistent or mixed counter records",
        "v20 distinguishes worker hits, driver queries, replacements and full clears",
        "v20 refuses incomplete, inconsistent or mixed counter records",
        "v21 separates allocator statistics from page reads and preserves refresh observations",
        "v21 refuses incomplete, inconsistent or mixed counter records",
        "v22 distinguishes compaction lookup routes from reference comparisons",
        "v22 rejects any rank mismatch and refuses mixed or damaged samples",
        "v23 separates mip query misses, checks and both reuse paths",
        "v23 rejects any mip footprint mismatch and refuses mixed or damaged samples",
        "v24 reports retained record work separately from footprint queries",
        "v24 rejects a readback record mismatch and refuses mixed or damaged samples",
        "v25 separates command reuse from texture group shape",
        "v25 rejects a broken constant replay and refuses mixed or damaged samples",
        "v26 distinguishes upload owners from avoided references and descriptor calls",
        "v26 rejects an upload owner mismatch and refuses mixed or damaged samples",
        "v27 counts a recovered destination separately from a retained candidate",
        "v27 rejects failed writes and refuses mixed or damaged samples",
        "v28 separates transferred capacity from posts and misses",
        "v28 rejects failed writes and refuses mixed or damaged samples",
        "v29 distinguishes two bits first seen together from a direct hold or upgrade",
        "v29 rejects failed writes and refuses mixed or damaged samples",
        "v30 separates proposed heap misses from actual search skips",
        "v30 rejects failed comparisons and refuses mixed or damaged samples",
        "v31 distinguishes completed release credits from eligible and pressured batches",
        "v31 rejects failed comparisons and refuses mixed or damaged samples",
        "published Rust field names and the reader agree",
    ]],
    ["trial-plan", [
        "scatter has a matched parent and cannot appear in the ordinary copy group",
        "one-factor changes preserve every other setting including parent features",
        "the plan matches the documented initial settings and alternatives",
        "invalid comparisons cannot set quality, unsupported, inactive or diagnostic options",
        "coverage separates requested shader variants, shared paths, checks and unrelated work",
        "complete comparisons preserve cache identity and separate work from requested options",
        "coverage requires current gameplay records and cannot treat a missing count as active",
        "the complete RT pair keeps texture exclusions and separates work from requests",
        "the heap comparison treats search, skips and refill as distinct",
        "the peer control includes both early checks with only the extra probe varied",
        "root layout coverage needs reuse or a peer, independent of stamp activity",
        "texture metadata work depends on local hits or replacements",
        "budget coverage keeps full and pending reads out of shortcut counts",
        "compaction coverage requires an indexed or repeated lookup",
        "mip coverage distinguishes layer reuse from exact worker hits",
        "readback coverage requires a compact record or an active search or reuse path",
        "detile writes keep older shape comparisons and separate actual reductions",
        "upload hold coverage counts savings separately from first occurrences",
        "the recovery arm preserves a ready comparison and requires a successful destination",
        "the worker comparison preserves local reuse and distinguishes transfers from checks",
        "the fused comparison keeps the two-set control and identifies actual paired work",
        "heap search coverage distinguishes checked misses from work avoided",
        "partial release coverage retains the full-batch comparison and separates pressure",
    ]],
    ["experiment-checks", [
        "all selectors are literal, bounded, isolated and checked",
        "Rust exit zero alone cannot pass",
        "reject every interrupted or failed process",
        "Node suites must exercise all tests",
        "require Windows x64 and preserve a clean environment",
    ]],
];

const prebuildBase = names("rt::prebuild::tests", [
    "every_triangle_field_and_descriptor_order_matter",
    "top_level_uses_count_and_instance_presence_only_for_addresses",
    "unsupported_or_mismatched_shapes_always_call_the_driver",
    "refit_compaction_and_rehydration_share_only_effective_inputs",
    "devices_are_independent_and_failure_cannot_seed_or_serve_a_hit",
    "forced_collisions_compare_the_complete_slice",
    "clock_is_bounded_and_gives_recent_hits_a_second_chance",
    "racing_misses_recheck_before_publishing",
    "reentrant_disagreement_disables_even_other_keys",
]);
const prebuildTrial = names("rt::prebuild::deferred::tests", [
    "large_key_storage_has_an_explicit_mode_and_size_boundary",
    "storage_is_empty_on_return_and_never_shared_with_nested_queries",
    "nested_misses_kept_across_key_reuse_and_invalid_encodings",
    "pooled_workers_publish_owned_keys_and_keep_devices_independent",
    "require_a_supported_pending_triangle_job",
    "projected_keys_and_refit_signatures_match_full_copies",
    "title_hits_skip_copies_but_bypasses_keep_adjusted_inputs",
]);

const clampBase = [
    ...names("indirect::guarded_tests", [
        "clamp_hoist_off_keeps_legacy_recording",
        "clamp_hoist_separates_budgeted_outputs_and_rejects_stale_sources",
        "guarded_is_sorted_and_unique",
        "every_guarded_program_is_found",
        "indirect_records_use_the_supplied_buffers_even_with_wider_aliases",
        "indirect_records_check_both_ends_and_preserve_64_bit_ranges",
        "indirect_host_offsets_and_scratch_dispatch_must_fit",
        "guarded_dispatch_layout_preserves_padding_and_checks_offsets",
        "guarded_programs_otherwise_run_unclamped",
    ]),
    ...names("indirect::tests", [
        "adaptive_parts_round_up_and_preserve_the_full_clamp_limit",
        "adaptive_lists_use_the_current_render_grid",
        "adaptive_lists_require_matching_capacities",
        "pipeline_flags_match_indirect_program_classification",
        "native_decal_parts_require_live_word_and_mask_lengths",
        "adaptive_split_is_opt_in_and_requires_a_known_one_dimensional_list",
        "oversized_scattering_and_trail_passes_split_in_parts",
        "both_final_gathers_split_through_native_5k2k",
        "final_gather_capacity_depends_on_render_grid_and_checkerboarding",
        "split_records_fit_the_host_signature_and_scratch",
        "expand_rect_vertices_scales_three_to_six",
        "validate_layout_accepts_draw_and_indexed_rect_expand",
        "indirect_clamp_source_compiles_with_rect_expand",
    ]),
];
const clampTrial = [
    ...clampBase,
    ...names("indirect::packed::tests", [
        "require_a_native_nonrepeating_split_and_an_explicit_mode",
        "constant_signature_addresses_one_checked_word_only",
        "signature_cache_allows_nested_requests_and_remembers_failure",
        "racing_creators_only_publish_one_entry_for_the_same_root",
    ]),
    ...names("indirect::single::tests", [
        "request_requires_supported_native_trials",
        "refuses_repeats_rectangles_checks_bad_layouts_and_multiple_records",
        "scalar_uses_the_same_shapes_and_outputs_without_group_synchronization",
    ]),
];
const heapBase = [
    "pipeline::manifest::tests::runtime_changes_reuse_entries_but_description_inputs_do_not",
    "host::copy_fallback_waits_once_for_unfinished_graphics_scatter",
    ...names("host::copy_stream::tests", [
        "direct_uploads_fold_only_matching_adjacent_ranges",
        "interleaved_uploads_need_disjoint_preordered_destinations",
    ]),
    ...names("host::scatter_range_tests", [
        "scatter_partition_separates_aligned_and_unaligned_disjointly",
        "scatter_falls_back_only_on_non_heap_or_4gb_overflow",
        "scatter_range_accepts_in_bounds_and_rejects_32bit_byte_overflow",
    ]),
];
const heapChecks = [
    ...heapBase,
    ...names("host::heap_groups::tests", [
        "only_explicit_unmodified_heap_trials_select_a_new_layout",
        "failure_keeps_the_original_shader_and_constants_paired",
        "pages_cover_the_full_table_at_both_dispatch_limits",
        "mixed_lengths_keep_all_entries_and_long_copies_get_their_own_group",
        "split_preserves_offsets_and_truncates_partial_groups_at_each_boundary",
        "filling_small_slots_matches_a_longest_first_reference_in_either_encoding",
        "bands_fallback_recreates_the_original_two_word_root",
        "alternating_large_and_tiny_uploads_benefit_from_buckets",
    ]),
];
const heapReadback = "host::heap_groups::readback::warp_compares_guarded_heap_uploads_on_a_graphics_list";
const heapMarker = "WARP heap scatter verified 65943 entries and guards for eight paths plus two schedule probes";

const mergeBase = [
    "pipeline::manifest::tests::runtime_switches_preserve_blob_and_manifest_identity",
    ...names("shadow::changed_run_avx2_tests", [
        "changed_runs_preserve_boundaries_and_unequal_lengths",
        "changed_runs_handle_whole_blocks_and_dense_transitions",
        "changed_runs_avx2_matches_scalar_on_random_buffers",
    ]),
];
const mergeChecks = [
    ...mergeBase,
    ...names("shadow::merge_ranges::tests", [
        "merge_requires_a_protected_explicit_trial",
        "clean_pending_ranges_need_no_page_and_different_slices_share_one_allocation",
        "card_page_is_all_or_nothing_at_and_beyond_the_remaining_budget",
        "refusal_stops_on_whole_runs_across_blocks_and_in_the_final_tail",
        "streaming_preserves_existing_writes_title_changes_and_exact_gaps",
    ]),
];
const scanBase = [
    ...names("host::lazy_touch_and_submit_tests", [
        "gathered_steps_match_recorded_order_and_blocking_across_repeated_lists",
        "repeated_list_waits_before_its_first_cpu_fill",
    ]),
    "pipeline::manifest::tests::runtime_switches_preserve_blob_and_manifest_identity",
    ...names("shadow::wide_pool_tests", [
        "wide_for_each_handles_empty_single_and_large_batches",
        "wide_for_each_supports_concurrent_callers_without_losing_items",
    ]),
    ...names("shadow::wide_chunk_tests", [
        "wide_executes_empty_single_chunked_and_concurrent_batches",
        "wide_handles_zero_and_one_job_batches",
        "wide_stress_many_workers_tiny_batches_execute_once",
        "wide_panic_runs_same_chunk_siblings_and_wakes_submitter",
    ]),
];
const scanFence = "host::scan_fence::tests::warp_checks_the_submit_path_for_repeated_and_aliased_writes";
const scanFenceMarker = "WARP scan fence verified repeated lists, distinct mirrors, retirement and refresh";
const scanChecks = [
    ...scanBase,
    ...names("host::scan_fence::tests", [
        "ordered_lists_reverse_lists_duplicates_and_bridges_avoid_sorting",
        "every_order_of_four_small_writes_matches_the_original_union",
        "out_of_order_changes_cross_the_insertion_limit_without_losing_gaps",
        "checked_wait_restores_missing_and_wrong_owner_ranges",
        "scratch_reuses_normal_storage_and_releases_oversized_batches",
    ]),
    ...names("shadow::scan_results::tests", [
        "scan_modes_require_no_mods_and_exclude_joint_runs",
        "every_mask_including_the_seventeenth_bit_keeps_partial_edges",
        "reverse_publication_retains_scan_order_and_empty_rows",
        "an_unpublished_slot_cannot_mean_no_changes",
        "unaligned_and_empty_scans_use_the_same_bytes_on_the_worker_pool",
        "many_tiny_scans_and_empty_gaps_share_jobs_without_sharing_masks",
        "overlapping_writes_wait_for_the_last_holder_on_that_copy_only",
        "latest_in_matches_a_fifo_with_closed_and_repeated_declarations",
    ]),
];

const returnBase = [
    "pipeline::manifest::tests::runtime_switches_preserve_blob_and_manifest_identity",
    ...names("host::lazy_touch_and_submit_tests", [
        "declared_writes_dedup_matches_linear_reference",
        "owner_queries_match_individual_scans_on_overlapping_flights",
    ]),
    "shadow::range_bookkeeping_tests::flights_free_the_same_ranges_in_the_same_order_as_a_plain_map",
    "shadow::taken_memory_tests::joined_reuses_storage_and_preserves_nested_and_touching_ranges",
];
const returnChecks = [
    ...returnBase,
    ...names("host::return_ranges::tests", [
        "return_modes_exclude_mixed_runs_and_checks_keep_the_original",
        "single_borrows_only_one_nonempty_flight_and_retains_owner_identity",
        "two_owners_and_closed_ranges_keep_other_flights_held",
        "every_short_list_matches_both_original_span_algorithms",
        "sorted_disjoint_nested_reverse_and_empty_have_distinct_storage_rules",
        "bridge_several_spans_and_fall_back_on_fragmentation",
        "streaming_matches_reference_on_shuffled_views_and_keeps_the_original_list",
    ]),
];

const rangeBase = [
    "pipeline::manifest::tests::runtime_switches_preserve_blob_and_manifest_identity",
    ...names("shadow::range_bookkeeping_tests", [
        "pending_matches_a_list_searched_from_the_start",
        "flights_free_the_same_ranges_in_the_same_order_as_a_plain_map",
    ]),
    ...names("shadow::taken_memory_tests", [
        "joined_reuses_storage_and_preserves_nested_and_touching_ranges",
        "outside_ranges_keeps_writes_across_gaps_and_skips_nested_writes",
    ]),
    "shadow::snapshot_pool_tests::snapshot_pool_caps_at_kept_and_rejects_oversized_single_buffers",
];
const rangeChecks = [
    ...rangeBase,
    ...names("shadow::snapshot_ranges::tests", [
        "snapshot_modes_are_explicit_and_exclude_mixed_runs",
        "every_pair_of_cuts_agrees_with_the_original_and_an_independent_bitmap",
        "promotion_reuses_the_original_declaration_position_and_excludes_itself",
        "nested_touching_and_empty_cuts_spill_then_coalesce_without_losing_parts",
        "retirement_redeclaration_and_repeated_flights_keep_every_snapshot_byte",
    ]),
];

const workBase = [
    "pipeline::manifest::tests::runtime_trials_preserve_the_same_warm_entries",
    "rt::prebuilt_tests::unconfirmed_names_miss_without_disturbing_sorted_lookups",
    "rt::build_batch_tests::instance_upload_reuses_only_the_same_snapshot_and_retries_failure",
    ...names("rt::cpu_overhaul_tests", [
        "live_cache_keeps_scoped_tables_per_list",
        "stale_tables_retire_together_without_releasing_recorded_owners",
        "rebuild_between_sweeps_keeps_the_new_table",
    ]),
];
const workChecks = [
    ...workBase,
    "rt::instance_search::tests::only_explicit_native_unmodified_hardware_runs_select_a_variant",
    ...names("rt::live_work::tests", [
        "array_reuse_requires_a_run_that_can_discard_the_cpu_copy",
        "inline_buffers_and_overflow_preserve_retention_order_and_full_identity",
        "small_and_large_snapshots_reuse_only_empty_bounded_arrays",
        "refused_uploads_and_diagnostics_keep_independent_cpu_data",
        "paused_walk_resumes_on_the_first_cached_identity",
        "lookup_counts_separate_slot_hits_from_backing_map_probes",
        "repeated_pauses_preserve_lookup_results_and_first_use_order",
        "a_sweep_moves_both_spares_away_with_the_stale_generation",
    ]),
];
const workResources = "rt::prebuilt_tests::warp_keeps_snapshot_arrays_and_holds_isolated_on_refusal";
const workMarker = "WARP snapshot storage verified for three resources and separate fallback tables";

const instanceBase = [
    "pipeline::manifest::tests::runtime_trials_preserve_the_same_warm_entries",
    "rt::generation_tests::only_instance_tables_can_await_a_foreign_first_build",
    "rt::prebuilt_tests::unconfirmed_names_miss_without_disturbing_sorted_lookups",
    ...names("rt::build_batch_tests", [
        "instance_dispatches_bind_once_and_wait_for_prior_work_or_a_reused_array",
        "instance_upload_reuses_only_the_same_snapshot_and_retries_failure",
    ]),
];
const instanceChecks = [
    ...instanceBase,
    ...names("rt::instance_search::pivots::tests", [
        "root_words_preserve_count_bias_and_both_address_halves",
        "only_unpatchable_midpoints_reach_the_root",
        "first_duplicate_and_all_insertion_points_survive_the_cached_step",
        "a_refused_pivot_shader_cannot_receive_encoded_words",
    ]),
    ...names("rt::instance_times::tests", [
        "instance_timing_requires_all_four_exact_switches",
        "instance_timing_marks_only_nonempty_batches_once",
        "instance_timing_rejects_truncated_or_missing_intervals",
    ]),
    ...names("rt::instance_search::tests", [
        "only_explicit_native_unmodified_hardware_runs_select_a_variant",
        "dispatch_records_the_selected_shader_and_actual_root_layout",
        "original_shader_is_the_only_fallback_and_keeps_the_tail_and_outputs",
        "paired_pivots_match_every_rank_and_keep_both_children_in_range",
        "settled_fixtures_cover_hidden_duplicates_misses_and_all_root_offsets",
    ]),
];
const instanceReadback = "rt::instance_search::tests::warp_verifies_the_instance_lookup_and_every_output_word";
const instanceMarker = "WARP instance conversion verified for 26 tables, six search paths and two partial root update checks";

const detailChecks = [
    "pipeline::manifest::tests::the_environment_leaves_out_runtime_knobs",
    ...names("cardmem::detail::tests", [
        "reductions_match_the_band_returned_after_saturation",
        "pressure_that_recovers_before_the_next_sample_still_counts",
        "inactive_hooks_overrides_and_simulated_limits_are_excluded",
        "only_changes_between_samples_establish_coverage",
    ]),
];
const detailPlay = names("evidence::tests", [
    "ordinary_play_has_no_forced_fallback_and_rejects_incomplete_samples",
    "texture_guard_marks_covered_runs_and_explains_rejections",
    "missing_band_evidence_cannot_be_replaced_by_a_later_end",
    "the_last_flush_cannot_create_texture_coverage",
]);

const queueBase = [
    ...names("list::thin::scheduler_tests", [
        "early_priority_and_largest_first_default_on_with_opt_out",
        "copies_and_compute_precede_graphics_without_reordering_equal_work",
        "workers_get_first_pick_and_submit_takes_the_smallest_fifo_tie",
        "simultaneous_worker_and_smallest_steals_have_one_owner_each",
        "promotion_orders_only_pending_work_and_claims_each_recording_once",
        "burst_promotion_matches_scalar_order_and_wake_count",
        "racing_promotions_and_worker_claim_each_entry_once",
        "promotion_caps_wake_count_to_idle_workers_and_prefers_word_volume",
        "take_required_largest_first_picks_heaviest_and_breaks_ties_fifo",
    ]),
    "pipeline::manifest::tests::list_scheduling_switches_preserve_blob_and_manifest_identity",
];
const queueChecks = [
    ...queueBase,
    ...names("list::thin::local::tests", [
        "queue_trial_is_explicit_and_excludes_joint_and_modified_runs",
        "permutation_preserves_largest_first_class_and_duplicate_ties",
        "all_collisions_keep_first_identity_and_missing_entries",
        "ranked_promotion_reuses_the_locked_moves_and_wake_count",
        "fallback_matches_a_linear_search_of_wrapped_and_changing_queues",
        "the_first_zero_ends_sampling_and_all_ties_keep_the_first_recording",
        "missed_edges_preserve_rank_counts_and_live_tie_order",
        "simultaneous_worker_and_indexed_fallback_take_each_job_once",
    ]),
];

const snapshotBase = [
    ...names("host::fedscatter::tests", [
        "only_whole_dwords_at_32_bit_offsets_go_to_the_shader",
        "a_run_has_one_source_and_one_slab_and_every_snapshot_is_in_one",
    ]),
    ...names("host::fed_prelude_tests", [
        "a_wipe_covers_each_slabs_new_slots_and_no_older_ones",
        "a_wipe_goes_ahead_of_every_payload_and_leaves_the_same_bytes",
    ]),
    "pipeline::manifest::tests::runtime_switches_preserve_blob_and_manifest_identity",
];
const snapshotChecks = [
    ...snapshotBase,
    ...names("host::fedscatter::packed::tests", [
        "native_snapshot_trials_exclude_previous_and_mixed_choices",
        "balance_tracks_both_extremes_in_each_contiguous_run",
        "trim_limits_table_reads_without_a_third_turn",
        "large_outlier_never_multiplies_work_for_short_neighbours",
        "fixed_schedules_keep_distinct_widths_even_for_large_slots",
        "shapes_keep_partial_groups_and_the_maximum_table_address",
        "every_stripe_and_lane_own_each_word_exactly_once",
    ]),
    ...names("host::fedscatter::chunks::tests", [
        "short_tables_require_one_valid_run_and_both_expansion_limits",
        "compact_rows_round_trip_payloads_and_never_advance_into_padding",
        "malformed_short_table_never_claims_success",
    ]),
    ...names("host::fedscatter::mixed::tests", [
        "only_rare_exceptions_in_a_long_run_can_replace_the_copy_fallback",
        "invalid_offsets_overflow_overlaps_and_unknown_sources_use_the_original_fallback",
        "repaired_slots_load_no_shader_payload_and_keep_their_exact_padding",
    ]),
    "host::fed_prelude_tests::replay_fence_requires_the_exact_signal_before_releasing_lists",
    "barriers::repair_tests::copy_after_shader_transitions_both_buffers_and_returns_the_ordinary_read_scopes",
];
const snapshotReadback = "host::fedscatter::packed::readback::warp_checks_vector_snapshots_and_padding_on_both_queues";
const snapshotMarker = "WARP fed snapshots verified 103 slots on both queues for six paths";
const peerReads = [
    ...names("modules::dstorage::inflate_cache::loans::tests", [
        "workers_respect_the_exact_minimum_and_both_capacity_limits",
        "offers_exclude_the_owner_other_sizes_and_old_generations",
        "stale_or_busy_offers_never_wait_or_keep_a_worker_alive",
        "retained_prefixes_and_near_sizes_stay_with_the_donor",
        "pressure_before_or_during_transfer_cannot_revive_a_swept_spare",
        "concurrent_consumers_can_only_move_a_spare_once",
        "worker_handoff_decodes_only_the_new_prefix_and_obeys_release",
    ]),
    ...names("modules::dstorage::inflate_cache::tests", [
        "allocation_releases_once_and_retries_once_or_returns_oom",
        "retained_output_survives_the_release_without_a_second_allocation",
        "ample_output_space_never_runs_the_recovery_probe",
    ]),
    ...names("modules::dstorage::inflate_cache::prefetch::audit", [
        "prefetch27_unresolved_candidates_and_errors_never_count_as_writes",
    ]),
    ...names("modules::dstorage::inflate_cache::prefetch::tests", [
        "peer_trials_are_explicit_and_cannot_replace_joint_or_split_reads",
        "the_final_probe_can_retry_contention_but_never_bypasses_pressure",
        "a_deferred_peer_can_resume_only_after_an_in_lock_pressure_check",
        "a_pressure_sweep_or_changed_generation_cannot_supply_a_deferred_block",
        "ordinary_peer_modes_skip_the_allocation_failure_probe",
        "prefetch27_declines_invalid_or_unsuitable_input_before_any_probe",
        "prefetch27_generation_and_each_dimension_are_authoritative",
        "prefetch27_does_not_wait_and_retries_only_after_a_busy_lookup_or_new_publication",
        "prefetch27_pressure_and_invalid_lengths_leave_the_reference_bit_untouched",
        "prefetch27_forecast_is_same_open_exact_contiguous_and_nonwrapping",
    ]),
    ...names("modules::dstorage::inflate_cache::tests::replay27", [
        "prefetch27_forced_overlap_uses_the_peer_and_preserves_read_errors",
        "a_peer_published_after_reservation_avoids_only_the_second_decode",
        "a_failed_reservation_releases_once_and_can_keep_the_finished_peer",
        "prefetch27_successful_short_writes_clear_every_remaining_held_byte",
    ]),
];

// The packaged replacement test belongs to release verification. The
// source invariants and trial serializer checks need no staged package.
function cacheCompatibility() {
    const expected = ["disk_formats", "translation_inputs", "pipeline_keys", "trial_root_inputs", "replacement_inputs"];
    return {
        title: "Shader cache source compatibility", tool: "cargo", kind: "rust", expected, marker: "",
        args: ["test", ...cargo, "-p", "larp-gpu", "--test", "v072_cache_compat", ...features("continuation"),
            "--", "--exact", "--format", "pretty", "--test-threads=1", ...expected],
    };
}

const layoutControl = names("pipeline::host::tests", [
    "root_key_distinguishes_table_descriptor_counts",
    "serialize_mesh_and_shared_sys_srv_root_signature",
]);
const layoutTrial = [
    ...layoutControl,
    ...names("pipeline::host::root_lookup::tests", [
        "only_recognised_modes_on_the_requested_backend_enable_work",
        "local_buffers_rebuild_parameters_and_sampler_keys_without_stale_tails",
        "miss_keeps_only_the_exact_payload_and_returns_the_large_spare",
        "independent_limits_and_nested_returns_preserve_only_empty_allocations",
        "repeated_rebuilds_preserve_device_flags_ranges_and_bit_exact_sampler_fields",
        "quiet_unchanged_and_wrapped_stamps_take_the_creation_path",
        "a_signal_never_substitutes_for_the_exact_device_and_layout",
        "another_worker_may_publish_without_waiting_on_a_busy_or_poisoned_cache",
        "spare_buffers_stay_local_across_overlapping_queries",
    ]),
];
const layoutWarp = "pipeline::host::root_lookup::tests::warp_interleaves_exact_and_conflicting_publications_before_creation";
const layoutMarker = "WARP root layouts verified five publications, five warm hits, five stock matches and 1024 key checks";

const textureInfoControl = names("texheap::tests", [
    "every_field_of_a_description_is_in_its_key",
]);
const textureInfoTrial = [
    ...textureInfoControl,
    ...names("texheap::info_reuse::tests", [
        "flags_require_the_original_cache_and_the_trial_environment",
        "metadata_rotation_rechecks_duplicates_and_survives_rehash",
        "failed_reinsertion_never_leaves_a_dangling_victim",
        "both_local_slots_match_complete_keys_and_require_the_same_owner",
        "reentrant_publication_and_owner_change_keep_the_answers_separate",
        "invalid_answers_are_retried_until_the_device_returns_a_size",
        "a_complete_turn_at_the_real_limit_leaves_the_new_working_set",
    ]),
];
const textureInfoWarp = "texheap::info_reuse::tests::warp_matches_device_sizes_and_alignments_for_all_lookup_modes";
const textureInfoMarker = "WARP texture info verified 1024 sizes and alignments across four lookup modes";

const budgetReadTrial = names("texheap::budget_reads::tests", [
        "totals_and_pages_have_independent_flags_and_require_the_trial_environment",
        "constrained_growth_cannot_lose_its_free_memory_check",
        "both_shortcuts_take_the_full_path_for_every_pending_refresh",
        "local_totals_follow_live_block_and_allocation_counts_only",
        "ordinary_reads_and_untracked_pages_leave_counters_alone",
]);
const maskTrial = names("texheap::budget_reads::tests", [
        "masked_search_requires_the_existing_native_guards",
        "exact_misses_exclude_other_alignments_strategies_and_size_classes",
        "every_change_forgets_fragmentation_and_bounds_a_full_word",
        "mask_audits_and_actual_skips_are_distinct",
]);
const releaseControl = names("host::scratch_pool_tests", [
        "the_release_backlog_is_bounded_in_bytes_and_batches_and_never_blocks_its_caller",
        "one_oversized_heap_can_wait_only_on_an_empty_queue",
        "a_large_trim_queues_individual_items_that_fit_even_after_a_refusal",
        "a_disconnected_release_queue_returns_ownership_and_refunds_bytes",
        "release_later_overflow_waits_for_the_outer_lock_and_allows_reentry",
        "small_uploads_are_counted_by_the_allocations_they_hold",
        "a_failing_host_releases_nothing_and_holds_nobody_up",
        "pressure_bounds_what_a_pool_may_park",
]);
const releaseTrial = [...releaseControl, ...names("host::release_steps::tests", [
        "only_charged_groups_can_return_partial_credit",
        "first_credit_waits_for_the_destructor_and_the_last_for_the_outer_worker",
        "the_busy_arm_checks_live_headroom_and_never_spends_another_batch",
        "pressure_stops_subsequent_credits_even_if_the_next_sample_is_calm",
        "uneven_returns_drop_once_in_order_and_preserve_reentrant_charges",
        "a_rejected_batch_never_refunds_and_waits_for_the_outer_release_scope",
        "unrelated_owners_and_single_returns_keep_their_original_charge",
        "the_credit_path_stops_dropping_after_a_device_failure",
])];
const listBinds = names("pipeline::make::prebind::list_tests", [
        "command_lists_match_both_the_exact_blob_and_the_finished_pipeline_kind",
        "a_disabled_compute_queue_cannot_silently_change_the_comparison",
        "command_list_selection_rejects_ambiguous_names_and_never_widens_legacy_modes",
        "interleaved_compute_targets_share_the_original_512_claim_limit",
]);
const listWarp = "pipeline::make::prebind::list_tests::warp_prebinds_the_same_compute_pipeline_on_both_list_types";
const listMarker = "WARP verified six private binds across direct and compute lists";
const releaseWarp = "host::release_steps::tests::warp_checks_both_typed_release_batches";
const releaseMarker = "WARP verified staged release for three scratch and three constant buffers";
const maskWarp = "texheap::budget_reads::tests::warp_reopens_a_fragmented_heap_after_a_cached_miss";
const maskMarker = "WARP verified fragmented texture heap reuse in four search modes";
const budgetReadWarp = "texheap::budget_reads::tests::warp_checks_each_placement_and_release_against_full_budget_counts";
const budgetReadMarker = "WARP texture budget verified 384 placements and 384 returns across four modes";

const compactControl = [
    ...names("mips::maintenance::tests", [
        "shared_texture_has_one_copy_and_switches_every_handle_and_store_together",
        "stale_group_is_abandoned_if_one_alias_or_store_user_changes",
        "loaded_handle_rejects_transient_objects_unfinished_uploads_and_old_readback_sources",
        "blocked_driver_does_not_hold_handles_and_split_drain_can_retry_a_busy_batch",
        "worker_completes_its_scan_after_contention_while_submission_skips_it",
        "calm_compaction_slices_and_submission_deadline_bound_work_and_allow_concurrent_readers",
        "per_look_limits_include_abandoned_placements_but_exclude_unsupported_formats",
    ]),
    ...names("mips::maintenance::refusal_tests", [
        "expired_deadline_stops_after_one_failed_relocation",
        "four_stuck_heaps_do_not_hide_the_next_texture",
        "allocator_pages_reach_the_only_movable_heap_after_a_blocked_prefix",
        "expired_heads_cannot_starve_a_tail_longer_than_the_retry_window",
        "refusal_expiry_is_per_texture_and_driver_errors_are_never_cached",
        "pool_mutations_invalidate_only_affected_refusals_and_pressure_reopens_all",
    ]),
];
const compactTrial = [
    ...compactControl,
    "mips::maintenance::tests::sparse_lookup_keeps_the_first_revision_for_an_alias_group_after_contention",
    ...names("mips::maintenance::ranks::tests", [
        "modes_are_exact_and_require_native_isolation",
        "short_and_oversized_inputs_preserve_unbounded_positions",
        "full_collision_chain_keeps_first_rank_and_terminates_on_miss",
        "ordered_and_repeated_queries_match_the_linear_oracle_in_every_arm",
        "a_new_scan_forgets_both_a_previous_rank_and_a_previous_miss",
        "a_bad_index_or_hint_is_counted_and_never_drives_diagnostic_placement",
    ]),
];

const mipControl = [
    ...names("mips::cpu_mip_tests", [
        "cpu_upload_groups_keep_alignment_and_subresources_after_gpu_declines",
        "tight_and_padded_uploads_match_array_and_relocated_block_rows",
        "incompatible_or_incomplete_mip_zero_leaves_upload_for_fallback",
    ]),
    ...names("mips::read_tests", [
        "cancelled_split_read_closes_only_after_both_halves_land_in_reverse_order",
        "dropping_a_split_read_without_landing_it_leaves_the_change_pending",
    ]),
    ...names("mips::volume_tests", [
        "wrapping_mip_range_cannot_publish_a_volume",
        "refused_first_read_does_not_publish_an_empty_volume",
        "refused_growth_cannot_supply_a_retained_level_to_the_next_growth",
        "whole_read_recovers_after_refused_hand_out_or_growth_in_fifo_order",
        "queued_drop_can_be_the_last_whole_source_before_a_failed_growth",
        "non_volume_growth_still_uses_only_the_requested_delta",
    ]),
];
const mipTrial = [
    ...mipControl,
    ...names("mips::footprints::tests", [
        "each_option_requires_explicit_native_trials",
        "every_description_field_and_device_are_in_the_full_key",
        "new_offsets_preserve_unpadded_row_size_and_never_add_it_twice",
        "unsupported_descriptions_invalid_indices_and_offset_overflow_reach_driver",
        "empty_and_inconsistent_results_are_never_reused",
        "collisions_never_alias_a_level_resource_or_device",
        "replacement_starts_empty_and_a_hit_keeps_the_hot_group",
        "layers_stay_in_their_batch_and_exact_entries_stay_on_the_worker",
        "nested_queries_release_the_cache_before_calling_the_driver",
    ]),
];
const mipDiagnostic = [...mipTrial,
    "mips::footprints::tests::mismatches_return_the_real_query_and_disable_the_rest_of_the_batch",
];
const mipWarp = "mips::footprints::tests::warp_layouts_preserve_the_driver_answer_for_padded_arrays_and_block_rows";
const mipMarker = "WARP verified 1200 mip footprint queries including arrays and compressed rows";

const recordControl = [
    ...names("mips::loaded_tests", [
        "sent_does_not_block_while_mips_write_lock_is_held",
        "release_cancels_only_its_own_in_flight_exchange",
        "sent_drain_race_never_strands_notification",
        "loaded_detile_parser_defaults_to_worker",
        "needed_job_is_run_by_the_drain",
        "claimed_job_bounds_the_drain",
        "claimed_jobs_share_one_drain_deadline",
        "pending_cleanup_survives_unwind_and_checks_job_identity",
        "unused_job_is_not_forced",
        "no_upload_is_never_ready",
        "released_handle_job_is_dropped",
    ]),
    ...names("mips::row_tests", [
        "retained_levels_preserve_the_first_copy_and_missing_source_diagnostic",
        "a_short_placement_keeps_only_the_detiled_level_readable_after_submission_and_compaction",
        "a_missing_array_slice_rejects_the_whole_level_but_volume_depth_is_one_piece",
        "compaction_keeps_the_submitted_texture_readable_until_the_copy_is_sent",
        "an_exchange_without_an_upload_cannot_publish_uninitialized_bytes",
        "an_object_invalidates_saved_bytes_even_after_release",
        "an_unknown_handle_reports_its_address_and_reason",
    ]),
];
const recordTrial = [
    ...recordControl,
    ...names("mips::records::tests", [
        "switches_are_explicit_and_independent",
        "compact_records_are_smaller_and_preserve_all_address_bits",
        "tight_bytes_match_for_padding_depth_order_and_repeated_ids",
        "a_hole_rejects_the_entire_request_at_the_first_missing_id",
        "the_cursor_preserves_the_first_position_in_unordered_and_short_lists",
        "increasing_queries_skip_only_the_checked_prefix",
        "contiguous_partial_levels_preserve_shifted_slices_and_empty_levels",
        "gaps_duplicates_reordering_and_wrapping_slices_keep_the_linear_path",
        "relocated_offsets_match_for_every_level_of_a_partial_image",
    ]),
];

const detileTrial = [
    ...core.filter(n => n.startsWith("detile_gpu::")),
    ...names("detile_gpu::commands::tests", [
        "opt_in_requires_unmodified_native_hardware",
        "new_waves_and_rebinds_restore_every_word",
        "integer_ranges_have_exact_inclusive_edges_across_all_groups",
        "no_missing_or_out_of_range_update_is_accepted",
        "mixed_sequences_replay_bit_for_bit_without_crossing_bindings",
    ]),
];
const detileWarp = "detile_gpu::tests::warp_matches_cpu_detile_byte_for_byte";
const detileMarker = "detile parity warp=true cases=198 writes=396";

const pipelineRecords = names("draw::pipeline_holds::ledger::tests", [
        "exact_address_keys_keep_all_bits_and_hash_the_native_value",
        "one_bit_never_implies_the_other_even_when_an_address_changes_role",
        "merged_switches_preserve_order_lifetime_and_variant_exceptions",
        "selecting_a_new_list_and_recording_reset_forget_all_proofs",
        "normal_scratch_is_reused_but_an_oversized_map_is_released",
]);
const pipelineDiagnostic = [...trials.filter(t => t.startsWith("draw::pipeline_holds::tests::")), ...pipelineRecords];
const pipelineOwnershipWarp = "host::fed_prelude_tests::warp_checks_fused_pipeline_ownership";
const pipelineOwnershipMarker = "WARP verified pipeline holds on four recordings across two workers";

const uploadHoldBase = [
    ...names("host::mip_texture_tests", [
        "async_upload_only_skips_wait_for_complete_private_batches",
        "combined_copy_source_needs_neither_move_nor_restore",
        "mip_slots_survive_failed_resolutions_and_index_growth",
    ]),
    ...names("host::mips_retire_batch_tests", [
        "deduplicates_upload_buffers_and_counts_unique_bytes_once",
    ]),
    ...names("host::retirement_tests", [
        "deferred_drops_in_order_on_the_caller_with_recording_unlocked",
        "card_holds_return_storage_after_unlock",
        "groups_hold_retired_shadows_until_submission_unlocks",
    ]),
    ...names("host::target_views_and_card_before_tests", [
        "retirement_only_invalidates_target_capable_resources",
        "raw_targets_are_invalidated_before_reaper_startup_or_fallback",
    ]),
];
const uploadHoldTrial = [
    ...uploadHoldBase,
    ...names("host::upload_holds::tests", [
        "each_switch_has_a_matched_control",
        "the_first_spill_preserves_zero_all_bits_and_old_duplicates",
        "a_later_submission_can_reuse_the_same_address",
        "source_and_output_owners_are_independent_until_their_last_drop",
        "no_reference_or_width_is_requested_for_an_empty_bank",
        "grouping_preserves_first_order_and_limits_clone_and_width_calls",
        "ordinary_drain_omits_only_the_unused_width_read",
        "mixed_sources_match_original_order_for_every_table_size",
    ]),
];
const uploadHoldWarp = "host::upload_holds::tests::warp_owns_first_upload_and_scratch_references_after_sources_drop";
const uploadHoldMarker = "WARP verified 232 upload and output reference pairs";

const bufferControl = names("heaps::tests", [
    "free_mb_sums_fragments_and_spares_before_rounding_and_skips_released_heaps",
    "fullest_fit_skips_fragmented_heaps_and_keeps_first_tie",
    "kinds_lock_independently_and_pieces_coalesce_on_return",
    "buffer_heap_override_preserves_placement_and_other_pools",
    "small_upload_allocations_still_trigger_proactive_refill_when_room_is_low",
]);
const bufferTrial = [
    ...bufferControl,
    ...names("heaps::search::tests", [
        "exact_options_only_and_upload_refill_is_isolated",
        "a_two_sided_join_before_the_cursor_can_become_the_first_exact_fit",
        "exact_bounds_recheck_an_earlier_fit_and_a_miss_keeps_the_skipped_maximum",
        "count_complete_refill_pieces_only_and_recover_both_neighbours",
        "every_small_free_map_preserves_first_fit_through_cuts_and_returns",
        "changing_fragmentation_preserves_the_fullest_slot_and_offset_for_every_mode",
    ]),
];

const transientControl = names("rt::prebuilt_tests", [
    "compact_segregation_and_transient_pool_default_on_with_explicit_opt_out",
    "transient_spares_charge_capacity_per_kind_and_reuse_the_smallest_fit",
    "pressure_or_reaching_the_reserve_drains_all_transient_kinds_and_blocks_returns",
]);
const transientTrial = [
    ...transientControl,
    ...names("rt::transient_reuse::tests", [
        "require_exact_selection_and_unmodified_native_hardware",
        "only_matching_refusals_can_lend_and_backing_returns_at_full_size",
        "an_overlap_or_changed_request_breaks_the_sequence_and_a_real_fit_wins",
        "the_smallest_candidate_needs_a_duplicate_and_two_ceiling_checks",
        "overlap_keeps_room_for_a_small_return_without_allocating_it",
        "short_bursts_cannot_trigger_loans_and_unused_priority_expires",
        "one_loan_survives_a_drain_and_prevents_a_second_loan",
        "reinsertion_during_release_invalidates_the_hint_before_unlock",
        "concurrent_drains_and_returns_lose_no_buffers",
    ]),
    ...names("cardmem::rt_view::tests", [
        "only_the_original_frame_sample_and_lease_are_valid",
        "different_workers_cannot_seed_one_another",
    ]),
];

const repairReadback = "host::fed_prelude_tests::warp_checks_mixed_snapshot_repairs_and_replay";
const repairMarker = "WARP verified mixed and compact snapshots with replay on both queues";

const slotBase = [
    "pipeline::manifest::tests::runtime_trials_preserve_the_same_warm_entries",
    ...names("ownedslab::tests", [
        "rank_ties_follow_vector_order_and_ignore_fragmented_exact_totals",
        "clear_creation_releases_the_lock_and_rechecks_the_old_choice",
        "reused_slot_queues_zero_and_virgin_slot_does_not",
        "slot_only_returns_after_last_ref_drop_and_coalesces_off_lock",
        "fullest_heap_first_drains_sparse_heaps_and_releases_empty_off_lock",
        "reuse_growth_rolls_back_failure_and_losing_creator_off_lock",
        "owned_and_uploaded_never_share_a_heap",
        "budget_gate_only_checks_new_heap_growth",
    ]),
];
const slotChecks = [
    ...slotBase,
    ...names("ownedslab::slot_return::tests", [
        "position_hints_require_an_explicit_unmodified_trial",
        "repair_uses_full_identity_even_when_the_tag_and_position_collide",
        "fresh_heap_and_old_slots_survive_both_swap_removal_and_idle_sweeps",
        "tracked_keys_follow_moves_recycle_holes_and_allow_an_untracked_slot",
        "over_budget_spare_removal_updates_the_surviving_position",
        "parallel_returns_leave_each_reusable_range_with_exactly_one_owner",
    ]),
];
const binBase = [
    ...names("ownedslab::tests", [
        "class_and_capacity_follow_producer_size_and_slack",
        "only_fresh_default_heaps_require_admission_and_failed_attachment_never_rewinds",
        "competing_creators_publish_one_heap_and_release_loser_and_idle_heap_off_lock",
        "concurrent_growth_cannot_oversubscribe_and_failure_rolls_back",
        "parallel_churn_never_reuses_a_range_or_loses_capacity",
        "replaced_heap_releases_after_unlock_even_when_growth_fails",
        "failed_growth_preserves_outstanding_placements_and_allows_retry",
        "disabled_copy_slabs_fall_back_without_allocating_or_consuming_a_range",
        "shared_placements_match_the_committed_buffer_mapping_and_have_their_own_budget",
        "tight_over_budget_still_grows_unless_explicitly_gated",
    ]),
    "pipeline::manifest::tests::nonrt_vram_switches_preserve_blob_and_manifest_identity",
];
const binChecks = [
    ...binBase,
    ...names("ownedslab::binning::tests", [
        "bin_controls_keep_the_original_switch_and_exclude_tail_joins",
        "every_class_keeps_the_same_number_of_full_slots",
        "producer_thresholds_are_independent_and_only_affect_fresh_heaps",
        "mixed_sizes_and_a_changed_budget_class_decline_shortening",
        "nominal_ranking_preserves_ties_but_never_supplies_physical_space",
        "no_clear_source_and_free_slots_preserve_original_capacity",
        "refusal_driver_failure_and_racing_creation_balance_actual_bytes",
        "mixed_evidence_is_sticky_and_placement_count_saturates",
        "tight_requires_both_growth_and_repeated_placements",
        "tight_checks_the_actual_remainder_and_budget_class",
        "tight_recalls_retired_widths_and_class_changes_per_producer",
        "tight_stops_after_growth_refusal_or_driver_failure",
        "tight_mixed_request_during_creation_preserves_the_inflight_reservation",
        "tight_handles_tracked_returns_and_sweeping",
        "tight_stops_after_pressure_reclaims_the_spare",
        "tight_history_saturates_and_closes_permanently",
        "tight_keeps_the_other_producer_from_spending_omitted_bytes",
        "tight_rolls_back_only_the_losing_reservation",
        "replay_retired_widths_before_a_late_size_switch",
    ]),
];

const closeBase = [
    ...names("host::closing::tests", [
        "worker_close_is_default_and_can_be_rolled_back",
        "dirty_recording_closes_once_even_when_cancelled_before_submit",
        "open_tail_is_claimed_once_and_only_while_left_open",
        "failed_worker_close_cannot_be_retried_as_parked_work",
        "pipelined_close_done_steal_and_wait",
        "close_ticket_panic_marks_done_and_thread_survives",
        "close_failure_reported_by_joiner",
        "close_join_runs_bookkeeping_once",
        "bounded_queue_and_concurrent_steals_run_each_close_once",
    ]),
    "pipeline::manifest::tests::nonrt_vram_switches_preserve_blob_and_manifest_identity",
];
const closeChecks = [
    ...closeBase,
    ...names("host::closing::admission::tests", [
        "requires_deferred_independent_native_trial",
        "only_a_finished_unobserved_tail_can_be_recycled",
        "neither_a_live_result_nor_a_weak_observer_is_repurposed",
        "retire_native_reference_outside_queue_lock",
        "bound_preserves_all_live_slots_and_the_inline_fallback",
        "contended_offer_leaves_no_partial_ticket",
        "empty_queue_wakes_worker_across_multiple_bursts",
        "concurrent_bursts_preserve_single_close_and_each_result",
    ]),
];

const cbvBase = [
    ...names("draw::tests", [
        "promoted_shadow_is_optional_only_for_ordered_cpu_fills",
        "promoted_same_list_write_forces_card_reads_for_padded_srv_and_cbv",
        "promoted_cpu_fills_exclude_in_flight_writes_to_the_source",
        "unaligned_fed_cbvs_only_fill_transient_cpu_ranges",
        "fed_cbv_card_snapshots_reuse_only_within_an_unwritten_epoch",
        "fed_frame_snapshot_never_falls_back_to_deferred_transient_read",
        "promoted_cbv_scratch_zeroes_only_the_aligned_tail",
        "promoted_cbv_upload_requires_the_whole_aligned_view",
        "promoted_cbv_scratch_expires_on_indirect_epoch_change",
        "deferred_cbvs_revalidate_independently_and_raw_slots_expire",
        "disabled_cbv_revalidation_always_misses_stale_epoch_entries",
        "cbv_scope_and_epoch_reuse_invalidate_all_entries",
        "cbv_revalidation_rejects_ambiguous_sources_and_uses_exact_bytes",
    ]),
    "pipeline::manifest::tests::nonrt_vram_switches_preserve_blob_and_manifest_identity",
];
const cbvChecks = [
    ...cbvBase,
    ...names("draw::cbv_reuse::tests", [
        "keep_original_switches_and_independent_guards",
        "one_search_matches_point_and_whole_range_references",
        "a_partial_overlap_must_not_hide_a_later_point_hit",
        "first_repeat_requires_a_fresh_original_deferred_fill",
        "every_stale_entry_rechecks_cpu_ownership_and_uploads",
        "redirected_transient_or_card_data_is_never_admitted",
        "single_scan_and_legacy_cache_agree_across_epochs_and_appends",
    ]),
    ...names("draw::cbv_reuse::blocks::tests", [
        "ordered_search_preserves_adjacent_gaps_and_both_ends_of_the_address_space",
        "mixed_blocks_keep_the_first_hit_and_the_nearest_following_start",
        "cached_hits_clip_earlier_overlaps_and_empty_gaps_expire_on_insert",
        "missed_append_cannot_reactivate_a_partial_index",
        "list_clear_discards_the_previous_upload_and_gap",
    ]),
    ...names("draw::cbv_reuse::blocks::index::tests", [
        "cold_lists_do_no_index_work_and_one_request_adds_at_most_one_group",
        "nested_and_cross_group_overlaps_preserve_the_clipped_first_hit",
        "refusal_keeps_prepared_groups_and_checks_the_whole_suffix",
        "an_unrepresentable_size_discards_only_the_partial_group",
        "search_across_a_live_prefix_preserves_appends_and_reset",
        "the_index_caps_capacity_without_dropping_the_remaining_blocks",
        "recent_hints_only_retain_clipped_deep_hits_and_survive_appends",
        "indexed_ranges_match_each_original_group_during_incremental_growth",
    ]),
];

const decoderStorage = [
    ...names("rt::record_storage::tests", [
        "returned_capacity_is_empty_and_never_shared_by_nested_work",
        "oversized_and_disabled_batches_leave_the_normal_spare_alone",
        "failed_reservation_and_reentry_leave_prior_values_private",
        "entries_are_local_to_the_recording_thread",
    ]),
    ...names("joint_gpu::retained::tests", [
        "pooled_predictions_keep_capacity_but_forget_all_results",
        "failed_resets_and_other_policies_do_not_take_another_phases_spare",
    ]),
    ...names("rt::decode_dispatch::tests", [
        "staging_reuses_only_small_empty_vectors_and_respects_the_worker_bound",
    ]),
];
const decoderGuide = [
    ...names("joint_gpu::retained::guide::tests", [
        "indexed_and_guided_preserve_shared_and_overwritten_producers",
        "one_event_beyond_the_prefix_keeps_all_early_writes",
        "trimming_covers_every_short_collision_history",
    ]),
    ...names("joint_gpu::retained::tests", [
        "captured_slots_are_rechecked_with_fresh_addresses_and_all_words",
        "late_collisions_and_repeated_reads_match_the_unhinted_table",
        "lookup_1029_can_still_read_the_first_collision",
    ]),
    "rt::decode_pack::tests::compact_recording_matches_forecast_with_collisions_and_a_final_overflow_hit",
];
const decoderSpace = names("host::decoder_space::tests", [
    "remember_only_the_largest_valid_skipped_range",
    "each_group_uses_one_range_and_preserves_the_other_cursor",
    "guarded_staging_leaves_room_for_ordinary_allocations",
    "stale_or_short_room_cannot_change_list_state",
]);
const splitReadback = "indirect::packed::readback::warp_checks_split_writers_and_constant_dispatch_consumers";
const splitMarker = "WARP split dispatch verified 600 writer and 80 consumer cases on both queues";
const clampReadback = "indirect::single::readback::warp_matches_scalar_and_selected_clamps_to_groups_and_cpu";
const clampMarker = "WARP clamp verified 414 cases on two queues for three paths";

const buildControl = names("rt::build_batch_tests", [
    "serial_builds_put_a_barrier_before_every_build_after_the_first",
    "build_limit_counts_disjoint_builds_since_the_last_barrier",
    "interleaved_scratch_and_results_end_the_batch",
    "builds_share_an_end_barrier_until_result_scratch_or_level_changes",
]);
const buildOrder = [
    ...buildControl,
    ...names("rt::build_order::tests", [
        "check_requires_diagnostics_and_all_choices_are_literal",
        "short_batches_never_allocate_and_adjacent_runs_keep_the_host_cap",
        "same_build_aliases_and_cross_lane_conflicts_preserve_every_wait",
        "late_addresses_use_both_the_frozen_prefix_and_the_tree",
        "comparison_mode_always_obeys_the_reference_even_on_disagreement",
        "saturated_starts_and_duplicate_keys_follow_the_map_limit",
        "disordered_padded_and_reused_ranges_match_the_reference_across_resets",
    ]),
];

const scratchBase = ["rt::build_batch_tests::scratch_ranges_follow_address_order_and_ignore_duplicate_starts"];
const scratchTests = [
    ...scratchBase,
    ...names("rt::build_order::scratch::tests", [
        "short_calls_and_unrelated_modes_keep_the_reference",
        "repeated_addresses_never_reuse_the_allocation_bound",
        "both_neighbors_and_skipped_rows_preserve_strict_successors",
        "repeated_misses_disable_only_the_current_call",
        "shuffled_and_sparse_calls_match_an_independent_minimum_scan",
    ]),
];

const targetTests = names("rt::build_order::targets::tests", [
    "destination_indices_keep_first_seen_rows_and_all_pointer_bits",
    "overflow_stops_after_the_first_resource_that_requires_a_global_wait",
    "global_paths_never_poll_the_deferred_list_and_check_keeps_the_original",
]);
const targetTest = "rt::build_order::targets::tests::warp_matches_destination_barriers_and_the_first_global_overflow";
const targetMarker = "WARP build targets verified 21 resource lists across global and scoped barriers";

const refreshControl = [
    "pipeline::manifest::tests::runtime_trials_preserve_the_same_warm_entries",
    ...names("host::lazy_touch_and_submit_tests", [
        "repeated_list_waits_before_its_first_cpu_fill",
        "owner_queries_match_individual_scans_on_overlapping_flights",
        "gathered_steps_match_recorded_order_and_blocking_across_repeated_lists",
        "coalesce_steps_blocks_overlapping_reads_and_opaque_run_but_allows_disjoint",
        "exact_reads_remain_blocking_when_an_aliased_refresh_is_planned",
        "meet_orders_cross_queue_rt_writes_without_serializing_non_rt_work",
        "declared_writes_dedup_matches_linear_reference",
    ]),
];
const refreshSearch = [
    ...refreshControl,
    ...names("host::refresh_search::tests", [
        "refresh_search_requires_an_independent_trial_and_checks_require_diagnostics",
        "cold_query_resumes_at_the_first_foreign_row_and_charges_one_lookup",
        "partition_keeps_disjoint_pieces_excludes_touching_edges_and_preserves_high_bits",
        "only_a_single_nonzero_owner_can_narrow_the_snapshot",
        "noncanonical_input_and_a_new_snapshot_cannot_reuse_a_partition",
        "comparison_requires_the_same_membership_order_and_presence",
        "mixed_planning_matches_pieces_and_first_failure_through_prefix_activation",
    ]),
];
const packedReads = [
    "pipeline::manifest::tests::runtime_trials_preserve_the_same_warm_entries",
    "rt::meshlet_bounds_tests::decode_and_positions_shaders_compile",
    ...names("rt::packed_reads::tests", [
        "only_explicit_packed_read_modes_try_a_second_program",
        "packed_decoder_uses_the_original_bindings_and_group_width",
        "packed_work_excludes_empty_calls_and_hits",
        "reference_distinguishes_word_halves_and_invalid_neighbours",
        "both_packed_programs_compile_for_the_live_decoder_profile",
    ]),
    ...names("rt::position_reads::tests", [
        "position_source_keeps_the_guard_and_original_math",
        "only_explicit_position_modes_build_one_optional_program_with_fallback",
        "position_accounting_follows_live_pairs_across_each_tail",
        "position_fixtures_end_at_the_last_real_record",
        "position_programs_compile_for_the_live_decoder_profile",
    ]),
];
const pairChecks = [
    "pipeline::manifest::tests::runtime_trials_preserve_the_same_warm_entries",
    "rt::triangles_shader_tests::triangles_shader_hoists_transform_loads_and_compiles",
    "rt::position_constants_first_bind_repeats_and_all_change_masks",
    ...names("rt::triangle_copies::tests", [
        "observed_counts_use_the_installed_pass_and_recorded_groups",
        "only_explicit_triangle_modes_with_a_working_program_can_pair",
        "paired_source_keeps_one_header_and_the_original_fallback",
        "unsupported_layouts_and_zero_sized_inputs_keep_every_original_word",
        "each_lane_reads_aligned_pairs_and_leaves_at_most_two_singletons",
        "launches_step_after_the_group_limit_and_fit_the_pool",
        "partial_position_updates_clear_both_dispatch_words",
    ]),
    ...names("rt::triangle_copies::blocks::tests", [
        "guards_leave_unsupported_constants_and_failed_installations_untouched",
        "every_vertex_belongs_to_exactly_one_block_or_edge",
        "linear_words_and_limited_dispatches_cover_the_end_without_wrapping",
        "block_programs_keep_the_generic_tail_and_synchronize_complete_groups",
        "alternation_restores_every_root_word_after_linear_and_tiled_work",
    ]),
];
const geometryMarker = "WARP geometry inputs verified with 563 guarded dispatches including packed reads, paired and block triangle copies and quantised position reads";
const geometryTest = "rt::meshlet_bounds_tests::warp_checks_geometry_inputs";
const boundaryBase = [
    "pipeline::manifest::tests::runtime_trials_preserve_the_same_warm_entries",
    ...names("host::sendprep::tests", [
        "adaptive_gate_skips_split_when_gpu_queue_saturated",
        "shallow_queue_still_splits_long_preparation_at_closed_boundaries",
        "adaptive_gate_handles_legacy_mode_and_racing_completion",
        "only_heavy_batches_are_split_at_title_list_boundaries",
        "readback_cancels_every_cut_but_only_checks_splittable_calls",
        "readback_veto_retains_the_submission_instead_of_returning_it_to_the_caller",
        "delayed_cut_consumes_all_targets_already_reached",
        "duplicate_title_lists_keep_their_single_submission",
        "planner_reuses_storage_without_carrying_lists_or_flight_ranges",
        "prefix_reads_cover_later_title_writes_and_can_stop_after_the_last_writer",
        "rejects_a_cut_with_a_dependency_in_either_direction",
    ]),
];
const boundaryChecks = [
    ...boundaryBase,
    ...names("host::sendprep::search::tests", [
        "adjacent_sends_must_advance_the_fence_and_cross_a_real_boundary",
        "the_veto_and_check_never_publish_extra_groups",
        "search_modes_need_eligible_builds_and_exact_values",
        "summary_lookup_preserves_the_selected_boundary_policy",
        "distant_sync_spends_one_search_and_preserves_the_four_boundary_limit",
        "a_new_write_inside_the_skipped_span_blocks_the_next_cut",
        "refresh_excludes_only_its_own_copy_and_observes_half_open_intervals",
        "short_tails_and_untracked_sources_keep_the_original_boundary_set",
        "readback_is_queried_once_after_the_selected_plan_and_can_veto_every_split",
        "mixed_dependencies_keep_the_control_and_every_added_boundary_is_closed",
    ]),
    ...names("host::sendprep::regions::tests", [
        "controls_and_small_batches_never_build",
        "only_a_skipped_second_pass_on_a_single_region_earns_credit",
        "linked_rows_preserve_owner_order_clipping_and_readbacks",
        "invalid_directory_falls_back_once_without_losing_writes",
        "dense_regions_use_flat_order_and_sparse_neighbors_still_use_links",
        "extreme_addresses_and_unordered_owners_keep_the_exact_output",
    ]),
];
const writerChecks = [
    ...core.filter(n => n.startsWith("pipeline::blobs::tests::")),
    "pipeline::manifest::tests::runtime_trials_preserve_the_same_warm_entries",
    ...names("pipeline::blobs::tests", [
        "flush_waits_for_writes_on_every_shard",
        "only_pipeline_workers_wait_for_room",
        "queue_cap_tightens_as_commit_headroom_drops",
        "producers_wait_for_room_and_go_on_when_writers_drain",
        "a_blob_over_the_cap_goes_alone_and_a_wait_is_bounded",
        "the_list_is_saved_ahead_of_a_backlog_of_entries_and_once",
        "writers_drain_producers_under_the_cap_and_stop_at_shutdown",
    ]),
];
const blobReadChecks = [
    ...writerChecks,
    "pipeline::blobs::tests::striped_and_combined_writers_flush_in_fresh_processes",
    ...names("pipeline::blobs::pending::tests", [
        "routing_keeps_the_full_name_even_when_both_ends_collide",
        "stale_and_failed_sends_cannot_remove_a_newer_identical_payload",
        "the_only_live_name_is_published_before_the_channel_send",
        "concurrent_replacements_follow_the_send_order_on_the_same_name",
        "independent_names_can_publish_while_the_first_send_is_held",
    ]),
    ...names("pipeline::blobs::reads::tests", [
        "reuse_requires_an_explicit_supported_run",
        "bins_bound_retained_capacity_and_take_the_smallest_fit",
        "a_reused_spare_never_extends_a_shorter_payload",
        "live_owners_survive_overlapping_reads",
        "busy_slots_neither_wait_nor_receive_a_return",
        "malformed_entries_never_recycle_or_reach_the_caller",
        "unavailable_sizes_and_refused_reservations_preserve_the_stream",
        "interrupted_chunks_resume_but_partial_errors_discard_the_spare",
    ]),
];
const warp = [
    ["Indirect geometry", "rt::decode_dispatch::tests::warp_compares_indirect_geometry_on_direct_and_compute_queues",
        "WARP decoder dispatch verified for 992 direct and 352 indirect outputs"],
    ["Texture waits", "residency::tracking::tests::warp_observes_successive_texture_waits_on_two_queues",
        "WARP texture paging verified on two queues with six waits"],
    ["Texture uploads", detileWarp, detileMarker],
    ["Geometry bounds", geometryTest, geometryMarker],
    ["Compact geometry", "rt::input_writes::tests::warp_replays_compact_positions_with_partial_inputs",
        "WARP compact positions verified for four input paths and four reuse policies"],
];

const features = feature => feature ? ["--features", feature] : [];
const cargo = ["--locked", "--jobs", "2", "--color", "never"];
function suite(title, pkg, feature, expected, marker = "") {
    if (!expected.length || new Set(expected).size !== expected.length ||
        expected.some(name => !/^[a-z0-9_]+(?:::[a-z0-9_]+)+$/.test(name))) {
        throw new Error("Invalid test selection for " + title);
    }
    if (marker && expected.length !== 1) throw new Error("Run each WARP test alone");
    const target = pkg === "larp" ? ["--bin", "vodka"] : ["--lib"];
    const filters = ["--exact", "--format", "pretty", "--test-threads=1"];
    if (marker) filters.push("--ignored", "--no-capture");
    return {
        title, tool: "cargo", kind: "rust", expected: [...expected], marker,
        args: ["test", ...cargo, "-p", pkg, ...target, ...features(feature), "--", ...filters, ...expected],
    };
}

const directBase = [
    ...names("directslab::tests", [
        "alignment_satisfies_all_d3d12_view_and_footprint_requirements",
        "slice_len_rounds_up_and_rejects_oversized_buffers",
        "free_runs_coalesce_left_right_and_both_neighbors",
        "packing_stops_before_the_unaligned_tail",
        "readback_and_large_copies_do_not_take_a_slice",
        "slab_ranges_reuse_only_fence_retired_slices_and_detect_empty",
        "zeroing_a_reused_slice_preserves_its_neighbors",
        "default_policy_requires_low_dedicated_vram_with_an_explicit_override",
        "pick_fullest_slab_requires_one_contiguous_fit_and_breaks_ties_by_id",
        "may_grow_slab_enforces_backing_cap_and_live_limits",
        "concurrent_growth_reserves_the_last_slot_only_once_and_returns_it_on_drop",
    ]),
];
const directIndexed = [
    ...directBase,
    ...names("directslab::tests", [
        "direct_run_index_preserves_equal_extents_and_merged_neighbors",
        "direct_run_index_preserves_first_fit_after_fragmented_retirement",
        "direct_run_index_preserves_fullness_then_id_tie_breaks",
        "direct_run_index_does_not_merge_separate_small_gaps",
    ]),
    ...names("directslab::ranked::tests", [
        "rank_and_audit_are_separate_and_keep_the_old_gate",
        "two_slab_placements_keep_ascending_order",
        "masks_are_unsigned_and_preserve_missing_index_fallback",
        "exact_requires_a_contiguous_fit_and_keeps_the_lowest_id",
        "tail_eligibility_does_not_bypass_an_earlier_hole_or_zeroing",
        "delayed_reuse_matches_unindexed_placement_over_all_sizes",
    ]),
];
const directTrial = [
    ...directIndexed,
    ...names("directslab::fit::tests", [
        "placement_is_explicit_and_preserves_the_older_index",
        "combined_fit_accepts_only_an_adjacent_complete_retirement",
        "cached_runs_follow_both_neighbours_and_recover_the_only_survivor",
        "cached_position_is_revalidated_against_address_and_size",
        "priority_is_bounded_and_keeps_id_order_and_minimum_requests",
        "fragment_search_matches_physical_occupancy_until_delayed_reuse",
        "reclaimed_and_fresh_parts_are_fully_zeroed_without_touching_neighbours",
    ]),
];

const barrierBase = [
    ...names("barriers::tests", [
        "clearing_a_pending_batch_reuses_storage_without_replaying_stale_barriers",
        "transition_runs_join_only_complete_mip_and_slice_rectangles",
        "transition_runs_never_bridge_gaps_scopes_or_ambiguous_ranges",
        "consecutive_batches_split_at_any_overlapping_transition_and_keep_order",
        "coalescing_deduplicates_globals_without_subsuming_common",
        "full_wait_covers_adjacent_plain_globals_but_keeps_boundary_pairs",
        "split_discard_and_explicit_ordering_boundaries_survive_coalescing",
        "mixed_groups_keep_native_order_masks_and_transition_run_boundaries",
        "mixed_groups_reject_raw_war_waw_and_unknown_access_in_texture_first_and_preserve_g_then_t",
        "mixed_groups_respect_splits_discard_full_and_overlapping_layouts",
        "coalesced_ranges_match_every_finalized_direct_and_compute_statement",
        "layout_publication_preserves_each_resource_write_discard_and_final_subresource",
        "full_wait_folding_keeps_batches_with_texture_transitions",
    ]),
    ...names("barriers::copy_source_layout_tests", [
        "direct_compute_direct_tracks_emitted_mips_and_folded_batches",
        "fed_prelude_orders_each_source_once_and_only_releases_fresh_slabs_after_copy",
    ]),
];
const barrierTrial = [
    ...barrierBase,
    ...names("barriers::search::tests", [
        "search_requires_the_exact_mode_and_all_runtime_guards",
        "colliding_high_bits_keep_every_exact_position_through_growth_and_clear",
        "a_rectangular_cover_only_rejects_definitely_disjoint_subresources",
        "a_new_batch_cannot_inherit_checked_boundaries_or_an_old_chain",
        "live_and_folded_merges_match_reference_bytes_for_every_accepted_and_rejected_group",
        "source_detection_preserves_first_seen_order_for_copy_and_shader_snapshots",
    ]),
];

export function plan() {
    const steps = nodeSuites.map(([name, expected]) => ({
        title: name, tool: "node", kind: "node", expected: [...expected],
        args: ["--test", "--test-reporter=tap", "scripts/tests/" + name + ".test.mjs"],
    }));
    const gpu = "larp-gpu";
    steps.push(
        suite("GPU controls", gpu, "", core),
        suite("Streaming controls and trials", "larp-hle", "", hle),
        suite("Continuation paths", gpu, "continuation", [...core, ...joint]),
        suite("Continuation streaming", "larp-hle", "continuation", hle),
        suite("Combined experiments", gpu, "compiler-trials", [...core, ...joint, ...trials]),
        suite("Trial counters", gpu, "compiler-trials,diagnostics", names("trial_counts::tests", [
            "requires_explicit_diagnostics_and_independent_trials",
            "totals_hold_concurrent_updates_and_are_never_drained",
            "split_counts_keep_routes_and_part_counts_together",
            "each_chunk_attempt_has_one_size_and_outcome",
            "every_field_has_a_unique_stable_integer_slot",
        ])),
        suite("Prebuild control", gpu, "continuation", prebuildBase),
        suite("Deferred sizing", gpu, "compiler-trials", [...prebuildBase, ...prebuildTrial]),
        suite("Deferred diagnostic sampling", gpu, "compiler-trials,diagnostics", [
            ...prebuildBase, ...prebuildTrial,
            "rt::prebuild::deferred::tests::key_loan_counts_exclude_inline_queries_and_include_unhealthy_bypasses",
            "rt::prebuild::tests::sampled_hit_returns_direct_value_and_disables_on_mismatch",
            "rt::prebuild::deferred::tests::sampled_projected_disagreement_disables_the_same_device_cache",
        ]),
        suite("Indirect control", gpu, "continuation", clampBase),
        suite("Single argument", gpu, "compiler-trials", clampTrial),
        suite("Single argument diagnostics", gpu, "compiler-trials,diagnostics", clampTrial),
        suite("First use control", gpu, "continuation", firstUse),
        suite("First use", gpu, "compiler-trials", firstUseTrial),
        suite("First use diagnostics", gpu, "compiler-trials,diagnostics", firstUseTrial),
        suite("Clamp readback", gpu, "compiler-trials", [clampReadback], clampMarker),
        suite("Clamp diagnostic readback", gpu, "compiler-trials,diagnostics", [clampReadback], clampMarker),
        suite("Split commands", gpu, "compiler-trials", [splitReadback], splitMarker),
        suite("Split command diagnostics", gpu, "compiler-trials,diagnostics", [splitReadback], splitMarker),
        ...warp.map(([title, name, marker]) => suite(title, gpu, "compiler-trials", [name], marker)),
        suite("Decoder upload space", gpu, "compiler-trials", decoderSpace),
        suite("Decoder upload diagnostics", gpu, "compiler-trials,diagnostics", decoderSpace),
        suite("Decoder overflow hints", gpu, "compiler-trials", decoderGuide),
        suite("Decoder overflow diagnostics", gpu, "compiler-trials,diagnostics", decoderGuide),
        suite("Decoder recording storage", gpu, "compiler-trials", decoderStorage),
        suite("Decoder storage diagnostics", gpu, "compiler-trials,diagnostics", decoderStorage),
        suite("Promoted constant control", gpu, "continuation", cbvBase),
        suite("Promoted constant reuse", gpu, "compiler-trials", cbvChecks),
        suite("Promoted constant diagnostics", gpu, "compiler-trials,diagnostics", cbvChecks),
        suite("Close worker control", gpu, "continuation", closeBase),
        suite("Close worker queue", gpu, "compiler-trials", closeChecks),
        suite("Close worker diagnostics", gpu, "compiler-trials,diagnostics", closeChecks),
        suite("Copy slab size control", gpu, "continuation", binBase),
        suite("Copy slab sizes", gpu, "compiler-trials", binChecks),
        suite("Copy slab size diagnostics", gpu, "compiler-trials,diagnostics", binChecks),
        suite("Fed snapshot control", gpu, "continuation", snapshotBase),
        suite("Fed snapshot planning", gpu, "compiler-trials", snapshotChecks),
        suite("Fed snapshot diagnostics", gpu, "compiler-trials,diagnostics", snapshotChecks),
        suite("Fed snapshot readback", gpu, "compiler-trials", [snapshotReadback], snapshotMarker),
        suite("Fed snapshot diagnostic readback", gpu, "compiler-trials,diagnostics", [snapshotReadback], snapshotMarker),
        suite("List queue controls", gpu, "continuation", queueBase),
        suite("List queue search and ordering", gpu, "compiler-trials", queueChecks),
        suite("List queue diagnostics", gpu, "compiler-trials,diagnostics", queueChecks),
        suite("Texture guard", gpu, "compiler-trials", detailChecks),
        suite("Texture guard diagnostics", gpu, "compiler-trials,diagnostics", detailChecks),
        suite("Play evidence", "larp", "compiler-trials", detailPlay),
        suite("Play evidence diagnostics", "larp", "compiler-trials,diagnostics", detailPlay),
        suite("Instance lookup control", gpu, "continuation", instanceBase),
        suite("Instance lookup", gpu, "compiler-trials", instanceChecks),
        suite("Instance lookup diagnostics", gpu, "compiler-trials,diagnostics", instanceChecks),
        suite("Instance readback", gpu, "compiler-trials", [instanceReadback], instanceMarker),
        suite("Instance diagnostic readback", gpu, "compiler-trials,diagnostics", [instanceReadback], instanceMarker),
        suite("Live table control", gpu, "continuation", workBase),
        suite("Live table CPU work", gpu, "compiler-trials", workChecks),
        suite("Live table diagnostics", gpu, "compiler-trials,diagnostics", workChecks),
        suite("Live table resources", gpu, "compiler-trials", [workResources], workMarker),
        suite("Live table diagnostic resources", gpu, "compiler-trials,diagnostics", [workResources], workMarker),
        suite("CPU snapshot control", gpu, "continuation", rangeBase),
        suite("CPU snapshot ranges", gpu, "compiler-trials", rangeChecks),
        suite("CPU snapshot diagnostics", gpu, "compiler-trials,diagnostics", rangeChecks),
        suite("GPU write return control", gpu, "continuation", returnBase),
        suite("GPU write return", gpu, "compiler-trials", returnChecks),
        suite("GPU write return diagnostics", gpu, "compiler-trials,diagnostics", returnChecks),
        suite("Comparison pool control", gpu, "continuation", scanBase),
        suite("Comparison pool", gpu, "compiler-trials", scanChecks),
        suite("Comparison pool diagnostics", gpu, "compiler-trials,diagnostics", scanChecks),
        suite("Heap group control", gpu, "continuation", heapBase),
        suite("Heap group scheduling", gpu, "compiler-trials", heapChecks),
        suite("Heap group diagnostics", gpu, "compiler-trials,diagnostics", [
            ...heapChecks,
            "host::heap_groups::tests::counters_distinguish_tables_packed_constants_and_one_width",
        ]),
        suite("Heap upload readback", gpu, "compiler-trials", [heapReadback], heapMarker),
        suite("Heap upload diagnostic readback", gpu, "compiler-trials,diagnostics", [heapReadback], heapMarker),
        suite("Merge runs control", gpu, "continuation", mergeBase),
        suite("Merge runs", gpu, "compiler-trials", mergeChecks),
        suite("Merge runs diagnostics", gpu, "compiler-trials,diagnostics", mergeChecks),
        suite("Returned slots control", gpu, "continuation", slotBase),
        suite("Returned slots", gpu, "compiler-trials", slotChecks),
        suite("Returned slots diagnostics", gpu, "compiler-trials,diagnostics", slotChecks),
        suite("Scan fence", gpu, "compiler-trials", [scanFence], scanFenceMarker),
        suite("Scan fence diagnostics", gpu, "compiler-trials,diagnostics", [scanFence], scanFenceMarker),
        suite("Triangle copies", gpu, "compiler-trials", pairChecks),
        suite("Triangle copy diagnostics", gpu, "compiler-trials,diagnostics", pairChecks),
        suite("Geometry readback diagnostics", gpu, "compiler-trials,diagnostics", [geometryTest], geometryMarker),
        suite("Submission boundaries control", gpu, "continuation", boundaryBase),
        suite("Submission boundaries", gpu, "compiler-trials", boundaryChecks),
        suite("Submission boundary diagnostics", gpu, "compiler-trials,diagnostics", [
            ...boundaryChecks,
            "host::sendprep::regions::tests::comparison_keeps_original_writes_on_a_corrupted_link",
        ]),
        suite("Pipeline file reads", gpu, "compiler-trials", blobReadChecks),
        suite("Pipeline file read diagnostics", gpu, "compiler-trials,diagnostics", blobReadChecks),
        suite("Streaming store diagnostics", "larp-hle", "diagnostics", recordReads),
        suite("Pipeline queue continuation", gpu, "continuation", writerChecks),
        suite("Packed index reads", gpu, "compiler-trials", packedReads),
        suite("Packed index read diagnostics", gpu, "compiler-trials,diagnostics", packedReads),
        suite("Card refresh continuation", gpu, "continuation", refreshControl),
        suite("Card refresh searches", gpu, "compiler-trials", refreshSearch),
        suite("Card refresh diagnostics", gpu, "compiler-trials,diagnostics", refreshSearch),
        suite("Build ordering continuation", gpu, "continuation", buildControl),
        suite("Build ordering", gpu, "compiler-trials", buildOrder),
        suite("Build ordering diagnostics", gpu, "compiler-trials,diagnostics", buildOrder),
        suite("Build targets", gpu, "compiler-trials", targetTests),
        suite("Build target diagnostics", gpu, "compiler-trials,diagnostics", targetTests),
        suite("Build target WARP", gpu, "compiler-trials", [targetTest], targetMarker),
        suite("Build target WARP diagnostics", gpu, "compiler-trials,diagnostics", [targetTest], targetMarker),
        suite("Scratch spans continuation", gpu, "continuation", scratchBase),
        suite("Scratch spans", gpu, "compiler-trials", scratchTests),
        suite("Scratch span diagnostics", gpu, "compiler-trials,diagnostics", scratchTests),
        suite("Direct slab controls", gpu, "", directBase),
        suite("Direct slab continuation", gpu, "continuation", directIndexed),
        suite("Direct slab fits", gpu, "compiler-trials", directTrial),
        suite("Direct slab fit diagnostics", gpu, "compiler-trials,diagnostics", directTrial),
        suite("Barrier controls", gpu, "", barrierBase),
        suite("Barrier continuation", gpu, "continuation", barrierBase),
        suite("Barrier search", gpu, "compiler-trials", barrierTrial),
        suite("Barrier diagnostics", gpu, "compiler-trials,diagnostics", barrierTrial),
        suite("Snapshot repair replay", gpu, "compiler-trials", [repairReadback], repairMarker),
        suite("Snapshot diagnostic repair replay", gpu, "compiler-trials,diagnostics", [repairReadback], repairMarker),
        suite("RT transient control", gpu, "continuation", transientControl),
        suite("RT transient pool", gpu, "compiler-trials", transientTrial),
        suite("RT transient diagnostics", gpu, "compiler-trials,diagnostics", transientTrial),
        suite("Buffer heap control", gpu, "continuation", bufferControl),
        suite("Buffer heap search", gpu, "compiler-trials", bufferTrial),
        suite("Buffer heap diagnostics", gpu, "compiler-trials,diagnostics", bufferTrial),
        suite("Shared decode", "larp-hle", "", peerReads),
        suite("Shared decode continuation", "larp-hle", "continuation", peerReads),
        suite("Shared decode diagnostics", "larp-hle", "diagnostics", peerReads),
        suite("Root layout control", gpu, "continuation", layoutControl),
        suite("Root layout", gpu, "compiler-trials", layoutTrial),
        suite("Root layout diagnostics", gpu, "compiler-trials,diagnostics", layoutTrial),
        suite("Root layout WARP", gpu, "compiler-trials", [layoutWarp], layoutMarker),
        suite("Root layout WARP diagnostics", gpu, "compiler-trials,diagnostics", [layoutWarp], layoutMarker),
        suite("Texture info control", gpu, "continuation", textureInfoControl),
        suite("Texture info", gpu, "compiler-trials", textureInfoTrial),
        suite("Texture info diagnostics", gpu, "compiler-trials,diagnostics", textureInfoTrial),
        suite("Texture info WARP", gpu, "compiler-trials", [textureInfoWarp], textureInfoMarker),
        suite("Texture info WARP diagnostics", gpu, "compiler-trials,diagnostics", [textureInfoWarp], textureInfoMarker),
        suite("Texture budget", gpu, "compiler-trials", budgetReadTrial),
        suite("Texture budget diagnostics", gpu, "compiler-trials,diagnostics", budgetReadTrial),
        suite("Texture budget WARP", gpu, "compiler-trials", [budgetReadWarp], budgetReadMarker),
        suite("Texture budget WARP diagnostics", gpu, "compiler-trials,diagnostics", [budgetReadWarp], budgetReadMarker),
        suite("Compaction control", gpu, "continuation", compactControl),
        suite("Compaction lookup", gpu, "compiler-trials", compactTrial),
        suite("Compaction diagnostics", gpu, "compiler-trials,diagnostics", compactTrial),
        cacheCompatibility(),
        suite("Mip layout control", gpu, "continuation", mipControl),
        suite("Mip layout", gpu, "compiler-trials", mipTrial),
        suite("Mip layout diagnostics", gpu, "compiler-trials,diagnostics", mipDiagnostic),
        suite("Mip layout WARP", gpu, "compiler-trials", [mipWarp], mipMarker),
        suite("Mip layout WARP diagnostics", gpu, "compiler-trials,diagnostics", [mipWarp], mipMarker),
        suite("Mip record control", gpu, "continuation", recordControl),
        suite("Mip records", gpu, "compiler-trials", recordTrial),
        suite("Mip record diagnostics", gpu, "compiler-trials,diagnostics", recordTrial),
        suite("Detile constants", gpu, "compiler-trials", detileTrial),
        suite("Detile constant diagnostics", gpu, "compiler-trials,diagnostics", detileTrial),
        suite("Texture upload diagnostics", gpu, "compiler-trials,diagnostics", [detileWarp], detileMarker),
        suite("Upload ownership control", gpu, "continuation", uploadHoldBase),
        suite("Upload ownership", gpu, "compiler-trials", uploadHoldTrial),
        suite("Upload ownership diagnostics", gpu, "compiler-trials,diagnostics", uploadHoldTrial),
        suite("Upload ownership WARP", gpu, "compiler-trials", [uploadHoldWarp], uploadHoldMarker),
        suite("Upload ownership WARP diagnostics", gpu, "compiler-trials,diagnostics", [uploadHoldWarp], uploadHoldMarker),
        suite("Pipeline records", gpu, "compiler-trials", pipelineRecords),
        suite("Pipeline record diagnostics", gpu, "compiler-trials,diagnostics", pipelineDiagnostic),
        suite("Pipeline ownership WARP", gpu, "compiler-trials", [pipelineOwnershipWarp], pipelineOwnershipMarker),
        suite("Pipeline ownership WARP diagnostics", gpu, "compiler-trials,diagnostics", [pipelineOwnershipWarp], pipelineOwnershipMarker),
        suite("Private bind clock", gpu, "compiler-trials,diagnostics", names("trial_counts::bind_windows::tests", [
            "only_independent_unmodified_explicit_traces_have_a_clock",
            "native_ticks_are_nondecreasing_and_stamps_are_inactive_without_a_start",
        ])),
        suite("Texture search", gpu, "compiler-trials", maskTrial),
        suite("Texture search diagnostics", gpu, "compiler-trials,diagnostics", maskTrial),
        suite("Texture search WARP", gpu, "compiler-trials", [maskWarp], maskMarker),
        suite("Texture search WARP diagnostics", gpu, "compiler-trials,diagnostics", [maskWarp], maskMarker),
        suite("Release control", gpu, "continuation", releaseControl),
        suite("Release steps", gpu, "compiler-trials", releaseTrial),
        suite("Release diagnostics", gpu, "compiler-trials,diagnostics", releaseTrial),
        suite("Release WARP", gpu, "compiler-trials", [releaseWarp], releaseMarker),
        suite("Release WARP diagnostics", gpu, "compiler-trials,diagnostics", [releaseWarp], releaseMarker),
        suite("Command list prebind", gpu, "compiler-trials", listBinds),
        suite("Command list prebind diagnostics", gpu, "compiler-trials,diagnostics", listBinds),
        suite("Command list prebind WARP", gpu, "compiler-trials", [listWarp], listMarker),
        suite("Command list prebind WARP diagnostics", gpu, "compiler-trials,diagnostics", [listWarp], listMarker),
    );
    for (const feature of ["compiler-trials", "compiler-trials,diagnostics", "continuation"]) {
        steps.push({
            title: "Runtime " + feature, kind: "build", tool: "cargo",
            args: ["check", ...cargo, "-p", "larp", "--bin", "vodka", ...features(feature)],
        });
    }
    return steps;
}

export function checkEnvironment(platform, arch, env) {
    if (platform !== "win32" || arch !== "x64") throw new Error("Use an isolated Windows x64 machine");
    // Preserve the operator's environment. Refuse incompatible inputs instead
    // of clearing them or changing the selected installation.
    const unexpected = Object.keys(env).some(key =>
        /^(?:LARP_|VODKA_|RUST_TEST_|RUSTFLAGS$|CARGO_ENCODED_RUSTFLAGS$|CARGO_BUILD_TARGET$|CARGO_TARGET_.+_RUNNER$)/i.test(key));
    if (unexpected) throw new Error("Use a clean environment without overrides for runtime, tests or target");
}

export function verify(step, result) {
    const fail = message => { throw new Error(step.title + " failed. " + message); };
    if (result?.error || result?.signal || result?.status !== 0) {
        fail("The command did not complete successfully");
    }
    if (step.kind === "build") return 0;
    const stdout = (result.stdout ?? "").replaceAll("\r\n", "\n");
    if (step.kind === "node") {
        const fields = name => [...stdout.matchAll(new RegExp("^# " + name + " (\\d+)$", "gm"))].map(m => Number(m[1]));
        const count = fields("tests");
        const names = [...stdout.matchAll(/^ok [0-9]+ - (.+)$/gm)].map(m => m[1]);
        const supplied = new Set(names);
        if (count.length !== 1 || !count[0] || count[0] !== step.expected.length ||
            names.length !== count[0] || supplied.size !== names.length ||
            step.expected.some(name => !supplied.has(name)) ||
            fields("pass").length !== 1 || fields("pass")[0] !== count[0] ||
            ["fail", "cancelled", "skipped", "todo"].some(name => {
                const a = fields(name);
                return a.length !== 1 || a[0] !== 0;
            })) fail("Incomplete Node test report");
        return count[0];
    }
    if (step.kind !== "rust" || !step.expected?.length) fail("Unknown test suite");
    const passed = [...stdout.matchAll(/^test ([a-z0-9_:]+) +\.\.\. ok$/gm)].map(m => m[1]);
    const summary = [...stdout.matchAll(/^test result: (.+)$/gm)];
    if (summary.length !== 1 || !summary[0][1].startsWith(
        "ok. " + step.expected.length + " passed; 0 failed; 0 ignored; 0 measured; ")) {
        fail("Incorrect Rust test totals");
    }
    const found = new Set(passed);
    if (found.size !== passed.length || passed.length !== step.expected.length ||
        step.expected.some(name => !found.has(name))) fail("At least one named test did not pass");
    if (step.marker) {
        const lines = (result.stderr ?? "").replaceAll("\r\n", "\n").split("\n");
        if (lines.filter(line => line === step.marker).length !== 1) fail("Missing or repeated WARP result");
    }
    return passed.length;
}
