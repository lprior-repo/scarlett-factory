# GitLab group-review writer — TLA+ models

Bounded model of one writer publishing a single verdict note bound to a
(head, base) revision pair. `GitLabReview.tla` is the protocol;
`GitLabReviewSettling.tla` adds explicit environmental budgets (max moves,
max stale reads) and a write-service fairness assumption.

Run from the repo root (TLC writes `*_TTrace_*` files next to the module on
failure — delete them after a run; the pre-existing ones are leftovers from
earlier runs, not evidence for the table below):

```sh
tlc -config verification/tla/gitlab-review/<name>.cfg \
    verification/tla/gitlab-review/<module>.tla
```

Tool: TLC2 2026.12.06.053005 (rev: ee917f6), verified 2026-12-28.

## Configs and results

All configs check `TypeOK`, `AgreedNoteWhenIdle`, `VerifiedRendersLive`,
`NoConfirmWithoutReadback`; `✓` = exit 0 (no invariant/deadlock violation,
all listed properties hold).

| Config | Spec / bounds | Checks | Result |
|---|---|---|---|
| `GitLabReview.cfg` (default) | `Spec`, MaxHead=3, MaxBase=2, `StaleRead=TRUE` | safety only | ✓ 63,625 gen / 8,388 distinct, depth 10 |
| `GitLabReview-moving-finite.cfg` | `Spec`, 2×2, stale | safety only | ✓ 16,033 / 2,720, depth 10 |
| `GitLabReview-small.cfg` | `StableSpec`, 2×1, truthful | safety + `Converges`, `RetryResolves` | ✓ 34 / 28, depth 11 |
| `GitLabReview-stable-truthful-fair.cfg` | `StableSpec`, 2×2, truthful | safety + liveness | ✓ 34 / 28, depth 11 |
| `GitLabReviewSettling.cfg` | `SettlingSpec`, 2×2, stale, MaxMoves=2, MaxStale=2 | safety + liveness | ✓ 16,826 / 4,602, depth 11 |
| `GitLabReview-stable-stale-adverse.cfg` | `StableSpec`, 2×2, **indefinite stale** | safety + liveness | ✗ **expected fail**: `Converges` and `RetryResolves` violated (1,204 / 359, depth 9) |

No symmetry reduction is used. Head/base value sets and the
`MaxMoves`/`MaxStale` budgets are part of every claim — these are bounded
results, not proofs over unbounded revisions.

## Issues found (documented, not hidden)

1. **Default config over-claimed liveness.** `Converges`/`RetryResolves`
   fail against `Spec`: with unbounded pushes and indefinite stale reads,
   a stale `Plan` keeps writing a superseded pair and `Recheck` fences it
   forever. Fixed by making `GitLabReview.cfg` safety-only; liveness lives
   only where its environmental assumptions are stated.
2. **`GitLabReviewSettling` used weak fairness for the landing write.**
   `WF(IssueLanded)` is vacuous on the cycle
   `IssueLost → RecheckS → ReadbackFresh (fenced) → PlanFresh → IssueLost`,
   because `IssueLanded` is enabled only in the `phase = "issue"` state of
   each cycle. Fixed with `SF(IssueLanded)`; the corrected comment above
   `Issue` in `GitLabReview.tla` likewise notes that landing/lost are
   disjuncts of one action, so `WF(Issue)` cannot exclude a lost write.
3. **Indefinite stale reads defeat convergence on a stable MR**
   (`GitLabReview-stable-stale-adverse.cfg`). Preserved deliberately as an
   adverse config: fairness over the writer's own actions cannot repair a
   read service that never becomes truthful. Safety still holds there;
   only the liveness properties fail.

## Scope

Design evidence only: `Plan`/`Issue`/`Recheck`/`Readback`/`Tick` mirror
the worker's plan → publish → recheck → readback loop (`verdict()`,
`publish()`, `revision()`), and `Push`/`BaseMove` mirror head/base moves.
This says nothing about Rust implementation behaviour — that needs the
separate Verus/Kani/test evidence.
