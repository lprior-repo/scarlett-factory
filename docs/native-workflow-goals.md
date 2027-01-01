# Native workflow goals: end-to-end before broad parity

## Contract and evidence boundary

The target is near Fabro and Mastra **workflow capability parity**, expressed in
Scarlett YAML and executed by Scarlett's existing checked DAG and durable owner.
It is not source-language compatibility, a second scheduler, or a claim of parity
with either project's entire product. All new implementation, adapters, test
harnesses and automation are Rust. Do not add DOT, TypeScript, shell-script
workflow execution, or a second authoring language to meet the comparison.

This document records source observations from the current, already modified
working tree, plus the current execution results reported by the implementation
coordinator below. This documentation update did not rerun tests or proof tools.
Only explicitly reported results count as execution evidence; other test names
identify coverage intent. Proposed acceptance names are marked **new**. Changes
in concurrent work must be checked again before reusing the evidence.

The historical design's [§22.1–22.2](superpowers/specs/2026-12-24-scarlett-factory-design.md#221-port-fabro-workflows-through-petri)
proposed embedded Petri, Fabro manifests and DOT. For this native-YAML target,
retain its behavioral requirements (checked admission, pinned artifacts, one
transition authority, committed effects, recovery, independent verification and
rollback), not its old implementation prescription. This document does not
silently update that historical spec or authorize replacing active engines.

Local reference evidence:

- Cranky's `.fabro/workflows/verified-slice/workflow.fabro` and companion manifest
  exist in `/home/lewis/src/cranky-software-factory`; checkout HEAD observed was
  `e09074f154648344ff6ddc1a34ea6e62c125e2e3`. The inspected graph contains bounded
  visits/retries, preflight, specification gate/review/freeze, implementation and
  verification. Its scripts are behavioral reference material, not code to copy
  into Scarlett's runtime. Pin graph, prompts and manifest contents together in
  any future comparison corpus; a checkout HEAD alone does not establish clean
  reference content.
- No Fabro or Mastra source checkout was found in the inspected local source
  directories. No network fetch was performed. Mastra-related Scarlett APIs and
  replay fixtures establish Scarlett compatibility work, not upstream Mastra
  coverage. A revision-pinned upstream capability corpus remains required before
  any quantitative near-parity claim.
- [native-yaml-parity.md](native-yaml-parity.md) inventories the adjacent Velvet
  YAML reference. That is a separate comparison, not evidence of Fabro/Mastra
  parity. Its bounded structured-branching and pure-calculation admission
  contracts describe the implementation now present in this working tree.

## Existing foundations versus missing integration

| Boundary | Existing source evidence | Remaining gap / limitation |
| --- | --- | --- |
| YAML admission | `scarlett-flow/src/yaml.rs`, `yaml/dag.rs`, `yaml/dag/choose.rs`, `yaml/dag/together.rs`; `yaml_dag`, `yaml_structured`, `yaml_choices` tests | `scarlett/v1` has dependency DAGs and structured lowering. Manual triggers are accepted; unsupported triggers are rejected. Do not recreate these features or infer arbitrary nested collection/action parity from them. |
| Deterministic decisions | `scarlett-flow/src/engine/`, `replay.rs`, `limits.rs`; `yaml_verified_change` tests | Pure replay is not proof of live owner, worker, budget, API and UI integration. |
| Durable start and controls | `scarlett-runtime/src/flow/owner/api.rs`: `start_yaml`, `answer`, `recheck`, `decide`, `control`, `cancel_execution`; `owner/service.rs`, `store/` | These runtime APIs exist. Missing HTTP/UI reachability is not a missing engine primitive. Preserve definition checks and project/key scoping when exposing them. |
| Command-line execution | `scarlett-runtime/src/bin/scarlett-flow/commands.rs`: validate, shadow, compare, start, show, answer, cancel, serve, worker | The CLI already connects substantial pieces. A separate operator process is not automatically a server-managed lifecycle. |
| Native HTTP/UI | `scarlett-server/src/api/factory-api-builder-routes.rs` registers preview, pure-calculation start, list, inspect, diagram and cancel; `scarlett-web/src/workflow_runs/native/` supplies authoring, preview and explicit start approval | Restricted P0.1 admission is implemented, not general effectful workflow admission. Native answer/resume remains a gap. Existing `/api/workflows` JSON execution is a different path, not an automatic YAML bridge. |
| Live execution demonstration | `scarlett-server/src/workflow_smoke.rs` starts owner and worker explicitly against a disposable database and model router; the UI-admission browser test drives the production `Owner::run` loop | The supported calculation path requires an explicitly provisioned database/owner and separately operated owner service. The UI does not install or launch it. The smoke command is not normal server startup or evidence of a general effectful service lifecycle. |
| Durable and browser tests | `scarlett-runtime/tests/durable_flow/`; `scarlett-server/tests/native_flow_reads/` | The coordinator reports 9/9 native read/admission tests passing, including three real-browser tests (P0.1 below). Broader durable recovery and continuation acceptance remains separate; do not extrapolate this result to all durable tests. |
| Trusted verification | `scarlett-runtime/src/flow/steps/sandbox/verdict/`, worker judge options; `yaml_verified_change.rs` | Verification receipt handling exists. Full independent-review/tree-binding/certification journey must be demonstrated through the admitted YAML and native service. A model's statement or process exit is not certification. |

