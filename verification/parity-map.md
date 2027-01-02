# Parity Map: spec rules → harnesses/models → last-run evidence

Historical baseline: `b224ac63` (main, then clean tree). Evidence collected 2026-12-31.
The scoped verification updates below were collected against the current working
tree, not that clean baseline; historical results are not a fresh whole-tree pass.
Tools: TLC2 2026.12.06.053005, Kani 0.68.0, cargo 1.97.1.

## How to read this map

The six rules below are stated as the **`SixRequestedInvariants`** in
`verification/tla/FlowDecisions.tla` (checked by `verification/tla/FlowDecisions.cfg`).
The implementation contract for the same rules is the guard predicates in
`crates/scarlett-flow/src/engine/guards.rs`, proven by the Kani harnesses in
`crates/scarlett-flow/src/engine/proofs.rs` and the Flux checks in
`verification/flux/turn.rs`. A rule is "parity" only when the model invariant,
the Kani proof, and the runtime code agree; the table marks gaps where only one
of the three exists.

## The six rules

### 1. Node fires once per generation

- **Spec statement:** `NodeOncePerGeneration` — every node `n` fires at most once
  per generation `g` (attempts ≤ 2, `fireHistory` has ≤ 1 entry per (n, g)).
- **Model:** `verification/tla/FlowDecisions.tla` (`Start`, `NodeOncePerGeneration`).
- **Kani:** `crates/scarlett-flow/src/engine/proofs.rs` —
  `proof_may_fire_handles_forced_and_duplicate_delivery`,
  `proof_delivery_sequence_fences_firing_and_budget`,
  `proof_fired_duplicate_preserves_exact_inline_state`,
  `proof_fired_insert_contains_bounded_generations`.
- **Runtime:** `crates/scarlett-flow/src/engine/guards.rs::may_fire`
  (`!fired && (forced || present >= needed)`), `state.rs::Fired`,
  `tokens.rs` (fire gate inserts generation into `slot.fired`).
- **Last-run evidence:** Kani `proof_may_fire_handles_forced_and_duplicate_delivery`
  **VERIFICATION:- SUCCESSFUL** (0.028s); TLC `FlowDecisions.cfg` **PASS**
  (89,704 states generated, 83,426 distinct, depth 50).

### 2. Budget

- **Spec statement:** `BudgetBound` — `attempts[n] <= 2` for every node.
- **Model:** `verification/tla/FlowDecisions.tla` (`BudgetBound`);
  budget snapshots in `verification/tla/FlowBudget.tla` (`FlowBudget.cfg`).
- **Kani:** `proofs.rs::proof_within_budget_is_monotone_boundary`
  (`guards::within_budget` = `count < max`), `proof_regrowth_preserves_generation_and_admission_fences`.
- **Runtime:** `guards.rs::within_budget`, `proofs.rs::proof_delivery_sequence_fences_firing_and_budget`.
- **Last-run evidence:** Kani `proof_within_budget_is_monotone_boundary`
  **VERIFICATION:- SUCCESSFUL** (0.017s); `proof_regrowth_preserves_generation_and_admission_fences`
  **VERIFICATION:- SUCCESSFUL** (11.76s); TLC `FlowDecisions.cfg` **PASS** (as above).

### 3. Killed scope

- **Spec statement:** `KilledScopeBlocks` — once `killed`, no node is `admitted`
  and `Route` is disabled.
- **Model:** `verification/tla/FlowDecisions.tla` (`Kill`, `KilledScopeBlocks`);
  scope-tree variant `verification/tla/TurnKillBoundary.tla` (`KilledBoundary`).
- **Kani:** `proofs.rs::proof_can_start_requires_lifecycle_and_scope`,
  `proof_can_route_fences_terminal_kill` (`guards::can_start`, `guards::can_route`).
- **Runtime:** `guards.rs::can_start` (`admitted && held && !killed && !finished`),
  `can_route` (`!killed && !finished`); `tokens.rs` kill gate.
- **Last-run evidence:** Kani `proof_can_route_fences_terminal_kill`
  **VERIFICATION:- SUCCESSFUL** (0.021s); TLC `TurnKillBoundary.cfg` **PASS**
  (9,804 states generated, 3,407 distinct, depth 22).

### 4. Admission

- **Spec statement:** `AdmissionAndScope` — `phase[n] = "running"` ⇒ `admitted[n]`
  and `held[n]`.
