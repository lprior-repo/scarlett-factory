# Fabro engine parity notes

Every Fabro engine test in the corpus (upstream rev a5cf0f89) is classified against Scarlett.

Classes: `covered` = a Scarlett test executes the same behaviour; `partial` = part of it is executed, the row names what is missing; `gap` = a missing capability, with the owning component, or `out of engine scope`.

Rows were classified from test names and bodies by reviewers; the covering names were grep-checked. Treat `partial` and `gap` rows on behaviour detail as provisional until a port is written.

Executed Fabro-behaviour suites: `crates/scarlett-flow/tests/fabro_flow/*` (pure engine), `crates/scarlett-runtime/tests/durable_flow/fabro_gate.rs` and `fabro_child.rs` (durable owner).

## Engine gaps with design proposals

- Partial aggregate status: a fan-in fails whenever any input failed. Proposal: a per-join `tolerate: n` or `partial: true` on the join node, recorded in the Finish record so replay yields the same status; the checked graph bounds it by input count.
- Goal gates: no native `goal_gate`. Proposal: a node flag lowered to a required-success check on the finish edge; a finish reached while a gate node has no successful execution routes to its declared `on_unmet` target or fails with a typed error naming the node.
- Failure-signature circuit breaker: Proposal: a bounded counter keyed by `(node, error class)` in run state, persisted in the journal; at a YAML-declared `max_repeats` the node fails terminally instead of retrying or restarting.
- Stall watchdog: Proposal: an owner-side deadline per running step refreshed by step output, parked while the run is paused or a question is pending, with the budget persisted in the run row so resume uses the stored value.
- Pre-ask answer buffering, auto-approval, and typed answer kinds (yes, no, skipped, timeout, text, selected) are owned by the runtime decision queue.
- Steer, interrupt and per-run pause controls are owned by the durable owner.

## Part A
### `lib/components/fabro-petri/tests/hooks.rs`

| file:line | test | behaviour asserted | class | covering Scarlett test OR missing capability |
|---|---|---|---|---|
| tests/hooks.rs:341 | dry_runs_use_local_workspaces_and_checkpoint_without_sandbox_credentials | dry run uses local workspace and checkpoints without sandbox creds | gap | out of engine scope: git workspace checkpointing (run_start/checkout.rs) |
| tests/hooks.rs:399 | every_finish_is_committed_and_recorded | each stage finish is git-committed and recorded | gap | missing git checkpoint per finish (run_start/checkout.rs); durable finish commit is covered only for flow records |
| tests/hooks.rs:462 | oversized_only_artifacts_warn_once_and_unmatched_or_disabled_capture_stays_quiet | oversized artifacts warn once; unmatched/disabled capture silent | gap | missing artifact capture policy (src/artifacts.rs has only reader tests) |
| tests/hooks.rs:507 | artifacts_the_branch_and_the_diffs_are_recorded | artifacts, branch and diffs recorded on run | gap | missing artifact and diff capture (out of engine scope: git/artifact store) |
| tests/hooks.rs:695 | a_failed_stage_is_committed_and_its_route_sees_the_files | failed stage committed and its failure route sees workspace files | partial | fabro_flow/failure.rs::explicit_failure_edge_recovers_the_run covers routing; missing: failed-stage commit and file visibility to route |
| tests/hooks.rs:736 | a_failed_checkpoint_ends_the_run_with_no_route | failed checkpoint ends run with no route taken | gap | missing checkpoint step as failure source (run_start/checkout.rs); no test |
| tests/hooks.rs:809 | recovery_starts_an_unknown_run_and_resumes_a_finished_one | recovery starts unknown run; resumes finished run | partial | scarlett-runtime/tests/workflow_recovery.rs::recovery_advances_once_and_preserves_recorded_context_output covers resume; missing: unknown-run start |
| tests/hooks.rs:838 | a_run_hook_blocks_a_tool_effect_through_the_forwarded_service | run hook blocks tool effect via forwarded service | gap | missing run-hook tool-effect gate (no Scarlett hook surface; owner: flow policy in scarlett-runtime/src/flow/policy) |
| tests/hooks.rs:951 | the_records_name_the_root_invocations_workspace | records name root invocation workspace | gap | missing workspace naming in run records (run_start/checkout.rs) |
| tests/hooks.rs:985 | parallel_branches_checkpoint_the_shared_workspace_in_turn | parallel branches checkpoint shared workspace in turn | partial | fabro_flow/parallel.rs covers join; missing: shared-workspace checkpoint ordering |
| tests/hooks.rs:1051 | a_docker_run_commits_inside_the_container_and_publishes_every_checkpoint | docker run commits inside container and publishes each checkpoint | gap | out of engine scope: docker sandbox and git publish (run_start/checkout.rs) |
| tests/hooks.rs:1064 | a_daytona_run_commits_inside_the_sandbox_and_publishes_every_checkpoint | daytona run commits inside sandbox and publishes each checkpoint | gap | out of engine scope: daytona sandbox and git publish |
| tests/hooks.rs:1158 | a_git_source_is_checked_out_shallow_and_checkpoints_build_on_its_commit | git source checked out shallow; checkpoints build on its commit | gap | out of engine scope: git shallow checkout (run_start/checkout.rs) |
| tests/hooks.rs:1213 | a_prepared_workspace_is_left_as_it_is | prepared workspace left untouched | gap | out of engine scope: workspace preparation (run_start/checkout.rs) |
| tests/hooks.rs:1241 | an_unavailable_revision_fails_the_checkout | unavailable revision fails checkout | gap | out of engine scope: revision checkout; validate_revision (run_start/checkout.rs:2337) has no matching test |
| tests/hooks.rs:1337 | a_successful_run_is_published_with_its_branch_head_and_patch | success publishes branch head and patch | partial | flow/steps/publish.rs tests (approval not reused; checkout matches approved candidate) cover authorization; missing: branch head and patch push |
| tests/hooks.rs:1368 | a_failed_publication_fails_the_run | failed publication fails run | partial | flow/steps/publish.rs maps push errors to publish_failed (line 180); no test asserts run failure |
| tests/hooks.rs:1405 | a_failed_run_is_not_published | failed run is not published | covered | scarlett-flow/tests/native_verified_slice.rs::native_retry_exhaustion_reports_without_publish (certify never runs) |
| tests/hooks.rs:1416 | a_run_whose_checkpoint_failed_is_not_published | run with failed checkpoint is not published | partial | native_verified_slice.rs::native_retry_exhaustion_reports_without_publish covers no-publish on failure; missing: checkpoint-specific failure source |
| tests/hooks.rs:1472 | a_shallow_run_pushes_each_checkpoint_and_its_fork_fetches_from_the_origin | shallow run pushes checkpoints; fork fetches from origin | gap | out of engine scope: git push and fork fetch (run_start/checkout.rs) |
| tests/hooks.rs:1477 | a_terminal_checkpoint_is_refused_before_creating_a_fork | terminal checkpoint refused before fork creation | gap | out of engine scope: git fork (run_start/checkout.rs) |
| tests/hooks.rs:1597 | an_empty_host_workspace_is_initialized_and_checkpointed | empty host workspace initialised and checkpointed | gap | out of engine scope: host workspace init and checkpoint (run_start/checkout.rs) |
| tests/hooks.rs:1617 | ordinary_recovery_refuses_a_missing_workspace | ordinary recovery refuses missing workspace | gap | out of engine scope: workspace existence check on recovery (flow/workflow_recovery owns recovery; no workspace check) |
| tests/hooks.rs:1673 | a_run_diff_failure_cannot_silently_skip_publication | diff capture failure cannot silently skip publication | partial | flow/steps/publish.rs test checkout_must_match_the_approved_tested_candidate covers tree match; missing: diff-capture failure gate |
| tests/hooks.rs:1725 | required_publication_blocks_the_terminal_result_and_cleanup | required publication blocks terminal result and cleanup | partial | flow/steps/publish.rs publish step gates flow; missing: terminal-result and cleanup ordering assertion |

### `lib/components/fabro-petri/src/hooks.rs`

| file:line | test | behaviour asserted | class | covering Scarlett test OR missing capability |
|---|---|---|---|---|
| src/hooks.rs:1931 | artifact_failures_preserve_sources_and_retry_without_false_ledger_entries | artifact failure keeps sources, retries, no false ledger entry | gap | missing artifact capture retry ledger (out of engine scope: artifact store, src/artifacts.rs) |
| src/hooks.rs:2000 | artifact_legacy_resume_preserves_sources_and_new_run_isolation | legacy resume preserves artifact sources; new runs isolated | gap | missing artifact legacy-resume and run isolation (out of engine scope: artifact store) |
| src/hooks.rs:2074 | concurrent_captures_of_one_file_upload_and_record_it_once | concurrent captures of one file upload and record once | gap | missing artifact upload dedupe (out of engine scope: artifact store) |
| src/hooks.rs:2103 | a_committed_append_whose_response_was_lost_is_recorded_once | lost append response still recorded once | partial | scarlett-runtime/tests/durable_flow/cold_resume.rs::cold_resume_replays_once_and_fences_ack_loss covers ack-loss replay; missing: artifact ledger |
| src/hooks.rs:2140 | artifact_size_notices_survive_restart_and_deduplicate_parallel_stages | size notices survive restart and dedupe across parallel stages | gap | missing artifact size-notice ledger (out of engine scope: artifact store) |
| src/hooks.rs:2206 | artifact_size_notice_append_failures_are_retryable_without_duplicates | size-notice append failures retry without duplicates | gap | missing artifact size-notice retry (out of engine scope: artifact store) |
| src/hooks.rs:2251 | artifact_selection_preserves_the_inclusive_file_limit_and_total_budget | selection keeps inclusive file limit and total budget | gap | missing artifact selection budget (out of engine scope: artifact store) |
| src/hooks.rs:2281 | the_selection_keeps_the_smallest_files_within_the_budgets | selection keeps smallest files within budgets | gap | missing artifact smallest-file selection (out of engine scope: artifact store) |

## Part B
### `lib/components/fabro-petri/src/projection/coordinator.rs`