Paths in this table are relative to `crates/` unless beginning with `scarlett-`
(which likewise denotes a crate under `crates/`). They identify source boundaries,
not instructions to modify every listed file.

## P0: minimum usable end-to-end workflow

Complete these in order; reuse existing runtime primitives. Each acceptance test
must assert observable effects and durable records, not only HTTP status.

### P0.1 — Authenticated admission from the normal user surface

**Implemented restricted slice with current database/browser evidence.** The native
UI authors and previews YAML without starting work. Explicit approval submits
`POST /api/flow/{project}/runs`; preview uses
`POST /api/flow/{project}/preview`. The source endpoints authenticate the request
and authorize organization/project access. Start requires `approved: true` and a
canonical UUID request ID, deduplicates through a project-scoped `web:` key and
returns the durable run identity. Conflicting reuse returns 409. The UI retries
only the same approved source/request and does not silently start on edit or
preview. Existing list/detail/diagram access and cancellation remain available.

The start boundary is `PreparedCalculation` in
`crates/scarlett-runtime/src/flow/owner/api/calculation.rs`: at most 128 expanded
nodes and 512 edges, explicit finish, default root scope, single-firing `noop`
nodes and deterministic first-match routing. Input context is empty. Nonempty
params/env defaults, process/model calls, waits, workspace scopes, retries,
timeouts, loops/restarts, fanout, splicing, weighted/ranked routing, cancellation
handlers and failure-tolerant nodes are rejected. Broader parser/runtime support
is not permission to execute those features through the web start endpoint.
Preview validation is not a promise of start eligibility.

Both source endpoints require JSON and reject query parameters. Their total
request-body limit is 1 MiB, including metadata and escaped YAML; parsing slots
are bounded to two. The start JSON rejects unknown fields. Source authorization
uses normal request authentication, not merely the native read-access resolver.
See `native_flow/common.rs`, `preview.rs` and `start.rs` under
`crates/scarlett-server/src/api/factory-api-builder-routes/`.

**Existing acceptance tests included in the reported native suite:**
`start::native_start_is_approved_pinned_idempotent_and_scoped`,
`preview::native_preview_is_scoped_private_validated_and_read_only`,
`browser::structured::structured_yaml_owner_http_ui_and_svg_replay`, and
`browser::structured::start::native_yaml_ui_admission_and_production_owner`
in `scarlett-server`'s `native_flow_reads` target. The last test is stored in
`browser/start.rs` but mounted under `browser::structured::start`; use the mounted
name for exact filters. Runtime calculation tests include
`accepts_calculation_examples`, `rejects_effectful_yaml`,
`rejects_effects_even_in_prechecked_nodes`,
`rejects_random_routing_without_edge_weights` and `enforces_node_and_edge_limits`.

**Current execution evidence (coordinator-reported):** the `native_flow_reads`
target run with `--include-ignored` using `target/qa-native-compact` passed **9/9**,
including all three real-browser tests:
`browser::native_flow_browser_form_and_diagram`,
`browser::structured::structured_yaml_owner_http_ui_and_svg_replay`, and
`browser::structured::start::native_yaml_ui_admission_and_production_owner`.
The confirmed admission journey was UI preview → explicit approval → one durable
start → production `Owner::run` → HTTP result **42** → SVG output. Dismissing a
new approval wrote nothing. CDP reported no browser exceptions; screenshots in
`target/native-compact-shots` were checked. A final native-suite run was also
reported **9/9**, with final screenshots in `target/qa-native-final-shots`.
The coordinator also reported
**45 owner unit tests** and **5 native web tests** passing. These counts are
separate suites, not additional browser cases or evidence of formal proofs.