- **Model:** `verification/tla/FlowDecisions.tla` (`Admit`, `Acquire`, `AdmissionAndScope`).
- **Kani:** `proofs.rs::proof_can_start_requires_lifecycle_and_scope`,
  `proof_regrowth_preserves_generation_and_admission_fences`.
- **Runtime:** `guards.rs::can_start`; `snapshot.rs` admission fence.
- **Last-run evidence:** Kani `proof_can_start_requires_lifecycle_and_scope`
  **VERIFICATION:- SUCCESSFUL** (0.019s); TLC `FlowDecisions.cfg` **PASS** (as above).

### 5. Finished run

- **Spec statement:** `FinishedQuiescent` — once `finished`, no node is `held` or
  `admitted`, none is `running`, and `Route` is disabled.
- **Model:** `verification/tla/FlowDecisions.tla` (`Finish`, `FinishedQuiescent`);
  drain variant `verification/tla/TurnFinalDrain.tla` (`FinalRequiresDrain`,
  `NoRunningOrParkedAtFinal`, `NoStartAfterKill`).
- **Kani:** `proofs.rs::proof_delivery_sequence_fences_firing_and_budget`
  (finished fence in `may_start`/`may_route`).
- **Runtime:** `guards.rs::can_start` / `can_route` (`!finished`).
- **Last-run evidence:** Kani `proof_delivery_sequence_fences_firing_and_budget`
  **VERIFICATION:- SUCCESSFUL** (0.86s); TLC `TurnFinalDrain.cfg` **PASS**
  (153 states generated, 64 distinct, depth 13).

### 6. Replay

- **Spec statement:** `ReplaySameLog` / `ReplayPrefix` / `ReplayFoldIndependent` —
  replay reproduces the host log exactly, in order, with an independent fold.
- **Model:** `verification/tla/FlowDecisions.tla` (`ReplayStep`, `EnableReplay`);
  `verification/tla/TurnTurnReplay.tla` (`RecoverExpected`); graph variant
  `verification/tla/GraphProjectionReplay.tla`.
- **Kani:** `engine::proofs::proof_replay_prefix_equivalence_model` and
  `engine::proofs::proof_replay_rejects_corrupted_model` check bounded byte models,
  not production `replay` / `catch_up`.
- **Runtime:** `crates/scarlett-flow/src/replay.rs` (`replay`, `catch_up`).
- **Last-run evidence:** TLC `FlowDecisions.cfg` **PASS** (as above);
  `TurnTurnReplay.cfg` **PASS** (1,436 states generated, 1,392 distinct).
  Both replay byte-model Kani harnesses **PASSED** in
  `target/replay-kani-models-2.log` (exact invocation not recorded here).
  Actual-production replay verification remains **BLOCKED** by a
  `regex_automata` `PosOverflow` compiler ICE; model passes do not discharge it.

## Coverage summary

| Rule | Model (TLC) | Kani proof | Flux | Runtime | Last-run verdict |
|---|---|---|---|---|---|
| 1. Node fires once per generation | FlowDecisions | proof_may_fire… | turn.rs | guards::may_fire | PASS / SUCCESSFUL |
| 2. Budget | FlowDecisions, FlowBudget | proof_within_budget… | turn.rs | guards::within_budget | PASS / SUCCESSFUL |
| 3. Killed scope | FlowDecisions, TurnKillBoundary | proof_can_route… | turn.rs | guards::can_start/can_route | PASS / SUCCESSFUL |
| 4. Admission | FlowDecisions | proof_can_start… | turn.rs | guards::can_start | PASS / SUCCESSFUL |
| 5. Finished run | FlowDecisions, TurnFinalDrain | proof_delivery_sequence… | turn.rs | guards::can_start/can_route | PASS / SUCCESSFUL |
| 6. Replay | FlowDecisions, TurnTurnReplay | bounded byte models only | — | replay.rs | Model PASS; production Kani BLOCKED |

## Scoped verification updates

### Flux: production guard bodies, not the full turn

`verification/flux/turn.rs` directly includes
`crates/scarlett-flow/src/engine/guards.rs`. From the repository root:

```text
flux --crate-type=lib --emit=metadata -Fsolver=z3 \
  -o /tmp/scarlett-turn-flux.rmeta verification/flux/turn.rs
```

**PASS**, exit 0: 20 functions checked, 0 trusted, 0 ignored, 14 constraints
solved. Flux `4d329f2 (2026-05-23)` used `nightly-2025-11-25`
(rustc `1.93.0-nightly`), Z3 `4.16.0`, fixpoint `0.9.6.3.6`;
`FLUXFLAGS` was unset. This is local evidence, not a claim about CI wiring.

