# Slice C2 — Agent-controller proxy branches → native (HANDOFF)

Worktree: `~/src/isoloated/AgentControllerBranches` (detached @ 2204d1a1 = origin/main).
Target file: `rust/parity/factory-mastra-api-agent-controller.rs` (27 `original::proxy`/`Original::Disabled` refs at plan time).
State: conversion APPLIED. Post-edit: 0 `Original::` refs; 3 `original::proxy` KEEP refs (L550 unrecognized-path, L635 no_session_route, L1144 addressed-create PG-error).

## Slice scope
Convert the 27 proxy/Disabled refs in the main agent-controller dispatch to native handlers
where a native handler is installed. Keep genuinely-original branches (router fallback,
storage-error fallback, provider-less turn streaming). Add/verify recorded cases proving
converted branches serve natively (native-only profile, loopback model). Audit rule:
`rust/parity/proxy-branch-audit.md` — convert branch-by-branch against installed-handler
source + extend the oracle fixture; do not bulk-remove on inventory alone.

## Installed-handler source (audit citation)
Original agent-controller HTTP routes are served by `@mastra/server/dist/agent-controller-iTmSe1qY.js`
(census: `rust/parity/mastra-api-census.md` L41-76). NOT in `@mastra/factory/dist/routes/*` —
those are factory boards/intake/etc. The agent-controller family lives in the server package.
Route→handler-chunk:line map is the census table (reproduce key rows below).

## 27-branch mapping (ref line → route → native handler → oracle fixture)
Legend: KEEP = genuinely original (stay); CONV = convert to native; TAUT = tautological
`matches!(original_state, Original::Disabled)` guard that is dead after the L642 gate is
removed (always routes to the native handler; removing it is behavior-neutral).

| Ref line | Route (method path) | Native handler | Installed source (agent-controller-iTmSe1qY.js) | Oracle fixture | Disposition |
|---|---|---|---|---|---|
| 220 | POST /sessions (addressed create, integrations fallback) | `addressed_create` | :602 | factory-controller-lifecycle-original.json | CONV (`.or` integrations unconditionally) |
| 516 | PUT /sessions/:s/permissions/{category,tool} | `permissions_write::handle` | :1907,:1932 | rust-controller-permissions-write-5090-original.json | TAUT → drop guard |
| 552 | unrecognized path | router fallback | (app route table) | — | KEEP |
| 569-570 | POST /sessions (create_controller) | `lifecycle::handle` | :602 | factory-controller-lifecycle-original.json | CONV → drop comparison gate |
| 640 | non-session controller path | router fallback | — | — | KEEP |
| 642-643 | ALL session routes (comparison gate) | (leaf dispatch below) | — | — | CONV → drop comparison gate |
| 647 | GET /sessions/:s/mode | `mode::method_not_found` | :1098 (GET 405) | factory-controller-mode-original.json | TAUT → drop guard |
| 661 | GET leaf: stream/om/permissions/active/goal/resources | stream::handle, om_read::handle, permissions_read::handle, active_run::handle, goal_view::handle, resource_view::handle | :768,:1700,:1883,:1319,:1774,:1746 | rust-controller-{om-read,perm-view,active-run,goal-view,resource-view}-glm-original.json | TAUT → drop guard |
| 727 | GET /sessions/:s (overview) | `om_read::handle_overview` | :1210 | rust-controller-om-overview-glm-original.json | TAUT → drop guard |
| 750 | POST /sessions/:s/{steer,follow-up} | `steer::handle` | :1064,:1616 | factory-controller-steer-original.json | TAUT → drop guard |
| 789 | POST /sessions/:s/abort | `abort::handle` | :952 | rust-controller-abort-glm-original.json | TAUT → drop guard |
| 811 | POST /sessions/:s/threads | `thread_create::handle` | :1338 | rust-controller-thread-create-glm-original.json | TAUT → drop guard |
| 835 | DELETE /sessions/:s/threads/:t | `thread_delete::handle` | :1470 | rust-controller-thread-delete-glm-original.json | TAUT → drop guard |
| 859 | POST /sessions/:s/threads/:t/owner | `thread_owner::handle` | :1168 | rust-controller-thread-owner-glm-original.json | TAUT → drop guard |
| 891 | PUT /sessions/:s/threads/:t | `thread_rename::handle` | :1470 | rust-controller-thread-rename-glm-original.json | TAUT → drop guard |
| 915 | POST /sessions/:s/threads/clone | `thread_clone::handle` | :1521 | rust-controller-thread-clone-glm-original.json | TAUT → drop guard |
| 938 | POST /sessions/:s/resource | `resource_write::set_resource` | :1722 | (workspace-glm / resource-write capture) | TAUT → drop guard |
| 963 | POST /sessions/:s/model | `model::select` | :1120 | rust-controller-model-select-glm-original.json | TAUT → drop guard |
| 986 | POST /sessions/:s/{tool-approval,tool-suspension} | `approval::handle` | :973,:1026 | factory-controller-approval-original.json, rust-controller-tool-suspension-glm-original.json | TAUT → drop guard |
| 1035 | POST /sessions/:s/messages | `turn::handle_message` | :918 | factory-live-controller-http-original.json | CONV → drop Disabled guard, KEEP `runtime.enabled()` (provider gate) |
| 1060 | POST/PUT /sessions/:s/mode | `mode::switch` / `method_not_found` | :1098 | factory-controller-mode-original.json | TAUT → drop guard |
| 1086 | PUT /sessions/:s/state | `state_write::handle` | :1958 | factory-controller-state-write-glm-original.json | TAUT → drop guard |
| 1102 | POST/PUT/DELETE/PATCH /sessions/:s/active | `active_run::handle_write` | :1319 | rust-controller-active-run-glm-original.json | TAUT → drop guard |
| 1116 | POST /sessions/:s/thread | `thread_switch::handle` | :1142 | rust-controller-thread-switch-glm-original.json | TAUT → drop guard |
| 1176 | POST /sessions addressed-create storage error | original fallback | :602 | — | KEEP (true error fallback) |

