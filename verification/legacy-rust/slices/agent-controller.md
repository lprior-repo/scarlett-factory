# Slice: agent-controller native routes (scarlett-api family)

- Implementation commits: `5377e1c5` (native agent-generate routes and refreshed controller goldens), `674b8dbd` (cold-session resume before the overview resource lookup, `Registry::resume` wrapper, `attach` None-arm simplification), `76ae6e93` (thread-rename capture node unpin, om-read borrow repair, re-derived timestamps).
- Parent and stack base: `15cb9a29` (local main tip).
- Worktree: `/home/lewis/src/isoloated/gap-agent-controller`, branch `gap/agent-controller`.
- Owner: 5090 basalt (GapAgentController).
- Gap: the scarlett-api agent-controller family (sessions lifecycle, mode, model-select, approval, permissions, goal-view, OM read/resource/overview, thread CRUD/clone/owner/rename/switch, tool-suspension, agent-generate) had to replay natively with no `original::proxy` on covered branches.

## Change

- Native agent-generate routes in the controller module; the golden captures re-derived at port 4127 to match the capture harness.
- `Registry::resume` wrapper plus a resume call in `handle_overview`: a cold session's latest thread is materialized before the overview resource lookup, matching the original's `bound_thread(None)` behavior. The `attach` None arm now delegates to `latest_thread` instead of duplicating it. This closed the `om-overview` and `om-read` divergences.
- Historical capture-driver note: the original Node capture was unpinned so V8 on node 26.15.0 emitted JSON parse diagnostics with `(line N column M)`, matching native `json_parse_error` wording (`v8_json_diagnostic`); pinned V8 11.3 on node 20 omitted them. The live driver is now retired; the Rust replay uses its preserved fixture and the same captured requests.
- `factory-controller-om-read-glm.rs`: `registry.resume(storage, ...)` needless-borrow repair.
- `rust-controller-thread-clone-glm-original.json` and `rust-controller-thread-create-glm-original.json`: re-derived timestamps (deterministic content).

## Verified evidence (2026-12-10)

Capture baseline, canonical run with the original server resolving node through the caller's PATH (no node install dir on PATH, so the mise shim resolves node 26.15.0): **20 of 20 families MATCH**, each with an empty internal original-vs-native diff:

| Family | Cases | Verdict |
| --- | --- | --- |
| abort | 13 | MATCH |
| active-run | 18 | MATCH |
| approval | 2 | MATCH |
| goal-view | 9 | MATCH |
| lifecycle | FLAT | MATCH (golden-vs-native FLAT clean) |
| mode | 13 | MATCH |
| model-select | 32 | MATCH |
| om-overview | 30 | MATCH |
| om-read | 14 | MATCH |
| perm-view | FLAT | MATCH (golden-vs-native FLAT clean) |
| permissions-write | FLAT | MATCH (golden-vs-native FLAT clean) |
| resource-view | 7 | MATCH |
| state-write | 17 | MATCH |
| thread-clone | 32 | MATCH |
| thread-create | 49 | MATCH |
| thread-delete | 18 | MATCH |
| thread-owner | 19 | MATCH |
| thread-rename | 29 | MATCH |
| thread-switch | 9 | MATCH |
| tool-suspension | 34 | MATCH |

- App replay: `134/134` cases pass, fallback rate `0.0`, 0 failures.
- Unit gate (`rust-anything gate rust/review-approval-rs --json --held-out-cases 50 --held-out-seed 20261205`): all 20 checks green, `passed: true`, behavior cases 289/289, held-out 50 fresh + 50 perturbed inputs match the original.
- `cargo clippy --all-targets -- -D warnings`: clean.
- `cargo test`: 333 passed, 0 failed.

## Review

- Independent code review and test review land after this slice, per the delivery order.

## Known boundaries

- The controller family is not recorded as `rust/app-cases/http/*.toml` cases; its evidence track is the capture baseline above (golden plus internal original-vs-native diff per family).
- Node parity is environment-sensitive: the capture originals resolve node through the caller's PATH. A rerun with a node-20-prefixed PATH flips the JSON-parse-message families, because V8 11.3 on node 20 omits `(line N column M)` from JSON parse diagnostics. The `state-write` capture script keeps its `node/20.20.2` pin; it carries no JSON parse case, so the pin is invisible in its output.
- `capture-controller-steer.sh` is an original-only harness (records the original server's requests for golden derivation; no native capture and no internal diff). Steer's native parity is pinned by `factory-scarlett-api-agent-controller-steer-tests.rs` (V8 wording match, green in the 333-test run) and by the steer golden carrying node-26 `(line 1 column 2)` diagnostics.
- The steer golden is not part of the 20-family dual-capture baseline map.

- Historical thread-delete capture note: the retired driver captured 17 request receipts and two stream prefixes. The Rust replay checks all but the active-message POST, which the previous live differential explicitly excluded, and validates the preserved database snapshots.
