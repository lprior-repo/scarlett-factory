# Fleet ledger model

`Fleet400.tla` abstracts the runtime durable ledger protocol. The singleton ledger
lock makes `Reserve` and `Promote` atomic: competing replicas observe each prior
committed slot/charge before their next transition. Per-work active state models
unique active work and owner; generations fence stale promote/renew/complete
attempts. Lease expiration applies only to `Reserved` rows. Running capacity is
released only by completion or authoritative, fresh inventory absence. Intake
pause gates new reservations only; already-reserved work may promote and renew.

## Models and reproducible commands

Run at the repo root, with TLC on `PATH`:

```sh
cd verification/tla
tlc -config Fleet400-smoke.cfg Fleet400.tla
tlc -config Fleet400.cfg Fleet400.tla
tlc -config Fleet400-witness.cfg Fleet400.tla
tlc -config Fleet400-pause-witness.cfg Fleet400.tla
```

- `Fleet400-smoke.cfg`: one observed Auto, three unit-bounded work items, two
  replicas, one reservation operation, one inventory version, two generations.
  `Fleet400-smoke.cfg` checks `NoReserveWhilePaused`; TLC passed with 1,323
  generated states, 462 distinct states, and depth 8.
  Safety-only; no fairness or symmetry.
- `Fleet400.cfg`: bounded temporal run. Global cap 4, resource scalar budget 8,
  ratio 1, observed Auto 1..2, two replicas, generation bound 2, inventory
  generation bound 2 and at most 3 reservations. `FairSpec` applies weak
  fairness to listed actions. The `<>flag` properties are universal liveness
  claims under those assumptions, not existential reachability checks.
- `Fleet400-witness.cfg`: expanded finite model with generation bound 2, inventory
  generation bound 2 and up to 2 reservation actions. Safety-only, no fairness
  or symmetry. It checks invariants only; witness reachability is not checked by
  this config.
- `Fleet400-pause-witness.cfg`: small directed reachability check for promoting
  an existing reservation while intake is paused. TLC is expected to report a
  counterexample to `NoPausedPromotionWitness`; that counterexample is the
  existential witness, not a safety failure. It uses generation bound 2 and one
  reservation action, with no fairness or symmetry.

TLC deadlock detection remains enabled in all configs. There are no state or
action constraints, symmetry reductions, or view reductions. The constants in
each config are bounds, not claims about production fleet sizes. No model-checker
results are claimed until the commands above have been run against this exact
revision; record TLC version, generated/distinct states, graph depth, deadlock
status, temporal outcomes and any trace before asserting verification. In particular, the bounded `Fleet400-witness.cfg` run timed out after 30 seconds at
18,581 total states during temporal checking; this is not witness evidence. The
pause-promotion reachability check found a counterexample to
`NoPausedPromotionWitness` in 88 generated / 55 distinct states at depth 4; the
trace is the expected existential witness. This check used a deliberately false
invariant so TLC's invariant counterexample acts as the bounded state reachability
search; no check of alternate witnesses is implied.

## Properties

Safety invariants: `TypeOK`, `ProtocolInvariant`, `ReservationUniqueness`,
`GenerationMonotonic`, and `SolAdmissionsRemainValid`. These enforce bounded
state shapes, global/resource/ratio limits, live reservation state, row fences,
no duplicate active owner, monotone generation and valid recorded Sol admissions.
`NoReserveWhilePaused` checks the actual transition property that pause holds
reserve-action count constant. Existing reservations may promote while paused.

Witness predicates: `ConcurrentReservationsPossible`, `DuplicateOwnerRejected`,
`ExistingReservationPromotesWhilePaused`, `ExpiredReservationRecovers`,
`StalePromotionWasFenced`, `WorkerAttritionReconcilesFreshInventory`,
`StaleInventoryCannotReclaim`, and `SolWorkPromotes` name observed event flags.
Their `<>flag` formulas are universal liveness properties under a behavior spec,
not existential reachability checks. The witness config does not assert them;
explicit directed bounded reachability checking is required before claiming any
witness. The admission formula uses only observed running Auto plus currently
running Auto workers in the numerator. Reserved Auto never counts; Reserved and
Running SolLow both consume the denominator. Resource charges are scalar bounded
values, not the production vector.

## Runtime refinement boundary

`Reserve`, `Promote`, `ReclaimExpired`, and `RenewReservation` map to ledger
reservation creation, promotion, recovery and renewal serialized by the ledger
row lock. `rowState`, `generation`, `caller` and `leaseLive` map to persisted
state, generation, owner/replica, and lease validity. `intakePaused` gates only
reserve. `observedAuto` and `inventoryGeneration` represent canonical observed
running-Auto inventory and its freshness fence. Only fresh observed worker
absence releases a Running worker; a running lease timeout does not. This
abstract model does not prove Rust or SQL implementation refinement; runtime
integration and database concurrency tests remain necessary.