| Upstream file:line | Test name | Behaviour asserted | Class | Covering Scarlett test OR missing capability |
|---|---|---|---|---|
| `lib/components/fabro-petri/src/projection/coordinator.rs:290` | `a_branch_slot_names_the_fork_firing_and_the_index` | Parses `branch:fan@7:2:review` slot strings into fork firing and index. | gap | out of engine scope: Fabro string-encoded branch slot labels; Scarlett uses typed FiringId/NodeId, no string slot format. |

### `lib/components/fabro-petri/src/projection/engine.rs`

| Upstream file:line | Test name | Behaviour asserted | Class | Covering Scarlett test OR missing capability |
|---|---|---|---|---|
| `lib/components/fabro-petri/src/projection/engine.rs:564` | `a_finished_agent_keeps_its_descendants_usage` | Finished agent stage sums parent and descendant session usage once, under one model. | gap | missing: subagent-session usage rollup into stage usage (owner scarlett-runtime metrics); none found. |
| `lib/components/fabro-petri/src/projection/engine.rs:599` | `a_finished_agent_splits_its_usage_by_each_sessions_model` | Usage rows split per session model; rows sum to stage usage. | gap | missing: per-model usage breakdown across sessions (owner scarlett-runtime metrics). |
| `lib/components/fabro-petri/src/projection/engine.rs:629` | `the_roots_usage_goes_under_the_routes_petri_reports` | Root fallback-route usage is attributed to the model that spent it. | gap | missing: per-route usage attribution for fallback routes (owner scarlett-runtime providers/router). |
| `lib/components/fabro-petri/src/projection/engine.rs:656` | `a_finished_agent_without_subagents_keeps_its_own_usage` | Agent with no subagents keeps its own usage and single model row. | gap | missing: stage usage rollup with model rows (owner scarlett-runtime metrics). |
| `lib/components/fabro-petri/src/projection/engine.rs:674` | `applying_the_same_metrics_again_does_not_double_count` | Re-applying the same finished metrics replaces, not adds, usage. | gap | missing: idempotent usage replacement on replay of finished metrics (owner scarlett-runtime metrics). |
| `lib/components/fabro-petri/src/projection/engine.rs:700` | `a_prompt_stage_keeps_its_usage_without_model_rows` | Prompt stage keeps usage with an empty per-model list. | gap | missing: prompt-stage usage projection (owner scarlett-runtime metrics). |
| `lib/components/fabro-petri/src/projection/engine.rs:717` | `a_partial_success_reports_the_failure_it_came_from` | Partial success keeps original failure or timeout and its partial outcome. | partial | `crates/scarlett-flow/tests/turn_partial.rs::one_attempt_matching_timeout_is_partial_success_with_original_payload` covers timeout and original payload; missing: the human-readable failure-message mapping (`failure_message`) and its absent-underlying case. |

### `lib/components/fabro-petri/src/projection/mod.rs`

| Upstream file:line | Test name | Behaviour asserted | Class | Covering Scarlett test OR missing capability |
|---|---|---|---|---|
| `lib/components/fabro-petri/src/projection/mod.rs:450` | `a_finish_record_names_the_status_the_view_ends_the_run_on` | Coordinator finish record maps to run status; checkpoint failure overrides cancellation; non-finish records give none. | gap | missing: finish-record to terminal-status mapping incl. finalization failure message (owner scarlett-runtime/src/flow/owner/report.rs). |
| `lib/components/fabro-petri/src/projection/mod.rs:511` | `a_taken_label_is_made_unique_by_the_execution` | Same stage name in a second execution gets a distinct `build/e2@1` label. | gap | missing: execution-scoped unique stage labels in the run view (owner scarlett-runtime projection). |
| `lib/components/fabro-petri/src/projection/mod.rs:552` | `a_firing_key_is_stored_as_execution_colon_firing` | Firing key serialises as `"3:7"` map key and parses back; rejects `3-7`. | gap | out of engine scope: Fabro projection wire/key string format; Scarlett stores typed FiringId. |

### `lib/components/fabro-petri/src/projection/model.rs`

| Upstream file:line | Test name | Behaviour asserted | Class | Covering Scarlett test OR missing capability |
|---|---|---|---|---|
| `lib/components/fabro-petri/src/projection/model.rs:35` | `a_model_selector_splits_into_provider_and_model` | `openai/gpt-5.4` splits to provider and model; bare name yields no provider. | partial | behaviour exists at `crates/scarlett-runtime/src/turn/complete_structured.rs:184` (`split_model_id`) but no test covers it; missing: bare-name (no provider) case, which Scarlett rejects as an error rather than yielding none. |

### `lib/components/fabro-petri/src/projection/progress.rs`

| Upstream file:line | Test name | Behaviour asserted | Class | Covering Scarlett test OR missing capability |
|---|---|---|---|---|
| `lib/components/fabro-petri/src/projection/progress.rs:492` | `the_progress_kinds_are_petris` | Known Attractor progress kind strings decode to their Progress variants. | gap | out of engine scope: Fabro Attractor step progress wire kinds. |
| `lib/components/fabro-petri/src/projection/progress.rs:532` | `a_fallback_plan_route_keeps_its_controls` | Fallback plan's first route keeps provider, model, reasoning effort into usage mode. | gap | missing: fallback route controls (reasoning effort) carried into usage rows (owner scarlett-runtime providers/router). |
| `lib/components/fabro-petri/src/projection/progress.rs:555` | `an_offered_tool_maps_to_its_summary` | Offered tool maps to category (subagent/other) and empty description default. | gap | out of engine scope: Fabro offered-tool category taxonomy for the progress view. |

### `lib/components/fabro-petri/src/projector/order.rs`

| Upstream file:line | Test name | Behaviour asserted | Class | Covering Scarlett test OR missing capability |
|---|---|---|---|---|
| `lib/components/fabro-petri/src/projector/order.rs:258` | `a_positioned_record_follows_its_firings_finish_whatever_its_clock_says` | Positioned checkpoint is placed after its firing's finish regardless of recorded clock. | gap | missing: merge of positioned platform records into execution event stream by firing position (owner scarlett-runtime durable flow projection). |
| `lib/components/fabro-petri/src/projector/order.rs:283` | `a_positioned_record_precedes_later_firings_and_an_unpositioned_one_keeps_its_clock` | Positioned record precedes a later firing; unpositioned record keeps clock order. | gap | missing: position-aware interleaving of platform and execution records (owner scarlett-runtime durable flow projection). |
| `lib/components/fabro-petri/src/projector/order.rs:310` | `the_platform_cursor_tracks_the_consumed_prefix_in_firing_order` | Platform cursor advances over the consumed prefix in firing order; holds two out-of-order records. | gap | missing: platform-record cursor over firing-ordered prefix (owner scarlett-runtime projector). |
| `lib/components/fabro-petri/src/projector/order.rs:340` | `a_positioned_record_is_held_until_its_firings_finish_is_in_the_stream` | Record for an unfinished firing is held with later records until finish arrives or run ends. | gap | missing: hold-until-finish ordering barrier for positioned records (owner scarlett-runtime projector). |

### `lib/components/fabro-petri/tests/projection.rs`