This browser evidence covers the restricted calculation journey and inspected
UI. Separate real CLI process evidence is recorded in P0.2 below. Neither result
establishes service supervision, automatic lifecycle, arbitrary effects, provider
billing, crash recovery of the full UI journey or Fabro/Mastra parity.
The exact node/edge, request-body and action restrictions above still apply.

**Remaining:** retain pinned-definition/no-effect rejection assertions and improve
source-level start diagnostics (the handler currently returns generic rejection
text). General inputs, effectful actions and trusted verification admission require separately
specified authorization, budgets and worker policy; they are not completed by
pure calculations.

Retain `dependency_edges_form_a_diamond`,
`parallel_yaml_executes_and_replays` (`yaml_dag.rs`),
`together_executes_all_nodes_and_replays_answer` (`yaml_structured.rs`) and
`ordered_choices_execute_one_branch_and_replay` (`yaml_choices.rs`). Their small
result/replay checks remain independently useful, but do not satisfy P0.1 alone.

### P0.2 — Owned execution service and recovery

The calculation slice explicitly requires the operator to provision its native
database/owner and separately run `scarlett-flow serve`. The UI neither launches
the owner nor provisions a worker; no automatic lifecycle is promised. Preserve
this deliberate boundary rather than making UI start implicitly spawn services.
The new UI-admission test drives the production `Owner::run` loop directly, not
the CLI process or a supervisor. It is not deployment or recovery acceptance.

**Separate real CLI evidence (coordinator-reported):**

```sh
cargo test --locked -p scarlett-runtime --test durable_flow cli_structured::structured_cli_install_start_serve_show_is_durable_and_idempotent -- --ignored --exact
```

Result: **1 passed, 458 filtered out**. Against isolated socket-only PostgreSQL,
the test exercised separate real Rust CLI processes: install → validate → start
twice → serve → SIGTERM → start with the same key → show, with result **42**.
This demonstrates that concrete CLI lifecycle and durable/idempotent calculation
journey rather than only an in-process owner call. SIGTERM is not an abrupt-crash
fault campaign; the result does not establish service supervision, automatic
restart/readiness, deployment integration or general effectful-workflow recovery.

For the broader effectful workflow, complete an operator-configured owner/worker
service lifecycle (embedded or deliberately supervised, not accidental).
Define startup readiness, installation/migration policy, shard assignment,
resource limits, shutdown/drain and recovery before admitting live work. Keep one
owner/fence authority; never introduce an HTTP scheduler alongside the engine.
Use the existing model router, budget accounting and constrained worker dispatch.
Do not imply exactly-once remote effects merely because a database append is
idempotent: persist intent, reconcile uncertain outcomes and fence stale results.

**New acceptance:** `native_supervised_owner_executes_admitted_yaml`,
`native_service_restart_recovers_committed_work`,
`native_lost_ack_does_not_duplicate_accepted_effect`,
`native_stale_worker_cannot_settle_after_takeover`.

Run and extend `owner_recovery.rs`, `crash_every_record.rs`, `timeout_race.rs`
under `scarlett-runtime/tests/durable_flow/`. Record crash cuts before dispatch,
after dispatch/before acknowledgement, after commit and before projection. Assert
budget and receipt counts as well as terminal values. Service/storage failure
must not be reported as successful verification or a business rejection.

### P0.3 — Operator continuation, cancellation and observability

Expose authorized question/answer and continuation using the existing owner APIs,
with durable deduplication and stale execution checks. Define which of pause,
resume, restart and time travel are supported in the native contract; do not
borrow legacy endpoint names while silently changing semantics. Read-only replay,
inspection and diagrams must never dispatch tools. API and UI must agree on the
last committed state across reconnect and server restart. Preserve execution
selection, project isolation and source-level branch labels.

**New acceptance:** `native_answer_survives_restart_and_duplicate_delivery`,
`native_wrong_project_answer_has_no_effect`,
`native_replay_and_diagram_are_effect_free`,
`native_browser_reconnect_reports_committed_terminal_state`.

Retain existing `native_run_list_pages_filters_and_isolates`,
`native_cancel_queues_once_and_owner_reaches_terminal` and
`native_flow_browser_form_and_diagram` in the server's `native_flow_reads` tests.
These existing tests make list/cancel/diagram work a baseline, not a new backlog.

### P0.4 — One verified repository change, not just arithmetic

Port a pinned verified-slice behavioral fixture into native YAML and typed Rust
steps: preflight → specification gate/review/freeze → implement → verify → two
independent review branches → bounded repair → certification → report. Require
distinct reviewer identities against the same candidate tree, complete ordered
gate receipts and operator-owned verifier policy. A changed tree invalidates old
reviews. Missing/rejected/stale evidence cannot complete the run. Certification
does not authorize push or merge; publish is a separate approved effect.

