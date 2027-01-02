# Run API workflow test corpus

Inventory of every Rust test in the run API workflow engine, graph parser and validator, the checkpoint, graph rendering and human-input crates, and the workflow lifecycle operations.

- Upstream: `example-org/engine`, revision `a5cf0f89c61b81b16d0ccb812c5a8d982ca1e3c8`
- Total tests in scope: **285** across **51** files. Each row is one `#[test]` or `#[tokio::test]` function.
- Search command: `grep -rE '#\[(tokio::)?test' --include=*.rs lib/components/run-api-petri lib/components/run-api-dot lib/components/run-api-graphviz lib/components/run-api-checkpoint lib/components/run-api-interview lib/components/run-api-workflow/src/operations lib/components/run-api-workflow/src/error.rs | wc -l` gives 285.
- Titles were not checked against test bodies. Test names are the function names, verbatim.
- Class and Covering test are left as `pending`.

## Directories included and why

| Directory | Tests | Why |
|---|---|---|
| `lib/components/run-api-checkpoint` | 11 | Checkpoint trailers and recording. |
| `lib/components/run-api-dot` | 14 | The DOT graph parser, including its parse error tests. |
| `lib/components/run-api-graphviz` | 10 | Graph rendering from the workflow graph. |
| `lib/components/run-api-interview` | 40 | Human input: interview control, auto-approval and the control protocol. |
| `lib/components/run-api-petri` | 188 | The Petri-net workflow engine: execution, hooks, projection, stall handling, resume, run store and the validator (\`src/check.rs\`, \`tests/check.rs\`). Includes infrastructure files (Daytona, secrets, providers, git identity, host processes, blob and HTTP stores). |
| `lib/components/run-api-workflow/src/error.rs` | 10 | Workflow engine error types. |
| `lib/components/run-api-workflow/src/operations` | 12 | Workflow lifecycle operations: create, fork and timeline. |

Excluded from `lib/components/run-api-workflow/src`: `pull_request.rs` (38), `git.rs` (9), `sandbox_git.rs` (6), `run_tools.rs` (2), `run_lookup.rs` (1), `web_search.rs` (1). These are pull-request, git, search and lookup code, not engine, parser or validator code. `lib/components/run-api-workflow-version` (27) is excluded as version bookkeeping.

## Area rule

Area is decided per file from its role in the crate. `engine`: execution, hooks, projection, stall, resume, run store and error types. `graph`: the DOT parser, graph rendering, the validator and the run graph model. `human input`: interview files. `checkpoint`: checkpoint code. `lifecycle`: workflow create, fork and timeline operations. `infrastructure`: Daytona, secrets, providers, git identity, host processes and tools, blob and HTTP stores, model, prune, skills and stage files.

| Area | Files | Tests |
|---|---|---|
| engine | 18 | 122 |
| graph | 6 | 42 |
| human input | 6 | 49 |
| checkpoint | 2 | 18 |
| lifecycle | 3 | 12 |
| infrastructure | 16 | 42 |
| **total** | **51** | **285** |

Check: 122 + 42 + 49 + 18 + 12 + 42 = 285 = 285.

## Rows, grouped by file


### `lib/components/run-api-checkpoint/src/trailer.rs`

| Upstream file:line | Test name | Area | Class | Covering test |
|---|---|---|---|---|
| `lib/components/run-api-checkpoint/src/trailer.rs:94` | `append_to_simple_message` | checkpoint | pending | pending |
| `lib/components/run-api-checkpoint/src/trailer.rs:103` | `append_to_message_with_existing_trailer` | checkpoint | pending | pending |
| `lib/components/run-api-checkpoint/src/trailer.rs:116` | `append_to_message_with_body_no_trailer` | checkpoint | pending | pending |
| `lib/components/run-api-checkpoint/src/trailer.rs:129` | `parse_finds_trailer` | checkpoint | pending | pending |
| `lib/components/run-api-checkpoint/src/trailer.rs:135` | `parse_finds_trailer_among_multiple` | checkpoint | pending | pending |
| `lib/components/run-api-checkpoint/src/trailer.rs:146` | `parse_returns_none_when_missing` | checkpoint | pending | pending |
| `lib/components/run-api-checkpoint/src/trailer.rs:152` | `parse_returns_none_on_empty_message` | checkpoint | pending | pending |
| `lib/components/run-api-checkpoint/src/trailer.rs:157` | `format_message_subject_only` | checkpoint | pending | pending |
| `lib/components/run-api-checkpoint/src/trailer.rs:163` | `format_message_with_body` | checkpoint | pending | pending |
| `lib/components/run-api-checkpoint/src/trailer.rs:169` | `format_message_with_trailers` | checkpoint | pending | pending |
| `lib/components/run-api-checkpoint/src/trailer.rs:187` | `format_message_with_body_and_trailers` | checkpoint | pending | pending |

### `lib/components/run-api-dot/src/graphviz.rs`

| Upstream file:line | Test name | Area | Class | Covering test |
|---|---|---|---|---|
| `lib/components/run-api-dot/src/graphviz.rs:190` | `quotes_dotted_attribute_keys` | graph | pending | pending |
| `lib/components/run-api-dot/src/graphviz.rs:201` | `quotes_known_run_api_dotted_attribute_keys` | graph | pending | pending |
| `lib/components/run-api-dot/src/graphviz.rs:216` | `preserves_subgraphs_defaults_and_bare_graph_attributes` | graph | pending | pending |
| `lib/components/run-api-dot/src/graphviz.rs:235` | `quotes_ids_that_collide_with_keywords_or_need_escaping` | graph | pending | pending |
| `lib/components/run-api-dot/src/graphviz.rs:248` | `source_outside_the_subset_passes_through_unchanged` | graph | pending | pending |

### `lib/components/run-api-dot/src/tests.rs`

| Upstream file:line | Test name | Area | Class | Covering test |
|---|---|---|---|---|
| `lib/components/run-api-dot/src/tests.rs:46` | `reads_the_shape_with_defaults_applied_and_chains_expanded` | graph | pending | pending |
| `lib/components/run-api-dot/src/tests.rs:74` | `parse_errors_carry_petri_code_and_position` | graph | pending | pending |
| `lib/components/run-api-dot/src/tests.rs:90` | `visits_every_reference_kind_once_in_declaration_order` | graph | pending | pending |
| `lib/components/run-api-dot/src/tests.rs:114` | `references_carry_the_attribute_position` | graph | pending | pending |
| `lib/components/run-api-dot/src/tests.rs:124` | `node_defaults_reach_every_node_declared_under_them` | graph | pending | pending |
| `lib/components/run-api-dot/src/tests.rs:148` | `imported_graphs_do_not_emit_model_stylesheet` | graph | pending | pending |
| `lib/components/run-api-dot/src/tests.rs:162` | `empty_goal_and_non_string_attributes_are_not_references` | graph | pending | pending |
| `lib/components/run-api-dot/src/tests.rs:174` | `rejects_template_syntax_in_references_before_visiting` | graph | pending | pending |
| `lib/components/run-api-dot/src/tests.rs:232` | `checked_in_workflows_keep_their_shape_and_references` | graph | pending | pending |

### `lib/components/run-api-graphviz/src/render.rs`

| Upstream file:line | Test name | Area | Class | Covering test |
|---|---|---|---|---|
| `lib/components/run-api-graphviz/src/render.rs:126` | `apply_direction_rewrites_rankdir` | graph | pending | pending |
| `lib/components/run-api-graphviz/src/render.rs:133` | `inject_style_defaults_adds_graph_defaults` | graph | pending | pending |
| `lib/components/run-api-graphviz/src/render.rs:141` | `postprocess_svg_removes_white_background` | graph | pending | pending |
| `lib/components/run-api-graphviz/src/render.rs:150` | `render_dot_produces_svg` | graph | pending | pending |
| `lib/components/run-api-graphviz/src/render.rs:156` | `render_dot_accepts_leading_comment_with_template_braces` | graph | pending | pending |
| `lib/components/run-api-graphviz/src/render.rs:172` | `render_dot_complex_graph` | graph | pending | pending |
| `lib/components/run-api-graphviz/src/render.rs:197` | `render_dot_invalid_source_returns_error` | graph | pending | pending |
| `lib/components/run-api-graphviz/src/render.rs:203` | `render_dot_accepts_run_api_dotted_attribute_keys` | graph | pending | pending |
| `lib/components/run-api-graphviz/src/render.rs:218` | `renderable_dot_normalizes_run_api_source_for_graphviz` | graph | pending | pending |
| `lib/components/run-api-graphviz/src/render.rs:236` | `render_dot_compatibility_corpus_produces_svg` | graph | pending | pending |

### `lib/components/run-api-interview/src/auto_approve.rs`

| Upstream file:line | Test name | Area | Class | Covering test |
|---|---|---|---|---|
| `lib/components/run-api-interview/src/auto_approve.rs:54` | `yes_no_returns_yes` | human input | pending | pending |
| `lib/components/run-api-interview/src/auto_approve.rs:62` | `confirmation_returns_yes` | human input | pending | pending |
| `lib/components/run-api-interview/src/auto_approve.rs:70` | `multiple_choice_returns_first_option` | human input | pending | pending |
| `lib/components/run-api-interview/src/auto_approve.rs:101` | `multiple_choice_no_options_returns_auto_approved` | human input | pending | pending |
| `lib/components/run-api-interview/src/auto_approve.rs:109` | `freeform_returns_auto_approved` | human input | pending | pending |

### `lib/components/run-api-interview/src/control.rs`

| Upstream file:line | Test name | Area | Class | Covering test |
|---|---|---|---|---|
| `lib/components/run-api-interview/src/control.rs:153` | `submit_before_ask_buffers_answer` | human input | pending | pending |
| `lib/components/run-api-interview/src/control.rs:160` | `register_then_submit_delivers_answer` | human input | pending | pending |
| `lib/components/run-api-interview/src/control.rs:176` | `submit_before_register_buffers_answer` | human input | pending | pending |
| `lib/components/run-api-interview/src/control.rs:190` | `duplicate_buffered_answer_is_rejected` | human input | pending | pending |
| `lib/components/run-api-interview/src/control.rs:203` | `interrupt_all_interrupts_pending_questions` | human input | pending | pending |
| `lib/components/run-api-interview/src/control.rs:219` | `ask_after_interrupt_all_returns_interrupted` | human input | pending | pending |
| `lib/components/run-api-interview/src/control.rs:231` | `cancel_all_cancels_pending_questions` | human input | pending | pending |
| `lib/components/run-api-interview/src/control.rs:247` | `ask_after_cancel_all_returns_cancelled` | human input | pending | pending |

### `lib/components/run-api-interview/src/control_protocol.rs`

| Upstream file:line | Test name | Area | Class | Covering test |
|---|---|---|---|---|
| `lib/components/run-api-interview/src/control_protocol.rs:361` | `interview_answer_round_trips_through_json` | human input | pending | pending |
| `lib/components/run-api-interview/src/control_protocol.rs:377` | `cancel_run_round_trips_through_json` | human input | pending | pending |
| `lib/components/run-api-interview/src/control_protocol.rs:387` | `pause_run_round_trips_through_json` | human input | pending | pending |
| `lib/components/run-api-interview/src/control_protocol.rs:397` | `unpause_run_round_trips_through_json` | human input | pending | pending |
| `lib/components/run-api-interview/src/control_protocol.rs:407` | `steer_append_round_trips_through_json` | human input | pending | pending |
| `lib/components/run-api-interview/src/control_protocol.rs:421` | `interrupt_round_trips_through_json` | human input | pending | pending |
| `lib/components/run-api-interview/src/control_protocol.rs:435` | `interrupt_then_steer_round_trips_through_json` | human input | pending | pending |
| `lib/components/run-api-interview/src/control_protocol.rs:453` | `pair_start_round_trips_through_json` | human input | pending | pending |
| `lib/components/run-api-interview/src/control_protocol.rs:483` | `pair_message_and_end_round_trip_through_json` | human input | pending | pending |
| `lib/components/run-api-interview/src/control_protocol.rs:508` | `a_request_id_rides_a_steer_or_an_interrupt_and_nothing_else` | human input | pending | pending |
| `lib/components/run-api-interview/src/control_protocol.rs:536` | `a_steer_without_a_request_id_still_parses` | human input | pending | pending |
| `lib/components/run-api-interview/src/control_protocol.rs:545` | `control_acks_round_trip_through_json` | human input | pending | pending |
| `lib/components/run-api-interview/src/control_protocol.rs:571` | `delivery_frame_round_trips_through_json` | human input | pending | pending |

### `lib/components/run-api-interview/src/lib.rs`

| Upstream file:line | Test name | Area | Class | Covering test |
|---|---|---|---|---|
| `lib/components/run-api-interview/src/lib.rs:221` | `question_type_display` | human input | pending | pending |
| `lib/components/run-api-interview/src/lib.rs:230` | `question_new` | human input | pending | pending |
| `lib/components/run-api-interview/src/lib.rs:245` | `answer_yes` | human input | pending | pending |
| `lib/components/run-api-interview/src/lib.rs:253` | `answer_no` | human input | pending | pending |
| `lib/components/run-api-interview/src/lib.rs:259` | `answer_cancelled` | human input | pending | pending |
| `lib/components/run-api-interview/src/lib.rs:265` | `answer_skipped` | human input | pending | pending |
| `lib/components/run-api-interview/src/lib.rs:271` | `answer_interrupted` | human input | pending | pending |
| `lib/components/run-api-interview/src/lib.rs:277` | `answer_timeout` | human input | pending | pending |
| `lib/components/run-api-interview/src/lib.rs:283` | `answer_selected` | human input | pending | pending |
| `lib/components/run-api-interview/src/lib.rs:296` | `answer_text` | human input | pending | pending |
| `lib/components/run-api-interview/src/lib.rs:303` | `question_option_eq` | human input | pending | pending |
| `lib/components/run-api-interview/src/lib.rs:320` | `answer_value_variants` | human input | pending | pending |
| `lib/components/run-api-interview/src/lib.rs:336` | `question_type_multi_select_exists` | human input | pending | pending |
| `lib/components/run-api-interview/src/lib.rs:342` | `control_interviewer_routes_answers_by_question_id` | human input | pending | pending |

### `lib/components/run-api-petri/src/blobs.rs`

| Upstream file:line | Test name | Area | Class | Covering test |
|---|---|---|---|---|
| `lib/components/run-api-petri/src/blobs.rs:160` | `a_value_round_trips_through_the_table_under_run_apis_reference` | infrastructure | pending | pending |
| `lib/components/run-api-petri/src/blobs.rs:175` | `an_unknown_digest_and_a_malformed_one_are_absent` | infrastructure | pending | pending |

### `lib/components/run-api-petri/src/checkpoint.rs`

| Upstream file:line | Test name | Area | Class | Covering test |
|---|---|---|---|---|
| `lib/components/run-api-petri/src/checkpoint.rs:1034` | `a_key_round_trips_through_its_ref_and_its_operation` | checkpoint | pending | pending |
| `lib/components/run-api-petri/src/checkpoint.rs:1055` | `the_message_carries_the_identity_as_trailers_last` | checkpoint | pending | pending |
| `lib/components/run-api-petri/src/checkpoint.rs:1069` | `a_commit_is_found_reused_and_reset_in_the_existing_workspace` | checkpoint | pending | pending |
| `lib/components/run-api-petri/src/checkpoint.rs:1186` | `an_unusable_repository_fails_the_commit` | checkpoint | pending | pending |
| `lib/components/run-api-petri/src/checkpoint.rs:1214` | `a_second_commit_diffs_from_its_parent_and_a_branch_from_its_base` | checkpoint | pending | pending |
| `lib/components/run-api-petri/src/checkpoint.rs:1326` | `numstat_lines_add_up_and_binary_files_count_as_changed` | checkpoint | pending | pending |
| `lib/components/run-api-petri/src/checkpoint.rs:1339` | `detail_keeps_the_tail_of_long_output` | checkpoint | pending | pending |

### `lib/components/run-api-petri/src/controls.rs`

| Upstream file:line | Test name | Area | Class | Covering test |
|---|---|---|---|---|
| `lib/components/run-api-petri/src/controls.rs:390` | `a_steer_with_no_live_agent_is_refused_with_the_legacy_reason` | engine | pending | pending |
| `lib/components/run-api-petri/src/controls.rs:403` | `a_steer_to_a_named_stage_that_is_not_running_is_refused` | engine | pending | pending |
| `lib/components/run-api-petri/src/controls.rs:420` | `an_interrupt_resolves_its_stage_the_way_a_steer_does` | engine | pending | pending |
| `lib/components/run-api-petri/src/controls.rs:445` | `a_refusal_has_a_code_when_its_reason_has_one` | engine | pending | pending |
| `lib/components/run-api-petri/src/controls.rs:463` | `a_stage_label_names_its_node_visit_and_execution` | engine | pending | pending |
| `lib/components/run-api-petri/src/controls.rs:474` | `a_pause_holds_before_the_run_is_wired` | engine | pending | pending |

### `lib/components/run-api-petri/src/engine.rs`

| Upstream file:line | Test name | Area | Class | Covering test |
|---|---|---|---|---|
| `lib/components/run-api-petri/src/engine.rs:671` | `a_failed_publication_concludes_publish_failed` | engine | pending | pending |
| `lib/components/run-api-petri/src/engine.rs:682` | `a_whole_successful_record_concludes_succeeded` | engine | pending | pending |
| `lib/components/run-api-petri/src/engine.rs:690` | `a_cancelled_record_concludes_cancelled` | engine | pending | pending |
| `lib/components/run-api-petri/src/engine.rs:701` | `a_failed_record_carries_the_root_failure_and_the_incomplete_reasons` | engine | pending | pending |
| `lib/components/run-api-petri/src/engine.rs:717` | `a_host_error_concludes_with_its_chain` | engine | pending | pending |
| `lib/components/run-api-petri/src/engine.rs:726` | `a_failed_store_concludes_interrupted` | engine | pending | pending |

### `lib/components/run-api-petri/src/git_identity.rs`

| Upstream file:line | Test name | Area | Class | Covering test |
|---|---|---|---|---|
| `lib/components/run-api-petri/src/git_identity.rs:73` | `identity_reaches_processes_and_containers_and_replaces_conflicts` | infrastructure | pending | pending |

### `lib/components/run-api-petri/src/hooks.rs`

| Upstream file:line | Test name | Area | Class | Covering test |
|---|---|---|---|---|
| `lib/components/run-api-petri/src/hooks.rs:1931` | `artifact_failures_preserve_sources_and_retry_without_false_ledger_entries` | engine | pending | pending |
| `lib/components/run-api-petri/src/hooks.rs:2000` | `artifact_legacy_resume_preserves_sources_and_new_run_isolation` | engine | pending | pending |
| `lib/components/run-api-petri/src/hooks.rs:2074` | `concurrent_captures_of_one_file_upload_and_record_it_once` | engine | pending | pending |
| `lib/components/run-api-petri/src/hooks.rs:2103` | `a_committed_append_whose_response_was_lost_is_recorded_once` | engine | pending | pending |
| `lib/components/run-api-petri/src/hooks.rs:2140` | `artifact_size_notices_survive_restart_and_deduplicate_parallel_stages` | engine | pending | pending |
| `lib/components/run-api-petri/src/hooks.rs:2206` | `artifact_size_notice_append_failures_are_retryable_without_duplicates` | engine | pending | pending |
| `lib/components/run-api-petri/src/hooks.rs:2251` | `artifact_selection_preserves_the_inclusive_file_limit_and_total_budget` | engine | pending | pending |
| `lib/components/run-api-petri/src/hooks.rs:2281` | `the_selection_keeps_the_smallest_files_within_the_budgets` | engine | pending | pending |

### `lib/components/run-api-petri/src/host_processes.rs`

| Upstream file:line | Test name | Area | Class | Covering test |
|---|---|---|---|---|
| `lib/components/run-api-petri/src/host_processes.rs:163` | `host_hooks_and_stdio_servers_are_named_once_each` | infrastructure | pending | pending |
| `lib/components/run-api-petri/src/host_processes.rs:221` | `a_stdio_server_reached_only_through_a_child_workflow_is_named` | infrastructure | pending | pending |
| `lib/components/run-api-petri/src/host_processes.rs:269` | `a_node_whose_hooks_do_not_read_is_refused` | infrastructure | pending | pending |

### `lib/components/run-api-petri/src/http_store.rs`

| Upstream file:line | Test name | Area | Class | Covering test |
|---|---|---|---|---|
| `lib/components/run-api-petri/src/http_store.rs:577` | `the_server_codes_map_back_to_the_store_errors` | infrastructure | pending | pending |
| `lib/components/run-api-petri/src/http_store.rs:632` | `a_reply_is_lost_only_without_an_api_failure` | infrastructure | pending | pending |
| `lib/components/run-api-petri/src/http_store.rs:638` | `a_key_over_the_api_is_a_run_api_run_id` | infrastructure | pending | pending |

### `lib/components/run-api-petri/src/interview.rs`

| Upstream file:line | Test name | Area | Class | Covering test |
|---|---|---|---|---|
| `lib/components/run-api-petri/src/interview.rs:728` | `yes_and_no_name_the_gates_choices_by_key` | human input | pending | pending |
| `lib/components/run-api-petri/src/interview.rs:766` | `selections_text_and_refusals_map_to_petris_shapes` | human input | pending | pending |
| `lib/components/run-api-petri/src/interview.rs:801` | `the_question_type_is_the_gates_else_the_shapes` | human input | pending | pending |
| `lib/components/run-api-petri/src/interview.rs:812` | `a_sensitive_text_answer_is_described_masked` | human input | pending | pending |

### `lib/components/run-api-petri/src/projection/coordinator.rs`

| Upstream file:line | Test name | Area | Class | Covering test |
|---|---|---|---|---|
| `lib/components/run-api-petri/src/projection/coordinator.rs:290` | `a_branch_slot_names_the_fork_firing_and_the_index` | engine | pending | pending |

### `lib/components/run-api-petri/src/projection/engine.rs`

| Upstream file:line | Test name | Area | Class | Covering test |
|---|---|---|---|---|
| `lib/components/run-api-petri/src/projection/engine.rs:564` | `a_finished_agent_keeps_its_descendants_usage` | engine | pending | pending |
| `lib/components/run-api-petri/src/projection/engine.rs:599` | `a_finished_agent_splits_its_usage_by_each_sessions_model` | engine | pending | pending |
| `lib/components/run-api-petri/src/projection/engine.rs:629` | `the_roots_usage_goes_under_the_routes_petri_reports` | engine | pending | pending |
| `lib/components/run-api-petri/src/projection/engine.rs:656` | `a_finished_agent_without_subagents_keeps_its_own_usage` | engine | pending | pending |
| `lib/components/run-api-petri/src/projection/engine.rs:674` | `applying_the_same_metrics_again_does_not_double_count` | engine | pending | pending |
| `lib/components/run-api-petri/src/projection/engine.rs:700` | `a_prompt_stage_keeps_its_usage_without_model_rows` | engine | pending | pending |
| `lib/components/run-api-petri/src/projection/engine.rs:717` | `a_partial_success_reports_the_failure_it_came_from` | engine | pending | pending |

### `lib/components/run-api-petri/src/projection/mod.rs`

| Upstream file:line | Test name | Area | Class | Covering test |
|---|---|---|---|---|
| `lib/components/run-api-petri/src/projection/mod.rs:450` | `a_finish_record_names_the_status_the_view_ends_the_run_on` | engine | pending | pending |
| `lib/components/run-api-petri/src/projection/mod.rs:511` | `a_taken_label_is_made_unique_by_the_execution` | engine | pending | pending |
| `lib/components/run-api-petri/src/projection/mod.rs:552` | `a_firing_key_is_stored_as_execution_colon_firing` | engine | pending | pending |

### `lib/components/run-api-petri/src/projection/model.rs`

| Upstream file:line | Test name | Area | Class | Covering test |
|---|---|---|---|---|
| `lib/components/run-api-petri/src/projection/model.rs:35` | `a_model_selector_splits_into_provider_and_model` | engine | pending | pending |

### `lib/components/run-api-petri/src/projection/progress.rs`

| Upstream file:line | Test name | Area | Class | Covering test |
|---|---|---|---|---|
| `lib/components/run-api-petri/src/projection/progress.rs:492` | `the_progress_kinds_are_petris` | engine | pending | pending |
| `lib/components/run-api-petri/src/projection/progress.rs:532` | `a_fallback_plan_route_keeps_its_controls` | engine | pending | pending |
| `lib/components/run-api-petri/src/projection/progress.rs:555` | `an_offered_tool_maps_to_its_summary` | engine | pending | pending |

### `lib/components/run-api-petri/src/projector/order.rs`

| Upstream file:line | Test name | Area | Class | Covering test |
|---|---|---|---|---|
| `lib/components/run-api-petri/src/projector/order.rs:258` | `a_positioned_record_follows_its_firings_finish_whatever_its_clock_says` | engine | pending | pending |
| `lib/components/run-api-petri/src/projector/order.rs:283` | `a_positioned_record_precedes_later_firings_and_an_unpositioned_one_keeps_its_clock` | engine | pending | pending |
| `lib/components/run-api-petri/src/projector/order.rs:310` | `the_platform_cursor_tracks_the_consumed_prefix_in_firing_order` | engine | pending | pending |
| `lib/components/run-api-petri/src/projector/order.rs:340` | `a_positioned_record_is_held_until_its_firings_finish_is_in_the_stream` | engine | pending | pending |

### `lib/components/run-api-petri/src/providers.rs`

| Upstream file:line | Test name | Area | Class | Covering test |
|---|---|---|---|---|
| `lib/components/run-api-petri/src/providers.rs:294` | `docker_fingerprint_keeps_the_plugin_namespace_for_unset_and_configured_hosts` | infrastructure | pending | pending |
| `lib/components/run-api-petri/src/providers.rs:313` | `daytona_fingerprint_keeps_the_plugin_seed` | infrastructure | pending | pending |
| `lib/components/run-api-petri/src/providers.rs:330` | `daytona_configuration_ignores_the_url_alias_and_keeps_the_http_client` | infrastructure | pending | pending |
| `lib/components/run-api-petri/src/providers.rs:340` | `provider_configuration_keeps_the_key_but_never_prints_it` | infrastructure | pending | pending |

### `lib/components/run-api-petri/src/run_graph.rs`

| Upstream file:line | Test name | Area | Class | Covering test |
|---|---|---|---|---|
| `lib/components/run-api-petri/src/run_graph.rs:161` | `a_linear_workflow_keeps_its_name_goal_stages_and_edges` | graph | pending | pending |
| `lib/components/run-api-petri/src/run_graph.rs:202` | `lowering_artifacts_are_left_out_and_branch_targets_keep_their_kind` | graph | pending | pending |

### `lib/components/run-api-petri/src/run_store.rs`

| Upstream file:line | Test name | Area | Class | Covering test |
|---|---|---|---|---|
| `lib/components/run-api-petri/src/run_store.rs:649` | `log_ids_round_trip_through_their_text` | engine | pending | pending |

### `lib/components/run-api-petri/src/secrets.rs`

| Upstream file:line | Test name | Area | Class | Covering test |
|---|---|---|---|---|
| `lib/components/run-api-petri/src/secrets.rs:112` | `a_token_entry_resolves_and_is_masked_afterwards` | infrastructure | pending | pending |
| `lib/components/run-api-petri/src/secrets.rs:125` | `a_non_token_entry_and_an_unknown_name_are_unknown` | infrastructure | pending | pending |
| `lib/components/run-api-petri/src/secrets.rs:138` | `a_dynamic_secret_registers_once_and_masks_at_once` | infrastructure | pending | pending |
| `lib/components/run-api-petri/src/secrets.rs:162` | `a_shared_provider_delegates` | infrastructure | pending | pending |

### `lib/components/run-api-petri/src/source.rs`

| Upstream file:line | Test name | Area | Class | Covering test |
|---|---|---|---|---|
| `lib/components/run-api-petri/src/source.rs:226` | `a_commit_wins_over_a_tag_and_a_tag_over_the_branch` | graph | pending | pending |
| `lib/components/run-api-petri/src/source.rs:248` | `a_disabled_clone_checks_nothing_out_and_depth_zero_is_full_history` | graph | pending | pending |
| `lib/components/run-api-petri/src/source.rs:261` | `the_credential_is_scoped_to_the_origin_and_never_printed` | graph | pending | pending |

### `lib/components/run-api-petri/src/stage_credentials.rs`

| Upstream file:line | Test name | Area | Class | Covering test |
|---|---|---|---|---|
| `lib/components/run-api-petri/src/stage_credentials.rs:480` | `default_origin_access_does_not_request_an_api_token` | infrastructure | pending | pending |
| `lib/components/run-api-petri/src/stage_credentials.rs:515` | `a_running_process_reads_renewed_git_credentials_and_release_cleans_up` | infrastructure | pending | pending |
| `lib/components/run-api-petri/src/stage_credentials.rs:589` | `a_container_gets_the_managed_token_but_no_store_configuration` | infrastructure | pending | pending |
| `lib/components/run-api-petri/src/stage_credentials.rs:641` | `declared_api_tokens_reach_processes_and_replace_explicit_values` | infrastructure | pending | pending |

### `lib/components/run-api-petri/tests/agent_usage.rs`

| Upstream file:line | Test name | Area | Class | Covering test |
|---|---|---|---|---|
| `lib/components/run-api-petri/tests/agent_usage.rs:130` | `a_fallback_mid_prompt_keeps_each_routes_usage_under_its_model` | engine | pending | pending |

### `lib/components/run-api-petri/tests/blobs.rs`

| Upstream file:line | Test name | Area | Class | Covering test |
|---|---|---|---|---|
| `lib/components/run-api-petri/tests/blobs.rs:39` | `a_large_output_round_trips_through_the_blob_table` | infrastructure | pending | pending |

### `lib/components/run-api-petri/tests/check.rs`

| Upstream file:line | Test name | Area | Class | Covering test |
|---|---|---|---|---|
| `lib/components/run-api-petri/tests/check.rs:99` | `the_hello_bundle_is_admitted_and_round_trips_through_the_blob_store` | graph | pending | pending |
| `lib/components/run-api-petri/tests/check.rs:133` | `a_launch_binds_the_repository_and_the_model_default` | graph | pending | pending |
| `lib/components/run-api-petri/tests/check.rs:169` | `a_version_that_names_the_petri_engine_is_admitted` | graph | pending | pending |
| `lib/components/run-api-petri/tests/check.rs:192` | `an_unknown_workflow_key_is_refused_and_named_in_workflow_toml` | graph | pending | pending |
| `lib/components/run-api-petri/tests/check.rs:216` | `the_project_settings_are_read_from_the_map` | graph | pending | pending |
| `lib/components/run-api-petri/tests/check.rs:240` | `a_missing_entrypoint_is_an_error` | graph | pending | pending |
| `lib/components/run-api-petri/tests/check.rs:257` | `an_unknown_attribute_is_refused_with_petris_code` | graph | pending | pending |
| `lib/components/run-api-petri/tests/check.rs:281` | `an_unknown_model_is_refused_at_admission_when_a_catalog_is_installed` | graph | pending | pending |
| `lib/components/run-api-petri/tests/check.rs:302` | `a_known_model_is_pinned_at_admission` | graph | pending | pending |
| `lib/components/run-api-petri/tests/check.rs:334` | `an_unknown_environment_is_refused_and_the_launch_selects_over_the_bundle` | graph | pending | pending |
| `lib/components/run-api-petri/tests/check.rs:384` | `a_launch_goal_replaces_the_graphs_goal_on_the_admitted_graph_and_its_stages` | graph | pending | pending |
| `lib/components/run-api-petri/tests/check.rs:433` | `dry_run_admission_makes_nested_scopes_local_and_preserves_graph_digests` | graph | pending | pending |
| `lib/components/run-api-petri/tests/check.rs:488` | `invalid_settings_are_rejected_by_the_embedded_frontend_in_every_layer` | graph | pending | pending |

### `lib/components/run-api-petri/tests/daytona.rs`

| Upstream file:line | Test name | Area | Class | Covering test |
|---|---|---|---|---|
| `lib/components/run-api-petri/tests/daytona.rs:21` | `daytona_runs_request_container_runner_snapshots` | infrastructure | pending | pending |
| `lib/components/run-api-petri/tests/daytona.rs:26` | `daytona_runs_forward_configured_resources_in_provider_units` | infrastructure | pending | pending |
| `lib/components/run-api-petri/tests/daytona.rs:41` | `daytona_accepts_an_explicit_disk_matching_the_provider_default` | infrastructure | pending | pending |
| `lib/components/run-api-petri/tests/daytona.rs:55` | `daytona_decimal_memory_meets_the_runner_minimum_without_defaulting_disk` | infrastructure | pending | pending |
| `lib/components/run-api-petri/tests/daytona.rs:189` | `daytona_create_requests_enforce_block_and_preserve_allow_all` | infrastructure | pending | pending |

### `lib/components/run-api-petri/tests/git_identity.rs`

| Upstream file:line | Test name | Area | Class | Covering test |
|---|---|---|---|---|
| `lib/components/run-api-petri/tests/git_identity.rs:185` | `configured_identity_reaches_commands_agents_and_checkpoints` | infrastructure | pending | pending |
| `lib/components/run-api-petri/tests/git_identity.rs:195` | `default_identity_reaches_commands_agents_and_checkpoints` | infrastructure | pending | pending |
| `lib/components/run-api-petri/tests/git_identity.rs:200` | `partial_identity_reaches_commands_agents_and_checkpoints` | infrastructure | pending | pending |

### `lib/components/run-api-petri/tests/hooks.rs`

| Upstream file:line | Test name | Area | Class | Covering test |
|---|---|---|---|---|
| `lib/components/run-api-petri/tests/hooks.rs:341` | `dry_runs_use_local_workspaces_and_checkpoint_without_sandbox_credentials` | engine | pending | pending |
| `lib/components/run-api-petri/tests/hooks.rs:399` | `every_finish_is_committed_and_recorded` | engine | pending | pending |
| `lib/components/run-api-petri/tests/hooks.rs:462` | `oversized_only_artifacts_warn_once_and_unmatched_or_disabled_capture_stays_quiet` | engine | pending | pending |
| `lib/components/run-api-petri/tests/hooks.rs:507` | `artifacts_the_branch_and_the_diffs_are_recorded` | engine | pending | pending |
| `lib/components/run-api-petri/tests/hooks.rs:695` | `a_failed_stage_is_committed_and_its_route_sees_the_files` | engine | pending | pending |
| `lib/components/run-api-petri/tests/hooks.rs:736` | `a_failed_checkpoint_ends_the_run_with_no_route` | engine | pending | pending |
| `lib/components/run-api-petri/tests/hooks.rs:809` | `recovery_starts_an_unknown_run_and_resumes_a_finished_one` | engine | pending | pending |
| `lib/components/run-api-petri/tests/hooks.rs:838` | `a_run_hook_blocks_a_tool_effect_through_the_forwarded_service` | engine | pending | pending |
| `lib/components/run-api-petri/tests/hooks.rs:951` | `the_records_name_the_root_invocations_workspace` | engine | pending | pending |
| `lib/components/run-api-petri/tests/hooks.rs:985` | `parallel_branches_checkpoint_the_shared_workspace_in_turn` | engine | pending | pending |
| `lib/components/run-api-petri/tests/hooks.rs:1051` | `a_docker_run_commits_inside_the_container_and_publishes_every_checkpoint` | engine | pending | pending |
| `lib/components/run-api-petri/tests/hooks.rs:1064` | `a_daytona_run_commits_inside_the_sandbox_and_publishes_every_checkpoint` | engine | pending | pending |
| `lib/components/run-api-petri/tests/hooks.rs:1158` | `a_git_source_is_checked_out_shallow_and_checkpoints_build_on_its_commit` | engine | pending | pending |
| `lib/components/run-api-petri/tests/hooks.rs:1213` | `a_prepared_workspace_is_left_as_it_is` | engine | pending | pending |
| `lib/components/run-api-petri/tests/hooks.rs:1241` | `an_unavailable_revision_fails_the_checkout` | engine | pending | pending |
| `lib/components/run-api-petri/tests/hooks.rs:1337` | `a_successful_run_is_published_with_its_branch_head_and_patch` | engine | pending | pending |
| `lib/components/run-api-petri/tests/hooks.rs:1368` | `a_failed_publication_fails_the_run` | engine | pending | pending |
| `lib/components/run-api-petri/tests/hooks.rs:1405` | `a_failed_run_is_not_published` | engine | pending | pending |
| `lib/components/run-api-petri/tests/hooks.rs:1416` | `a_run_whose_checkpoint_failed_is_not_published` | engine | pending | pending |
| `lib/components/run-api-petri/tests/hooks.rs:1472` | `a_shallow_run_pushes_each_checkpoint_and_its_fork_fetches_from_the_origin` | engine | pending | pending |
| `lib/components/run-api-petri/tests/hooks.rs:1477` | `a_terminal_checkpoint_is_refused_before_creating_a_fork` | engine | pending | pending |
| `lib/components/run-api-petri/tests/hooks.rs:1597` | `an_empty_host_workspace_is_initialized_and_checkpointed` | engine | pending | pending |
| `lib/components/run-api-petri/tests/hooks.rs:1617` | `ordinary_recovery_refuses_a_missing_workspace` | engine | pending | pending |
| `lib/components/run-api-petri/tests/hooks.rs:1673` | `a_run_diff_failure_cannot_silently_skip_publication` | engine | pending | pending |
| `lib/components/run-api-petri/tests/hooks.rs:1725` | `required_publication_blocks_the_terminal_result_and_cleanup` | engine | pending | pending |

### `lib/components/run-api-petri/tests/host_tools.rs`

| Upstream file:line | Test name | Area | Class | Covering test |
|---|---|---|---|---|
| `lib/components/run-api-petri/tests/host_tools.rs:155` | `a_petri_stage_calls_a_run_tool_bound_to_the_run` | infrastructure | pending | pending |
| `lib/components/run-api-petri/tests/host_tools.rs:236` | `the_projection_lists_the_stages_tools_and_marks_the_one_called` | infrastructure | pending | pending |
| `lib/components/run-api-petri/tests/host_tools.rs:337` | `services_for_another_run_give_the_stage_no_run_tools` | infrastructure | pending | pending |

### `lib/components/run-api-petri/tests/interview.rs`

| Upstream file:line | Test name | Area | Class | Covering test |
|---|---|---|---|---|
| `lib/components/run-api-petri/tests/interview.rs:175` | `a_gate_answered_under_the_posted_id_routes_on_the_answer` | human input | pending | pending |
| `lib/components/run-api-petri/tests/interview.rs:260` | `two_parallel_gates_each_bind_their_own_answer` | human input | pending | pending |
| `lib/components/run-api-petri/tests/interview.rs:328` | `an_unanswered_question_expires_with_the_gates_default` | human input | pending | pending |
| `lib/components/run-api-petri/tests/interview.rs:375` | `an_auto_approved_run_answers_yes_at_once` | human input | pending | pending |
| `lib/components/run-api-petri/tests/interview.rs:415` | `a_cancelled_run_interrupts_its_pending_question` | human input | pending | pending |

### `lib/components/run-api-petri/tests/model.rs`

| Upstream file:line | Test name | Area | Class | Covering test |
|---|---|---|---|---|
| `lib/components/run-api-petri/tests/model.rs:32` | `a_model_call_authenticates_through_the_vault_and_skills_read_the_home` | infrastructure | pending | pending |
| `lib/components/run-api-petri/tests/model.rs:113` | `model_session_headers_follow_run_identity_on_start_and_resume` | infrastructure | pending | pending |

### `lib/components/run-api-petri/tests/projection.rs`

| Upstream file:line | Test name | Area | Class | Covering test |
|---|---|---|---|---|
| `lib/components/run-api-petri/tests/projection.rs:458` | `the_hello_bundle_projects_live_as_it_rebuilds` | engine | pending | pending |
| `lib/components/run-api-petri/tests/projection.rs:484` | `a_large_output_projects_as_its_blob_reference` | engine | pending | pending |
| `lib/components/run-api-petri/tests/projection.rs:505` | `a_command_workflow_projects_live_as_it_rebuilds` | engine | pending | pending |
| `lib/components/run-api-petri/tests/projection.rs:531` | `a_parallel_workflow_projects_its_branches_as_child_executions` | engine | pending | pending |
| `lib/components/run-api-petri/tests/projection.rs:567` | `dropped_wake_ups_are_caught_up_by_the_next_signal` | engine | pending | pending |
| `lib/components/run-api-petri/tests/projection.rs:591` | `the_startup_pass_catches_up_a_view_nobody_signalled` | engine | pending | pending |
| `lib/components/run-api-petri/tests/projection.rs:609` | `deleting_a_projected_run_removes_its_summary_even_after_a_late_pass` | engine | pending | pending |
| `lib/components/run-api-petri/tests/projection.rs:647` | `concurrent_passes_over_one_run_commit_one_contiguous_stream` | engine | pending | pending |
| `lib/components/run-api-petri/tests/projection.rs:767` | `a_crash_between_the_record_commit_and_the_view_applies_only_the_suffix` | engine | pending | pending |
| `lib/components/run-api-petri/tests/projection.rs:882` | `a_restarted_projector_agrees_over_nested_child_executions` | engine | pending | pending |
| `lib/components/run-api-petri/tests/projection.rs:944` | `a_torn_tail_holds_the_view_and_reports_the_run_incomplete` | engine | pending | pending |
| `lib/components/run-api-petri/tests/projection.rs:1043` | `reordered_checkpoints_stream_once_across_retry_and_restart` | engine | pending | pending |
| `lib/components/run-api-petri/tests/projection.rs:1140` | `a_pass_over_a_live_run_costs_its_new_records_not_the_run` | engine | pending | pending |
| `lib/components/run-api-petri/tests/projection.rs:1190` | `a_restart_and_the_idle_period_drop_the_cache_and_one_full_replay_rebuilds_it` | engine | pending | pending |
| `lib/components/run-api-petri/tests/projection.rs:1371` | `an_expired_question_is_pending_while_the_gate_waits_and_closes_on_the_expiry` | engine | pending | pending |
| `lib/components/run-api-petri/tests/projection.rs:1450` | `a_pending_question_carries_its_choice_descriptions_previews_and_context` | engine | pending | pending |
| `lib/components/run-api-petri/tests/projection.rs:1494` | `an_auto_approved_answer_closes_the_question_in_the_projection` | engine | pending | pending |
| `lib/components/run-api-petri/tests/projection.rs:1528` | `required_finalization_projects_only_the_committed_overall_result` | engine | pending | pending |

### `lib/components/run-api-petri/tests/prune.rs`

| Upstream file:line | Test name | Area | Class | Covering test |
|---|---|---|---|---|
| `lib/components/run-api-petri/tests/prune.rs:98` | `a_finished_runs_host_workspace_is_deleted_once_and_a_held_run_is_refused` | infrastructure | pending | pending |
| `lib/components/run-api-petri/tests/prune.rs:211` | `a_provider_petri_does_not_serve_is_refused_before_the_store_is_opened` | infrastructure | pending | pending |

### `lib/components/run-api-petri/tests/resume.rs`

| Upstream file:line | Test name | Area | Class | Covering test |
|---|---|---|---|---|
| `lib/components/run-api-petri/tests/resume.rs:33` | `a_resume_of_a_run_that_never_started_starts_it_again` | engine | pending | pending |
| `lib/components/run-api-petri/tests/resume.rs:69` | `a_failed_store_write_interrupts_the_run_and_a_resume_finishes_it` | engine | pending | pending |
| `lib/components/run-api-petri/tests/resume.rs:209` | `resume_uses_the_persisted_stall_budget_not_the_fallback_graph` | engine | pending | pending |
| `lib/components/run-api-petri/tests/resume.rs:214` | `resume_preserves_a_persisted_disabled_stall_budget` | engine | pending | pending |

### `lib/components/run-api-petri/tests/run_store.rs`

| Upstream file:line | Test name | Area | Class | Covering test |
|---|---|---|---|---|
| `lib/components/run-api-petri/tests/run_store.rs:57` | `the_store_passes_the_conformance_suite` | engine | pending | pending |
| `lib/components/run-api-petri/tests/run_store.rs:67` | `an_operator_release_makes_the_old_owner_stale` | engine | pending | pending |
| `lib/components/run-api-petri/tests/run_store.rs:80` | `two_owners_cannot_both_hold_the_lease` | engine | pending | pending |
| `lib/components/run-api-petri/tests/run_store.rs:197` | `a_crash_between_appends_leaves_a_readable_prefix` | engine | pending | pending |
| `lib/components/run-api-petri/tests/run_store.rs:204` | `a_crash_between_appends_leaves_a_readable_prefix_in_a_sqlite_file` | engine | pending | pending |
| `lib/components/run-api-petri/tests/run_store.rs:215` | `one_owner_wins_a_contested_lease` | engine | pending | pending |
| `lib/components/run-api-petri/tests/run_store.rs:245` | `racing_appends_store_each_seq_once` | engine | pending | pending |
| `lib/components/run-api-petri/tests/run_store.rs:287` | `a_deletion_leaves_none_of_a_racing_writers_records` | engine | pending | pending |
| `lib/components/run-api-petri/tests/run_store.rs:331` | `a_nul_in_a_record_round_trips_and_in_an_owner_is_refused` | engine | pending | pending |
| `lib/components/run-api-petri/tests/run_store.rs:360` | `blobs_interoperate_with_the_blob_store` | engine | pending | pending |

### `lib/components/run-api-petri/tests/runs.rs`

| Upstream file:line | Test name | Area | Class | Covering test |
|---|---|---|---|---|
| `lib/components/run-api-petri/tests/runs.rs:102` | `the_hello_bundle_runs_in_memory_on_the_stub_registry` | engine | pending | pending |
| `lib/components/run-api-petri/tests/runs.rs:134` | `a_command_workflow_runs_on_the_host_sandbox` | engine | pending | pending |

### `lib/components/run-api-petri/tests/secrets.rs`

| Upstream file:line | Test name | Area | Class | Covering test |
|---|---|---|---|---|
| `lib/components/run-api-petri/tests/secrets.rs:50` | `a_secret_reaches_the_command_and_is_masked_in_every_record` | infrastructure | pending | pending |
| `lib/components/run-api-petri/tests/secrets.rs:104` | `a_secret_nobody_provides_fails_the_command` | infrastructure | pending | pending |

### `lib/components/run-api-petri/tests/skills.rs`

| Upstream file:line | Test name | Area | Class | Covering test |
|---|---|---|---|---|
| `lib/components/run-api-petri/tests/skills.rs:120` | `authored_skill_commands_preserve_workflow_context_and_output_requirements` | infrastructure | pending | pending |
| `lib/components/run-api-petri/tests/skills.rs:156` | `absent_native_prompt_segments_do_not_emit_empty_model_text_blocks` | infrastructure | pending | pending |

### `lib/components/run-api-petri/tests/stage_files.rs`

| Upstream file:line | Test name | Area | Class | Covering test |
|---|---|---|---|---|
| `lib/components/run-api-petri/tests/stage_files.rs:23` | `compact_successor_receives_tracked_native_files` | infrastructure | pending | pending |

### `lib/components/run-api-petri/tests/stall.rs`

| Upstream file:line | Test name | Area | Class | Covering test |
|---|---|---|---|---|
| `lib/components/run-api-petri/tests/stall.rs:137` | `quiet_command_exhausts_the_admitted_stall_budget` | engine | pending | pending |
| `lib/components/run-api-petri/tests/stall.rs:142` | `zero_disables_the_watchdog` | engine | pending | pending |
| `lib/components/run-api-petri/tests/stall.rs:147` | `command_output_refreshes_the_budget` | engine | pending | pending |
| `lib/components/run-api-petri/tests/stall.rs:169` | `one_active_child_keeps_the_whole_parallel_run_alive` | engine | pending | pending |
| `lib/components/run-api-petri/tests/stall.rs:180` | `quiet_parallel_children_stall` | engine | pending | pending |
| `lib/components/run-api-petri/tests/stall.rs:191` | `a_quiet_in_flight_one_shot_prompt_can_stall` | engine | pending | pending |
| `lib/components/run-api-petri/tests/stall.rs:201` | `resume_before_root_declaration_uses_the_fallback_policy` | engine | pending | pending |
| `lib/components/run-api-petri/tests/stall.rs:232` | `explicit_cancellation_keeps_its_reason_and_stops_the_monitor` | engine | pending | pending |
| `lib/components/run-api-petri/tests/stall.rs:252` | `pause_parks_the_clock_and_unpause_gets_a_full_budget` | engine | pending | pending |
| `lib/components/run-api-petri/tests/stall.rs:290` | `pending_question_parks_the_clock_and_answer_gets_a_full_budget` | engine | pending | pending |
| `lib/components/run-api-petri/tests/stall.rs:323` | `streaming_model_activity_in_child_branches_refreshes_the_budget` | engine | pending | pending |
| `lib/components/run-api-petri/tests/stall.rs:337` | `a_dropped_paused_execution_stops_its_monitor_and_resumes_parked` | engine | pending | pending |

### `lib/components/run-api-workflow/src/error.rs`

| Upstream file:line | Test name | Area | Class | Covering test |
|---|---|---|---|---|
| `lib/components/run-api-workflow/src/error.rs:118` | `parse_error_display` | engine | pending | pending |
| `lib/components/run-api-workflow/src/error.rs:124` | `validation_error_display` | engine | pending | pending |
| `lib/components/run-api-workflow/src/error.rs:130` | `validation_failed_display` | engine | pending | pending |
| `lib/components/run-api-workflow/src/error.rs:147` | `engine_error_display` | engine | pending | pending |
| `lib/components/run-api-workflow/src/error.rs:153` | `engine_error_with_source_preserves_cause_chain` | engine | pending | pending |
| `lib/components/run-api-workflow/src/error.rs:175` | `io_error_display` | engine | pending | pending |
| `lib/components/run-api-workflow/src/error.rs:181` | `io_error_from_std` | engine | pending | pending |
| `lib/components/run-api-workflow/src/error.rs:189` | `result_type_alias_works` | engine | pending | pending |
| `lib/components/run-api-workflow/src/error.rs:198` | `cancelled_error_display` | engine | pending | pending |
| `lib/components/run-api-workflow/src/error.rs:204` | `error_clone_preserves_display_for_all_variants` | engine | pending | pending |

### `lib/components/run-api-workflow/src/operations/create.rs`

| Upstream file:line | Test name | Area | Class | Covering test |
|---|---|---|---|---|
| `lib/components/run-api-workflow/src/operations/create.rs:492` | `the_admitted_goal_becomes_the_inline_run_goal` | lifecycle | pending | pending |
| `lib/components/run-api-workflow/src/operations/create.rs:515` | `the_settings_goal_wins_over_the_admitted_goal_and_a_file_goal_is_read` | lifecycle | pending | pending |
| `lib/components/run-api-workflow/src/operations/create.rs:548` | `a_workflow_without_a_goal_keeps_none_and_a_disabled_pull_request_is_dropped` | lifecycle | pending | pending |
| `lib/components/run-api-workflow/src/operations/create.rs:561` | `persisting_records_the_spec_with_the_graph_and_its_source_then_submits` | lifecycle | pending | pending |
| `lib/components/run-api-workflow/src/operations/create.rs:615` | `an_explicit_title_and_the_target_shape_the_recorded_spec` | lifecycle | pending | pending |

### `lib/components/run-api-workflow/src/operations/fork.rs`

| Upstream file:line | Test name | Area | Class | Covering test |
|---|---|---|---|---|
| `lib/components/run-api-workflow/src/operations/fork.rs:213` | `the_record_carries_the_source_spec_under_the_new_id_and_names_the_source` | lifecycle | pending | pending |
| `lib/components/run-api-workflow/src/operations/fork.rs:242` | `a_target_needs_a_commit` | lifecycle | pending | pending |
| `lib/components/run-api-workflow/src/operations/fork.rs:253` | `a_rewind_or_retry_needs_a_terminal_source` | lifecycle | pending | pending |

### `lib/components/run-api-workflow/src/operations/timeline.rs`

| Upstream file:line | Test name | Area | Class | Covering test |
|---|---|---|---|---|
| `lib/components/run-api-workflow/src/operations/timeline.rs:255` | `a_target_parses_as_an_ordinal_a_node_or_a_visit` | lifecycle | pending | pending |
| `lib/components/run-api-workflow/src/operations/timeline.rs:270` | `the_timeline_orders_checkpoints_and_labels_them` | lifecycle | pending | pending |
| `lib/components/run-api-workflow/src/operations/timeline.rs:292` | `a_target_resolves_to_its_entry` | lifecycle | pending | pending |
| `lib/components/run-api-workflow/src/operations/timeline.rs:324` | `an_empty_timeline_has_no_latest` | lifecycle | pending | pending |