| Upstream file:line | Test name | Behaviour asserted | Class | Covering Scarlett test OR missing capability |
|---|---|---|---|---|
| `lib/components/fabro-petri/tests/projection.rs:458` | `the_hello_bundle_projects_live_as_it_rebuilds` | Live projection equals full rebuild; run succeeds with a concluded start stage. | partial | `crates/scarlett-flow/tests/replay.rs::every_prefix_recovers_the_same_log_and_commands` covers prefix recovery equal to uninterrupted run; missing: live-view-vs-rebuild of a stored projection and terminal conclusion. |
| `lib/components/fabro-petri/tests/projection.rs:484` | `a_large_output_projects_as_its_blob_reference` | Large command output is projected as a blob reference, not bytes. | gap | missing: blob-reference projection of large stage output (owner scarlett-runtime projection). |
| `lib/components/fabro-petri/tests/projection.rs:505` | `a_command_workflow_projects_live_as_it_rebuilds` | Command stage projects Succeeded with handler, output and timing; three stages. | gap | missing: command-stage view projection with handler/output/timing (owner scarlett-runtime projection). |
| `lib/components/fabro-petri/tests/projection.rs:531` | `a_parallel_workflow_projects_its_branches_as_child_executions` | Parallel branches group under fork as child executions; synthetic join hidden. | partial | `crates/scarlett-flow/tests/fabro_flow/parallel.rs::join_waits_for_every_branch_and_combines_their_outputs` covers join; missing: grouping branches under a fork as child-execution view entries (owner scarlett-runtime projection). |
| `lib/components/fabro-petri/tests/projection.rs:567` | `dropped_wake_ups_are_caught_up_by_the_next_signal` | Unsignalled run is caught up by the next signal; caught-up pass skips. | partial | `crates/scarlett-runtime/src/dispatcher/serve/tests.rs::dropped_wakes_during_sustained_arrivals_preserve_progress_and_renewal` covers dropped wakes preserving progress; missing: projection-view catch-up and skip-when-caught-up report. |
| `lib/components/fabro-petri/tests/projection.rs:591` | `the_startup_pass_catches_up_a_view_nobody_signalled` | Startup pass projects an unsignalled run once, then reports nothing left. | gap | missing: startup catch-up pass over projection views (owner scarlett-runtime projector). |
| `lib/components/fabro-petri/tests/projection.rs:609` | `deleting_a_projected_run_removes_its_summary_even_after_a_late_pass` | Delete waits on run lock; a late pass does not resurrect the summary. | gap | missing: delete-versus-late-projection-pass race handling for run summaries (owner scarlett-runtime projector). |
| `lib/components/fabro-petri/tests/projection.rs:647` | `concurrent_passes_over_one_run_commit_one_contiguous_stream` | Concurrent passes and startup pass commit one contiguous stream without duplicates. | gap | missing: serialised concurrent projection passes producing contiguous stream sequence (owner scarlett-runtime projector). |
| `lib/components/fabro-petri/tests/projection.rs:767` | `a_crash_between_the_record_commit_and_the_view_applies_only_the_suffix` | After crash before view commit, restart applies only the suffix; positions continue. | partial | `crates/scarlett-runtime/tests/durable_flow/crash_every_record.rs::crash_at_every_record_of_small_log` covers crash at every record; missing: view-suffix-only application and delivery-sequence continuation (owner scarlett-runtime projector). |
| `lib/components/fabro-petri/tests/projection.rs:882` | `a_restarted_projector_agrees_over_nested_child_executions` | Second projector resumes over nested child executions and matches one-shot projection. | partial | `crates/scarlett-runtime/tests/durable_flow/fabro_child.rs::child_result_feeds_the_parent_and_runs_exactly_once` covers child result and single run; missing: projector restart over nested child-execution views compared to one-shot projection. |
| `lib/components/fabro-petri/tests/projection.rs:944` | `a_torn_tail_holds_the_view_and_reports_the_run_incomplete` | Torn execution-log tail holds view and reports run incomplete with reason. | gap | missing: hold-view-and-report-incomplete on a log gap (owner scarlett-durable); Scarlett `wal` truncates torn tails (`scarlett-durable/src/wal/tests.rs::torn_tail_is_truncated_on_open`) instead of reporting incomplete. |
| `lib/components/fabro-petri/tests/projection.rs:1043` | `reordered_checkpoints_stream_once_across_retry_and_restart` | Out-of-order checkpoints stream once across retry and restart; stream ids fixed. | gap | missing: checkpoint reorder tolerance with exactly-once stream emission (owner scarlett-runtime projector). |
| `lib/components/fabro-petri/tests/projection.rs:1140` | `a_pass_over_a_live_run_costs_its_new_records_not_the_run` | Each batch pass replays only its new records; total equals record count; cache dropped when finished. | gap | missing: incremental projection pass with per-batch replay cost bound (owner scarlett-runtime projector). |
| `lib/components/fabro-petri/tests/projection.rs:1190` | `a_restart_and_the_idle_period_drop_the_cache_and_one_full_replay_rebuilds_it` | Cache dropped on restart or idle; one full replay rebuilds it, then incremental again. | gap | missing: projection cache lifecycle with idle eviction and one-time full replay (owner scarlett-runtime projector). |
| `lib/components/fabro-petri/tests/projection.rs:1371` | `an_expired_question_is_pending_while_the_gate_waits_and_closes_on_the_expiry` | Pending question shows while gate waits; expiry takes default and clears question. | partial | `crates/scarlett-flow/tests/fabro_flow/human.rs::an_unanswered_gate_takes_the_explicit_failure_path_not_approval` covers unanswered default path; missing: pending-question projection during wait and timeout expiry clock (owner scarlett-runtime decision/attention projection). |
| `lib/components/fabro-petri/tests/projection.rs:1450` | `a_pending_question_carries_its_choice_descriptions_previews_and_context` | Pending question carries option descriptions, previews, context; absent when none. | gap | missing: question option descriptions/previews and context in pending-decision projection (owner scarlett-runtime decision/attention). |
| `lib/components/fabro-petri/tests/projection.rs:1494` | `an_auto_approved_answer_closes_the_question_in_the_projection` | Auto-approved answer removes the pending question and runs the yes branch. | partial | `crates/scarlett-runtime/tests/durable_flow/fabro_gate.rs::approval_after_owner_takeover_selects_ship_and_never_revise` covers answered gate branch; missing: auto-approval mode and pending-list closure in projection. |
| `lib/components/fabro-petri/tests/projection.rs:1528` | `required_finalization_projects_only_the_committed_overall_result` | Required finalization projects only the committed overall result, success or rejected push. | gap | missing: finalization outcome projection gated on committed result (owner scarlett-runtime/src/flow finalization). |

## Part C
### `lib/components/fabro-petri/src/run_graph.rs`

| file:line | test | behaviour asserted | class | covering Scarlett test OR missing capability |
|---|---|---|---|---|
| `lib/components/fabro-petri/src/run_graph.rs:161` | `a_linear_workflow_keeps_its_name_goal_stages_and_edges` | linear workflow keeps name, goal, stage order and edges | partial | scarlett-flow/tests/yaml_workflows.rs::verified_change_preserves_node_order_loop_rules_and_terminal_finish; missing: workflow goal carried on the checked graph |
| `lib/components/fabro-petri/src/run_graph.rs:202` | `lowering_artifacts_are_left_out_and_branch_targets_keep_their_kind` | lowering omits artifact nodes; branch targets keep kind | gap | out of engine scope: petri artifact nodes have no scarlett/v1 counterpart [INFERENCE] |

### `lib/components/fabro-petri/src/run_store.rs`

| file:line | test | behaviour asserted | class | covering Scarlett test OR missing capability |
|---|---|---|---|---|
| `lib/components/fabro-petri/src/run_store.rs:649` | `log_ids_round_trip_through_their_text` | log id text form round-trips | gap | out of engine scope: petri log-id text encoding; Scarlett durable store uses Postgres keys |

### `lib/components/fabro-petri/tests/check.rs`

| file:line | test | behaviour asserted | class | covering Scarlett test OR missing capability |
|---|---|---|---|---|
| `lib/components/fabro-petri/tests/check.rs:99` | `the_hello_bundle_is_admitted_and_round_trips_through_the_blob_store` | bundle admitted; survives blob store round trip | partial | scarlett-flow/tests/yaml_workflows.rs::verified_change_preserves_node_order_loop_rules_and_terminal_finish; missing: blob-store round trip of admitted source |
| `lib/components/fabro-petri/tests/check.rs:133` | `a_launch_binds_the_repository_and_the_model_default` | launch binds repository and model default | gap | missing: launch-time repository and model-default binding (scarlett-runtime start admission) |
| `lib/components/fabro-petri/tests/check.rs:169` | `a_version_that_names_the_petri_engine_is_admitted` | engine version string admitted | gap | out of engine scope: petri engine version identifier; scarlett/v1 is the only schema |
| `lib/components/fabro-petri/tests/check.rs:192` | `an_unknown_workflow_key_is_refused_and_named_in_workflow_toml` | unknown key refused, named in workflow.toml | partial | scarlett-flow/tests/yaml_workflows.rs::unknown_settings_and_invalid_nested_types_are_not_ignored; missing: workflow.toml source location naming (out of scope: TOML format) |
| `lib/components/fabro-petri/tests/check.rs:216` | `the_project_settings_are_read_from_the_map` | project settings read from map | partial | scarlett-flow/tests/yaml_defaults.rs::top_level_context_defaults_are_loaded; missing: project-settings map layer |
| `lib/components/fabro-petri/tests/check.rs:240` | `a_missing_entrypoint_is_an_error` | absent entrypoint is an admission error | partial | scarlett-flow/tests/yaml_workflows.rs::restart_only_target_is_not_an_implicit_entry; missing: explicit missing-entry refusal assertion |
| `lib/components/fabro-petri/tests/check.rs:257` | `an_unknown_attribute_is_refused_with_petris_code` | unknown attribute refused with petri error code | partial | scarlett-flow/tests/yaml_workflows.rs::unknown_settings_and_invalid_nested_types_are_not_ignored; missing: petri-specific error code (out of engine scope) |
| `lib/components/fabro-petri/tests/check.rs:281` | `an_unknown_model_is_refused_at_admission_when_a_catalog_is_installed` | unknown model refused at admission with catalog | gap | missing: admission-time model catalog validation for model steps (scarlett-flow yaml node config) |
| `lib/components/fabro-petri/tests/check.rs:302` | `a_known_model_is_pinned_at_admission` | known model pinned into admitted graph | gap | missing: model pinning at admission |
| `lib/components/fabro-petri/tests/check.rs:334` | `an_unknown_environment_is_refused_and_the_launch_selects_over_the_bundle` | unknown environment refused; launch selects over bundle | gap | missing: launch-time environment selection and refusal (scarlett-runtime workspace environments) |
| `lib/components/fabro-petri/tests/check.rs:384` | `a_launch_goal_replaces_the_graphs_goal_on_the_admitted_graph_and_its_stages` | launch goal overrides graph and stage goals | gap | missing: launch goal override on admitted graph |
| `lib/components/fabro-petri/tests/check.rs:433` | `dry_run_admission_makes_nested_scopes_local_and_preserves_graph_digests` | dry-run admission; nested scopes local; digests preserved | partial | scarlett-flow/tests/yaml_workspace.rs::loopback_can_reenter_both_scopes_including_the_entry; scarlett-flow/tests/yaml_defaults.rs::context_defaults_affect_the_graph_digest; missing: dry-run admission mode |
| `lib/components/fabro-petri/tests/check.rs:488` | `invalid_settings_are_rejected_by_the_embedded_frontend_in_every_layer` | invalid settings rejected in every config layer | partial | scarlett-flow/tests/yaml_workflows.rs::unknown_settings_and_invalid_nested_types_are_not_ignored; missing: project and user config layers |

### `lib/components/fabro-petri/tests/resume.rs`

| file:line | test | behaviour asserted | class | covering Scarlett test OR missing capability |
|---|---|---|---|---|
| `lib/components/fabro-petri/tests/resume.rs:33` | `a_resume_of_a_run_that_never_started_starts_it_again` | resume of never-started run starts it | gap | missing: resume path for a run with no recorded start (scarlett-runtime durable owner) |
| `lib/components/fabro-petri/tests/resume.rs:69` | `a_failed_store_write_interrupts_the_run_and_a_resume_finishes_it` | store write failure interrupts run; resume completes it | partial | scarlett-runtime/tests/durable_flow/cold_resume.rs::cold_resume_replays_once_and_fences_ack_loss; missing: store-write failure interrupting the run |
| `lib/components/fabro-petri/tests/resume.rs:209` | `resume_uses_the_persisted_stall_budget_not_the_fallback_graph` | resume uses persisted stall budget | gap | missing: stall budget (see stall watchdog capability) |
| `lib/components/fabro-petri/tests/resume.rs:214` | `resume_preserves_a_persisted_disabled_stall_budget` | persisted disabled stall budget survives resume | gap | missing: stall budget (see stall watchdog capability) |

### `lib/components/fabro-petri/tests/run_store.rs`