The checked contracts establish exact Boolean equivalence for `fits`
(mathematical `used + add <= cap`), `may_fire`, `can_start`, `can_route`, and
`within_budget`, plus a verification-only conjunction of the four non-capacity
guards. Boundary acceptance checks and six expected-rejection checks passed:
killed, finished, forced duplicate, fired token, exhausted budget, and an
independent false control. No trusted or ignored functions were added. This
retains the compiler, Flux, core-library specifications and solver trusted base;
it is not a whole-engine or general panic-freedom proof.

### Verus and Kani: five production-shared guard bodies

The production `crates/scarlett-flow/src/engine/guards.rs` wrappers and
`verification/verus/workflow/guards_proof.rs` both expand the same five macros
from `verification/verus/workflow/guards.rs`. Final local command:

```text
verus --no-cheating --out-dir target verification/verus/workflow/guards_proof.rs
```

**PASS**, exit 0: **5 verified, 0 errors**, also recorded in
`target/shared-guards-verus-final.log`. Each executable wrapper has an exact
Boolean-equivalence postcondition for `fits`, `may_fire`, `can_start`,
`can_route`, or `within_budget`, without added input preconditions. The Verus
`assert!` adapter evaluates the original condition into a local value and proves
it with `assert(condition)`; it does not assume the condition. Direct macro
correspondence and this adapter were independently reviewed during the session;
that review was not persisted as a separate artifact. No local
`assume`, `admit`, `external_body`, axiom, trusted or ignored body was found in
these two shared/proof files. This is shared guard-body evidence, not verification
of caller state transitions, dispatch, queue updates, or whole-turn behavior.
The abstract turn proof below remains a separate result.

`target/replay-kani-astra-final-guards.log` records **5 successfully verified
harnesses, 0 failures**, with **15 cover properties satisfied** against the
actual guard wrappers in `engine::proofs`:

- `proof_fits_matches_checked_capacity` (3 covers);
- `proof_may_fire_handles_forced_and_duplicate_delivery` (4 covers);
- `proof_can_start_requires_lifecycle_and_scope` (2 covers);
- `proof_can_route_fences_terminal_kill` (3 covers);
- `proof_within_budget_is_monotone_boundary` (3 covers).

These are guard proofs, not replay proofs despite the log filename. The Flux
command above was also rerun after shared-macro extraction (output redirected
to `target/review-guards-flux.rmeta`): **20 checked,
0 trusted, 0 ignored, 14 constraints solved**, exit 0.

### Execution cancellation: production fence predicate

`crates/scarlett-runtime/src/flow/owner/api/fence.rs::permits` returns exactly
`actual >= 0 && (!fenced || expected == actual)`. The owner API uses this helper
for both explicit expected-execution fences and unfenced requests. Production
and `verification/verus/workflow/fence_proof.rs` expand the same body from
`crates/scarlett-runtime/src/flow/owner/api/fence_body.rs`; Flux and Kani
include the production module directly. The shared body lives in production,
so the runtime no longer includes a source file from the verification tree.
The shared body asserts nonnegative accepted executions and, when fenced,
matching nonnegative expected executions. All three proof checks were rerun
successfully after this path-only relocation. The production-source integrity
check also exited 0 with no diagnostics:

```sh
titania-check tiger crates/scarlett-runtime/src/flow/owner/api/fence.rs crates/scarlett-runtime/src/flow/owner/api/fence_body.rs
```

Reproduce the standalone proof checks from the repository root:

```sh
verus --no-cheating --out-dir target verification/verus/workflow/fence_proof.rs
flux --crate-type=lib --emit=metadata -Fsolver=z3 \
  -o target/scarlett-fence-flux.rmeta verification/flux/fence.rs
PATH="$HOME/.kani/kani-0.69.0/bin:$PATH" \
  "$HOME/.kani/kani-0.69.0/bin/kani-driver" \
  list verification/kani/fence.rs --format markdown
systemd-run --user --scope --collect \
  -p MemoryHigh=2G -p MemoryMax=3G -p MemorySwapMax=0 \
  env PATH="$HOME/.kani/kani-0.69.0/bin:$PATH" \
  "$HOME/.kani/kani-0.69.0/bin/kani-driver" -j 1 \
  verification/kani/fence.rs --harness permits_all_inputs --exact
```

All proof commands exited 0:

