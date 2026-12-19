# Scheduler model

Run from the repository root with TLC on `PATH`:

```sh
cd verification/tla
tlc -config Scheduler.cfg Scheduler.tla
```

The successful checked configuration used TLC2 `2026.12.06.053005` and
exhaustively visited 99,748 generated states / 20,685 distinct states, graph
depth 26, with zero states left on the queue. Deadlock checking was enabled;
TLC reported no error and no counterexample. No symmetry or other state-space
reduction was used.

The config checks exhaustive finite-state safety and temporal liveness under
`FairSpec`'s explicit weak-fairness assumptions. Default TLC deadlock checking
is enabled. `DoneStutter` is the only intentional terminal stutter and is enabled only after every task reaches `Published` or
`Failed`, all active leases and completion messages are gone, and all credits
are returned. The model has no state/action constraints, no symmetry
reduction, and no view reduction.

Bounds: three tasks (`A`, `B`, `C`), two worker slots (`W1`, `W2`), one
prerequisite DAG (`C` depends on `A` and `B`), unit task cost except `C` costs
two, two total credits, two tree identities (expected and adverse), and at most
two generations per task (initial generation zero). The batch claim is
nondeterministic over every nonempty feasible subset and worker assignment.
Worker output may be valid or invalid and may target either tree. Expiry/crash
is adversarial; each reclaim increments the fencing generation and attempts
are bounded. Workers are single-task slots; `CrashWorker` takes down one
worker and releases its current task lease. Weak fairness applies
only to enabled internal claim, worker completion, stale-message handling,
verifier/recovery, publication, and failure propagation actions; no fairness
assumption prevents crashes. Liveness means
each task eventually publishes or fails, not that every task publishes.

Invariants checked: `TypeOK`, `DependencyInvariant`, `CapacityInvariant`,
`OwnershipInvariant`, `ArtifactInvariant`, `PublicationInvariant`.
Temporal properties checked: `EventuallyTerminal`, `GenerationMonotonic`,
`ClaimGenerationAdvances`, `CompletionWritesAreFenced`, and
`StaleMessagesDoNotWrite`.
`GenerationMonotonic` is stutter-invariant generation nondecrease;
`ClaimGenerationAdvances` requires every Ready-to-Running transition to add
exactly one generation; `CompletionWritesAreFenced` binds each artifact write
to the current Running lease generation before writing;
`StaleMessagesDoNotWrite` requires stale-message discard to preserve every
artifact-write counter. TLC checks deadlocks with no
`CHECK_DEADLOCK FALSE` setting. No counterexample trace was produced on a
successful run.

The comments in `Scheduler.tla` give the runtime refinement map: task slots,
dependency counts, claims and credits; fenced completion acceptance before
artifact writes; expiry/crash and stale-message discard; independent artifact
verification and same-tree guarded publication. This is an abstract temporal
design model only, not a proof that Rust/SQL implementation code refines it.