| file:line | test | behaviour asserted | class | covering Scarlett test OR missing capability |
|---|---|---|---|---|
| `lib/components/fabro-petri/tests/run_store.rs:57` | `the_store_passes_the_conformance_suite` | store passes petri RunStore conformance suite | gap | out of engine scope: petri RunStore trait conformance; Scarlett uses Postgres durable store |
| `lib/components/fabro-petri/tests/run_store.rs:67` | `an_operator_release_makes_the_old_owner_stale` | operator release makes old owner stale | partial | scarlett-runtime/tests/durable_flow/fencing.rs::stale_version_and_digest_save_refused_valid_fence_remains; missing: operator-initiated lease release |
| `lib/components/fabro-petri/tests/run_store.rs:80` | `two_owners_cannot_both_hold_the_lease` | two owners cannot both hold lease | covered | scarlett-runtime/tests/durable_flow/fencing.rs::shard_claim_is_exclusive_and_stale_fence_cannot_save_or_renew |
| `lib/components/fabro-petri/tests/run_store.rs:197` | `a_crash_between_appends_leaves_a_readable_prefix` | crash between appends leaves readable prefix | covered | scarlett-runtime/tests/durable_flow/crash_every_record.rs::crash_at_every_record_of_small_log |
| `lib/components/fabro-petri/tests/run_store.rs:204` | `a_crash_between_appends_leaves_a_readable_prefix_in_a_sqlite_file` | same, on SQLite file | gap | out of engine scope: SQLite backend; Scarlett uses Postgres |
| `lib/components/fabro-petri/tests/run_store.rs:215` | `one_owner_wins_a_contested_lease` | exactly one owner wins contested lease | covered | scarlett-runtime/tests/durable_flow/fencing.rs::shard_claim_is_exclusive_and_stale_fence_cannot_save_or_renew |
| `lib/components/fabro-petri/tests/run_store.rs:245` | `racing_appends_store_each_seq_once` | racing appends store each sequence number once | partial | scarlett-runtime/tests/durable_flow/fencing.rs::save_batch_rejects_one_stale_fence_without_effects_in_both_orders; missing: concurrent-append seq uniqueness test |
| `lib/components/fabro-petri/tests/run_store.rs:287` | `a_deletion_leaves_none_of_a_racing_writers_records` | deletion racing writers leaves no records | gap | missing: run deletion racing writers (durable store delete path) |
| `lib/components/fabro-petri/tests/run_store.rs:331` | `a_nul_in_a_record_round_trips_and_in_an_owner_is_refused` | NUL byte round-trips in record; refused in owner | gap | missing: NUL-byte record round trip and owner validation (durable store) |
| `lib/components/fabro-petri/tests/run_store.rs:360` | `blobs_interoperate_with_the_blob_store` | run-store blobs readable by blob store | gap | missing: petri blob-store key interop |

### `lib/components/fabro-petri/tests/runs.rs`

| file:line | test | behaviour asserted | class | covering Scarlett test OR missing capability |
|---|---|---|---|---|
| `lib/components/fabro-petri/tests/runs.rs:102` | `the_hello_bundle_runs_in_memory_on_the_stub_registry` | hello bundle runs in memory on stub registry | partial | scarlett-flow/tests/yaml_workflows.rs::admitted_steps_run_in_route_order_and_publish_mapped_output; missing: bundle admission on stub step registry |
| `lib/components/fabro-petri/tests/runs.rs:134` | `a_command_workflow_runs_on_the_host_sandbox` | command step runs on host sandbox | partial | scarlett-runtime/tests/durable_flow/owner_sandbox.rs::isolated_process_writes_only_inside_its_shared_workspace; missing: host-sandbox (unisolated) command execution |

### `lib/components/fabro-petri/tests/stall.rs`

| file:line | test | behaviour asserted | class | covering Scarlett test OR missing capability |
|---|---|---|---|---|
| `lib/components/fabro-petri/tests/stall.rs:137` | `quiet_command_exhausts_the_admitted_stall_budget` | quiet command fails when stall budget exhausted | gap | missing: output-quiet inactivity watchdog for process steps (scarlett-runtime flow steps) |
| `lib/components/fabro-petri/tests/stall.rs:142` | `zero_disables_the_watchdog` | zero budget disables watchdog | gap | missing: inactivity watchdog with disable setting |
| `lib/components/fabro-petri/tests/stall.rs:147` | `command_output_refreshes_the_budget` | command output resets the stall clock | gap | missing: output-activity clock for process steps |
| `lib/components/fabro-petri/tests/stall.rs:169` | `one_active_child_keeps_the_whole_parallel_run_alive` | one active branch keeps parallel run alive | gap | missing: per-branch activity aggregation for parallel fan-out |
| `lib/components/fabro-petri/tests/stall.rs:180` | `quiet_parallel_children_stall` | all quiet parallel children stall the run | gap | missing: per-branch inactivity watchdog for parallel fan-out |
| `lib/components/fabro-petri/tests/stall.rs:191` | `a_quiet_in_flight_one_shot_prompt_can_stall` | quiet in-flight model prompt can stall | gap | missing: inactivity watchdog for in-flight model calls |
| `lib/components/fabro-petri/tests/stall.rs:201` | `resume_before_root_declaration_uses_the_fallback_policy` | resume before root declaration uses fallback stall policy | gap | missing: persisted stall policy with fallback on resume |
| `lib/components/fabro-petri/tests/stall.rs:232` | `explicit_cancellation_keeps_its_reason_and_stops_the_monitor` | cancellation keeps reason and stops monitor | partial | scarlett-runtime/tests/durable_flow/cancel.rs::running_cancel_acknowledges_once_and_emits_cancelled_result; missing: watchdog monitor stop on cancel |
| `lib/components/fabro-petri/tests/stall.rs:252` | `pause_parks_the_clock_and_unpause_gets_a_full_budget` | pause parks stall clock; unpause grants full budget | gap | missing: stall clock parking on pause (owner pause state) |
| `lib/components/fabro-petri/tests/stall.rs:290` | `pending_question_parks_the_clock_and_answer_gets_a_full_budget` | pending question parks clock; answer grants full budget | gap | missing: stall clock parking on pending human question |
| `lib/components/fabro-petri/tests/stall.rs:323` | `streaming_model_activity_in_child_branches_refreshes_the_budget` | streamed model activity in child branches refreshes budget | gap | missing: streaming activity signal from child branches to stall clock |
| `lib/components/fabro-petri/tests/stall.rs:337` | `a_dropped_paused_execution_stops_its_monitor_and_resumes_parked` | dropped paused execution stops monitor; resumes parked | gap | missing: monitor lifecycle for dropped paused executions |

