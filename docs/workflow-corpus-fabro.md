# Fabro workflow test corpus

Inventory of every Rust test in the Fabro workflow engine, graph parser and validator.

- Upstream: `fabro-sh/fabro`, revision `a5cf0f89c61b81b16d0ccb812c5a8d982ca1e3c8`
- Total tests in scope: **224** (each is a `#[test]` or `#[tokio::test]` function).
- Search command: `grep -rE '#\[(tokio::)?test' --include=*.rs lib/components/fabro-petri lib/components/fabro-dot lib/components/fabro-workflow/src/operations lib/components/fabro-workflow/src/error.rs | wc -l` gives 224.

## Directories included and why

| Directory | Tests | Why |
|---|---|---|
| `lib/components/fabro-dot` | 14 | The DOT graph parser, with the parse error tests that carry positions. |
| `lib/components/fabro-petri` | 188 | The Petri-net workflow engine: execution, hooks, checkpoints, projection, stall handling and the validator (`src/check.rs`, `tests/check.rs`). All of the crate is in scope. |
| `lib/components/fabro-workflow/src/error.rs` | 10 | Workflow engine error types. |
| `lib/components/fabro-workflow/src/operations` | 12 | Workflow lifecycle operations: create, fork and timeline. |

Excluded from `lib/components/fabro-workflow/src`: `pull_request.rs` (38), `git.rs` (9), `sandbox_git.rs` (6), `run_tools.rs` (2), `run_lookup.rs` (1), `web_search.rs` (1). These are pull-request, git, search and lookup infrastructure, not engine, parser or validator code. `lib/components/fabro-workflow-version` (27) is also excluded as version bookkeeping.


## `lib/components/fabro-dot/src/graphviz.rs`

| Upstream file:line | Test name | Behaviour | Class | Covering test |
|---|---|---|---|---|
| `lib/components/fabro-dot/src/graphviz.rs:190` | `quotes_dotted_attribute_keys` | Quotes dotted attribute keys. | pending | pending |
| `lib/components/fabro-dot/src/graphviz.rs:201` | `quotes_known_fabro_dotted_attribute_keys` | Quotes known fabro dotted attribute keys. | pending | pending |
| `lib/components/fabro-dot/src/graphviz.rs:216` | `preserves_subgraphs_defaults_and_bare_graph_attributes` | Preserves subgraphs defaults and bare graph attributes. | pending | pending |
| `lib/components/fabro-dot/src/graphviz.rs:235` | `quotes_ids_that_collide_with_keywords_or_need_escaping` | Quotes ids that collide with keywords or need escaping. | pending | pending |
| `lib/components/fabro-dot/src/graphviz.rs:248` | `source_outside_the_subset_passes_through_unchanged` | Source outside the subset passes through unchanged. | pending | pending |

## `lib/components/fabro-dot/src/tests.rs`

| Upstream file:line | Test name | Behaviour | Class | Covering test |
|---|---|---|---|---|
| `lib/components/fabro-dot/src/tests.rs:46` | `reads_the_shape_with_defaults_applied_and_chains_expanded` | Reads the shape with defaults applied and chains expanded. | pending | pending |
| `lib/components/fabro-dot/src/tests.rs:74` | `parse_errors_carry_petri_code_and_position` | Parse errors carry petri code and position. | pending | pending |
| `lib/components/fabro-dot/src/tests.rs:90` | `visits_every_reference_kind_once_in_declaration_order` | Visits every reference kind once in declaration order. | pending | pending |
| `lib/components/fabro-dot/src/tests.rs:114` | `references_carry_the_attribute_position` | References carry the attribute position. | pending | pending |
| `lib/components/fabro-dot/src/tests.rs:124` | `node_defaults_reach_every_node_declared_under_them` | Node defaults reach every node declared under them. | pending | pending |
| `lib/components/fabro-dot/src/tests.rs:148` | `imported_graphs_do_not_emit_model_stylesheet` | Imported graphs do not emit model stylesheet. | pending | pending |
| `lib/components/fabro-dot/src/tests.rs:162` | `empty_goal_and_non_string_attributes_are_not_references` | Empty goal and non string attributes are not references. | pending | pending |
| `lib/components/fabro-dot/src/tests.rs:174` | `rejects_template_syntax_in_references_before_visiting` | Rejects template syntax in references before visiting. | pending | pending |
| `lib/components/fabro-dot/src/tests.rs:232` | `checked_in_workflows_keep_their_shape_and_references` | Checked in workflows keep their shape and references. | pending | pending |

## `lib/components/fabro-petri/src/blobs.rs`

| Upstream file:line | Test name | Behaviour | Class | Covering test |
|---|---|---|---|---|
| `lib/components/fabro-petri/src/blobs.rs:160` | `a_value_round_trips_through_the_table_under_fabros_reference` | A value round trips through the table under fabros reference. | pending | pending |
| `lib/components/fabro-petri/src/blobs.rs:175` | `an_unknown_digest_and_a_malformed_one_are_absent` | An unknown digest and a malformed one are absent. | pending | pending |

## `lib/components/fabro-petri/src/checkpoint.rs`

| Upstream file:line | Test name | Behaviour | Class | Covering test |
|---|---|---|---|---|
| `lib/components/fabro-petri/src/checkpoint.rs:1034` | `a_key_round_trips_through_its_ref_and_its_operation` | A key round trips through its ref and its operation. | pending | pending |
| `lib/components/fabro-petri/src/checkpoint.rs:1055` | `the_message_carries_the_identity_as_trailers_last` | The message carries the identity as trailers last. | pending | pending |
| `lib/components/fabro-petri/src/checkpoint.rs:1069` | `a_commit_is_found_reused_and_reset_in_the_existing_workspace` | A commit is found reused and reset in the existing workspace. | pending | pending |
| `lib/components/fabro-petri/src/checkpoint.rs:1186` | `an_unusable_repository_fails_the_commit` | An unusable repository fails the commit. | pending | pending |
| `lib/components/fabro-petri/src/checkpoint.rs:1214` | `a_second_commit_diffs_from_its_parent_and_a_branch_from_its_base` | A second commit diffs from its parent and a branch from its base. | pending | pending |
| `lib/components/fabro-petri/src/checkpoint.rs:1326` | `numstat_lines_add_up_and_binary_files_count_as_changed` | Numstat lines add up and binary files count as changed. | pending | pending |
| `lib/components/fabro-petri/src/checkpoint.rs:1339` | `detail_keeps_the_tail_of_long_output` | Detail keeps the tail of long output. | pending | pending |

