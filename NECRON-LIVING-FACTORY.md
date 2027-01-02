# Scarlett — The Living Factory

**Design proposal · Necron-inspired resilience for unattended engineering**

Scarlett exists to give Lewis his time back. The test is whether he can leave on Friday, return on Monday and find verified work, a short account of what went wrong and only the decisions that actually need him.

The inspiration is the Necrons of Warhammer 40,000: living metal that knits itself back together, dormant tomb worlds maintained by Canoptek constructs, warriors that reassemble after destruction, and extraordinary power brought to bear at the decisive moment. The engineering lesson is not that nothing can fail. It is that losing a component need not cost the system its purpose, its memory or the work it has already done.

This is a proposed architecture, not a claim that Scarlett, Hermes or NemoClaw already implements it. The names are design shorthand, not a requirement to rename existing Rust modules. Read this alongside the [factory design](docs/superpowers/specs/2026-12-24-scarlett-factory-design.md) and [native workflow goals](docs/scarlett-goal.md#native-workflow-acceptance).

## 1. The dynasty — one authority, independent guardians

Imagine a Necron tomb world waking after an age underground. The Overlord does not personally inspect each damaged conduit. Canoptek Scarabs have maintained the machinery, Spyders have directed repairs, and a Cryptek investigates the anomalies the maintenance constructs cannot resolve. The ruler is needed when a decision changes the dynasty's purpose, not whenever a door sticks.

That is the relationship we want between Lewis, Scarlett and Hermes.

```text
                       LEWIS
             objectives, limits, approvals
                         |
            +------------+------------+
            |                         |
         SCARLETT <--- evidence ---> HERMES
       factory owner              Cryptek on watch
            |                         |
       durable plans              independent journal
       leases, budgets            diagnoses, nudges
       evidence, policy           recovery proposals
            |                         |
            +------------+------------+
                         |
                      SENTINEL
              bounded host recovery
                         |
              operating system services

   Scarlett dispatches authorized work to execution backends
      Rig  ·  jcode  ·  OMP  ·  native Rust workers
                         |
              isolated where appropriate
                   with NemoClaw
                         |
              BTR inference routing
              local GPUs · cloud venues
```

| Responsibility | Scarlett | Hermes |
|---|---|---|
| Objectives, plans and scheduling | Owns the work graph and assigns work | Observes and advises |
| Normal failures | Retries or replans within policy | Watches for repeated ineffective recovery |
| Stagnation | Reports progress and blockers | Independently compares progress with evidence |
| Repair | Runs ordinary recovery and accepts verified fixes | Diagnoses, proposes repairs and invokes approved procedures |
| Memory | Owns authoritative decisions and execution records | Keeps a separate operational journal |
| Communication | Summarizes routine work | Escalates if Scarlett cannot or a serious exception persists |
| Authority | Enforces Lewis's policies | Cannot expand those policies or grant itself permissions |

**Hermes is the side tool.** It does not run a second factory, keep a competing work queue or assign a second worker just because the first is quiet. A healthy Scarlett should rarely hear from it.

Hermes must be able to notice a failed Scarlett without asking Scarlett whether she has failed. Its supervision path cannot depend exclusively on Scarlett's scheduler, database, BTR or a particular GPU. If inference is unavailable, deterministic supervision should remain available. An unavailable observer must never be mistaken for a healthy factory.

## 2. Living Metal — repair damage without losing identity

A Necron Warrior's living metal can close a breach while the rest of the body keeps functioning. Scarlett's equivalent is a replaceable worker operating on durable state. The worker may disappear; the objective and its evidence must survive.

### Replaceable machinery

Every important component needs a versioned contract, a resource envelope, separate health and progress signals, a recovery procedure, a known-good compatible version and an independent way to validate the replacement.

```text
Healthy → Degraded → Isolated → Repaired or replaced
                                      |
                           Independent validation
                                      |
                          Limited return to service
                                      |
                                  Healthy
```

Keep objectives, accepted plans, ownership epochs, approvals, pending questions, reservations, effect intents, receipts, verification evidence and publication history outside disposable agent processes. Reuse Scarlett's durable workflow owner and checked transitions rather than adding a second scheduler.

### Contain the wound

| Damage | What should stop | What should continue |
|---|---|---|
| A worker crashes | Its unresolved attempt | Independent assignments |
| A seller throttles | Starts prohibited by that venue's limits | Eligible work on other venues |
| A repository goes offline | Work requiring that repository | Other projects and offline checks |
| A verifier breaks | Releases that require its verdict | Research, implementation and independent checks |
| A workflow definition is invalid | Admission of that revision | Previously admitted compatible workflows |
| Durable ownership becomes uncertain | New irreversible effects under the affected authority | Safe observation and diagnosis |

A failed documentation task should not halt an entire factory. A failed verification gate must not silently turn into permission to publish.

### Make the next wound less likely

Every significant incident should leave behind a failure fingerprint, the observations that distinguished its cause, a recovery result and, where reproducible, a regression scenario. Measure recurrence after the correction. Restarting the same worker every hour is not self-healing; it is an unresolved defect with an automatic workaround.

## 3. Hermes — the Cryptek

A Cryptek notices that a tomb complex is drawing power but not awakening its legions. Hermes should recognize the software equivalent: busy GPUs, growing logs and hundreds of active agents, yet no accepted result.

### Watch three kinds of health

- **Machinery:** process responsiveness, memory growth, disk pressure, database reachability, connection exhaustion, GPU availability, model loading and network availability.
- **Execution:** oldest eligible unstarted task, blocked dependency chains, lease freshness, pending questions, outstanding publications, unsettled charges, verification throughput and time since meaningful progress.
- **Reasoning:** equivalent plans proposed repeatedly, the same failed repair under different wording, contradictory decisions, unsupported completion claims and growing cost without new evidence.

Start with inexpensive deterministic observations. Ask Hermes to reason only when a signal persists or several signals disagree. Routine monitoring should not consume a continuous stream of paid inference.

### Activity is not progress

| Evidence of progress | Activity that proves little by itself |
|---|---|
| A failure becomes reproducible | Another identical test run |
| A dependency is resolved | Another agent is launched |
| A counterexample is eliminated | More tokens are generated |
| A previously failing acceptance criterion passes | More files are edited |
| An independent verifier accepts the exact candidate | The author says the work is done |
| A remote receipt confirms the intended effect | A client attempted a request |

Track progress by objective, step, candidate revision and evidence identity. A test passing on yesterday's tree must not advance today's candidate. Distinguish a long-running proof, an explicit cooldown and a request waiting for Lewis from a dead worker. Each step should declare what progress looks like and when its next observation is due.

A useful Hermes report would be: *Fourteen agents are active. No acceptance criterion has advanced in 21 minutes. Eleven agents share one unavailable verifier. Repair that dependency once; do not restart eleven agents.*

### The nudge protocol

Hermes should try the least disruptive response that can change the outcome. The sequence is a ladder of available actions, not a timer that automatically grants more power.

| Level | Response | Boundary |
|---|---|---|
| 0 | Observe | No mutation |
| 1 | Ask Scarlett for a progress explanation | Include the affected step and last evidence |
| 2 | Supply missing diagnostic context | Attach observations, not an invented diagnosis |
| 3 | Recommend a different approach | Explain why the previous attempt failed |
| 4 | Request replanning | Scarlett retains ownership of the plan |
| 5 | Request worker replacement | Reconcile old ownership and outstanding effects first |
| 6 | Invoke an approved recovery procedure | Require a matching policy, scope and recovery lock |
| 7 | Prepare an isolated repair | Separate implementation from acceptance |
| 8 | Request or perform a preauthorized rollback | Verify compatibility and preserve newer state |
| 9 | Escalate to Lewis | State the decision, recommendation and consequence of waiting |

Each nudge carries an incident ID, target run and generation, evidence references, proposed action, expiry and deduplication key. Scarlett can accept, reject, defer or report that the situation has changed. A rejected suggestion is not a reason to bypass Scarlett. Expired or stale nudges have no effect.

**Example: a stuck build.** At 12:08 a compile fails. By 12:20 two attempted fixes have produced the same failure on equivalent inputs. Hermes groups the failures, finds a mismatched workspace dependency and sends the relevant manifest comparison. Scarlett changes the plan. A clean compile and independent acceptance test close the incident. Lewis sees one line in the daily report.

**Example: apparent inactivity.** A Verus run has produced no terminal output for ten minutes, but its declared deadline has not passed and the verifier is still advancing. Hermes records the observation and leaves it alone. Killing healthy work would have wasted more time than waiting.

## 4. Reanimation Protocols — restart the work, not the mistake

A fallen Necron Warrior can return to the fight. The important engineering distinction is that the factory must not accidentally create two warriors both claiming the same assignment.

### Recovery tiers

1. **Routine recovery:** Scarlett handles transient errors, throttling, ordinary tool failures, cancellation and resource shortages within the workflow's retry and cost limits.
2. **Independent assistance:** Hermes detects repeated ineffective recovery, scheduler stagnation, broken shared dependencies or a failed upgrade. It requests or invokes only an approved response.
3. **Reconstruction:** use verified binaries, compatible configuration, pinned workflow definitions, manifests and recovery snapshots. Rehearse reconstruction in isolation. Never overwrite live state merely because an older backup exists.
4. **Human decision:** ask Lewis when authority is missing, integrity is uncertain, no compatible recovery point exists, the recovery budget is exhausted or the objective itself is contradictory.

```text
Healthy → Suspect → Degraded → Contained → Recovering → Validating
              |                                             |
       false alarm: return                        +---------+---------+
       to observation                             |                   |
                                              Recovered           Escalated
                                                  |
                                               Healthy
```

Persist the incident, cause, evidence, owner, action, deadline, attempt budget, validation condition and reversal strategy. After recovery, verify meaningful progress rather than process existence alone. Bound repeated failures with backoff and a lockout. A new process does not reset the incident budget.

### The lost acknowledgement test

A worker publishes a candidate branch. The remote accepts it, but the worker dies before recording the acknowledgement. A replacement sees an incomplete step.

The wrong response is to publish again. Instead:

1. Fence the old owner and recover the original effect identity and intended commit.
2. Query the destination for evidence of the exact intended result.
3. If confirmed, attach the receipt and advance once.
4. If definitively absent, retry only if the original authorization still applies.
5. If uncertain, hold the effect for reconciliation. Continue unrelated work.

Apply the same discipline to potentially billed model calls, comments, merges and deployments. Not every external system supports exactly-once delivery. Where evidence is insufficient, the safe outcome is an explicit unresolved state, not a guess.

### The overnight restart test

At 03:10 Scarlett stops producing progress. Hermes checks the workload and external service health. Sentinel confirms a matching recovery policy and acquires exclusive recovery ownership. The affected owner is fenced before replacement. Scarlett resumes from durable state, reconciles outstanding effects and produces fresh evidence. Hermes closes the incident only after confirming the previously stalled objective has advanced.

If the database is unavailable and ownership cannot be established, the affected work remains held. The factory may be alive without being safe to resume.

## 5. Sentinel — the independent lifeboat

Even the Cryptek can go dark. The tomb world's most basic preservation mechanisms cannot require a functioning strategist, an available model or a network connection.

Sentinel is a proposed small deterministic Rust supervisor beneath Scarlett and Hermes. Use the host service manager for ordinary process supervision. Add custom logic only where existing supervision cannot express the required safety conditions.

Sentinel should check heartbeat freshness, enforce restart budgets and cooldowns, arbitrate recovery locks, validate known-good artifact identities, preserve a minimal local recovery journal and expose an emergency stop. It should run without cloud inference, local GPUs, BTR or Scarlett's application database.

Sentinel cannot invent a repair, edit policy, approve a release, authorize spending, clear uncertain billing records or infer ownership from a missing heartbeat. If it lacks evidence, its choices narrow to observation, containment and escalation.

| Layer | Intelligence | Authority |
|---|---|---|
| Scarlett | Plans and executes objectives | Within the approved work contract |
| Hermes | Diagnoses and recommends recovery | Within a separate maintenance policy |
| Sentinel | Executes a finite set of deterministic transitions | Explicitly authorized host operations only |

An emergency stop must take precedence over every automatic restart. A component intentionally paused by Lewis must stay paused across crashes and reboots.

## 6. NemoClaw — the Tomb Worlds

A tomb world can keep vast resources dormant, wake only the necessary chambers and isolate damage in one sector. Use that idea for specialized, disposable execution environments. Verify NemoClaw's actual isolation, lifecycle and resource controls locally before relying on them. If a required control cannot be enforced, do not admit that workload there.

| Chamber | Workload | Default boundary |
|---|---|---|
| Builder | Rust implementation and compilation | Assigned source paths and disposable build output |
| Researcher | Documentation and comparison | Read-only material and approved destinations |
| Reviewer | Independent examination of a candidate | Read-only diff and evidence |
| Verifier | Acceptance checks and formal tools | Pinned candidate, independent test inputs |
| Simulator | Deterministic fault injection | Synthetic services and disposable state |
| Repair | Reproduce and correct infrastructure defects | Isolated copies, no live mutation |
| Benchmark | Measure performance and resource use | Controlled hardware allocation and recorded conditions |
| Integration | Cross-component qualification | Disposable services and scoped test data |

Each chamber receives a manifest: objective, revision, readable and writable paths, network policy, resource limits, lifetime, allowed tools, expected artifacts, evidence obligations and cleanup rules. No ambient credentials, unrelated workspaces or production publication rights.

When a chamber is retired, retain the assignment, artifacts, receipts, evidence, incident history and unresolved effects. Destroying a sandbox must not erase the only copy of useful work. Waking a replacement must not grant it the old owner's authority by default.

## 7. The Canoptek swarm — small specialists, not a swarm of managers

Canoptek Scarabs do not need a strategic debate to repair a conduit. Most maintenance work should be ordinary bounded Rust code. Reserve model calls for uncertainty that cannot be resolved more cheaply.

| Construct | Scarlett role | Example |
|---|---|---|
| Scarab | Mechanical maintenance | Detect a missing generated artifact and request its reproducible rebuild |
| Canoptek Spyder | Dependency repair | Identify a shared failed prerequisite and coordinate one repair |
| Wraith | Isolated reproduction | Recreate a timing-sensitive failure from a saved seed |
| Reanimator | Recovery assistance | Reconstruct a suspended run and check its receipts |
| Sentinel | Host supervision | Stop a restart loop before it consumes the machine |
| Archivist | Evidence preservation | Index the exact revision, test result and recovery record |
| Cryptek | Independent diagnosis | Recognize a pattern across incidents and recommend a lasting correction |

These are responsibilities, not seven mandatory daemons. A single reliable implementation may cover several roles. Scarlett remains the sole owner of work scheduling. A maintenance worker cannot recursively create an unbounded swarm.

## 8. The arsenal — overwhelming power applied with precision

The other half of the Necron analogy is the weaponry. Living Metal keeps the machine alive; the arsenal lets it finish difficult work decisively. Here the targets are engineering problems: regressions, performance bottlenecks, unexplored execution states and defects that have survived ordinary testing.

| Warhammer 40,000 inspiration | Engineering equivalent | When to use it |
|---|---|---|
| **Gauss flayer** | Strip a defect down layer by layer: minimize the input, isolate the failing transition, produce a small regression test | A large failure has no clear cause |
| **Tesla destructor** | Fan a single change out across its affected dependants and compatibility checks | A shared contract changes |
| **Deathmark** | Pinpoint one rare failure using a saved trace, exact revision and deterministic replay | A bug appears once in thousands of runs |
| **Doomsday Ark** | Concentrate otherwise idle compute on a large DST, proof or benchmark campaign | A critical change needs stronger evidence than a quick check |
| **Monolith and Eternity Gate** | Bring a prepared, isolated worker pool online at the point of need | A verified backlog can be parallelized safely |
| **Chronomancer** | Explore alternate schedules, clock jumps, delayed messages and crash points in virtual time | Correctness depends on event ordering |
| **Resurrection Orb** | Coordinate recovery of a whole affected group from durable identities and receipts | A host or shared dependency disappears |
| **Celestial Orrery** | A system-wide dependency and impact model used to preview consequences before acting | A proposed change has a large or poorly understood blast radius |

### Example: the Doomsday Ark fires once

A rare duplicate settlement appears in a simulation. Scarlett freezes the failing seed and revision. The Deathmark role reproduces it. The Gauss role reduces it to a lost acknowledgement and an owner change. The Chronomancer explores alternate orderings. A builder prepares the fix. An independent verifier checks that the original counterexample fails before and passes after. Only then does Scarlett allocate the large campaign to test the wider state space.

The result Lewis receives is not a list of 500 workers. It is: *Duplicate settlement reproduced, corrected and independently checked. Here is the candidate, the evidence and the remaining uncertainty.*

### Power management

Start with the smallest sufficient tool. Escalate from deterministic inspection to local inference, specialized workers, independent review and finally large campaigns when the expected value warrants it. Respect resource reservations, provider limits, project policies and live workload needs. Keep capacity available for recovery. A factory that allocates every last resource to production may be unable to repair itself.

Do not assume that 500 agent slots represent 500 useful simultaneous tasks. Parallelism is limited by independent work, file ownership, verification capacity, memory, inference supply and the cost of integration.

## 9. The repair contract

A repair should be as inspectable as a normal change. Model the following as typed Rust data at the existing Scarlett workflow boundary rather than creating a second execution language.

| Record | Required information |
|---|---|
| Observation | Source, timestamp, generation, affected scope, signal and evidence reference |
| Incident | Stable identity, failure fingerprint, severity, affected objectives and current owner |
| Nudge | Target, expected state, proposed action, expiry and deduplication key |
| Recovery permit | Policy revision, permitted action, scope, expiry, resource budget and stop conditions |
| Effect intent | Stable action identity, intended destination, expected precondition and reconciliation method |
| Receipt | Observed result, artifact identity, authority and evidence of completion |
| Closure | Original symptom, verified repair, resumed progress, cost and remaining risk |

A stale command must not act on a newer generation. A duplicate notification must not produce a second recovery. A closed incident must reopen if the same symptom recurs after validation, with its previous history preserved.

Hermes's journal should contain bounded operational facts, not prompts, credentials, private tool arguments or copies of sensitive application state. The journal is evidence for diagnosis, not a second source of truth for Scarlett's work.

## 10. The objective is silence, not another dashboard

A healthy tomb world does not require its ruler to inspect every Scarab. Lewis should be able to close Rig, turn off the monitor and leave.

| Situation | Response |
|---|---|
| Routine failure corrected within policy | Record it; include it in the digest if useful |
| Several workers blocked on one cause | Group them into one incident |
| Waiting on a known cooldown or scheduled dependency | Resume when eligible; no interruption |
| A worker needs information already present in the repository | Supply the evidence and continue |
| A real choice changes the objective or authorization | Ask one precise question with a recommendation |
| An irreversible effect has an uncertain outcome | Hold that effect and request a decision if reconciliation cannot settle it |
| The factory cannot recover safely | Send one actionable incident summary through an independent channel |

A notification should explain what happened, what was tried, what remains safe, the recommended decision and what happens if Lewis does nothing. Repeated observations should update the same incident instead of producing a stream of alerts.

### Example morning report

> **While you were away**
>
> Twelve objectives completed with evidence. Two candidate branches await review. One verifier failed overnight; Hermes identified the shared cause and Scarlett resumed the affected jobs after a verified repair. No duplicate submissions were observed.
>
> **One decision needs you.** A dependency update changes the minimum supported Rust version. Recommendation: keep the current version until the downstream build is qualified. Other work is continuing.

This is an example of the desired experience, not a report from a live run. Remote decisions need authenticated, scoped approval and expiry. A message alone must not authorize a sensitive operation.

## 11. Where this fits in Scarlett today

Start by checking the actual revision under development. These are existing places to investigate, not assertions that every integration is finished.

| Existing component | Reuse before building anything new |
|---|---|
| [Work board](crates/scarlett-runtime/src/boards/work_seed.rs) | Planning gates, bounded build goals, review and replan outcomes |
| [Durable workflow owner](crates/scarlett-runtime/src/flow/owner/api.rs) | Existing execution controls, answers, rechecks and cancellation |
| [Attention list](crates/scarlett-server/src/api/attention/attention-list.rs) | Pending questions, proposed decisions and failed automation |
| [Controller notifications](crates/scarlett-server/src/api/agents/controller-notifications.rs) | Priorities, deduplication and coalescing |
| [Goal reporting](crates/scarlett-runtime/src/goals.rs) | Unaided publication measurement and human audit events |
| [Daily reporting](crates/scarlett-runtime/src/daily.rs) | Consolidated progress, cost and failure reporting |
| [Durable acceptance tests at `18a661ec5`](https://github.com/lprior-repo/scarlett-factory/blob/18a661ec5a2cb32a86aa0ddd25288526e4fce5c3/crates/scarlett-runtime/tests/durable_flow/native_acceptance.rs) | Lost acknowledgements, receipts, takeover and settlement |
| [Release verification](README.md#verification) | Independent evidence and publication checks |

The first integration should be read-only. Give Hermes a narrow, versioned view of objectives, recent progress evidence, blockers, ownership freshness, deadlines and outstanding effects. Do not hand it unrestricted database access or production credentials. Let it explain a real stall correctly before it can suggest an action; let it suggest actions correctly before it can invoke any.

## 12. Proving the living metal works

### Safety properties

- At most one effective owner can authorize a given recovery action at a time.
- A stale generation cannot mutate a replacement's work.
- A potentially billed or published effect is not blindly replayed after uncertainty.
- No recovery path expands permissions, disables an acceptance gate or clears an operator stop.
- A worker cannot approve its own repair. A different harness alone is not evidence of independent review.
- No incident closes solely because a heartbeat returned.
- Every automated repair consumes a bounded budget and leaves evidence.
- A stalled component cannot indefinitely block unrelated eligible work under the stated resource and availability assumptions.

### Fault campaigns

| Injected fault | Required observation |
|---|---|
| Kill a worker before an effect | A replacement resumes under fresh ownership |
| Lose an acknowledgement after an effect | Reconcile once or hold explicitly; no blind replay |
| Deliver the same Hermes nudge twice | One authorized action at most |
| Delay a nudge until after recovery | Stale action rejected |
| Stop Scarlett while Hermes remains alive | Independent diagnosis still works |
| Stop Hermes while Scarlett remains alive | Normal work continues; loss of supervision is visible |
| Remove BTR and both GPUs | Sentinel remains functional without inference |
| Lose database connectivity | Uncertain effects stop; recovery does not invent ownership |
| Fail a shared verifier | Dependent releases stay blocked; one incident covers the common cause |
| Run a long but healthy proof | No premature cancellation or restart |
| Apply an operator stop during recovery | No automatic restart defeats the stop |
| Present an incompatible rollback artifact | Reject it and preserve the current state |
| Exceed a recovery budget | Park the incident, report once and continue unrelated work |

Use deterministic simulation for event ordering, process and PostgreSQL integration tests for real durability, Loom for relevant thread interleavings, Kani for bounded transition and arithmetic checks, Flux for typed limits, Verus for selected invariants and TLA+ for ownership, nudges and recovery protocols. Each gate must state what it actually checks. Include negative controls that demonstrate the tests notice missing fences, duplicated effects and false completion.

### The Lewis independence benchmark

| Stage | Exercise | Evidence required |
|---|---|---|
| One hour | Close the client after authorizing a real task | Result or actionable blocker without manual worker management |
| One afternoon | Run a dependent group of work items | Independent review, repair and one consolidated report |
| Overnight | Inject crashes, throttles and a lost acknowledgement | Safe resumption, reconciled costs and no duplicate effects |
| Weekend | Run multiple projects with competing priorities | Bounded resources, preserved approvals and an honest exception list |
| Self-maintenance | Let Scarlett propose a correction to a recurring failure | Independent acceptance, authorized rollout and measured reduction in recurrence |

Measure human minutes consumed, avoidable interruptions, unaided verified completions, recurrence, time to useful recovery, unresolved effects and cost per accepted outcome. Report failures and abandoned work alongside successes. Separate required approvals from avoidable manual rescue. A published branch is not a merge, and a merge is not evidence that the user got value.

## 13. Build order

1. **Prove the baseline.** Follow one authorized request through the existing factory. Close the client, interrupt execution, resume and verify the result independently. Record every time Lewis has to intervene.
2. **Give the Cryptek eyes.** Expose a bounded read-only progress view. Run Hermes in observation mode and compare its diagnoses with actual incidents. Count false alarms and missed stalls.
3. **Give the Cryptek a voice.** Implement deduplicated, expiring nudges through the existing owner. Start with diagnostic context and requests for explanation. Keep recovery authority disabled.
4. **Establish the lifeboat.** Define a tiny Sentinel policy for one reversible service recovery. Prove stop precedence, exclusive ownership, bounded retries and independent validation.
5. **Wake one Tomb World.** Reproduce one defect in a NemoClaw environment. Verify isolation, artifact export, teardown and recovery from a lost worker before scaling out.
6. **Exercise Reanimation Protocols.** Run the overnight fault campaign. Require receipts and ownership reconciliation, not just green process checks.
7. **Bring the arsenal online.** Allocate large simulation and verification campaigns only when smaller checks establish a reason. Measure whether the extra compute changes the outcome.
8. **Close the learning loop.** Turn repeated incidents into independently reviewed improvements. A proposed change in authority always returns to Lewis.

## The destination

Scarlett does the work. Hermes notices when the work stops making sense and gives Scarlett the smallest useful nudge. Sentinel keeps the basic recovery mechanisms alive when neither intelligence can help. NemoClaw gives risky or experimental work a place to fail without damaging the factory. BTR supplies inference without making every maintenance decision a paid model call.

The Necron image worth keeping is not an army marching forever. It is the silent tomb complex that has maintained itself while its ruler was away, and can wake exactly the machinery required when a real objective arrives.

**The factory should be relentless about the work and quiet about everything Lewis does not need to handle.**