## Part D
### lib/components/fabro-petri/src/engine.rs
| lib/components/fabro-petri/src/engine.rs:671 | a_failed_publication_concludes_publish_failed | a failed run whose publication failed concludes PublishFailed with the push message | gap | run-conclusion PublishFailed reason absent; owner: crates/scarlett-runtime/src/flow/owner (publish outcome) + flow/steps/publish.rs |
| lib/components/fabro-petri/src/engine.rs:682 | a_whole_successful_record_concludes_succeeded | complete Success record concludes Succeeded | covered | crates/scarlett-flow/tests/fabro_flow/failure.rs::route_policy_follows_the_unconditional_edge_after_a_failure (asserts RunStatus::Success) |
| lib/components/fabro-petri/src/engine.rs:690 | a_cancelled_record_concludes_cancelled | cancelled record concludes Failed{Cancelled} with fixed message | partial | crates/scarlett-flow/tests/fabro_flow/failure.rs::cancellation_ends_the_run_and_reports_unstarted_nodes covers Cancelled status; user-facing conclusion/reason mapping and message missing |
| lib/components/fabro-petri/src/engine.rs:701 | a_failed_record_carries_the_root_failure_and_the_incomplete_reasons | failed record message carries root failure and incomplete-record reasons | partial | crates/scarlett-flow/tests/fabro_flow/failure.rs::exit_policy_stops_at_the_failed_node covers Failed status; incomplete-record reasons and message composition missing |
| lib/components/fabro-petri/src/engine.rs:717 | a_host_error_concludes_with_its_chain | unfinished host error concludes Failed with error chain text | gap | no run-conclusion error-chain rendering for unrecorded status; owner: crates/scarlett-runtime/src/flow/owner (terminal outcome reporting) |
| lib/components/fabro-petri/src/engine.rs:726 | a_failed_store_concludes_interrupted | store write failure concludes Interrupted, not Failed | gap | no store-failure-to-interrupted terminal classification; owner: crates/scarlett-runtime/src/flow/owner + store |
### lib/components/fabro-petri/src/checkpoint.rs
| lib/components/fabro-petri/src/checkpoint.rs:1034 | a_key_round_trips_through_its_ref_and_its_operation | checkpoint key encodes to operation and parses back; foreign effect rejected | gap | no git-checkpoint key/ref identity in Scarlett; owner: a checkpoint module beside crates/scarlett-runtime/src/flow/steps |
| lib/components/fabro-petri/src/checkpoint.rs:1055 | the_message_carries_the_identity_as_trailers_last | commit message summary then identity trailers parseable | gap | no per-step git commit message trailers; owner: checkpoint module (git commit writer) |
| lib/components/fabro-petri/src/checkpoint.rs:1069 | a_commit_is_found_reused_and_reset_in_the_existing_workspace | repeated commit for same key reuses existing sha, no branch | gap | no idempotent workspace commit keyed by step; owner: checkpoint module + workspaces (crates/scarlett-runtime/tests/durable_flow/workspaces.rs covers claims only) |
| lib/components/fabro-petri/src/checkpoint.rs:1186 | an_unusable_repository_fails_the_commit | broken gitfile makes commit fail with Command error | gap | no git workspace commit step; owner: checkpoint module |
| lib/components/fabro-petri/src/checkpoint.rs:1214 | a_second_commit_diffs_from_its_parent_and_a_branch_from_its_base | run branch created from base; second commit parent and diff | gap | no git branch/parent diff tracking; owner: checkpoint module |
| lib/components/fabro-petri/src/checkpoint.rs:1326 | numstat_lines_add_up_and_binary_files_count_as_changed | numstat parse sums adds/dels, binary counts as changed file | gap | no diff-summary parser; owner: checkpoint module |
| lib/components/fabro-petri/src/checkpoint.rs:1339 | detail_keeps_the_tail_of_long_output | long checkpoint output truncated to 512 keeping tail; empty -> "no output" | gap | no checkpoint detail formatter; owner: checkpoint module |
### lib/components/fabro-petri/src/controls.rs
| lib/components/fabro-petri/src/controls.rs:390 | a_steer_with_no_live_agent_is_refused_with_the_legacy_reason | steer with no live agent refused with fixed legacy message | gap | no live-agent steer control; owner: crates/scarlett-runtime (control plane; existing controls are cancel/answer in flow/owner) |
| lib/components/fabro-petri/src/controls.rs:403 | a_steer_to_a_named_stage_that_is_not_running_is_refused | steer to non-running named stage refused NoSuchStage | gap | no stage-addressed steer; owner: control plane (flow/owner) |
| lib/components/fabro-petri/src/controls.rs:420 | an_interrupt_resolves_its_stage_the_way_a_steer_does | interrupt resolves stage labels like steer and refuses identically | gap | no interrupt-of-live-turn control; owner: control plane |
| lib/components/fabro-petri/src/controls.rs:445 | a_refusal_has_a_code_when_its_reason_has_one | refusal codes present only for some reasons | gap | no steer refusal code taxonomy; owner: control plane |
| lib/components/fabro-petri/src/controls.rs:463 | a_stage_label_names_its_node_visit_and_execution | label parser reads node, execution, visit | gap | no node@visit/execution label grammar; owner: flow addressing (crates/scarlett-flow) |
| lib/components/fabro-petri/src/controls.rs:474 | a_pause_holds_before_the_run_is_wired | run pause flag holds and notifies watchers before wiring | gap | no per-run pause switch; dispatcher pause (crates/scarlett-runtime/src/dispatcher/pause.rs) is global dispatch, not run control; owner: flow owner |
### lib/components/fabro-petri/src/interview.rs
| lib/components/fabro-petri/src/interview.rs:728 | yes_and_no_name_the_gates_choices_by_key | yes/no map to gate's affirmative/first non-affirmative option key | partial | crates/scarlett-flow/tests/fabro_flow/human.rs::approve_selects_ship_and_no_other_branch covers key-selected branch; yes/no-to-key fallback mapping missing |
| lib/components/fabro-petri/src/interview.rs:766 | selections_text_and_refusals_map_to_petris_shapes | selection, multi-select, text answers and ended answers map to shapes | partial | crates/scarlett-flow/tests/fabro_flow/human.rs::an_unrecognised_answer_never_selects_a_branch and failure.rs route refusals; multi-select and text answer shapes missing |
| lib/components/fabro-petri/src/interview.rs:801 | the_question_type_is_the_gates_else_the_shapes | question type from gate kind else from option/freeform shape | gap | no question-type derivation (yes/no, multiple-choice, freeform) in scarlett-flow ask model; owner: crates/scarlett-flow YAML ask lowering (yaml_questions.rs) |
| lib/components/fabro-petri/src/interview.rs:812 | a_sensitive_text_answer_is_described_masked | sensitive text answer described as *** in receipts | gap | no sensitive-question flag or masked description; owner: ask/receipt model in scarlett-runtime flow |
### lib/components/fabro-petri/tests/interview.rs
| lib/components/fabro-petri/tests/interview.rs:175 | a_gate_answered_under_the_posted_id_routes_on_the_answer | answer under posted question id routes branch; identity and receipt recorded | partial | crates/scarlett-runtime/tests/durable_flow/fabro_gate.rs::approval_after_owner_takeover_selects_ship_and_never_revise covers routing; question identity/receipt assertions missing |
| lib/components/fabro-petri/tests/interview.rs:260 | two_parallel_gates_each_bind_their_own_answer | two concurrent gates answered out of order each bind own branch result | partial | crates/scarlett-runtime/tests/durable_flow/wait_race.rs::competing_answers_have_exactly_one_outcome_and_no_worker covers one wait; two distinct concurrent asks bound per branch missing |
| lib/components/fabro-petri/tests/interview.rs:328 | an_unanswered_question_expires_with_the_gates_default | expired question runs gate default branch and records timeout | partial | crates/scarlett-flow/tests/fabro_flow/human.rs::an_unanswered_gate_takes_the_explicit_failure_path_not_approval and crates/scarlett-runtime/tests/durable_flow/owner_flow/answer.rs::due_timeout_rejects_answer_and_timeout_wins cover timeout; default-answer-on-expiry missing |
| lib/components/fabro-petri/tests/interview.rs:375 | an_auto_approved_run_answers_yes_at_once | auto-approved run answers gate yes immediately attributed to engine | gap | no auto-approval policy for asks; owner: crates/scarlett-runtime/src/flow/owner/policy.rs |
| lib/components/fabro-petri/tests/interview.rs:415 | a_cancelled_run_interrupts_its_pending_question | cancelling run interrupts pending question; no branch runs | partial | crates/scarlett-runtime/tests/durable_flow/wait_race.rs::cancel_then_answer_has_one_cancelled_outcome and owner_flow/answer.rs::queued_cancellation_blocks_answer cover cancel; question interrupted notice and receipt missing |
### lib/components/fabro-petri/src/source.rs
| lib/components/fabro-petri/src/source.rs:226 | a_commit_wins_over_a_tag_and_a_tag_over_the_branch | source revision precedence commit > tag > branch with refspecs | gap | no source checkout revision model; owner: a source-fetch step in crates/scarlett-runtime/src/flow/steps |
| lib/components/fabro-petri/src/source.rs:248 | a_disabled_clone_checks_nothing_out_and_depth_zero_is_full_history | disabled clone yields no source; depth zero means full history | gap | no clone/depth source configuration; owner: source-fetch step |
| lib/components/fabro-petri/src/source.rs:261 | the_credential_is_scoped_to_the_origin_and_never_printed | git credential scoped to origin, absent from Debug output | gap | no origin-scoped source credential injection; owner: source-fetch step + secret handling |

## Part E
### `lib/components/fabro-petri/src/blobs.rs`

| file:line | test | behaviour asserted | class | covering Scarlett test / missing capability |
|---|---|---|---|---|
| `lib/components/fabro-petri/src/blobs.rs:160` | `a_value_round_trips_through_the_table_under_fabros_reference` | Oversized string offloaded to blob table under digest reference, hydrates back | gap | missing: durable threshold offload of step output to a content-addressed table; owner scarlett-runtime/src/flow store (Scarlett value_store/blobs.rs is in-memory arena only) |
| `lib/components/fabro-petri/src/blobs.rs:175` | `an_unknown_digest_and_a_malformed_one_are_absent` | Unknown or malformed digest lookups return None, not error | gap | out of engine scope: content-addressed blob table lookup (store infrastructure) |

### `lib/components/fabro-petri/src/git_identity.rs`

| file:line | test | behaviour asserted | class | covering Scarlett test / missing capability |
|---|---|---|---|---|
| `lib/components/fabro-petri/src/git_identity.rs:73` | `identity_reaches_processes_and_containers_and_replaces_conflicts` | Run git author/committer env replaces stage values for process and container, keeps others | gap | out of engine scope: git identity env injection at spawn (sandbox exec) |

### `lib/components/fabro-petri/src/host_processes.rs`

| file:line | test | behaviour asserted | class | covering Scarlett test / missing capability |
|---|---|---|---|---|
| `lib/components/fabro-petri/src/host_processes.rs:163` | `host_hooks_and_stdio_servers_are_named_once_each` | Host hooks and stdio MCP servers listed once each; sandbox/http ones excluded | gap | missing: admission inventory of host processes (run hooks, stdio MCP) from settings; owner scarlett-flow/src/check settings |
| `lib/components/fabro-petri/src/host_processes.rs:221` | `a_stdio_server_reached_only_through_a_child_workflow_is_named` | Stdio MCP declared in settings is named when only a child graph uses it | gap | missing: host-process inventory across child workflow graphs; owner scarlett-flow/src/check (child admission) |
| `lib/components/fabro-petri/src/host_processes.rs:269` | `a_node_whose_hooks_do_not_read_is_refused` | Node with unreadable hooks config yields Unreadable host-process entry | gap | missing: refusal of malformed per-node hook config at admission; owner scarlett-flow/src/check |

### `lib/components/fabro-petri/src/http_store.rs`

| file:line | test | behaviour asserted | class | covering Scarlett test / missing capability |
|---|---|---|---|---|
| `lib/components/fabro-petri/src/http_store.rs:577` | `the_server_codes_map_back_to_the_store_errors` | HTTP error codes map to Exists, NotFound, Leased, Conflict, StaleOwner, ReadOnly errors | gap | out of engine scope: HTTP store status-to-error mapping (store transport) |
| `lib/components/fabro-petri/src/http_store.rs:632` | `a_reply_is_lost_only_without_an_api_failure` | Timeout counts as lost reply; API 409 does not | gap | out of engine scope: HTTP store reply-loss classification |
| `lib/components/fabro-petri/src/http_store.rs:638` | `a_key_over_the_api_is_a_fabro_run_id` | Non-ULID store key rejected as backend error; ULID accepted | gap | out of engine scope: HTTP store key-to-run-id validation |

### `lib/components/fabro-petri/src/providers.rs`

| file:line | test | behaviour asserted | class | covering Scarlett test / missing capability |
|---|---|---|---|---|
| `lib/components/fabro-petri/src/providers.rs:294` | `docker_fingerprint_keeps_the_plugin_namespace_for_unset_and_configured_hosts` | Docker provider fingerprint seed includes trimmed host or default | gap | out of engine scope: sandbox provider fingerprinting |
| `lib/components/fabro-petri/src/providers.rs:313` | `daytona_fingerprint_keeps_the_plugin_seed` | Daytona fingerprint seed built from URL and org; region absent | gap | out of engine scope: sandbox provider fingerprinting |
| `lib/components/fabro-petri/src/providers.rs:330` | `daytona_configuration_ignores_the_url_alias_and_keeps_the_http_client` | Daytona server-URL alias ignored; HTTP client retained | gap | out of engine scope: Daytona provider configuration |
| `lib/components/fabro-petri/src/providers.rs:340` | `provider_configuration_keeps_the_key_but_never_prints_it` | Provider config retains API key but Debug output omits it | gap | out of engine scope: sandbox provider config redaction |

### `lib/components/fabro-petri/src/secrets.rs`