## `lib/components/fabro-petri/src/controls.rs`

| Upstream file:line | Test name | Behaviour | Class | Covering test |
|---|---|---|---|---|
| `lib/components/fabro-petri/src/controls.rs:390` | `a_steer_with_no_live_agent_is_refused_with_the_legacy_reason` | A steer with no live agent is refused with the legacy reason. | pending | pending |
| `lib/components/fabro-petri/src/controls.rs:403` | `a_steer_to_a_named_stage_that_is_not_running_is_refused` | A steer to a named stage that is not running is refused. | pending | pending |
| `lib/components/fabro-petri/src/controls.rs:420` | `an_interrupt_resolves_its_stage_the_way_a_steer_does` | An interrupt resolves its stage the way a steer does. | pending | pending |
| `lib/components/fabro-petri/src/controls.rs:445` | `a_refusal_has_a_code_when_its_reason_has_one` | A refusal has a code when its reason has one. | pending | pending |
| `lib/components/fabro-petri/src/controls.rs:463` | `a_stage_label_names_its_node_visit_and_execution` | A stage label names its node visit and execution. | pending | pending |
| `lib/components/fabro-petri/src/controls.rs:474` | `a_pause_holds_before_the_run_is_wired` | A pause holds before the run is wired. | pending | pending |

## `lib/components/fabro-petri/src/engine.rs`

| Upstream file:line | Test name | Behaviour | Class | Covering test |
|---|---|---|---|---|
| `lib/components/fabro-petri/src/engine.rs:671` | `a_failed_publication_concludes_publish_failed` | A failed publication concludes publish failed. | pending | pending |
| `lib/components/fabro-petri/src/engine.rs:682` | `a_whole_successful_record_concludes_succeeded` | A whole successful record concludes succeeded. | pending | pending |
| `lib/components/fabro-petri/src/engine.rs:690` | `a_cancelled_record_concludes_cancelled` | A cancelled record concludes cancelled. | pending | pending |
| `lib/components/fabro-petri/src/engine.rs:701` | `a_failed_record_carries_the_root_failure_and_the_incomplete_reasons` | A failed record carries the root failure and the incomplete reasons. | pending | pending |
| `lib/components/fabro-petri/src/engine.rs:717` | `a_host_error_concludes_with_its_chain` | A host error concludes with its chain. | pending | pending |
| `lib/components/fabro-petri/src/engine.rs:726` | `a_failed_store_concludes_interrupted` | A failed store concludes interrupted. | pending | pending |

## `lib/components/fabro-petri/src/git_identity.rs`

| Upstream file:line | Test name | Behaviour | Class | Covering test |
|---|---|---|---|---|
| `lib/components/fabro-petri/src/git_identity.rs:73` | `identity_reaches_processes_and_containers_and_replaces_conflicts` | Identity reaches processes and containers and replaces conflicts. | pending | pending |

## `lib/components/fabro-petri/src/hooks.rs`

| Upstream file:line | Test name | Behaviour | Class | Covering test |
|---|---|---|---|---|
| `lib/components/fabro-petri/src/hooks.rs:1931` | `artifact_failures_preserve_sources_and_retry_without_false_ledger_entries` | Artifact failures preserve sources and retry without false ledger entries. | pending | pending |
| `lib/components/fabro-petri/src/hooks.rs:2000` | `artifact_legacy_resume_preserves_sources_and_new_run_isolation` | Artifact legacy resume preserves sources and new run isolation. | pending | pending |
| `lib/components/fabro-petri/src/hooks.rs:2074` | `concurrent_captures_of_one_file_upload_and_record_it_once` | Concurrent captures of one file upload and record it once. | pending | pending |
| `lib/components/fabro-petri/src/hooks.rs:2103` | `a_committed_append_whose_response_was_lost_is_recorded_once` | A committed append whose response was lost is recorded once. | pending | pending |
| `lib/components/fabro-petri/src/hooks.rs:2140` | `artifact_size_notices_survive_restart_and_deduplicate_parallel_stages` | Artifact size notices survive restart and deduplicate parallel stages. | pending | pending |
| `lib/components/fabro-petri/src/hooks.rs:2206` | `artifact_size_notice_append_failures_are_retryable_without_duplicates` | Artifact size notice append failures are retryable without duplicates. | pending | pending |
| `lib/components/fabro-petri/src/hooks.rs:2251` | `artifact_selection_preserves_the_inclusive_file_limit_and_total_budget` | Artifact selection preserves the inclusive file limit and total budget. | pending | pending |
| `lib/components/fabro-petri/src/hooks.rs:2281` | `the_selection_keeps_the_smallest_files_within_the_budgets` | The selection keeps the smallest files within the budgets. | pending | pending |

## `lib/components/fabro-petri/src/host_processes.rs`

| Upstream file:line | Test name | Behaviour | Class | Covering test |
|---|---|---|---|---|
| `lib/components/fabro-petri/src/host_processes.rs:163` | `host_hooks_and_stdio_servers_are_named_once_each` | Host hooks and stdio servers are named once each. | pending | pending |
| `lib/components/fabro-petri/src/host_processes.rs:221` | `a_stdio_server_reached_only_through_a_child_workflow_is_named` | A stdio server reached only through a child workflow is named. | pending | pending |
| `lib/components/fabro-petri/src/host_processes.rs:269` | `a_node_whose_hooks_do_not_read_is_refused` | A node whose hooks do not read is refused. | pending | pending |

## `lib/components/fabro-petri/src/http_store.rs`

| Upstream file:line | Test name | Behaviour | Class | Covering test |
|---|---|---|---|---|
| `lib/components/fabro-petri/src/http_store.rs:577` | `the_server_codes_map_back_to_the_store_errors` | The server codes map back to the store errors. | pending | pending |
| `lib/components/fabro-petri/src/http_store.rs:632` | `a_reply_is_lost_only_without_an_api_failure` | A reply is lost only without an api failure. | pending | pending |
| `lib/components/fabro-petri/src/http_store.rs:638` | `a_key_over_the_api_is_a_fabro_run_id` | A key over the api is a fabro run id. | pending | pending |

## `lib/components/fabro-petri/src/interview.rs`