**New acceptance:** `native_verified_slice_success_has_bound_receipts`,
`native_duplicate_reviewer_cannot_satisfy_join`,
`native_repair_invalidates_prior_tree_reviews`,
`native_missing_certification_never_completes`,
`native_retry_exhaustion_reports_without_publish`.

Keep `review_decides_after_a_failed_round_but_missing_review_fails` in
`yaml_verified_change.rs` and sandbox verdict tests. Add recorded-input execution
first, then one explicitly authorized isolated live change. Report elapsed time,
cost, interventions, candidate identity and verdict separately. Do not enable
paid providers or write to a remote repository merely to validate this plan.

## P1: bounded, enumerated near-parity corpus

After the P0 journey works, pin upstream reference revisions and build a matrix
of accepted YAML examples, rejected examples, expected terminal values, selected
paths, errors, effects and recovery behavior. Classify each row as supported,
partial, deliberately different, excluded or unverified—never a percentage
without a defined denominator.

Cover: sequential and parallel actions; ordered branches and joins; input/output
mapping and schema validation; nested/subworkflows; bounded iteration; retries,
timeouts and error routing; durable suspension and human decisions; model/tool
execution; cancellation and recovery; streaming inspection and run history;
versioning and operator rollout. Scheduled/event/webhook triggering, portable
artifacts and semantic diff need explicit native contracts before acceptance.
Unknown syntax continues to fail closed. Compatibility endpoints, parser tests
and inventory counts do not establish the complete row.

## TigerStyle and verification acceptance

TigerStyle is a delivery constraint, not a label attached after tests pass:
explicit bounded queues, graph expansion, payloads, histories, retries and work
budgets; checked arithmetic; assertions on internal invariants; ordinary errors
for invalid external input; deterministic state transitions separated from I/O;
clear ownership and failure propagation. Keep Rust files within the project's
1,000-line policy and avoid implicit fallback behavior. Check boundary values,
resource exhaustion, cancellation and storage failure as first-class cases.

Use all four requested verification layers for the relevant native integration
invariants, without claiming they prove the entire application:

| Layer | Existing foothold | Required evidence for changed boundary |
| --- | --- | --- |
| Kani | Inline harnesses in `scarlett-flow/src/frame.rs`, `limits.rs`, `time.rs`, `primitives/`; separate `verification/kani/workflow` cursor harnesses | Actual production decision functions, finite bounds, overflow/underflow and duplicate/stale-result cases; record harness names, assumptions, bounds, covers and outcomes. Legacy cursor proofs alone do not verify the native DAG. |
| Flux | `scarlett-flow/src/engine/guards.rs` annotations; `verification/flux/workflow.rs` history-budget wrapper | Refinements on native capacity/admission helpers used by the new path, plus negative controls. Identify unchecked callers/trusted boundaries; a wrapper in the legacy workflow module is not native end-to-end evidence. |
| Verus | `verification/verus/workflow/guards_proof.rs`, `turn_proof.rs`, `append_proof.rs` | Map each proved predicate/transition to executed Rust and record assumptions or trusted bodies. Extend correspondence for changed fencing/admission/settlement logic; do not count an unconnected model as runtime proof. |
| TLA+ | `verification/tla/FlowStorageRecovery.tla`, `FlowSnapshotRecovery.tla`, `FlowWaitAnswer.tla`, `FlowCancel.tla` and companion configurations | Model admission, owner loss, duplicate answer/result, cancellation, commit/recovery and projection; check safety and liveness with explicit fairness. Record configurations, bounds, states, tool versions and negative controls. |

Every delivered P0 slice must attach locked Rust checks, relevant database and
browser executions, deterministic fault traces, and the applicable proof/model
results to a precise source revision. Name uncovered invariants and trusted
boundaries. A skipped database test, unavailable solver, zero-test run, old proof
log or graph-only simulation is **not** a pass. Existing evidence in
`verification/parity-map.md` must be revalidated for changed source rather than
copied as a fresh result.

## Release decision

Ready for an initial opt-in release means all P0 acceptances above have recorded
passing evidence on a fresh disposable setup; the original DAG/result/replay
baseline still passes; a real authorized verified change completes; and rollback
has been exercised. Pin existing runs to their admitted engine/definition. Stop
new admissions on recovery mismatch, unexplained effects or budget disagreement;
retain old readers and artifacts. Do not migrate journals by reinterpretation.

Near parity remains a later, corpus-scoped judgment. This plan adds no permission
to deploy, spend money, publish, merge, or replace active workflow engines.
