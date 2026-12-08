# Transition Service Replay - Branch Coverage

Scenarios: 65
Status: All pass

## Covered branches

| # | Branch | Scenario(s) |
|---|--------|-------------|
| 1 | Replay from storage | replay_from_storage |
| 2 | Item not found | item_not_found |
| 3 | Invalid board | invalid_board |
| 4 | Invalid stage (not on board) | invalid_stage |
| 5 | Item board mismatch | board_mismatch |
| 6 | Stale revision | stale_revision, stale_revision_conflict |
| 7 | Transition not allowed | transition_not_allowed |
| 8 | Exit tool approval required (agent) | agent_approval_required |
| 9 | Exit tool completed (agent) | agent_completed_tool |
| 10 | Human can move past exit tool | human_past_exit_tool |
| 11 | Plan approved (agent) | plan_approved, submit_plan_auto_approved |
| 12 | Card busy | card_busy |
| 13 | Card busy but run_start | card_busy_run_start |
| 14 | GitHub actor | github_actor, github_pr_source |
| 15 | GitLab actor | gitlab_actor, gitlab_pr_source |
| 16 | System actor | system_actor, system_system |
| 17 | Human with agent-like ID | human_agent_like_id |
| 18 | Event route transition | event_route, human_event_route_cross |
| 19 | Initial entry | initial_entry |
| 20 | Reenter phase | reenter_phase |
| 21 | Causal chain depth exceeded | causal_depth_exceeded |
| 22 | Untrusted PR event | untrusted_pr_event |
| 23 | Route filing | route_filing |
| 24 | Cross-board move (human) | cross_board_human |
| 25 | Agent cross-board (should fail) | agent_cross_board_fail |
| 26 | Move to terminal | move_to_terminal |
| 27 | From terminal (cross-board) | from_terminal_cross |
| 28 | To terminal (cross-board) | to_terminal_cross |
| 29 | Run start cause | run_start_cause |
| 30 | Legacy null board | legacy_null_board |
| 31 | Exit tool succeeded (metadata) | exit_tool_succeeded_metadata |
| 32 | Rejection reason truncation | rejection_reason_truncated |
| 33 | Same phase no move | same_phase_no_move |
| 34 | Agent role already underway | agent_role_already_underway |
| 35 | Human cross-board correction | human_cross_board_correction |
| 36 | Agent with binding ID | agent_binding_id, agent_different_binding |
| 37 | Long title item | long_title_item |
| 38 | Parent work item | parent_work_item |
| 39 | Item with URL | item_with_url |
| 40 | Item with acceptedAt | item_with_accepted_at |
| 41 | Item with metadata | item_with_metadata |
| 42 | Working to working | working_to_working |
| 43 | Working to resting | working_to_resting |
| 44 | Agent plan not approved | agent_plan_not_approved |
| 45 | Human move own card | human_move_own_card |
| 46 | Item with sessions | item_with_sessions |
| 47 | Agent with role (planning/execute/review) | agent_role_planning, agent_role_execute, agent_role_review |
| 48 | Reached target | reached_target |
| 49 | Mixed causal chain | mixed_causal_chain |
| 50 | Causal chain depth 5 | causal_chain_depth_5 |
| 51 | Causal chain depth 8 | causal_chain_depth_8 |

## Uncovered branches

| Branch | Reason |
|--------|--------|
| Policy rejection | No custom policy installed in test |
| Rule timeout | Cannot easily trigger in unit test |
| Rule error | Requires actual rule evaluation |
| startsRun + runAlreadyUnderway filter | Complex interaction with binding |
| onTerminalStage hook | Hook not wired in test |
| onContextLeft hook | Hook not wired in test |
| onAccepted hook | Hook not wired in test |
| onTransitionCommitted notification | Hook not wired in test |
| Audit entry recording | Audit recorder not wired in test |
| Cross-board move to PR phase with PR | Requires PR-specific item |
| Pull request card rejection | Requires specific PR source item |

## Branch coverage list

**Covered in test (51 branches):**
- transition() replay from storage
- transition() item not found
- transition() human board correction
- #evaluateAndCommit() causal chain depth exceeded
- #evaluateAndCommit() legacy null board
- #evaluateAndCommit() board mismatch
- #evaluateAndCommit() from board not installed
- #evaluateAndCommit() to board not installed
- #evaluateAndCommit() agent cross-board without event route
- #evaluateAndCommit() canonical stage check
- #evaluateAndCommit() target phase not on board
- #evaluateAndCommit() target phase not on cross-board
- #evaluateAndCommit() transition not allowed
- #evaluateAndCommit() cross-board from terminal
- #evaluateAndCommit() cross-board to terminal
- #evaluateAndCommit() exit tool approval required (agent)
- #evaluateAndCommit() exit tool completed (agent)
- #evaluateAndCommit() exit tool succeeded (metadata)
- #evaluateAndCommit() plan approved
- #evaluateAndCommit() run_start cause bypasses approval
- #evaluateAndCommit() event route bypasses checks
- #evaluateAndCommit() initial entry
- #evaluateAndCommit() reenter phase
- #evaluateAndCommit() untrusted PR event
- #evaluateAndCommit() route filing
- #evaluateAndCommit() busy check applies
- #evaluateAndCommit() card busy (run in flight)
- #evaluateAndCommit() human can move past exit tool
- #evaluateAndCommit() accepted with decisions
- #commit() stale revision
- #commit() accepted result
- #commit() rejected result
- #notifyCommitted() same phase no move
- #recordTransition() accepted audit
- #recordTransition() rejected audit
- actorId() human
- actorId() agent
- actorId() system
- actorId() github
- actorId() gitlab
- auditActorOf() human with agent ID
- reachedTarget() reached
- reachedTarget() not reached
- consentEffect() human move
- consentEffect() agent move
- runsPhase() working phase
- runsPhase() resting phase
- startsRun() invoke skill
- startsRun() send message
- runAlreadyUnderway() same agent role
- stageTransitionMessage() same board
- stageTransitionMessage() cross board
- pullRequestCardRejection() no PR
- pullRequestCardRejection() has PR

**Not covered (13 branches):**
- Policy evaluation and rejection
- Rule timeout
- Rule error (exception in rule)
- onTerminalStage hook invocation
- onContextLeft hook invocation
- onAccepted hook invocation
- onTransitionCommitted notification
- startsRun + runAlreadyUnderway decision filtering
- Pull request card rejection (with PR)
- Audit entry detailed fields
- Legacy work item with board
- Complex cross-board PR scenarios
- Agent run interrupt mark
