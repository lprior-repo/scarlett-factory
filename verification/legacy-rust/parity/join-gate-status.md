# Join gate status (2026-12-11)

`run-all-replays.sh` against the disposable lab, native `rust-anything` recorder, debug `rust/app` binary at `65faf7feec`.
The run exceeded the one-hour tool cap, so it was executed in three resumed segments covering all 167 scripts (173 invocations): 133 passed, 40 failed. The gate is red.

## Failing invocations

- replay-agent-controller-discovery
- replay-board-paths
- replay-default-model-catalog
- replay-factory-decision-list
- replay-factory-intake-reroute
- replay-factory-intake-route-again-live-rules
- replay-factory-legacy-reroute
- replay-factory-sandbox-envs
- replay-factory-source-control
- replay-factory-tool-run
- replay-factory-webhook-ingress
- replay-github-pat
- replay-integration-readiness
- replay-jira-platform-status
- replay-manual-run-delegates
- replay-manual-run-preflight
- replay-oauth-start
- replay-provider-capability-source
- replay-resting-transitions
- replay-session-active-run
- replay-session-repository
- replay-session-sandbox-start
- run-factory-controller-thread-messages-http-oracle
- run-factory-intake-catalog-http-oracle
- run-factory-intake-mutations-http-oracle
- run-factory-scarlett-api-agent-controller-http-oracle
- run-factory-scarlett-api-agent-stream-memory-http-oracle
- run-factory-scarlett-api-agents-http-oracle
- run-factory-scarlett-api-datasets-http-oracle
- run-factory-scarlett-api-gate-http-oracle
- run-factory-scarlett-api-mcp-http-oracle
- run-factory-scarlett-api-observability-http-oracle
- run-factory-scarlett-api-scores-http-oracle
- run-factory-scarlett-api-workflows-http-oracle
- run-factory-method-fallthrough-http-oracle
- run-factory-request-gate-http-oracle
- run-factory-rule-ingestion-http-oracle
- run-factory-session-reads-http-oracle
- run-factory-status-voice-http-oracle
- run-factory-work-item-routes-http-oracle

## Failure categories

- Real behavior gaps (native 501 `native_route_unavailable` or body/status diffs): session reads, controller thread-messages, agent stream-memory, session-repository, session-sandbox-start, session-active-run, agent-controller-discovery, default-model-catalog, decision-list, tool-run, manual-run-delegates, intake reroute/legacy-reroute, sandbox-envs, board-paths, github-pat, integration-readiness, scarlett-api agents/datasets/scores/workflows/gate, method-fallthrough (85 of 1231 cases differ, mostly malformed-id 500 vs native 404/400), rule-ingestion, status-voice.
- Non-deterministic noise needing a wildcard: oauth-start random sessionId.
- Harness/lab problems, not port gaps: manual-run-preflight (no package.json in recording dir), provider-capability-source (pinned source unavailable), webhook-ingress (dropdb socket), resting-transitions (SQL insert error), intake-mutations (jq parse), agent-controller oracle (jq filter), work-item-routes (target-reaper-scratch under sandbox HOME), curl 10s timeouts on debug build in mcp/observability/request-gate oracles, jira-platform-status.
- status-voice: regenerate with `regen-factory-status-voice-versions.sh` before judging.

Logs: `~/.cache/tmp/replay-logs/sr.*/<script>.run.log`. This gate is distinct from the app-lift replay gate recorded in `rust-anything-gate-status.md`.

## Follow-up (same day, after `52ae12e98c`)

Re-run per script against a rebuilt debug binary:

- Now passing: replay-manual-run-preflight, replay-jira-platform-status, run-factory-scarlett-api-agent-controller-http-oracle, run-factory-work-item-routes-http-oracle, run-factory-session-reads-http-oracle, run-factory-controller-thread-messages-http-oracle, replay-session-mutations (still passing).
- Harness fixes: resting-transitions fixture uuids and a dedicated card-gone fixture (item 7 had been moved to the Work board by the terminal step); manual-run-preflight records under the lab; work-item-routes nests the scratch root and pins the PG port; oracle curl timeouts raised to 60s; jira-platform-status accepts an ELF recorder.
- Route work: malformed project and repository ids answer the original's 500 `invalid input syntax for type uuid`; session mutations check the session before parsing the body; transcript reads answer `Thread not found` for a missing or foreign thread, return an empty page with the true total for oversized offsets, order rows by `createdAtZ` (falling back to local-time `createdAt`) with the original's locale tie-break, and canonicalize plain-string and format-1 content. Anything the narrow transcript route cannot decide falls through to the generic agent-controller handler, which validates the query; it no longer ends at 501.
- Still red: replay-resting-transitions (recovery step). The in-tree dispatch worker (`factory-dispatch-runtime.rs`) claims every `sendMessage` decision and its `execute` is a feed touch only, so a decision for a card with an active run binding is marked `succeeded` where the original leaves it `pending`. This is a route-slice gap, not a harness problem.
- Still red, unchanged: intake-mutations (native 400 `invalid_binding` vs original 404 html for some binding and config paths), the mcp, observability and request-gate oracles (first curl never returns on the debug build), webhook-ingress (GitLab note and merge-request hooks), provider-capability-source (pinned source unavailable), method-fallthrough (83 of 1231 cases differ, down from 85; the rest are Scarlett API validation bodies and intake routes the original lab does not serve).
- `units::factory_credential_writer` needs an isolated PostgreSQL and fails without one; unrelated to these changes.

## Focused rerun on 2026-12-12

The debug candidate passed the run queue (9 cases), resting transitions, seeded thread messages (30 cases), and agent controller discovery (62 cases) against the disposable original. The resting replay now checks an active binding with a distinct request ID so the earlier refusal cannot be replayed for another card. Recovery kept that binding's message pending with zero attempts. Rollback, feed, expired-lease recovery and shutdown drain passed. The credential writer test now starts its own PostgreSQL cluster.

The decision list matched all 16 recorded cases after the board compiler began using the working phase's runner context for the decision role. The default role is `work`. The same lookup determines whether stage history still permits retrying a failed decision. The thread create, delete, rename and cold list checks also passed.

The release candidate passed the five ordered QA-board requests and the decision action replay, including all 11 refusal cases and the database snapshot comparison. The fixtures block dispatcher claims and retry-to-proposal writes on their own rows to keep background work separate from the HTTP checks.

These results cover selected scripts. The last complete join gate above remains red.