| file:line | test | behaviour asserted | class | covering Scarlett test / missing capability |
|---|---|---|---|---|
| `lib/components/fabro-petri/src/secrets.rs:112` | `a_token_entry_resolves_and_is_masked_afterwards` | Token secret unmasked before resolve, resolves to value, then masked in output | gap | missing: plaintext secret resolution from vault and output masker; owner scarlett-runtime secret provider (Scarlett keeps `$secret` symbolic: flow/tests/arena.rs:153) |
| `lib/components/fabro-petri/src/secrets.rs:125` | `a_non_token_entry_and_an_unknown_name_are_unknown` | Non-token entry and unknown name both yield Unknown error | gap | missing: typed secret-kind check on resolution; owner scarlett-runtime secret provider |
| `lib/components/fabro-petri/src/secrets.rs:138` | `a_dynamic_secret_registers_once_and_masks_at_once` | Runtime-registered secret masks immediately; duplicate name rejected | gap | missing: dynamic secret registration feeding masker; owner scarlett-runtime secret provider |
| `lib/components/fabro-petri/src/secrets.rs:162` | `a_shared_provider_delegates` | Shared secret provider delegates resolve and masker to inner | gap | out of engine scope: secret provider wrapper (infrastructure) |

### `lib/components/fabro-petri/src/stage_credentials.rs`

| file:line | test | behaviour asserted | class | covering Scarlett test / missing capability |
|---|---|---|---|---|
| `lib/components/fabro-petri/src/stage_credentials.rs:480` | `default_origin_access_does_not_request_an_api_token` | Default repo access requests no API token; declared extra repos do | gap | out of engine scope: GitHub credential scoping for stages |
| `lib/components/fabro-petri/src/stage_credentials.rs:515` | `a_running_process_reads_renewed_git_credentials_and_release_cleans_up` | Running git credential helper sees renewed token; release cleans up | gap | out of engine scope: git credential helper renewal in sandbox |
| `lib/components/fabro-petri/src/stage_credentials.rs:589` | `a_container_gets_the_managed_token_but_no_store_configuration` | Container receives managed token replacing explicit one; no helper config | gap | out of engine scope: container credential injection |
| `lib/components/fabro-petri/src/stage_credentials.rs:641` | `declared_api_tokens_reach_processes_and_replace_explicit_values` | Declared integration token reaches child process, replaces explicit value | gap | out of engine scope: integration token injection into sandbox processes |

### `lib/components/fabro-petri/tests/agent_usage.rs`

| file:line | test | behaviour asserted | class | covering Scarlett test / missing capability |
|---|---|---|---|---|
| `lib/components/fabro-petri/tests/agent_usage.rs:130` | `a_fallback_mid_prompt_keeps_each_routes_usage_under_its_model` | Mid-prompt fallback attributes each route's requests to its own model | gap | missing: model fallback routing within one prompt and per-route usage attribution; owner scarlett-runtime agents/model routing (no fallback in src/agents) |

### `lib/components/fabro-petri/tests/blobs.rs`

| file:line | test | behaviour asserted | class | covering Scarlett test / missing capability |
|---|---|---|---|---|
| `lib/components/fabro-petri/tests/blobs.rs:39` | `a_large_output_round_trips_through_the_blob_table` | Large command output offloaded to blob table; run succeeds; records keep inline text | gap | missing: durable blob offload of large outputs during a run; owner scarlett-runtime flow store |

### `lib/components/fabro-petri/tests/daytona.rs`

| file:line | test | behaviour asserted | class | covering Scarlett test / missing capability |
|---|---|---|---|---|
| `lib/components/fabro-petri/tests/daytona.rs:21` | `daytona_runs_request_container_runner_snapshots` | Default resources request container runner snapshot with 2 CPU, 4 GB | gap | out of engine scope: Daytona provider resource mapping |
| `lib/components/fabro-petri/tests/daytona.rs:26` | `daytona_runs_forward_configured_resources_in_provider_units` | Configured CPU/memory/disk forwarded in provider units | gap | out of engine scope: Daytona provider resource mapping |
| `lib/components/fabro-petri/tests/daytona.rs:41` | `daytona_accepts_an_explicit_disk_matching_the_provider_default` | Explicit 3 GB disk accepted and forwarded | gap | out of engine scope: Daytona provider resource mapping |
| `lib/components/fabro-petri/tests/daytona.rs:55` | `daytona_decimal_memory_meets_the_runner_minimum_without_defaulting_disk` | Decimal 4 GB memory meets runner minimum; disk left unset | gap | out of engine scope: Daytona provider resource mapping |
| `lib/components/fabro-petri/tests/daytona.rs:189` | `daytona_create_requests_enforce_block_and_preserve_allow_all` | Network block flag set for Block, absent for AllowAll on create | gap | out of engine scope: Daytona sandbox create request |

### `lib/components/fabro-petri/tests/git_identity.rs`

| file:line | test | behaviour asserted | class | covering Scarlett test / missing capability |
|---|---|---|---|---|
| `lib/components/fabro-petri/tests/git_identity.rs:185` | `configured_identity_reaches_commands_agents_and_checkpoints` | Configured author identity reaches commands, agents and checkpoints | gap | out of engine scope: git identity propagation in sandbox and checkpoint commits |
| `lib/components/fabro-petri/tests/git_identity.rs:195` | `default_identity_reaches_commands_agents_and_checkpoints` | Default identity reaches commands, agents and checkpoints | gap | out of engine scope: git identity propagation in sandbox and checkpoint commits |
| `lib/components/fabro-petri/tests/git_identity.rs:200` | `partial_identity_reaches_commands_agents_and_checkpoints` | Partially configured identity reaches commands, agents and checkpoints | gap | out of engine scope: git identity propagation in sandbox and checkpoint commits |

### `lib/components/fabro-petri/tests/host_tools.rs`

| file:line | test | behaviour asserted | class | covering Scarlett test / missing capability |
|---|---|---|---|---|
| `lib/components/fabro-petri/tests/host_tools.rs:155` | `a_petri_stage_calls_a_run_tool_bound_to_the_run` | Stage's run tool posts child run with run as parent_id and exact args | gap | missing: run-bound tool API creating child runs with parent id; owner scarlett-runtime tool registry |
| `lib/components/fabro-petri/tests/host_tools.rs:236` | `the_projection_lists_the_stages_tools_and_marks_the_one_called` | Projection lists stage's run tools and marks the called one | gap | missing: tool-call projection listing advertised tools with called marker; owner scarlett-runtime projection |
| `lib/components/fabro-petri/tests/host_tools.rs:337` | `services_for_another_run_give_the_stage_no_run_tools` | Services bound to another run advertise no run tools | gap | missing: per-run tool scoping of advertised tools; owner scarlett-runtime tool registry |

### `lib/components/fabro-petri/tests/model.rs`

| file:line | test | behaviour asserted | class | covering Scarlett test / missing capability |
|---|---|---|---|---|
| `lib/components/fabro-petri/tests/model.rs:32` | `a_model_call_authenticates_through_the_vault_and_skills_read_the_home` | Model call authenticates from vault-only key; skills dir read from home | gap | out of engine scope: vault-backed model credentials and skills home (infrastructure) |
| `lib/components/fabro-petri/tests/model.rs:113` | `model_session_headers_follow_run_identity_on_start_and_resume` | x-session-id header equals run identity on start and on resume | gap | missing: run-identity session header on model calls across start and resume; owner scarlett-runtime model client (no x-session-id in Scarlett tests) |

### `lib/components/fabro-petri/tests/prune.rs`

| file:line | test | behaviour asserted | class | covering Scarlett test / missing capability |
|---|---|---|---|---|
| `lib/components/fabro-petri/tests/prune.rs:98` | `a_finished_runs_host_workspace_is_deleted_once_and_a_held_run_is_refused` | Finished run's host workspace deleted once; held run refused | gap | out of engine scope: host workspace retention and deletion (sandbox/workspace) |
| `lib/components/fabro-petri/tests/prune.rs:211` | `a_provider_petri_does_not_serve_is_refused_before_the_store_is_opened` | Prune of unsupported provider fails before opening the store | gap | out of engine scope: prune provider dispatch (infrastructure) |

### `lib/components/fabro-petri/tests/secrets.rs`

| file:line | test | behaviour asserted | class | covering Scarlett test / missing capability |
|---|---|---|---|---|
| `lib/components/fabro-petri/tests/secrets.rs:50` | `a_secret_reaches_the_command_and_is_masked_in_every_record` | Vault secret reaches command plaintext; masked in every stored record | partial | Covered by flow/tests/arena.rs:153 and durable_flow/owner_redaction.rs:83 for symbolic and redacted values only; missing: plaintext delivery to a running command and masking of every persisted record |
| `lib/components/fabro-petri/tests/secrets.rs:104` | `a_secret_nobody_provides_fails_the_command` | Command with unprovided secret fails with "no secret named" | gap | missing: failure when a referenced secret cannot be resolved at run time; owner scarlett-runtime secret provider (turn_paramnull.rs:26 only renders lazy secret config) |

### `lib/components/fabro-petri/tests/skills.rs`

| file:line | test | behaviour asserted | class | covering Scarlett test / missing capability |
|---|---|---|---|---|
| `lib/components/fabro-petri/tests/skills.rs:120` | `authored_skill_commands_preserve_workflow_context_and_output_requirements` | Authored /skill expands with workflow goal, prior output and output contract | gap | missing: skill-command expansion into native prompt with workflow context and output contract; owner scarlett-flow/runtime prompt assembly |
| `lib/components/fabro-petri/tests/skills.rs:156` | `absent_native_prompt_segments_do_not_emit_empty_model_text_blocks` | Empty prompt segments omitted; no empty text blocks sent to model | gap | missing: native prompt segment assembly omitting empty segments; owner scarlett-runtime prompt assembly |

### `lib/components/fabro-petri/tests/stage_files.rs`

| file:line | test | behaviour asserted | class | covering Scarlett test / missing capability |
|---|---|---|---|---|
| `lib/components/fabro-petri/tests/stage_files.rs:23` | `compact_successor_receives_tracked_native_files` | Compact-fidelity successor receives files edited by a prior native stage | gap | missing: compact fidelity carrying tracked native file edits to successor; owner scarlett-runtime fidelity/compaction |

## Part F
### `lib/components/fabro-checkpoint/src/trailer.rs`