| Upstream file:line | Test name | Behaviour | Class | Covering test |
|---|---|---|---|---|
| `lib/components/fabro-petri/src/interview.rs:728` | `yes_and_no_name_the_gates_choices_by_key` | Yes and no name the gates choices by key. | pending | pending |
| `lib/components/fabro-petri/src/interview.rs:766` | `selections_text_and_refusals_map_to_petris_shapes` | Selections text and refusals map to petris shapes. | pending | pending |
| `lib/components/fabro-petri/src/interview.rs:801` | `the_question_type_is_the_gates_else_the_shapes` | The question type is the gates else the shapes. | pending | pending |
| `lib/components/fabro-petri/src/interview.rs:812` | `a_sensitive_text_answer_is_described_masked` | A sensitive text answer is described masked. | pending | pending |

## `lib/components/fabro-petri/src/projection/coordinator.rs`

| Upstream file:line | Test name | Behaviour | Class | Covering test |
|---|---|---|---|---|
| `lib/components/fabro-petri/src/projection/coordinator.rs:290` | `a_branch_slot_names_the_fork_firing_and_the_index` | A branch slot names the fork firing and the index. | pending | pending |

## `lib/components/fabro-petri/src/projection/engine.rs`

| Upstream file:line | Test name | Behaviour | Class | Covering test |
|---|---|---|---|---|
| `lib/components/fabro-petri/src/projection/engine.rs:564` | `a_finished_agent_keeps_its_descendants_usage` | A finished agent keeps its descendants usage. | pending | pending |
| `lib/components/fabro-petri/src/projection/engine.rs:599` | `a_finished_agent_splits_its_usage_by_each_sessions_model` | A finished agent splits its usage by each sessions model. | pending | pending |
| `lib/components/fabro-petri/src/projection/engine.rs:629` | `the_roots_usage_goes_under_the_routes_petri_reports` | The roots usage goes under the routes petri reports. | pending | pending |
| `lib/components/fabro-petri/src/projection/engine.rs:656` | `a_finished_agent_without_subagents_keeps_its_own_usage` | A finished agent without subagents keeps its own usage. | pending | pending |
| `lib/components/fabro-petri/src/projection/engine.rs:674` | `applying_the_same_metrics_again_does_not_double_count` | Applying the same metrics again does not double count. | pending | pending |
| `lib/components/fabro-petri/src/projection/engine.rs:700` | `a_prompt_stage_keeps_its_usage_without_model_rows` | A prompt stage keeps its usage without model rows. | pending | pending |
| `lib/components/fabro-petri/src/projection/engine.rs:717` | `a_partial_success_reports_the_failure_it_came_from` | A partial success reports the failure it came from. | pending | pending |

## `lib/components/fabro-petri/src/projection/mod.rs`

| Upstream file:line | Test name | Behaviour | Class | Covering test |
|---|---|---|---|---|
| `lib/components/fabro-petri/src/projection/mod.rs:450` | `a_finish_record_names_the_status_the_view_ends_the_run_on` | A finish record names the status the view ends the run on. | pending | pending |
| `lib/components/fabro-petri/src/projection/mod.rs:511` | `a_taken_label_is_made_unique_by_the_execution` | A taken label is made unique by the execution. | pending | pending |
| `lib/components/fabro-petri/src/projection/mod.rs:552` | `a_firing_key_is_stored_as_execution_colon_firing` | A firing key is stored as execution colon firing. | pending | pending |

## `lib/components/fabro-petri/src/projection/model.rs`

| Upstream file:line | Test name | Behaviour | Class | Covering test |
|---|---|---|---|---|
| `lib/components/fabro-petri/src/projection/model.rs:35` | `a_model_selector_splits_into_provider_and_model` | A model selector splits into provider and model. | pending | pending |

## `lib/components/fabro-petri/src/projection/progress.rs`

| Upstream file:line | Test name | Behaviour | Class | Covering test |
|---|---|---|---|---|
| `lib/components/fabro-petri/src/projection/progress.rs:492` | `the_progress_kinds_are_petris` | The progress kinds are petris. | pending | pending |
| `lib/components/fabro-petri/src/projection/progress.rs:532` | `a_fallback_plan_route_keeps_its_controls` | A fallback plan route keeps its controls. | pending | pending |
| `lib/components/fabro-petri/src/projection/progress.rs:555` | `an_offered_tool_maps_to_its_summary` | An offered tool maps to its summary. | pending | pending |

## `lib/components/fabro-petri/src/projector/order.rs`

| Upstream file:line | Test name | Behaviour | Class | Covering test |
|---|---|---|---|---|
| `lib/components/fabro-petri/src/projector/order.rs:258` | `a_positioned_record_follows_its_firings_finish_whatever_its_clock_says` | A positioned record follows its firings finish whatever its clock says. | pending | pending |
| `lib/components/fabro-petri/src/projector/order.rs:283` | `a_positioned_record_precedes_later_firings_and_an_unpositioned_one_keeps_its_clock` | A positioned record precedes later firings and an unpositioned one keeps its clock. | pending | pending |
| `lib/components/fabro-petri/src/projector/order.rs:310` | `the_platform_cursor_tracks_the_consumed_prefix_in_firing_order` | The platform cursor tracks the consumed prefix in firing order. | pending | pending |
| `lib/components/fabro-petri/src/projector/order.rs:340` | `a_positioned_record_is_held_until_its_firings_finish_is_in_the_stream` | A positioned record is held until its firings finish is in the stream. | pending | pending |

## `lib/components/fabro-petri/src/providers.rs`

| Upstream file:line | Test name | Behaviour | Class | Covering test |
|---|---|---|---|---|
| `lib/components/fabro-petri/src/providers.rs:294` | `docker_fingerprint_keeps_the_plugin_namespace_for_unset_and_configured_hosts` | Docker fingerprint keeps the plugin namespace for unset and configured hosts. | pending | pending |
| `lib/components/fabro-petri/src/providers.rs:313` | `daytona_fingerprint_keeps_the_plugin_seed` | Daytona fingerprint keeps the plugin seed. | pending | pending |
| `lib/components/fabro-petri/src/providers.rs:330` | `daytona_configuration_ignores_the_url_alias_and_keeps_the_http_client` | Daytona configuration ignores the url alias and keeps the http client. | pending | pending |
| `lib/components/fabro-petri/src/providers.rs:340` | `provider_configuration_keeps_the_key_but_never_prints_it` | Provider configuration keeps the key but never prints it. | pending | pending |

## `lib/components/fabro-petri/src/run_graph.rs`

