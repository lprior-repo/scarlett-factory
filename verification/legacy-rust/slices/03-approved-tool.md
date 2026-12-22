# Slice 03: approved tool execution

- Implementation commit: `a7b6f374`
- Review follow-up: `38b2b40f` (loopback content matcher) plus the docs commit that records it.
- Parent and stack base: `fc8c5455` (slice 02 tip)
- Fetched `origin/main`: `a42778ba` (2026-12-10); ancestor of this branch, no rebase required.
- Worktree: `/home/lewis/src/isoloated/slice-03-approved-tool`, branch `slice/03-approved-tool`
- Owner: 5090 author pool
- Gap: slice 02 proved the full native path with a *refused* tool call. Slice 03 proves the *approved* branch: a Rig `run_cargo_test` call actually runs one harmless locked Cargo test inside the slice 01 bwrap jail, the tool output returns to the model, and the durable transcript shows it after restart.

## Change

- `rust/replay-runner-rs`: plan field `row_contains: Vec<String>` (`#[serde(default)]`, so old plans parse unchanged) plus CLI `--row-contains <text>` (repeatable). `assert_durable_row` fails with `ReplayError::RowContainsMissing { text, rows }` when no durable row serializes with the text. New unit tests: serde default/parse, row-contains success and failure with `StubRowStore`.
- `rust/parity/slice-03-fixtures/`: `x1_turn_tool_call.jsonl` (one `run_cargo_test` call for package `approved_tool_fixture` after 500 ms) and `x2_turn_final_text.jsonl` (one streamed text answer `Approved tool replay stream.`). The second fixture requires `matchContains: {"messages":"test result: ok"}`, so it only matches a follow-up request that carries the real tool output. `rust/loopback-model-rs` gained `ContainsSpec` for that substring match (13 loopback tests).
- `rust/parity/run-slice-03-approved-tool.sh`: isolated PostgreSQL on port 55443, loopback fixtures, native app on port 4533. Creates a no-dependency workspace `$lab/worktree` with package `approved_tool_fixture` (one passing test), a hand-written `Cargo.lock` validated by `cargo metadata --locked`, and `$lab/temp`. Exports `SCARLETT_SANDBOX_WORKTREE`, `SCARLETT_SANDBOX_TEMP`, and absolute `SCARLETT_CARGO`/`SCARLETT_RUSTC` from `rustup which --toolchain 1.97.1`. Approval body is `{"toolCallId":"$event","approved":true}`. The runner asserts `--row-contains "test result: ok"` and `--row-contains "Approved tool replay stream."`; the lab additionally fails if any durable row contains `output-denied`.

## Verified evidence (2026-12-10)

- Reproduce (from the worktree, shared registry, `CARGO_TARGET_DIR=/home/lewis/src/scarlett-port-lab/slice03-target`):
  - `cargo +1.97.1 test --offline --manifest-path rust/replay-runner-rs/Cargo.toml` — 21 unit (18 existing + 3 new row-contains) + 2 `pg_row_store` + 1 `server_control` pass.
  - `cargo +1.97.1 clippy --offline --manifest-path rust/replay-runner-rs/Cargo.toml --all-targets -- -D warnings` — clean.
  - `cargo +1.97.1 build --offline --manifest-path rust/app/Cargo.toml --bin dev` and `--manifest-path rust/loopback-model-rs/Cargo.toml --example serve`.
  - `bash rust/parity/run-slice-03-approved-tool.sh` — exit 0.
- Green report: `/home/lewis/.cache/tmp/slice-03.FtKp45/report.json`, `passed: true`, all 15 steps passed, including `assert_durable_row` and `assert_row_after_restart` with both row-contains texts. Follow-up report after the content matcher: `/home/lewis/.cache/tmp/slice-03.aprWfz/report.json`, also 15/15.
- Durable rows for thread `slice03` (captured in the report):
  1. `signal:user` — `Run the locked test.`
  2. `assistant:text` — `tool-invocation` `run_cargo_test` args `{"package":"approved_tool_fixture"}`, `approval: {approved: true}`, `state: "result"`, result `{"status":"succeeded","exit_code":0,"stdout":"\nrunning 1 test\n.\ntest result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.00s\n\n\nrunning 0 tests\n\ntest result: ok. 0 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.00s\n\n","stderr":"","duration_millis":321,"process_group":23606}`.
  3. `assistant:text` — `Approved tool replay stream.`
- The tool ran under the slice 01 jail (`SCARLETT_SANDBOX_WORKTREE`/`SCARLETT_SANDBOX_TEMP` set, `factory-sandbox` bwrap supervisor): the stdout is real `cargo test --locked --offline` output for `approved_tool_fixture`, no unsandboxed fallback.
- No `output-denied` row: the lab's refusal-leak count was 0.
- Adversarial break: `cp -r` of the worktree to `/tmp/slice-03-break`, `sed` the approval body to `false`, run with `LAB=/tmp/slice-03-break-lab SCARLETT_REPLAY_PORT=4535 SCARLETT_REPLAY_PG_PORT=55445`. Decisive failure: `assert_durable_row` and `assert_row_after_restart` both fail with `RowContainsMissing { text: "test result: ok", rows: 3 }`; the tool part is `state: "output-denied"`, the lab's refusal-leak count is 1, and the lab exits 1. Temp copies removed afterwards.
- Content-matcher break: rsync the worktree to `/tmp/slice03-novtool` (excluding `.git` and `target/`), remove `chat.extend(tool_rows)` from `rust/factory-turn/src/controller_turn.rs`, rebuild `dev` into `/tmp/slice03-novtool-target`, and run the lab with `LAB=/tmp/slice03-novtool-lab2 SCARLETT_REPLAY_PORT=4539 SCARLETT_REPLAY_PG_PORT=55449`. The tool still runs (`tool_start` and `tool_end` receipts show `test result: ok`), but the follow-up provider request carries no tool result, so `x2_turn_final_text.jsonl`'s `matchContains` is unsatisfied and loopback answers 404 `fixture_not_found`. The Rig stream error propagates through `step(...)?` out of the controller run, and the turn handler (`rust/parity/factory-controller-turn.rs:249-252`, included as `mod turn` from `factory-scarlett-api-agent-controller.rs`) emits `error` and `agent_end` with `reason: "error"`, bypassing `persist_rows`. Report `passed: false`, lab exit 1; `assert_durable_row` and `assert_row_after_restart` both fail with `RowMissing` (zero rows for thread `slice03`). Temp copy, target, and labs removed afterwards.

## Review

- Independent 3090 review of implementation `a7b6f374`: `APPROVE`. One observability flag: the shipped replay did not tie the second provider request to the tool output (an independent recording proxy proved the tool message was sent, but the fixture would still have answered without it). Addressed by the `matchContains` fixture and loopback test (`38b2b40f`); focused re-check dispatched to the 3090 reviewer pool on diff `457c361c..HEAD`, verdict pending.

## Known boundaries

- The fixture test is `assert_eq!(2 + 2, 4)`; the slice proves the approved path and durable transcript, not test variety.
- The jail staging and resource caps remain slice 01 behavior; slice 03 only exercises them.
- The replay's model is still the loopback provider; a configured Rig endpoint is slice 02 evidence.