| Upstream file:line | Test name | Area | Class | Covering test |
|---|---|---|---|---|
| `lib/components/fabro-checkpoint/src/trailer.rs:94` | `append_to_simple_message` | checkpoint | gap | gap: git checkpoint commit trailer encode/append; no Scarlett writer (checkpoints are DB rows, scarlett-runtime/src/pg/workflow_run_checkpoints.rs) |
| `lib/components/fabro-checkpoint/src/trailer.rs:103` | `append_to_message_with_existing_trailer` | checkpoint | gap | gap: git checkpoint commit trailer append after existing trailer block; owner would be a scarlett-runtime git checkpoint writer (absent) |
| `lib/components/fabro-checkpoint/src/trailer.rs:116` | `append_to_message_with_body_no_trailer` | checkpoint | gap | gap: git checkpoint commit trailer append after prose body; owner scarlett-runtime git checkpoint writer (absent) |
| `lib/components/fabro-checkpoint/src/trailer.rs:129` | `parse_finds_trailer` | checkpoint | gap | gap: parse checkpoint id trailer from commit message; no git checkpoint reader in Scarlett |
| `lib/components/fabro-checkpoint/src/trailer.rs:135` | `parse_finds_trailer_among_multiple` | checkpoint | gap | gap: parse named trailer among multiple trailers from commit message; no git checkpoint reader in Scarlett |
| `lib/components/fabro-checkpoint/src/trailer.rs:146` | `parse_returns_none_when_missing` | checkpoint | gap | gap: absent-trailer parse returns none; no git checkpoint reader in Scarlett |
| `lib/components/fabro-checkpoint/src/trailer.rs:152` | `parse_returns_none_on_empty_message` | checkpoint | gap | gap: empty commit message parse returns none; no git checkpoint reader in Scarlett |
| `lib/components/fabro-checkpoint/src/trailer.rs:157` | `format_message_subject_only` | checkpoint | gap | gap: format commit message from subject only; no git checkpoint message formatter in Scarlett |
| `lib/components/fabro-checkpoint/src/trailer.rs:163` | `format_message_with_body` | checkpoint | gap | gap: format commit message with subject and body; no git checkpoint message formatter in Scarlett |
| `lib/components/fabro-checkpoint/src/trailer.rs:169` | `format_message_with_trailers` | checkpoint | gap | gap: format commit message with trailers and no body; no git checkpoint message formatter in Scarlett |
| `lib/components/fabro-checkpoint/src/trailer.rs:187` | `format_message_with_body_and_trailers` | checkpoint | gap | gap: format commit message with body and trailers; no git checkpoint message formatter in Scarlett |

### `lib/components/fabro-dot/src/graphviz.rs`

| Upstream file:line | Test name | Area | Class | Covering test |
|---|---|---|---|---|
| `lib/components/fabro-dot/src/graphviz.rs:190` | `quotes_dotted_attribute_keys` | graph | gap | out of engine scope: DOT source normalization; docs/native-workflow-goals.md forbids DOT authoring (YAML scarlett/v1 only) |
| `lib/components/fabro-dot/src/graphviz.rs:201` | `quotes_known_fabro_dotted_attribute_keys` | graph | gap | out of engine scope: DOT source normalization of known Fabro keys; DOT excluded by native-workflow-goals.md |
| `lib/components/fabro-dot/src/graphviz.rs:216` | `preserves_subgraphs_defaults_and_bare_graph_attributes` | graph | gap | out of engine scope: DOT subgraph/default preservation during normalization; DOT excluded by native-workflow-goals.md |
| `lib/components/fabro-dot/src/graphviz.rs:235` | `quotes_ids_that_collide_with_keywords_or_need_escaping` | graph | gap | out of engine scope: DOT identifier quoting and escaping; DOT excluded by native-workflow-goals.md |
| `lib/components/fabro-dot/src/graphviz.rs:248` | `source_outside_the_subset_passes_through_unchanged` | graph | gap | out of engine scope: DOT pass-through normalization; DOT excluded by native-workflow-goals.md |

### `lib/components/fabro-dot/src/tests.rs`

| Upstream file:line | Test name | Area | Class | Covering test |
|---|---|---|---|---|
| `lib/components/fabro-dot/src/tests.rs:46` | `reads_the_shape_with_defaults_applied_and_chains_expanded` | graph | gap | out of engine scope: DOT parser defaults and chain expansion; Scarlett lowers YAML only (native-workflow-goals.md) |
| `lib/components/fabro-dot/src/tests.rs:74` | `parse_errors_carry_petri_code_and_position` | graph | gap | out of engine scope: DOT syntax error code and position; Scarlett has no DOT parser |
| `lib/components/fabro-dot/src/tests.rs:90` | `visits_every_reference_kind_once_in_declaration_order` | graph | gap | out of engine scope: DOT reference enumeration order; Scarlett has no DOT reference visitor |
| `lib/components/fabro-dot/src/tests.rs:114` | `references_carry_the_attribute_position` | graph | gap | out of engine scope: DOT attribute position on references; Scarlett has no DOT parser |
| `lib/components/fabro-dot/src/tests.rs:124` | `node_defaults_reach_every_node_declared_under_them` | graph | gap | out of engine scope: DOT node default scoping into subgraphs; DOT excluded by native-workflow-goals.md |
| `lib/components/fabro-dot/src/tests.rs:148` | `imported_graphs_do_not_emit_model_stylesheet` | graph | gap | out of engine scope: DOT imported-graph stylesheet suppression; DOT excluded by native-workflow-goals.md |
| `lib/components/fabro-dot/src/tests.rs:162` | `empty_goal_and_non_string_attributes_are_not_references` | graph | gap | out of engine scope: DOT empty-goal and non-string attribute filtering; DOT excluded by native-workflow-goals.md |
| `lib/components/fabro-dot/src/tests.rs:174` | `rejects_template_syntax_in_references_before_visiting` | graph | gap | out of engine scope: DOT reference template-syntax rejection; DOT excluded by native-workflow-goals.md (YAML checks live in scarlett-flow check/) |
| `lib/components/fabro-dot/src/tests.rs:232` | `checked_in_workflows_keep_their_shape_and_references` | graph | gap | out of engine scope: snapshot of upstream DOT bundles; Scarlett has no DOT workflows to snapshot |

### `lib/components/fabro-graphviz/src/render.rs`

| Upstream file:line | Test name | Area | Class | Covering test |
|---|---|---|---|---|
| `lib/components/fabro-graphviz/src/render.rs:126` | `apply_direction_rewrites_rankdir` | graph | gap | out of engine scope: Graphviz rankdir rewrite for DOT rendering; Scarlett has no DOT rendering |
| `lib/components/fabro-graphviz/src/render.rs:133` | `inject_style_defaults_adds_graph_defaults` | graph | gap | out of engine scope: Graphviz style default injection; Scarlett has no DOT rendering |
| `lib/components/fabro-graphviz/src/render.rs:141` | `postprocess_svg_removes_white_background` | graph | gap | out of engine scope: SVG post-processing for Graphviz output; Scarlett has no Graphviz rendering |
| `lib/components/fabro-graphviz/src/render.rs:150` | `render_dot_produces_svg` | graph | gap | out of engine scope: DOT-to-SVG rendering; DOT excluded by native-workflow-goals.md |
| `lib/components/fabro-graphviz/src/render.rs:156` | `render_dot_accepts_leading_comment_with_template_braces` | graph | gap | out of engine scope: DOT render with leading comment and template braces; DOT excluded |
| `lib/components/fabro-graphviz/src/render.rs:172` | `render_dot_complex_graph` | graph | gap | out of engine scope: DOT clusters render to SVG; DOT excluded by native-workflow-goals.md |
| `lib/components/fabro-graphviz/src/render.rs:197` | `render_dot_invalid_source_returns_error` | graph | gap | out of engine scope: DOT render error on invalid source; DOT excluded by native-workflow-goals.md |
| `lib/components/fabro-graphviz/src/render.rs:203` | `render_dot_accepts_fabro_dotted_attribute_keys` | graph | gap | out of engine scope: DOT render with dotted attribute keys; DOT excluded by native-workflow-goals.md |
| `lib/components/fabro-graphviz/src/render.rs:218` | `renderable_dot_normalizes_fabro_source_for_graphviz` | graph | gap | out of engine scope: DOT source normalization before Graphviz; DOT excluded by native-workflow-goals.md |
| `lib/components/fabro-graphviz/src/render.rs:236` | `render_dot_compatibility_corpus_produces_svg` | graph | gap | out of engine scope: DOT compatibility corpus render to SVG; DOT excluded by native-workflow-goals.md |

