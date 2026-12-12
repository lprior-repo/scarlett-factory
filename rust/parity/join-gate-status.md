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
- run-factory-mastra-api-agent-controller-http-oracle
- run-factory-mastra-api-agent-stream-memory-http-oracle
- run-factory-mastra-api-agents-http-oracle
- run-factory-mastra-api-datasets-http-oracle
- run-factory-mastra-api-gate-http-oracle
- run-factory-mastra-api-mcp-http-oracle
- run-factory-mastra-api-observability-http-oracle
- run-factory-mastra-api-scores-http-oracle
- run-factory-mastra-api-workflows-http-oracle
- run-factory-method-fallthrough-http-oracle
- run-factory-request-gate-http-oracle
- run-factory-rule-ingestion-http-oracle
- run-factory-session-reads-http-oracle
- run-factory-status-voice-http-oracle
- run-factory-work-item-routes-http-oracle

## Failure categories

- Real behavior gaps (native 501 `native_route_unavailable` or body/status diffs): session reads, controller thread-messages, agent stream-memory, session-repository, session-sandbox-start, session-active-run, agent-controller-discovery, default-model-catalog, decision-list, tool-run, manual-run-delegates, intake reroute/legacy-reroute, sandbox-envs, board-paths, github-pat, integration-readiness, mastra-api agents/datasets/scores/workflows/gate, method-fallthrough (85 of 1231 cases differ, mostly malformed-id 500 vs native 404/400), rule-ingestion, status-voice.
- Non-deterministic noise needing a wildcard: oauth-start random sessionId.
- Harness/lab problems, not port gaps: manual-run-preflight (no package.json in recording dir), provider-capability-source (pinned source unavailable), webhook-ingress (dropdb socket), resting-transitions (SQL insert error), intake-mutations (jq parse), agent-controller oracle (jq filter), work-item-routes (target-reaper-scratch under sandbox HOME), curl 10s timeouts on debug build in mcp/observability/request-gate oracles, jira-platform-status.
- status-voice: regenerate with `regen-factory-status-voice-versions.sh` before judging.

Logs: `~/.cache/tmp/replay-logs/sr.*/<script>.run.log`. This gate is distinct from the app-lift replay gate recorded in `rust-anything-gate-status.md`.