Count: KEEP=3 (552, 640, 1176). CONV gates=2 (569-570, 642-643) + L220 + L1035. TAUT guards=18 lines (516,647,661,727,750,789,811,835,859,891,915,938,963,986,1035-partial,1060,1086,1102,1116).

## Decisions (with reasons)
1. **L642-643 comparison gate → remove.** All session routes have installed native handlers
   (census-confirmed). Keeping it would proxy routes that are fully native. This is the single
   behavioral change: comparison-mode session requests now serve native instead of 501/proxy.
2. **L569-570 create_controller gate → remove.** `lifecycle::handle` is a complete native
   handler (registry + PG create); comparison proxy is redundant.
3. **L220 integrations fallback → convert.** `cold_session_integrations.or(storage.integrations)`
   unconditionally; in comparison mode this previously fell to None → L1176 proxy. Native
   `addressed_create` is installed; storage.integrations is always present in shipped config.
4. **18 tautological guards → remove.** After L642 removal, `matches!(original_state, Original::Disabled)`
   is true only in native-only mode, and the guarded branch is the native handler either way.
   Removing them is behavior-neutral (no proxy was ever reachable through them); it deletes deadweight.
5. **L1035 messages: keep `runtime.enabled()`.** Turn streaming needs SCARLETT_TURN_PROVIDER_URL;
   without a provider the native turn handler 404s (session_not_started). This is the
   "live provider streaming without a provider URL" genuinely-original case. Drop only the Disabled guard.
6. **KEEP L552, L640, L1176.** Router fallback for unrecognized paths; non-session controller paths;
   and the addressed-create PG-error fallback (a real 501 path, not an unported route).
7. **Submodule gates (factory-controller-om-read-glm.rs:75,149; goal-view:30; active-run:11;
   resource-view:44; permissions-read:34; threads.rs:61; thread-messages.rs:423) → OUT OF SCOPE.**
   They are separate files, not among the 27 refs, and in native-only mode (the target state) they
   are inert (original_state always Disabled → native handler runs). They only delegate in the
   transient comparison window until FrontDoorLift strips Comparison. Do not touch in this slice.
   thread-messages.rs also has Outcome::Delegate proxies (L490,494) = legacy session state → KEEP.

## Gate commands (run in worktree) + RESULTS
- `cargo check --manifest-path rust/app/Cargo.toml --features native-only --all-targets` -> PASS (36.48s; only pre-existing is_parity_database_name dead-code warn in main.rs = FrontDoorLift territory).
- `cargo clippy --locked --all-targets --manifest-path rust/app/Cargo.toml -- -D warnings` -> PASS (49.42s; required `.or_else(|| matches!(original,Original::Disabled).then_some(..))` -> `.or(Some(..))` fix for unnecessary_lazy_evaluations).
- `cargo fmt --manifest-path rust/app/Cargo.toml --check` -> my file CLEAN (rustfmt'd single file, edition 2024). Pre-existing diffs remain in 4 UNMODIFIED-vs-HEAD files (factory-decision-list.rs, factory-models-route.rs, factory-work-item-transition.rs, original.rs) = main @ 2204d1a1 baseline, NOT this slice; left untouched per "never restyle unrelated code".
- `cargo test --locked --manifest-path rust/app/Cargo.toml` -> PASS (394 unit + 20 provider_registry_sync integration, 0 failed, 35 ignored).

## Evidence / replay-fixture rule
- Capture drivers: `rust/parity/capture-controller-*.sh` (+ `.mjs`) run the original
  (`npm run dev` in bwrap lab) and the native binary (SCARLETT_PARITY_NATIVE_ONLY=yes), diff,
  and write `rust/parity/rust-controller-*-original.json` / `factory-controller-*-original.json`.
- Unit replay tests compare native handler output to those fixtures via `include_str!`
  (e.g. state_write_replay_tests L1188-1238; mode-glm L182; thread-switch L166;
  permissions-read L261; steer-tests L369).
- Converted branches are already covered by existing fixtures (20/20 MATCH per
  rust-anything-gate-status.md). Verify each converted route's replay test passes after
  the gate removal; add a fixture/case only if a converted branch lacks one.
- `run-slice-02-replay.sh` drives replay-runner-rs + loopback-model-rs proving
  messages/tool-approval/stream native with SCARLETT_TURN_PROVIDER_URL.

## Repo rules
- NO code comments. No new unwrap/expect/panic/todo/unimplemented/dbg in non-test code.
- Do not edit main checkout; work only in this worktree.
- Gate only rust/app (this slice touches only rust/parity/factory-mastra-api-agent-controller.rs
  + its mods; no factory-turn/factory-live-sessions edits expected).

## Remaining work / status
1. [DONE] Apply CONV/TAUT edits: dropped 2 comparison gates (create_controller L569-570, session L642-643) + L220 integrations fallback converted to unconditional `.or(Some(storage.integrations))` + 18 tautological Disabled guards removed. Kept 3 refs (L550, L635, L1144).
2. [DONE] addressed_create signature: removed `original: &Original` param; call site dropped `&original_state`.
3. [DONE] Four gate commands run; check/clippy/test PASS; my file fmt-clean.
4. [DONE] Replay tests for converted branches pass (394 unit incl. state_write/mode/thread-switch/permissions-read/steer replays).
5. [DONE] Remaining ref count = 3 (L550 unrecognized-path, L635 no_session_route, L1144 addressed-create PG-error) — all genuine 501 paths, not unported routes.