## Part G
### lib/components/fabro-interview/src/auto_approve.rs
| lib/components/fabro-interview/src/auto_approve.rs:54 | yes_no_returns_yes | auto-approver answers YesNo question with Yes | gap | auto-answer policy for ask steps absent: no auto-approve of ask questions (owner: scarlett-runtime/src/flow/owner/policy.rs, proposed) |
| lib/components/fabro-interview/src/auto_approve.rs:62 | confirmation_returns_yes | auto-approver answers Confirmation question with Yes | gap | auto-answer policy for ask steps absent (owner: scarlett-runtime/src/flow/owner/policy.rs, proposed) |
| lib/components/fabro-interview/src/auto_approve.rs:70 | multiple_choice_returns_first_option | auto-approver selects first option key and its option record | gap | auto-answer of multiple-choice ask by first option absent; ask options not modeled (scarlett-flow ask-step config + owner/policy.rs, proposed) |
| lib/components/fabro-interview/src/auto_approve.rs:101 | multiple_choice_no_options_returns_auto_approved | auto-approver with no options returns text "auto-approved" | gap | auto-answer fallback text absent; no ask auto-approval (owner: scarlett-runtime/src/flow/owner/policy.rs, proposed) |
| lib/components/fabro-interview/src/auto_approve.rs:109 | freeform_returns_auto_approved | auto-approver freeform answer is text "auto-approved" in both value and text | gap | auto-answer of freeform ask absent (owner: scarlett-runtime/src/flow/owner/policy.rs, proposed) |
### lib/components/fabro-interview/src/control.rs
| lib/components/fabro-interview/src/control.rs:153 | submit_before_ask_buffers_answer | answer submitted before any question is registered is accepted | gap | pre-ask answer buffering absent: Scarlett accepts answers only for queued wait steps (owner: scarlett-runtime/src/flow/owner/api/answer.rs + flow/store/waits.rs) |
| lib/components/fabro-interview/src/control.rs:160 | register_then_submit_delivers_answer | ask awaiting answer resolves with submitted Yes | covered | scarlett-runtime/tests/durable_flow/fabro_gate.rs::approval_after_owner_takeover_selects_ship_and_never_revise; scarlett-flow/tests/fabro_flow/human.rs::approve_selects_ship_and_no_other_branch |
| lib/components/fabro-interview/src/control.rs:176 | submit_before_register_buffers_answer | answer submitted before ask is delivered to later ask as No | gap | pre-ask answer buffering absent (owner: scarlett-runtime/src/flow/owner/api/answer.rs + flow/store/waits.rs) |
| lib/components/fabro-interview/src/control.rs:190 | duplicate_buffered_answer_is_rejected | second submit for same question rejected with AlreadyResolved, first kept | partial | scarlett-runtime/tests/durable_flow/owner_flow/answer.rs::duplicate_answer_different_body_first_wins; missing: typed AlreadyResolved error (Scarlett returns bool false) and pre-ask buffering |
| lib/components/fabro-interview/src/control.rs:203 | interrupt_all_interrupts_pending_questions | pending question resolves to Interrupted when interrupt-all issued | gap | no interrupt verb or Interrupted outcome; nearest cancel (scarlett-runtime/src/flow/owner/api cancel_execution) yields Cancelled only; owner: flow/owner/api (interrupt control, proposed) |
| lib/components/fabro-interview/src/control.rs:219 | ask_after_interrupt_all_returns_interrupted | question asked after interrupt-all immediately returns Interrupted | gap | no Interrupted outcome for late asks; owner: scarlett-runtime/src/flow/owner/api (interrupt control, proposed) |
| lib/components/fabro-interview/src/control.rs:231 | cancel_all_cancels_pending_questions | pending question resolves to Cancelled on cancel-all | partial | scarlett-runtime/tests/durable_flow/owner_flow/answer.rs::queued_cancellation_blocks_answer; scarlett-flow/tests/fabro_flow/human.rs::an_unanswered_gate_takes_the_explicit_failure_path_not_approval; missing: durable pending ask step ending Cancelled and routed |
| lib/components/fabro-interview/src/control.rs:247 | ask_after_cancel_all_returns_cancelled | question asked after cancel-all immediately returns Cancelled | partial | scarlett-runtime/tests/durable_flow/owner_flow/cancel_execution.rs::queued_cancellation_prevents_nested_workflow_start (answers after cancel rejected); missing: late ask resolving Cancelled without waiting |
### lib/components/fabro-interview/src/control_protocol.rs
| lib/components/fabro-interview/src/control_protocol.rs:361 | interview_answer_round_trips_through_json | interview.answer envelope serializes to exact JSON and parses back | gap | no typed answer envelope with actor principal; answers are raw JSON values (owner: scarlett-runtime/src/flow/owner/api/answer.rs, proposed typed envelope) |
| lib/components/fabro-interview/src/control_protocol.rs:377 | cancel_run_round_trips_through_json | run.cancel envelope exact JSON round trip | partial | scarlett-runtime/tests/durable_flow/owner_flow/cancel_execution.rs::cancellation_is_root_only_deduplicated_and_namespaced; missing: serialized run.cancel envelope (wire format) |
| lib/components/fabro-interview/src/control_protocol.rs:387 | pause_run_round_trips_through_json | run.pause envelope exact JSON round trip | gap | no per-run pause; dispatcher/pause.rs is global file switch only (owner: scarlett-runtime/src/flow/owner, per-run pause state) |
| lib/components/fabro-interview/src/control_protocol.rs:397 | unpause_run_round_trips_through_json | run.unpause envelope exact JSON round trip | gap | no per-run unpause (owner: scarlett-runtime/src/flow/owner, per-run pause state) |
| lib/components/fabro-interview/src/control_protocol.rs:407 | steer_append_round_trips_through_json | run.steer envelope with text and actor round trips | gap | no steer message to running run (owner: scarlett-runtime/src/flow/owner/turn/dispatch.rs, proposed steer inbox) |
| lib/components/fabro-interview/src/control_protocol.rs:421 | interrupt_round_trips_through_json | run.interrupt envelope with optional stage round trips | gap | no interrupt control for a stage (owner: scarlett-runtime/src/flow/owner/api, proposed) |
| lib/components/fabro-interview/src/control_protocol.rs:435 | interrupt_then_steer_round_trips_through_json | run.interrupt_then_steer envelope with stage and text round trips | gap | no interrupt-then-steer control (owner: scarlett-runtime/src/flow/owner/api, proposed) |
| lib/components/fabro-interview/src/control_protocol.rs:453 | pair_start_round_trips_through_json | pair start envelope with target stage and no session/model leakage | gap | no pair session concept (owner: scarlett-runtime/src/flow/owner, proposed pair sessions) |
| lib/components/fabro-interview/src/control_protocol.rs:483 | pair_message_and_end_round_trip_through_json | pair message and pair end envelopes round trip | gap | no pair message or end control (owner: scarlett-runtime/src/flow/owner, proposed pair sessions) |
| lib/components/fabro-interview/src/control_protocol.rs:508 | a_request_id_rides_a_steer_or_an_interrupt_and_nothing_else | request_id attaches to steer/interrupt only; pause ignores it | partial | scarlett-runtime/src/flow/owner/api.rs submit(request_id) dedupes recheck/cancel/control; missing: request_id on steer/interrupt envelopes and its rejection for pause |
| lib/components/fabro-interview/src/control_protocol.rs:536 | a_steer_without_a_request_id_still_parses | steer JSON lacking request_id parses with None | gap | no steer envelope parser (owner: scarlett-runtime/src/flow/owner/api, proposed steer control) |
| lib/components/fabro-interview/src/control_protocol.rs:545 | control_acks_round_trip_through_json | WorkerControlAck delivered and refused outcomes round trip | gap | no control acknowledgement envelope; submit APIs return bool (owner: scarlett-runtime/src/flow/owner/api, proposed ack type) |
| lib/components/fabro-interview/src/control_protocol.rs:571 | delivery_frame_round_trips_through_json | delivery frame with local id and envelope round trips | gap | no delivery frame with local id; inbox rows are the closest mechanism (owner: scarlett-runtime/src/flow/store/waits.rs or inbox, proposed frame type) |
### lib/components/fabro-interview/src/lib.rs
| lib/components/fabro-interview/src/lib.rs:221 | question_type_display | question type names render as yes_no, multiple_choice, multi_select, freeform, confirmation | gap | no question-type taxonomy; ask step takes literal question only (scarlett-flow ask-step config, yaml_questions.rs rejects nonliteral) |
| lib/components/fabro-interview/src/lib.rs:230 | question_new | new question has empty id, no options, no default, no timeout, no metadata | gap | question record with options, default, freeform and review target absent (scarlett-flow ask-step config) |
| lib/components/fabro-interview/src/lib.rs:245 | answer_yes | Answer::yes has Yes value and no selected option or text | partial | scarlett-flow/tests/fabro_flow/human.rs::approve_selects_ship_and_no_other_branch; missing: typed Yes answer kind (answers are JSON strings) |
| lib/components/fabro-interview/src/lib.rs:253 | answer_no | Answer::no has No value | partial | scarlett-flow/tests/fabro_flow/human.rs::revise_selects_the_revision_branch; missing: typed No answer kind |
| lib/components/fabro-interview/src/lib.rs:259 | answer_cancelled | Answer::cancelled has Cancelled value | partial | scarlett-flow/tests/fabro_flow/human.rs::an_unanswered_gate_takes_the_explicit_failure_path_not_approval (Status::Cancelled routed); missing: typed answer kind |
| lib/components/fabro-interview/src/lib.rs:265 | answer_skipped | Answer::skipped has Skipped value | gap | no Skipped outcome in answer or step status model (owner: scarlett-flow engine Status, proposed) |
| lib/components/fabro-interview/src/lib.rs:271 | answer_interrupted | Answer::interrupted has Interrupted value | gap | no Interrupted outcome (owner: scarlett-flow engine Status and owner answer path, proposed) |
| lib/components/fabro-interview/src/lib.rs:277 | answer_timeout | Answer::timeout has Timeout value | partial | scarlett-flow/tests/fabro_flow/human.rs::an_unanswered_gate_takes_the_explicit_failure_path_not_approval (TimedOut routed to failure edge); missing: typed Timeout answer kind |
| lib/components/fabro-interview/src/lib.rs:283 | answer_selected | Answer::selected keeps key and full option record | partial | scarlett-flow/tests/fabro_flow/human.rs::approve_selects_ship_and_no_other_branch (key routes); missing: option label/description/preview record |
| lib/components/fabro-interview/src/lib.rs:296 | answer_text | Answer::text stores text in value and text field | partial | scarlett-flow/tests/yaml_questions.rs::answer_reaches_finish_and_replays (answer string flows downstream); missing: separate typed text answer |
| lib/components/fabro-interview/src/lib.rs:303 | question_option_eq | two InterviewOption values with equal fields compare equal | gap | InterviewOption type absent; ask options not modeled (scarlett-flow ask-step config) |
| lib/components/fabro-interview/src/lib.rs:320 | answer_value_variants | distinct answer variants compare unequal; same payloads compare equal | partial | scarlett-flow/tests/fabro_flow/human.rs::an_unanswered_gate_takes_the_explicit_failure_path_not_approval (Failure, TimedOut, Cancelled take same failure edge, not distinct answers); missing: typed answer variants |
| lib/components/fabro-interview/src/lib.rs:336 | question_type_multi_select_exists | MultiSelect question type can be constructed | gap | no multi-select ask type (scarlett-flow ask-step config) |
| lib/components/fabro-interview/src/lib.rs:342 | control_interviewer_routes_answers_by_question_id | answer for q-1 reaches only the ask registered under q-1 | partial | scarlett-runtime/tests/durable_flow/owner_flow/answer.rs::stale_and_future_execution_answers_are_misses_without_side_effects (answer keyed to its own step); missing: routing by question id and multi-question isolation test |