- Verus `0.2026.05.05.d03e906`: **1 verified, 0 errors**, with no preconditions
  and no added assumptions, external bodies, or axioms. The assertion adapter
  proves the evaluated assertion condition rather than assuming it.
- Flux `4d329f2` on nightly `2025-11-25`, Z3 `4.16.0`, fixpoint `0.9.6.3.6`:
  **9 checked, 0 trusted, 0 ignored, 6 constraints solved**. The exact refinement
  and boundary acceptance checks passed, together with five expected-failure
  checks: negative unfenced, negative matching fence, stale fence, future fence,
  and an independent false control.
- Kani `0.69.0`, pinned CBMC `6.11.0`, CaDiCaL `3.0.0`: the single independent
  harness `permits_all_inputs` passed **7 assertions and all 7 covers** over the
  full `bool × i32 × i32` input domain. Covers reach zero and maximum matching
  fences, unfenced acceptance with minimum expected value, minimum negative
  actual rejection, negative matching rejection, stale rejection, and future
  rejection. There are no assumptions, stubs, contracts, loops, unwind bounds,
  or disabled checks. The run used one worker with a 3 GiB memory cap and no
  swap. Kani warned about `cfg(flux)` and its injected `register_tool` feature;
  neither warning disabled verification. Local evidence is
  `target/fence-kani-final.log` and `target/fence-kani-list.md` (the latter was
  moved from the list command's root-level `kani-list.md`).

Behavior coverage is separate. The initial five cancellation and five wire
test passes preceded the Send refactor. The coordinating worker subsequently
reported a **post-Send-refactor** run on an isolated socket-only PostgreSQL
instance: all five cancellation cases and three choice cases passed within the
ignored durable-flow suite. That suite reported **454 passed, 4 filtered**;
the reported passes include three debug no-op release gates, so this is not a
claim that all 454 exercised substantive behavior or evidence of release
performance. After the prepared refactor, the owner unit-test selection passed
**44 tests**, including the wire tests.

The cancellation tests cover prior-execution isolation after a real restart,
queued cancellation versus restart/nested starts, root-only deduplication and
namespacing, and missing/wrong-project/stale-execution rejection. The wire tests
include exact-execution/root cancellation decoding alongside canonical payload,
origin, payload-limit, and competing-deadline checks. Reproduce the final test
selections with `SCARLETT_PG_WORKFLOW_TEST_URL` supplied by the environment and
pointing to a disposable isolated PostgreSQL instance (never put its value in
this document):

```sh
cargo test -p scarlett-runtime --test durable_flow -- --ignored --test-threads=6
cargo test -p scarlett-runtime --lib flow::owner::
```

These proofs establish only the pure predicate, not database locking,
transaction isolation, enqueue deduplication, restart races, persistence,
wire-to-engine correspondence, or the complete cancellation workflow. The
behavior tests exercise selected paths rather than proving those properties
universally. This is scoped local evidence, not certification.

### TLC: bounded execution cancellation safety

The report and logs in `target/verification/flow-execution-cancel/` record the
finite `verification/tla/FlowExecutionCancel.tla` checks:

| Configuration | Exit | Distinct states | Search depth | Result |
| --- | ---: | ---: | ---: | --- |
| `FlowExecutionCancel.cfg` | 0 | 1,320 | 18 | Safety pass, queue exhausted |
| `FlowExecutionCancel-expanded.cfg` | 0 | 4,030 | 21 | Safety pass, queue exhausted |
| `FlowExecutionCancel-guard-negative.cfg` | 12 | 31 | 3 | Expected `NoOldExecutionAccepted` violation |
| `FlowExecutionCancel-decoder-negative.cfg` | 12 | 28 | 4 | Expected `DecoderCompatible` violation |
| `FlowExecutionCancel-covers.cfg` | 12 | 1,315 | 17 | Expected `CoverageNotReached` violation; witness reached |

The baseline bounds are `MaxExecution = 1`, `MaxEpoch = 1`; expanded bounds
are 2 and 2. There is one run/project, one request ID, two namespaces and one
buffered owner read. The guard negative removes expected-execution enforcement;
the decoder negative preserves the pre-fix inability to decode a cancel key.
The coverage trace reaches restart, stale rejection, current insertion,
deduplication, namespace coexistence, read/crash/reclaim, stale-epoch save
rejection, fresh processing and terminal rejection. Coverage is reachability
evidence, not a safety or liveness proof.

For each configuration above, reproduce from the repository root with:

```sh
tlc -workers 1 -cleanup -noGenerateSpecTE \
  -metadir target/flow-execution-cancel-tlc \
  -config verification/tla/FlowExecutionCancel.cfg \
  verification/tla/FlowExecutionCancel.tla
```

Replace the `-config` basename with the listed configuration for each separate
run; the two negative controls and the coverage run must fail specifically for
the named invariant, not an unrelated error. Exact original commands, trace
paths and assumptions are recorded in
`target/verification/flow-execution-cancel/FlowExecutionCancel.md`.

These are bounded model safety results, **not liveness or Rust/SQL proofs**.
Row locks and SQL transactions are trusted atomic boundaries, uniqueness is
modeled as a set, and root-cancel graph settlement is abstracted. There is no
fairness assumption or liveness property; an explicit idle action means enabled
deadlock checking does not establish progress. Correct project scope and engine
versions are preconditions, with SQL failures, corrupt payloads and graph/step
behavior outside this model. The pure predicate proofs and selected behavior
tests above complement rather than discharge these model-to-production gaps.

### Verus: abstract eligibility transitions

`verification/verus/workflow/turn_proof.rs` passed with **18 verified, 0 errors**
under `--no-cheating`. This proves the abstract eligibility-set model's
invariants and history/budget properties, not production execution. In
particular, abstract `active` represents eligible generations: firing removes
same-node generations when the remaining budget is exhausted. That filtering is
not evidence that production mutates its pending queues identically.

### TLC: conditional storage recovery

`verification/tla/FlowStorageRecovery.cfg` passed with **2,978 states generated,
1,015 distinct, depth 15**. `StaleBatchEventuallyRejected` requires each stale
prepared batch to reach rejection without effects and increment `staleRejects`.
This recovery is conditional on the model's weak fairness for `CommitBatch`;
it is not unconditional recovery under arbitrary scheduling or failures. The negative control
`target/FlowStorageRecovery-no-fairness.cfg` replaces `RecoverySpec` with `Spec`:
TLC exited **13** with a counterexample recorded in
`target/FlowStorageRecovery-no-fairness-trace.json`. This demonstrates the need
for the fairness assumption rather than a production recovery failure.

### TLC: bounded snapshot recovery safety

`verification/tla/FlowSnapshotRecovery.cfg` passed, recorded in
`target/flow-snapshot-recovery-final.log`: **18,824 generated, 11,810 distinct
states, depth 7**, no errors. The configuration uses `Values = {"a", "b"}`,
`MaxRecords = 3`, and `MaxEpoch = 2`. It checks `TypeOK`, `ReplayedPrefix`,
`PublishedExact`, `PublicationFenced`, `RejectedUnpublished`, and
`FullReplayRequiresCompleteLog`.

This is an abstract safety model with the explicit initial assumption
`snapshotData = SubSeq(committed, 1, snapshotSeq)`: snapshot content is already
an exact committed prefix. It explores unusable snapshots, failed restores,
missing log records, fallback to full replay, epoch takeover and fenced
publication, but does not establish production snapshot decoding, prefix
integrity validation, or `catch_up` correctness. `PublicationFenced` means the
published epoch equals the read epoch, not that it remains the current epoch
after later takeover. No liveness property or fairness assumption is checked in
this configuration. This model pass does not discharge the production Kani ICE.

## Gaps

- **Replay (rule 6):** bounded byte-model Kani passes do not verify production
  replay; the actual-production run is blocked by the `regex_automata`
  `PosOverflow` ICE. The exact byte-model invocation is not recorded here.
- **Flux correspondence:** the combined firing predicate is verification-only.
  Production `process_pending` passes `false` for `fired`, relying on separate
  fired-history gates; routing passes `false` for `finished`, relying on outer
  lifecycle checks; admission passes `true` for `admitted`, relying on dispatch.
  The Flux target does not prove those call-chain prerequisites, state/count
  correspondence, queue mutation, emitted work, cancellation, replay or scheduling.
- **Verus correspondence:** the five shared guard bodies have direct production
  correspondence, but neither their proofs nor the abstract eligibility/history/
  budget proofs establish a refinement mapping for production turn transitions.
- **TLC recovery:** the checked finite configuration and weak-fair `CommitBatch`
  assumption do not prove production persistence, scheduler fairness or recovery
  under unrestricted faults. Snapshot recovery additionally assumes exact-prefix
  snapshot data and checks bounded safety, not production recovery or liveness.