| Upstream file:line | Test name | Behaviour | Class | Covering test |
|---|---|---|---|---|
| `lib/components/fabro-petri/src/run_graph.rs:161` | `a_linear_workflow_keeps_its_name_goal_stages_and_edges` | A linear workflow keeps its name goal stages and edges. | pending | pending |
| `lib/components/fabro-petri/src/run_graph.rs:202` | `lowering_artifacts_are_left_out_and_branch_targets_keep_their_kind` | Lowering artifacts are left out and branch targets keep their kind. | pending | pending |

## `lib/components/fabro-petri/src/run_store.rs`

| Upstream file:line | Test name | Behaviour | Class | Covering test |
|---|---|---|---|---|
| `lib/components/fabro-petri/src/run_store.rs:649` | `log_ids_round_trip_through_their_text` | Log ids round trip through their text. | pending | pending |

## `lib/components/fabro-petri/src/secrets.rs`

| Upstream file:line | Test name | Behaviour | Class | Covering test |
|---|---|---|---|---|
| `lib/components/fabro-petri/src/secrets.rs:112` | `a_token_entry_resolves_and_is_masked_afterwards` | A token entry resolves and is masked afterwards. | pending | pending |
| `lib/components/fabro-petri/src/secrets.rs:125` | `a_non_token_entry_and_an_unknown_name_are_unknown` | A non token entry and an unknown name are unknown. | pending | pending |
| `lib/components/fabro-petri/src/secrets.rs:138` | `a_dynamic_secret_registers_once_and_masks_at_once` | A dynamic secret registers once and masks at once. | pending | pending |
| `lib/components/fabro-petri/src/secrets.rs:162` | `a_shared_provider_delegates` | A shared provider delegates. | pending | pending |

## `lib/components/fabro-petri/src/source.rs`

| Upstream file:line | Test name | Behaviour | Class | Covering test |
|---|---|---|---|---|
| `lib/components/fabro-petri/src/source.rs:226` | `a_commit_wins_over_a_tag_and_a_tag_over_the_branch` | A commit wins over a tag and a tag over the branch. | pending | pending |
| `lib/components/fabro-petri/src/source.rs:248` | `a_disabled_clone_checks_nothing_out_and_depth_zero_is_full_history` | A disabled clone checks nothing out and depth zero is full history. | pending | pending |
| `lib/components/fabro-petri/src/source.rs:261` | `the_credential_is_scoped_to_the_origin_and_never_printed` | The credential is scoped to the origin and never printed. | pending | pending |

## `lib/components/fabro-petri/src/stage_credentials.rs`

| Upstream file:line | Test name | Behaviour | Class | Covering test |
|---|---|---|---|---|
| `lib/components/fabro-petri/src/stage_credentials.rs:480` | `default_origin_access_does_not_request_an_api_token` | Default origin access does not request an api token. | pending | pending |
| `lib/components/fabro-petri/src/stage_credentials.rs:515` | `a_running_process_reads_renewed_git_credentials_and_release_cleans_up` | A running process reads renewed git credentials and release cleans up. | pending | pending |
| `lib/components/fabro-petri/src/stage_credentials.rs:589` | `a_container_gets_the_managed_token_but_no_store_configuration` | A container gets the managed token but no store configuration. | pending | pending |
| `lib/components/fabro-petri/src/stage_credentials.rs:641` | `declared_api_tokens_reach_processes_and_replace_explicit_values` | Declared api tokens reach processes and replace explicit values. | pending | pending |

## `lib/components/fabro-petri/tests/agent_usage.rs`

| Upstream file:line | Test name | Behaviour | Class | Covering test |
|---|---|---|---|---|
| `lib/components/fabro-petri/tests/agent_usage.rs:130` | `a_fallback_mid_prompt_keeps_each_routes_usage_under_its_model` | A fallback mid prompt keeps each routes usage under its model. | pending | pending |

## `lib/components/fabro-petri/tests/blobs.rs`

| Upstream file:line | Test name | Behaviour | Class | Covering test |
|---|---|---|---|---|
| `lib/components/fabro-petri/tests/blobs.rs:39` | `a_large_output_round_trips_through_the_blob_table` | A large output round trips through the blob table. | pending | pending |

## `lib/components/fabro-petri/tests/check.rs`

| Upstream file:line | Test name | Behaviour | Class | Covering test |
|---|---|---|---|---|
| `lib/components/fabro-petri/tests/check.rs:99` | `the_hello_bundle_is_admitted_and_round_trips_through_the_blob_store` | The hello bundle is admitted and round trips through the blob store. | pending | pending |
| `lib/components/fabro-petri/tests/check.rs:133` | `a_launch_binds_the_repository_and_the_model_default` | A launch binds the repository and the model default. | pending | pending |
| `lib/components/fabro-petri/tests/check.rs:169` | `a_version_that_names_the_petri_engine_is_admitted` | A version that names the petri engine is admitted. | pending | pending |
| `lib/components/fabro-petri/tests/check.rs:192` | `an_unknown_workflow_key_is_refused_and_named_in_workflow_toml` | An unknown workflow key is refused and named in workflow toml. | pending | pending |
| `lib/components/fabro-petri/tests/check.rs:216` | `the_project_settings_are_read_from_the_map` | The project settings are read from the map. | pending | pending |
| `lib/components/fabro-petri/tests/check.rs:240` | `a_missing_entrypoint_is_an_error` | A missing entrypoint is an error. | pending | pending |
| `lib/components/fabro-petri/tests/check.rs:257` | `an_unknown_attribute_is_refused_with_petris_code` | An unknown attribute is refused with petris code. | pending | pending |
| `lib/components/fabro-petri/tests/check.rs:281` | `an_unknown_model_is_refused_at_admission_when_a_catalog_is_installed` | An unknown model is refused at admission when a catalog is installed. | pending | pending |
| `lib/components/fabro-petri/tests/check.rs:302` | `a_known_model_is_pinned_at_admission` | A known model is pinned at admission. | pending | pending |
| `lib/components/fabro-petri/tests/check.rs:334` | `an_unknown_environment_is_refused_and_the_launch_selects_over_the_bundle` | An unknown environment is refused and the launch selects over the bundle. | pending | pending |
| `lib/components/fabro-petri/tests/check.rs:384` | `a_launch_goal_replaces_the_graphs_goal_on_the_admitted_graph_and_its_stages` | A launch goal replaces the graphs goal on the admitted graph and its stages. | pending | pending |
| `lib/components/fabro-petri/tests/check.rs:433` | `dry_run_admission_makes_nested_scopes_local_and_preserves_graph_digests` | Dry run admission makes nested scopes local and preserves graph digests. | pending | pending |
| `lib/components/fabro-petri/tests/check.rs:488` | `invalid_settings_are_rejected_by_the_embedded_frontend_in_every_layer` | Invalid settings are rejected by the embedded frontend in every layer. | pending | pending |

