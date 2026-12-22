# Slice 02: full path replay

- Implementation commit: `1b26daea`
- Parent and stack base: `7c431e8b` (slice 01 tip)
- Fetched `origin/main`: `a42778ba` (2026-12-10); it is an ancestor of this branch, so no rebase is required.
- Worktree: `/home/lewis/src/isoloated/slice-02-full-path-replay`, branch `slice/02-full-path-replay`
- Owner: 5090 author pool
- Gap: `POST /api/agent-controller/code/sessions/:session/messages` and `POST .../tool-approval` only proxied to Node. No native turn ran Rig, parked an approval, or wrote the durable transcript that survives a restart.
- Original anchor: the retired `rust/parity/capture-controller-approval.mjs` captured create session → stream → tool call → approval/refusal → restart. `rust/parity/factory-controller-approval-original.json` remains available. The original answers `{"ok":true}` and publishes raw `data:` frames named `message`.
- The live Node capture driver has since been retired. `rust/parity/replay-controller-approval.sh` runs the Rust decision replay against the preserved receipt; that test covers approval and suspension response decisions but does not refresh or reproduce the former full session/stream/restart capture.
- Fallback state: unchanged. The native branch requires `SCARLETT_PARITY_NATIVE_ONLY=yes` (`Original::Disabled`) and a configured `SCARLETT_TURN_PROVIDER_URL`; otherwise the original proxy path is untouched.

## Change

- `rust/parity/factory-controller-turn.rs` (new): `TurnRuntime` reads `SCARLETT_TURN_PROVIDER_URL/KEY/MODEL/INSTRUCTIONS` and optional `SCARLETT_SANDBOX_WORKTREE/TEMP`. A code-controller `POST messages` validates the body, resolves the session hub and stream, loads thread history, spawns the turn, and streams through `factory_turn::controller_turn::send_streaming` with `RigChatProvider`, `PgTurnRowSink`, `ParkingApprovalGate`, UUID ids, and the wall clock. Sandbox tools are offered only when both sandbox roots are set.
- `rust/factory-rig/src/lib.rs`: `RigChatProvider` implements `ChatProvider` over rig-core's OpenAI chat wire and maps rig stream events to chat-completion chunks. Tests cover request mapping and stream-to-chunk mapping.
- `rust/parity/factory-scarlett-api-agent-controller.rs`: dispatches `POST messages` to the turn runtime before the lifecycle routes, only for `code`, the required message body, `Original::Disabled`, and an enabled runtime.
- `rust/parity/factory-router.rs`: registers one `Arc<TurnRuntime>` extension with the project pool.
- `rust/replay-runner-rs`: optional live plan fields `prepare_path/body`, `stream_path`, `approval_path/body`, `read_path`, `stream_end_type`, `approval_request_type`, and `row_wait_ms`. New steps prepare a session, read SSE until the approval request, post the approval (filling `toolCallId` from the event when the body says `"$event"`), read to `agent_end`, read the transcript API before restart, and compare both durable rows and the API payload after restart. Durable rows are polled so a commit that lands just after `agent_end` is not a false failure. Events match on SSE `data.type` when the event name differs.
- `rust/loopback-model-rs`: per-fixture `delayMs` so the replay client can subscribe before a scripted model answers, and an example server argument for a fixture directory.
- `rust/parity/run-slice-02-replay.sh`: isolated PostgreSQL, loopback fixtures, native boot, full replay, optional `KEEP=1` for browser inspection.
- `rust/parity/slice-02-fixtures/`: `x1_turn_tool_call.jsonl` (one `run_cargo_test` call after 500 ms) and `x2_turn_final_text.jsonl` (one streamed text answer).

## Verified evidence (2026-12-10)

- Focused tests (cargo +1.97.1, `--offline`):
  - `rust/replay-runner-rs`: 18 unit + 2 `pg_row_store` + 1 `server_control` pass.
  - `rust/loopback-model-rs`: 12 pass.
  - `rust/factory-rig`: 2 pass, 1 ignored live smoke.
- Clippy `--all-targets -- -D warnings` passes for `rust/app`, `rust/factory-rig`, `rust/loopback-model-rs`, and `rust/replay-runner-rs`.
- `KEEP=1 SCARLETTCODE_UI_DIST=<dx build output> bash rust/parity/run-slice-02-replay.sh` with the native-only front door: the 15-step report at `/home/lewis/.cache/tmp/slice-02.lT4fZl/report.json` passes, including `read_sse_until_approval`, `post_approval` (refused), `read_sse_to_end`, tool start/decision assertions, durable rows across a real process restart, and an identical transcript API payload after restart. Database result for thread `slice02`: user message, assistant tool part `output-denied`, final assistant text `Loopback replay stream.` The first lab run exposed a real race (`agent_end` before the final row commit); `row_wait_ms` polling fixed it and a unit test fails without it.
- Browser: after the restart, the fresh Dioxus build served by the native app renders `/factories/<project>/workspaces/slice02/threads/slice02` with `signal / Run the locked test.`, `Assistant / Tool run_cargo_test · output-denied`, and `Assistant / Loopback replay stream.` Screenshot captured; no client 404s.
- Configured Rig endpoint smoke: native app on a second port with `SCARLETT_TURN_PROVIDER_URL=http://127.0.0.1:11001/v1`, model `qwen4-35b-a3b`; one real streamed turn ended with `agent_end` and persisted assistant text `rig-ok`. No third-party effects.
- Review fix M1: `open_stream` no longer applies reqwest's request-wide timeout to the long-lived SSE body. A header-phase timeout still bounds `send()`, and `read_until`'s per-event budget reports a silent stream. The regression `slow_stream_survives_past_the_open_timeout` passes on the fixed runner and fails on the old one with `error decoding response body` (0.50 s), verified in a `/tmp` copy. Fresh lab report `/home/lewis/.cache/tmp/slice-02.gfyake/report.json`, 15/15.
- Adversarial break: a temp worktree copy of this diff replaced the turn body with an immediate error. The same lab failed its decisive step (`read_sse_until_approval`), and every dependent step failed; the worktree and target were removed.

## Review

- Exact diff `git diff 7c431e8b..1b26daea`, source SHA `1b26daea`, original receipt `rust/parity/factory-controller-approval-original.json`, replay report `/home/lewis/.cache/tmp/slice-02.lT4fZl/report.json`, and commands sent to the 3090 reviewer for an independent rerun.
- Verdict: `APPROVE` from the 3090 reviewer (`code-review-3090`, 11m49s) for implementation commit `1b26daea`, with one minor defect: the SSE request-wide timeout masked the per-event timeout. M1 is fixed (runner tests 19 unit + 2 + 1, clippy clean, lab 15/15); a focused re-check of the fix commit and merge authorization are pending.

## Known boundaries

- Only the code controller's `messages` and `tool-approval` paths use the runtime. Other controller routes still proxy or refuse as before.
- The configured provider must be OpenAI-chat compatible. Tool execution is still gated by the slice 01 sandbox runner and needs both sandbox roots.
- The replay's approval is a refusal, so no real tool process runs in this slice; the approved path remains covered by the slice 01 sandbox tests.
