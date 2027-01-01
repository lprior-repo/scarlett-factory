# P0.3 human answers: bounded design evidence

`verification/tla/FlowHumanAnswer.tla` models a proposed contract, **not a proof of Rust, SQL, authorization or implementation parity**. The safety run exhausted the queue. The seven mutant checks and one reachability check stopped at the intended invariant, not a parse error or deadlock.

## Boundary and intended runtime mapping

- `Init` starts at an open question in one project/run and one reused firing. `Answer` abstracts the owner API and `flow/store/waits.rs` transaction for a `step:execution:firing:attempt` inbox key. `scoped` represents correct project authorization; `e` and `a` are caller inputs. The model assumes atomic serialization of run selection, wait eligibility, dedupe lookup, settlement and insert. An acknowledged row remains available for identical retries while its key is current. `lost` drops the reply, not the write. The model compares the transaction decision to the expected decision even if the reply is lost.
- `Deadline` makes a timer due. `QueueRoot` represents **committed enqueue** of dedicated `external:cancel:execution` while waiting, not owner application or a per-step control. Either blocks a subsequent first answer before `Resolve` settles the wait. Root wins if both are pending, a modeling choice, not a claim about timer ordering. Cancellation after answer and final graph cancellation are out of scope.
- `Read`, `Handoff`, `Save` represent one buffered owner read, lease replacement and fenced turn acknowledgement. `Reopen(FALSE)` abstracts a new attempt after timeout; `Reopen(TRUE)` abstracts moving to a newer execution after an applied answer. Both require a drained outcome; old rows leave the projection, not necessarily storage. No restart API availability is inferred.
- `first`, `writes`, `error` and `progress` are monitors. `Safety` checks `TypeOK`, `Scoped`, `ConflictRejected`, `CancelFenced`, `TimeoutFenced`, `OwnerFenced` and `Once` (single write, original body, consistent settlement and application). No fairness or liveness properties. Deadlock checking enabled, but rejected requests can stutter indefinitely. No network, encoding, retention, partial transactions, multiple questions, UI or replay semantics.
- Executions, attempts per execution and owner epochs each range over 0 and 1 (read sentinel 2); two abstract bodies, boolean scope and reply loss, one timeout and root flag per wait. Repeated requests are unrestricted. No symmetry, view, state/action constraints, simulation or depth limit. `Fault` is the sole constant: `"none"` for safety and coverage, otherwise the mutant name before `-negative`.

## TLC results

TLC2 2026.12.06.053005 (ee917f6), Java 27.0.1.1, one worker, breadth first. Each suffix below follows `verification/tla/FlowHumanAnswer` and precedes `.cfg`. Depth for early exits describes only the search up to the violation.

| Suffix | Exit | Generated | Distinct | Depth | Result / first bad step |
|---|---:|---:|---:|---:|---|
| (none) | 0 | 17,680 | 532 | 24 | `Safety`, zero queued |
| `-execution-negative` | 12 | 1,359 | 57 | 6 | `Scoped`: old execution accepted after restart |
| `-attempt-negative` | 12 | 2,402 | 96 | 7 | `Scoped`: old attempt accepted after timed-out attempt |
| `-cancel-negative` | 12 | 216 | 20 | 3 | `CancelFenced`: answer accepted after enqueue |
| `-timeout-negative` | 12 | 181 | 17 | 3 | `TimeoutFenced`: answer accepted after deadline |
| `-conflict-negative` | 12 | 49 | 9 | 3 | `ConflictRejected`: no accepted after yes |
| `-retry-negative` | 12 | 45 | 9 | 3 | `Once`: identical retry writes twice |
| `-lease-negative` | 12 | 748 | 40 | 5 | `OwnerFenced`: stale save commits after handoff |
| `-covers` | 12 | 16,025 | 501 | 20 | `CoverageNotReached` violated, `Safety` also enabled |

The 20-state witness starts with a lost yes reply, owner read, handoff, stale save refusal and fresh read/save. Identical yes succeeds without writing; no conflicts. A new execution rejects the old key, then a deadline blocks a current answer before timeout settlement. After acknowledgement a new attempt rejects the old attempt. Root enqueue then blocks a matching answer before owner processing. This is one reachable path, not eventual delivery.

## Reproduction

From the repository root (TLC includes parsing and semantic processing):

```sh
mkdir -p target/flow-human-answer
tlc -workers 1 -noGenerateSpecTE -metadir target/flow-human-answer/FlowHumanAnswer -config verification/tla/FlowHumanAnswer.cfg verification/tla/FlowHumanAnswer.tla
```

For each remaining config, substitute its basename without `.cfg` for `NAME` in this invocation. Local traces and logs are `target/flow-human-answer/NAME.json` and `.log` respectively.

```sh
tlc -workers 1 -noGenerateSpecTE -metadir target/flow-human-answer/NAME -dumpTrace json target/flow-human-answer/NAME.json -config verification/tla/NAME.cfg verification/tla/FlowHumanAnswer.tla > target/flow-human-answer/NAME.log 2>&1
```