## `lib/components/fabro-petri/tests/daytona.rs`

| Upstream file:line | Test name | Behaviour | Class | Covering test |
|---|---|---|---|---|
| `lib/components/fabro-petri/tests/daytona.rs:21` | `daytona_runs_request_container_runner_snapshots` | Daytona runs request container runner snapshots. | pending | pending |
| `lib/components/fabro-petri/tests/daytona.rs:26` | `daytona_runs_forward_configured_resources_in_provider_units` | Daytona runs forward configured resources in provider units. | pending | pending |
| `lib/components/fabro-petri/tests/daytona.rs:41` | `daytona_accepts_an_explicit_disk_matching_the_provider_default` | Daytona accepts an explicit disk matching the provider default. | pending | pending |
| `lib/components/fabro-petri/tests/daytona.rs:55` | `daytona_decimal_memory_meets_the_runner_minimum_without_defaulting_disk` | Daytona decimal memory meets the runner minimum without defaulting disk. | pending | pending |
| `lib/components/fabro-petri/tests/daytona.rs:189` | `daytona_create_requests_enforce_block_and_preserve_allow_all` | Daytona create requests enforce block and preserve allow all. | pending | pending |

## `lib/components/fabro-petri/tests/git_identity.rs`

| Upstream file:line | Test name | Behaviour | Class | Covering test |
|---|---|---|---|---|
| `lib/components/fabro-petri/tests/git_identity.rs:185` | `configured_identity_reaches_commands_agents_and_checkpoints` | Configured identity reaches commands agents and checkpoints. | pending | pending |
| `lib/components/fabro-petri/tests/git_identity.rs:195` | `default_identity_reaches_commands_agents_and_checkpoints` | Default identity reaches commands agents and checkpoints. | pending | pending |
| `lib/components/fabro-petri/tests/git_identity.rs:200` | `partial_identity_reaches_commands_agents_and_checkpoints` | Partial identity reaches commands agents and checkpoints. | pending | pending |

## `lib/components/fabro-petri/tests/hooks.rs`

| Upstream file:line | Test name | Behaviour | Class | Covering test |
|---|---|---|---|---|
| `lib/components/fabro-petri/tests/hooks.rs:341` | `dry_runs_use_local_workspaces_and_checkpoint_without_sandbox_credentials` | Dry runs use local workspaces and checkpoint without sandbox credentials. | pending | pending |
| `lib/components/fabro-petri/tests/hooks.rs:399` | `every_finish_is_committed_and_recorded` | Every finish is committed and recorded. | pending | pending |
| `lib/components/fabro-petri/tests/hooks.rs:462` | `oversized_only_artifacts_warn_once_and_unmatched_or_disabled_capture_stays_quiet` | Oversized only artifacts warn once and unmatched or disabled capture stays quiet. | pending | pending |
| `lib/components/fabro-petri/tests/hooks.rs:507` | `artifacts_the_branch_and_the_diffs_are_recorded` | Artifacts the branch and the diffs are recorded. | pending | pending |
| `lib/components/fabro-petri/tests/hooks.rs:695` | `a_failed_stage_is_committed_and_its_route_sees_the_files` | A failed stage is committed and its route sees the files. | pending | pending |
| `lib/components/fabro-petri/tests/hooks.rs:736` | `a_failed_checkpoint_ends_the_run_with_no_route` | A failed checkpoint ends the run with no route. | pending | pending |
| `lib/components/fabro-petri/tests/hooks.rs:809` | `recovery_starts_an_unknown_run_and_resumes_a_finished_one` | Recovery starts an unknown run and resumes a finished one. | pending | pending |
| `lib/components/fabro-petri/tests/hooks.rs:838` | `a_run_hook_blocks_a_tool_effect_through_the_forwarded_service` | A run hook blocks a tool effect through the forwarded service. | pending | pending |
| `lib/components/fabro-petri/tests/hooks.rs:951` | `the_records_name_the_root_invocations_workspace` | The records name the root invocations workspace. | pending | pending |
| `lib/components/fabro-petri/tests/hooks.rs:985` | `parallel_branches_checkpoint_the_shared_workspace_in_turn` | Parallel branches checkpoint the shared workspace in turn. | pending | pending |
| `lib/components/fabro-petri/tests/hooks.rs:1051` | `a_docker_run_commits_inside_the_container_and_publishes_every_checkpoint` | A docker run commits inside the container and publishes every checkpoint. | pending | pending |
| `lib/components/fabro-petri/tests/hooks.rs:1064` | `a_daytona_run_commits_inside_the_sandbox_and_publishes_every_checkpoint` | A daytona run commits inside the sandbox and publishes every checkpoint. | pending | pending |
| `lib/components/fabro-petri/tests/hooks.rs:1158` | `a_git_source_is_checked_out_shallow_and_checkpoints_build_on_its_commit` | A git source is checked out shallow and checkpoints build on its commit. | pending | pending |
| `lib/components/fabro-petri/tests/hooks.rs:1213` | `a_prepared_workspace_is_left_as_it_is` | A prepared workspace is left as it is. | pending | pending |
| `lib/components/fabro-petri/tests/hooks.rs:1241` | `an_unavailable_revision_fails_the_checkout` | An unavailable revision fails the checkout. | pending | pending |
| `lib/components/fabro-petri/tests/hooks.rs:1337` | `a_successful_run_is_published_with_its_branch_head_and_patch` | A successful run is published with its branch head and patch. | pending | pending |
| `lib/components/fabro-petri/tests/hooks.rs:1368` | `a_failed_publication_fails_the_run` | A failed publication fails the run. | pending | pending |
| `lib/components/fabro-petri/tests/hooks.rs:1405` | `a_failed_run_is_not_published` | A failed run is not published. | pending | pending |
| `lib/components/fabro-petri/tests/hooks.rs:1416` | `a_run_whose_checkpoint_failed_is_not_published` | A run whose checkpoint failed is not published. | pending | pending |
| `lib/components/fabro-petri/tests/hooks.rs:1472` | `a_shallow_run_pushes_each_checkpoint_and_its_fork_fetches_from_the_origin` | A shallow run pushes each checkpoint and its fork fetches from the origin. | pending | pending |
| `lib/components/fabro-petri/tests/hooks.rs:1477` | `a_terminal_checkpoint_is_refused_before_creating_a_fork` | A terminal checkpoint is refused before creating a fork. | pending | pending |
| `lib/components/fabro-petri/tests/hooks.rs:1597` | `an_empty_host_workspace_is_initialized_and_checkpointed` | An empty host workspace is initialized and checkpointed. | pending | pending |
| `lib/components/fabro-petri/tests/hooks.rs:1617` | `ordinary_recovery_refuses_a_missing_workspace` | Ordinary recovery refuses a missing workspace. | pending | pending |
| `lib/components/fabro-petri/tests/hooks.rs:1673` | `a_run_diff_failure_cannot_silently_skip_publication` | A run diff failure cannot silently skip publication. | pending | pending |
| `lib/components/fabro-petri/tests/hooks.rs:1725` | `required_publication_blocks_the_terminal_result_and_cleanup` | Required publication blocks the terminal result and cleanup. | pending | pending |

