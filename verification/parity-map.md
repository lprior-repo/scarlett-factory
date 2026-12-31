# Parity Map: spec rules → harnesses/models → last-run evidence

Revision: `b224ac63` (main, clean tree). Evidence collected 2026-12-31.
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
- **Kani:** none for replay (gap — no `#[kani::proof]` for `replay.rs`).
- **Runtime:** `crates/scarlett-flow/src/replay.rs` (`replay`, `catch_up`).
- **Last-run evidence:** TLC `FlowDecisions.cfg` **PASS** (as above);
  `TurnTurnReplay.cfg` **PASS** (1,436 states generated, 1,392 distinct).

## Coverage summary

| Rule | Model (TLC) | Kani proof | Flux | Runtime | Last-run verdict |
|---|---|---|---|---|---|
| 1. Node fires once per generation | FlowDecisions | proof_may_fire… | turn.rs | guards::may_fire | PASS / SUCCESSFUL |
| 2. Budget | FlowDecisions, FlowBudget | proof_within_budget… | turn.rs | guards::within_budget | PASS / SUCCESSFUL |
| 3. Killed scope | FlowDecisions, TurnKillBoundary | proof_can_route… | turn.rs | guards::can_start/can_route | PASS / SUCCESSFUL |
| 4. Admission | FlowDecisions | proof_can_start… | turn.rs | guards::can_start | PASS / SUCCESSFUL |
| 5. Finished run | FlowDecisions, TurnFinalDrain | proof_delivery_sequence… | turn.rs | guards::can_start/can_route | PASS / SUCCESSFUL |
| 6. Replay | FlowDecisions, TurnTurnReplay | — (gap) | — | replay.rs | PASS (TLC only) |

## Gaps

- **Replay (rule 6)** has no Kani harness; the only model-level evidence is TLC.
- **Flux** (`verification/flux/turn.rs`) restates the guard predicates but is not
  wired into `cargo flux` CI; treat it as documentation of intent, not evidence.
- **Verus** (`verification/verus/workflow/turn_proof.rs`) models the same
  fired/budget state but was not run for this map.