## `lib/components/fabro-petri/tests/host_tools.rs`

| Upstream file:line | Test name | Behaviour | Class | Covering test |
|---|---|---|---|---|
| `lib/components/fabro-petri/tests/host_tools.rs:155` | `a_petri_stage_calls_a_run_tool_bound_to_the_run` | A petri stage calls a run tool bound to the run. | pending | pending |
| `lib/components/fabro-petri/tests/host_tools.rs:236` | `the_projection_lists_the_stages_tools_and_marks_the_one_called` | The projection lists the stages tools and marks the one called. | pending | pending |
| `lib/components/fabro-petri/tests/host_tools.rs:337` | `services_for_another_run_give_the_stage_no_run_tools` | Services for another run give the stage no run tools. | pending | pending |

## `lib/components/fabro-petri/tests/interview.rs`

| Upstream file:line | Test name | Behaviour | Class | Covering test |
|---|---|---|---|---|
| `lib/components/fabro-petri/tests/interview.rs:175` | `a_gate_answered_under_the_posted_id_routes_on_the_answer` | A gate answered under the posted id routes on the answer. | pending | pending |
| `lib/components/fabro-petri/tests/interview.rs:260` | `two_parallel_gates_each_bind_their_own_answer` | Two parallel gates each bind their own answer. | pending | pending |
| `lib/components/fabro-petri/tests/interview.rs:328` | `an_unanswered_question_expires_with_the_gates_default` | An unanswered question expires with the gates default. | pending | pending |
| `lib/components/fabro-petri/tests/interview.rs:375` | `an_auto_approved_run_answers_yes_at_once` | An auto approved run answers yes at once. | pending | pending |
| `lib/components/fabro-petri/tests/interview.rs:415` | `a_cancelled_run_interrupts_its_pending_question` | A cancelled run interrupts its pending question. | pending | pending |

## `lib/components/fabro-petri/tests/model.rs`

| Upstream file:line | Test name | Behaviour | Class | Covering test |
|---|---|---|---|---|
| `lib/components/fabro-petri/tests/model.rs:32` | `a_model_call_authenticates_through_the_vault_and_skills_read_the_home` | A model call authenticates through the vault and skills read the home. | pending | pending |
| `lib/components/fabro-petri/tests/model.rs:113` | `model_session_headers_follow_run_identity_on_start_and_resume` | Model session headers follow run identity on start and resume. | pending | pending |

## `lib/components/fabro-petri/tests/projection.rs`

| Upstream file:line | Test name | Behaviour | Class | Covering test |
|---|---|---|---|---|
| `lib/components/fabro-petri/tests/projection.rs:458` | `the_hello_bundle_projects_live_as_it_rebuilds` | The hello bundle projects live as it rebuilds. | pending | pending |
| `lib/components/fabro-petri/tests/projection.rs:484` | `a_large_output_projects_as_its_blob_reference` | A large output projects as its blob reference. | pending | pending |
| `lib/components/fabro-petri/tests/projection.rs:505` | `a_command_workflow_projects_live_as_it_rebuilds` | A command workflow projects live as it rebuilds. | pending | pending |
| `lib/components/fabro-petri/tests/projection.rs:531` | `a_parallel_workflow_projects_its_branches_as_child_executions` | A parallel workflow projects its branches as child executions. | pending | pending |
| `lib/components/fabro-petri/tests/projection.rs:567` | `dropped_wake_ups_are_caught_up_by_the_next_signal` | Dropped wake ups are caught up by the next signal. | pending | pending |
| `lib/components/fabro-petri/tests/projection.rs:591` | `the_startup_pass_catches_up_a_view_nobody_signalled` | The startup pass catches up a view nobody signalled. | pending | pending |
| `lib/components/fabro-petri/tests/projection.rs:609` | `deleting_a_projected_run_removes_its_summary_even_after_a_late_pass` | Deleting a projected run removes its summary even after a late pass. | pending | pending |
| `lib/components/fabro-petri/tests/projection.rs:647` | `concurrent_passes_over_one_run_commit_one_contiguous_stream` | Concurrent passes over one run commit one contiguous stream. | pending | pending |
| `lib/components/fabro-petri/tests/projection.rs:767` | `a_crash_between_the_record_commit_and_the_view_applies_only_the_suffix` | A crash between the record commit and the view applies only the suffix. | pending | pending |
| `lib/components/fabro-petri/tests/projection.rs:882` | `a_restarted_projector_agrees_over_nested_child_executions` | A restarted projector agrees over nested child executions. | pending | pending |
| `lib/components/fabro-petri/tests/projection.rs:944` | `a_torn_tail_holds_the_view_and_reports_the_run_incomplete` | A torn tail holds the view and reports the run incomplete. | pending | pending |
| `lib/components/fabro-petri/tests/projection.rs:1043` | `reordered_checkpoints_stream_once_across_retry_and_restart` | Reordered checkpoints stream once across retry and restart. | pending | pending |
| `lib/components/fabro-petri/tests/projection.rs:1140` | `a_pass_over_a_live_run_costs_its_new_records_not_the_run` | A pass over a live run costs its new records not the run. | pending | pending |
| `lib/components/fabro-petri/tests/projection.rs:1190` | `a_restart_and_the_idle_period_drop_the_cache_and_one_full_replay_rebuilds_it` | A restart and the idle period drop the cache and one full replay rebuilds it. | pending | pending |
| `lib/components/fabro-petri/tests/projection.rs:1371` | `an_expired_question_is_pending_while_the_gate_waits_and_closes_on_the_expiry` | An expired question is pending while the gate waits and closes on the expiry. | pending | pending |
| `lib/components/fabro-petri/tests/projection.rs:1450` | `a_pending_question_carries_its_choice_descriptions_previews_and_context` | A pending question carries its choice descriptions previews and context. | pending | pending |
| `lib/components/fabro-petri/tests/projection.rs:1494` | `an_auto_approved_answer_closes_the_question_in_the_projection` | An auto approved answer closes the question in the projection. | pending | pending |
| `lib/components/fabro-petri/tests/projection.rs:1528` | `required_finalization_projects_only_the_committed_overall_result` | Required finalization projects only the committed overall result. | pending | pending |

## `lib/components/fabro-petri/tests/prune.rs`

| Upstream file:line | Test name | Behaviour | Class | Covering test |
|---|---|---|---|---|
| `lib/components/fabro-petri/tests/prune.rs:98` | `a_finished_runs_host_workspace_is_deleted_once_and_a_held_run_is_refused` | A finished runs host workspace is deleted once and a held run is refused. | pending | pending |
| `lib/components/fabro-petri/tests/prune.rs:211` | `a_provider_petri_does_not_serve_is_refused_before_the_store_is_opened` | A provider petri does not serve is refused before the store is opened. | pending | pending |

## `lib/components/fabro-petri/tests/resume.rs`

| Upstream file:line | Test name | Behaviour | Class | Covering test |
|---|---|---|---|---|
| `lib/components/fabro-petri/tests/resume.rs:33` | `a_resume_of_a_run_that_never_started_starts_it_again` | A resume of a run that never started starts it again. | pending | pending |
| `lib/components/fabro-petri/tests/resume.rs:69` | `a_failed_store_write_interrupts_the_run_and_a_resume_finishes_it` | A failed store write interrupts the run and a resume finishes it. | pending | pending |
| `lib/components/fabro-petri/tests/resume.rs:209` | `resume_uses_the_persisted_stall_budget_not_the_fallback_graph` | Resume uses the persisted stall budget not the fallback graph. | pending | pending |
| `lib/components/fabro-petri/tests/resume.rs:214` | `resume_preserves_a_persisted_disabled_stall_budget` | Resume preserves a persisted disabled stall budget. | pending | pending |

## `lib/components/fabro-petri/tests/run_store.rs`

| Upstream file:line | Test name | Behaviour | Class | Covering test |
|---|---|---|---|---|
| `lib/components/fabro-petri/tests/run_store.rs:57` | `the_store_passes_the_conformance_suite` | The store passes the conformance suite. | pending | pending |
| `lib/components/fabro-petri/tests/run_store.rs:67` | `an_operator_release_makes_the_old_owner_stale` | An operator release makes the old owner stale. | pending | pending |
| `lib/components/fabro-petri/tests/run_store.rs:80` | `two_owners_cannot_both_hold_the_lease` | Two owners cannot both hold the lease. | pending | pending |
| `lib/components/fabro-petri/tests/run_store.rs:197` | `a_crash_between_appends_leaves_a_readable_prefix` | A crash between appends leaves a readable prefix. | pending | pending |
| `lib/components/fabro-petri/tests/run_store.rs:204` | `a_crash_between_appends_leaves_a_readable_prefix_in_a_sqlite_file` | A crash between appends leaves a readable prefix in a sqlite file. | pending | pending |
| `lib/components/fabro-petri/tests/run_store.rs:215` | `one_owner_wins_a_contested_lease` | One owner wins a contested lease. | pending | pending |
| `lib/components/fabro-petri/tests/run_store.rs:245` | `racing_appends_store_each_seq_once` | Racing appends store each seq once. | pending | pending |
| `lib/components/fabro-petri/tests/run_store.rs:287` | `a_deletion_leaves_none_of_a_racing_writers_records` | A deletion leaves none of a racing writers records. | pending | pending |
| `lib/components/fabro-petri/tests/run_store.rs:331` | `a_nul_in_a_record_round_trips_and_in_an_owner_is_refused` | A nul in a record round trips and in an owner is refused. | pending | pending |
| `lib/components/fabro-petri/tests/run_store.rs:360` | `blobs_interoperate_with_the_blob_store` | Blobs interoperate with the blob store. | pending | pending |

## `lib/components/fabro-petri/tests/runs.rs`

| Upstream file:line | Test name | Behaviour | Class | Covering test |
|---|---|---|---|---|
| `lib/components/fabro-petri/tests/runs.rs:102` | `the_hello_bundle_runs_in_memory_on_the_stub_registry` | The hello bundle runs in memory on the stub registry. | pending | pending |
| `lib/components/fabro-petri/tests/runs.rs:134` | `a_command_workflow_runs_on_the_host_sandbox` | A command workflow runs on the host sandbox. | pending | pending |

## `lib/components/fabro-petri/tests/secrets.rs`

| Upstream file:line | Test name | Behaviour | Class | Covering test |
|---|---|---|---|---|
| `lib/components/fabro-petri/tests/secrets.rs:50` | `a_secret_reaches_the_command_and_is_masked_in_every_record` | A secret reaches the command and is masked in every record. | pending | pending |
| `lib/components/fabro-petri/tests/secrets.rs:104` | `a_secret_nobody_provides_fails_the_command` | A secret nobody provides fails the command. | pending | pending |

## `lib/components/fabro-petri/tests/skills.rs`

| Upstream file:line | Test name | Behaviour | Class | Covering test |
|---|---|---|---|---|
| `lib/components/fabro-petri/tests/skills.rs:120` | `authored_skill_commands_preserve_workflow_context_and_output_requirements` | Authored skill commands preserve workflow context and output requirements. | pending | pending |
| `lib/components/fabro-petri/tests/skills.rs:156` | `absent_native_prompt_segments_do_not_emit_empty_model_text_blocks` | Absent native prompt segments do not emit empty model text blocks. | pending | pending |

## `lib/components/fabro-petri/tests/stage_files.rs`

| Upstream file:line | Test name | Behaviour | Class | Covering test |
|---|---|---|---|---|
| `lib/components/fabro-petri/tests/stage_files.rs:23` | `compact_successor_receives_tracked_native_files` | Compact successor receives tracked native files. | pending | pending |

## `lib/components/fabro-petri/tests/stall.rs`

| Upstream file:line | Test name | Behaviour | Class | Covering test |
|---|---|---|---|---|
| `lib/components/fabro-petri/tests/stall.rs:137` | `quiet_command_exhausts_the_admitted_stall_budget` | Quiet command exhausts the admitted stall budget. | pending | pending |
| `lib/components/fabro-petri/tests/stall.rs:142` | `zero_disables_the_watchdog` | Zero disables the watchdog. | pending | pending |
| `lib/components/fabro-petri/tests/stall.rs:147` | `command_output_refreshes_the_budget` | Command output refreshes the budget. | pending | pending |
| `lib/components/fabro-petri/tests/stall.rs:169` | `one_active_child_keeps_the_whole_parallel_run_alive` | One active child keeps the whole parallel run alive. | pending | pending |
| `lib/components/fabro-petri/tests/stall.rs:180` | `quiet_parallel_children_stall` | Quiet parallel children stall. | pending | pending |
| `lib/components/fabro-petri/tests/stall.rs:191` | `a_quiet_in_flight_one_shot_prompt_can_stall` | A quiet in flight one shot prompt can stall. | pending | pending |
| `lib/components/fabro-petri/tests/stall.rs:201` | `resume_before_root_declaration_uses_the_fallback_policy` | Resume before root declaration uses the fallback policy. | pending | pending |
| `lib/components/fabro-petri/tests/stall.rs:232` | `explicit_cancellation_keeps_its_reason_and_stops_the_monitor` | Explicit cancellation keeps its reason and stops the monitor. | pending | pending |
| `lib/components/fabro-petri/tests/stall.rs:252` | `pause_parks_the_clock_and_unpause_gets_a_full_budget` | Pause parks the clock and unpause gets a full budget. | pending | pending |
| `lib/components/fabro-petri/tests/stall.rs:290` | `pending_question_parks_the_clock_and_answer_gets_a_full_budget` | Pending question parks the clock and answer gets a full budget. | pending | pending |
| `lib/components/fabro-petri/tests/stall.rs:323` | `streaming_model_activity_in_child_branches_refreshes_the_budget` | Streaming model activity in child branches refreshes the budget. | pending | pending |
| `lib/components/fabro-petri/tests/stall.rs:337` | `a_dropped_paused_execution_stops_its_monitor_and_resumes_parked` | A dropped paused execution stops its monitor and resumes parked. | pending | pending |

## `lib/components/fabro-workflow/src/error.rs`

| Upstream file:line | Test name | Behaviour | Class | Covering test |
|---|---|---|---|---|
| `lib/components/fabro-workflow/src/error.rs:118` | `parse_error_display` | Parse error display. | pending | pending |
| `lib/components/fabro-workflow/src/error.rs:124` | `validation_error_display` | Validation error display. | pending | pending |
| `lib/components/fabro-workflow/src/error.rs:130` | `validation_failed_display` | Validation failed display. | pending | pending |
| `lib/components/fabro-workflow/src/error.rs:147` | `engine_error_display` | Engine error display. | pending | pending |
| `lib/components/fabro-workflow/src/error.rs:153` | `engine_error_with_source_preserves_cause_chain` | Engine error with source preserves cause chain. | pending | pending |
| `lib/components/fabro-workflow/src/error.rs:175` | `io_error_display` | Io error display. | pending | pending |
| `lib/components/fabro-workflow/src/error.rs:181` | `io_error_from_std` | Io error from std. | pending | pending |
| `lib/components/fabro-workflow/src/error.rs:189` | `result_type_alias_works` | Result type alias works. | pending | pending |
| `lib/components/fabro-workflow/src/error.rs:198` | `cancelled_error_display` | Cancelled error display. | pending | pending |
| `lib/components/fabro-workflow/src/error.rs:204` | `error_clone_preserves_display_for_all_variants` | Error clone preserves display for all variants. | pending | pending |

## `lib/components/fabro-workflow/src/operations/create.rs`

| Upstream file:line | Test name | Behaviour | Class | Covering test |
|---|---|---|---|---|
| `lib/components/fabro-workflow/src/operations/create.rs:492` | `the_admitted_goal_becomes_the_inline_run_goal` | The admitted goal becomes the inline run goal. | pending | pending |
| `lib/components/fabro-workflow/src/operations/create.rs:515` | `the_settings_goal_wins_over_the_admitted_goal_and_a_file_goal_is_read` | The settings goal wins over the admitted goal and a file goal is read. | pending | pending |
| `lib/components/fabro-workflow/src/operations/create.rs:548` | `a_workflow_without_a_goal_keeps_none_and_a_disabled_pull_request_is_dropped` | A workflow without a goal keeps none and a disabled pull request is dropped. | pending | pending |
| `lib/components/fabro-workflow/src/operations/create.rs:561` | `persisting_records_the_spec_with_the_graph_and_its_source_then_submits` | Persisting records the spec with the graph and its source then submits. | pending | pending |
| `lib/components/fabro-workflow/src/operations/create.rs:615` | `an_explicit_title_and_the_target_shape_the_recorded_spec` | An explicit title and the target shape the recorded spec. | pending | pending |

## `lib/components/fabro-workflow/src/operations/fork.rs`

| Upstream file:line | Test name | Behaviour | Class | Covering test |
|---|---|---|---|---|
| `lib/components/fabro-workflow/src/operations/fork.rs:213` | `the_record_carries_the_source_spec_under_the_new_id_and_names_the_source` | The record carries the source spec under the new id and names the source. | pending | pending |
| `lib/components/fabro-workflow/src/operations/fork.rs:242` | `a_target_needs_a_commit` | A target needs a commit. | pending | pending |
| `lib/components/fabro-workflow/src/operations/fork.rs:253` | `a_rewind_or_retry_needs_a_terminal_source` | A rewind or retry needs a terminal source. | pending | pending |

## `lib/components/fabro-workflow/src/operations/timeline.rs`

| Upstream file:line | Test name | Behaviour | Class | Covering test |
|---|---|---|---|---|
| `lib/components/fabro-workflow/src/operations/timeline.rs:255` | `a_target_parses_as_an_ordinal_a_node_or_a_visit` | A target parses as an ordinal a node or a visit. | pending | pending |
| `lib/components/fabro-workflow/src/operations/timeline.rs:270` | `the_timeline_orders_checkpoints_and_labels_them` | The timeline orders checkpoints and labels them. | pending | pending |
| `lib/components/fabro-workflow/src/operations/timeline.rs:292` | `a_target_resolves_to_its_entry` | A target resolves to its entry. | pending | pending |
| `lib/components/fabro-workflow/src/operations/timeline.rs:324` | `an_empty_timeline_has_no_latest` | An empty timeline has no latest. | pending | pending |
