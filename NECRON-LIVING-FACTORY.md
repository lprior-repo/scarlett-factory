# Scarlett — The Living Factory

**Design proposal · Necron-inspired resilience for unattended engineering**

Scarlett exists to give Lewis his time back. The test is whether he can leave on Friday, return on Monday and find verified work, a short account of what went wrong and only the decisions that actually need him.

The inspiration is the Necrons of Warhammer 40,000: living metal that knits itself back together, dormant tomb worlds maintained by Canoptek constructs, warriors that reassemble after destruction, and extraordinary power brought to bear at the decisive moment. The engineering lesson is not that nothing can fail. It is that losing a component need not cost the system its purpose, its memory or the work it has already done.

This is a proposed architecture, not a claim that Scarlett, Hermes or NemoClaw already implements it. The names are design shorthand, not a requirement to rename existing Rust modules. Read this alongside the [factory design](docs/superpowers/specs/2026-12-24-scarlett-factory-design.md) and [native workflow goals](docs/scarlett-goal.md#native-workflow-acceptance). The factory design holds the detail on search, scheduling, inference and proof. This document says what they add up to.

**Short on time?** Read [the view from 2050](#1-the-view-from-2050), [the two planes](#3-two-planes-and-one-gate), [silence](#15-silence-you-can-trust), [the ranked ideas](#17-ideas-from-the-far-end) and [the build order](#21-build-order).

Every claim about the future carries one of three marks:

- **Build now:** known techniques, and mostly parts Scarlett already has.
- **Research:** someone has shown a piece of it. Nobody has shown it here.
- **Speculation:** worth aiming at, and nothing should depend on it.

## 1. The view from 2050

Assume the models of 2050 are far smarter than today's and inference costs almost nothing. What is still scarce?

- **Lewis's attention.** It does not get cheaper.
- **Truth.** A brilliant worker can still be wrong, and can be wrong convincingly.
- **Authority.** Somebody has to own what the work is for and what it may touch.
- **Effects that cannot be undone.** A sent message, a spent dollar and a dropped table stay sent, spent and dropped.

Everything else becomes plentiful: code, tests, drafts, plans, agents. So the factory that wins in 2050 is not the one with the biggest swarm. It is the one that turns plentiful, untrusted work into results its owner can rely on without looking.

**Scarlett's product is justified trust. Code is the by-product.**

That gives a simple rule for what to build to last.

| Keep for decades | Expect to replace |
|---|---|
| Intent, contracts and acceptance clauses | The code that satisfies them |
| Evidence, receipts and incident history | The model that produced the work |
| Authority, budgets and the record of effects | Hermes, NemoClaw, Rig and every other named part |
| The small deterministic core that enforces all three | The screen Lewis reads it on |

Hermes and NemoClaw are today's answers to two permanent questions: who watches the factory, and where does risky work run? Write each contract around the question. When a better answer appears, swapping it in should take a configuration change and one measured trial.

### A Tuesday

Lewis says what he wants while the coffee brews. Scarlett asks two questions, and each one arrives with both answers already built. He picks. He does not think about it again.

By evening the work is done, checked by something that did not write it, and live behind a switch that can be thrown back. One worker failed, one seller went dark and one proof took four hours. He hears about none of them, because none of them needed him. The evening note is four lines long. The last line says how many runs were pulled at random for a deep audit, and that nothing had slipped through.

He does not open the agent view. He could. It stopped being interesting a while ago.

## 2. The dynasty — one authority, independent guardians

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

## 3. Two planes and one gate

Lewis stops watching when he trusts the machinery more than his own glance. That needs a hard line between the part that decides and the part that does.

```text
   CONTROL PLANE   small, deterministic, no model inside
   intent · authority · plans · schedule · leases · budgets · effect ledger
        |                                              ^
        | lease, grant, sealed inputs                  | verdict
        v                                              |
   DATA PLANE      large, disposable, untrusted    THE GATE   independent
   models · workers · chambers · builds ------->   checks the exact candidate,
   search · cache · desktops       claims,         signs or refuses
                                   artifacts,
                                   usage

   Outside both: Hermes observes. Sentinel can only stop, hold or restart.
```

| | Control plane | Data plane | The gate |
|---|---|---|---|
| Job | Decide what may happen and remember what did | Do the work | Decide whether the work is good |
| Optimized for | Being right, and recovering | Speed, scale and low cost | Independence |
| State | PostgreSQL, the only authority | Disposable | Its own policy and signing key |
| Runs models | Never | Constantly | Only as one input, never as the verdict |
| If it lies | Assume it does not, and prove the small core | Assume it does | Canaries catch it ([idea 1](#1-blind-canaries)) |

### Rules at the boundary

1. **Three things go down.** A lease with a generation and a deadline, a grant naming exactly what the worker may touch, and references to sealed inputs.
2. **Three things come up.** A claim, an artifact and a usage record. A claim is not a fact until the gate says so.
3. **Workers ask for effects and never perform them.** A push, a merge, a payment or a message is an intent. One broker in the control plane checks authority, performs it once and records the receipt. No worker holds a standing credential.
4. **A model can advise the control plane but cannot be part of it.** Planning suggestions arrive as claims, like everything else.
5. **Either plane can stop without corrupting the other.** If the control plane goes away, workers finish the lease they hold, hand in what they made and start nothing new. If the data plane goes away, the factory loses time and nothing else.
6. **The planes are released separately.** A new model, sandbox or worker never requires a change to the core. A change to the core never ships on the same day as one.

The first rule to enforce in code is the third. It turns "did an agent do something I did not want?" from a question about hundreds of transcripts into a query against one table.

## 4. Living Metal — repair damage without losing identity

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

## 5. Hermes — the Cryptek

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

### What Hermes gives us today, and what to switch off

[Hermes Agent](https://hermes-agent.nousresearch.com/docs) is a whole agent platform. It has its own scheduler, memory, task board, subagents and desktop control. Used in full, it would be a second factory. Use it as a watchman.

| Hermes feature | Use |
|---|---|
| [Script-only scheduled jobs](https://hermesagent.com/docs/user-guide/features/cron), which run without a model and stay silent when they print nothing | **Yes.** This is the cheap, deterministic watch. A script reads Scarlett's progress snapshot and speaks only when something is wrong |
| The wake gate, where a script decides whether the model runs at all | **Yes.** Reason only when a signal persists |
| Messaging delivery | **Yes.** It is the independent channel to Lewis when Scarlett cannot speak |
| Task board and delegation | **Off.** Scarlett owns work and workers |
| Memory and learned skills | **Limited.** A diagnostic journal, never policy and never a source of truth |
| [Desktop control](https://hermesagent.com/docs/user-guide/features/computer-use) | Borrow the driver inside a chamber ([section 9](#9-the-warriors-body--the-agent-runtime)). Never point it at Lewis's own screen |

**Run Hermes on a different machine from Scarlett.** A watchman in the burning building is not independent. Scarlett's [deploy guide](README.md#install-and-start) says never to expose her listener through a tunnel or proxy, so the connection goes the other way. Scarlett sends out a small signed snapshot on a fixed beat and Hermes reads it. A snapshot that stops arriving is itself the alarm. Nothing new listens on Scarlett's side.

## 6. Reanimation Protocols — restart the work, not the mistake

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

## 7. Sentinel — the independent lifeboat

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

## 8. NemoClaw — the Tomb Worlds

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

### Four depths of chamber

One sandbox contract, several strengths behind it. Scarlett picks the weakest one that is strong enough for what runs inside.

| Depth | Mechanism | For | State |
|---|---|---|---|
| 1 | Bubblewrap process sandbox, shared kernel | Scarlett's own pinned builds and tests | In main |
| 2 | Container with an enforced network policy, such as NemoClaw on OpenShell | Hermes and other agents Scarlett did not write | To qualify |
| 3 | MicroVM with its own kernel | Unknown code, outside dependencies, anything that failed once in a strange way | To build, behind the same contract |
| 4 | Separate machine or rented host | Large campaigns on approved inputs only | Later |

A chamber should start from a snapshot, fork cheaply and leave no trace. In the long run a fork of a whole running world, with its files, database, browser and clock, should be as ordinary as a Git branch. Several ideas in [section 17](#17-ideas-from-the-far-end) depend on that. **Research** at scale, **build now** for one process tree plus one disposable database.

### What NemoClaw does and does not promise

Checked against NVIDIA's documentation on 2 January 2027. Nothing was installed or run.

- NVIDIA calls it an [early-preview reference stack for a trusted operator on one host](https://docs.nvidia.com/nemoclaw/latest/user-guide/hermes/about/overview).
- In v1, [Hermes runs without approval prompts](https://docs.nvidia.com/nemoclaw/v1/threat-model), so the sandbox policy is the only limit on it.
- The same page says file restrictions depend on the host's Landlock support, and that everything inside one sandbox shares its files and credentials. One chamber, one job.
- [Every sandbox on a gateway shares one inference route](https://docs.nvidia.com/openshell/sandboxes/inference-routing). Private work and marketplace work therefore need separate gateways, and preferably separate virtual machines. A label on the request is not a wall.

So the order is Hermes first, in one NemoClaw chamber, with read-only inputs. Scarlett's own build path stays on the sandbox it already has until a chamber passes the same escape, limit and recovery tests.

## 9. The Warrior's body — the agent runtime

Most agent tools, Orca included, supervise a terminal with someone else's agent inside it. They can see text go by and guess. Scarlett owns the turn loop through Rig, so she can do things a terminal wrapper cannot.

| Ability | What it means | Why Lewis cares |
|---|---|---|
| **Checkpoint every turn** | The conversation, files and open tool calls are saved together | Any worker can die at any moment |
| **Fork and rewind** | Return to turn 12 and try another approach from there | A bad hour costs a minute |
| **Hand over mid-task** | Another model takes the same checkpoint | A cheap model starts, a stronger one is called only when it stalls |
| **Replay without a model** | The run can be re-walked from its record | A strange result can be explained later |
| **Typed tools only** | Every tool has a typed input, a typed result, a limit and an effect class | No tool call can surprise the ledger |
| **Declared progress** | Each step says what progress looks like and when it is next due | "Stuck" becomes a fact, not a feeling |

Other agents, including Jcode, Claude Code and Hermes, come in as guests. They run in a chamber, get a lease and return a claim. Scarlett cannot checkpoint inside them, so their work starts at a lower level of trust ([section 15](#15-silence-you-can-trust)).

### Hands and eyes — cleaner computer use

Computer use is usually a model squinting at screenshots and clicking coordinates. It is slow, costly and fragile. Make it the last rung of a ladder.

1. **A typed API**, when one exists.
2. **A command**, when no API does.
3. **The page or accessibility tree**, addressing a control by role and name.
4. **Pixels**, only when nothing above can see the control.

Every action follows one shape: observe, name the target, check the precondition, act, check the postcondition. If the expected change is not seen, the action is *uncertain*. It is not repeated until a fresh look shows whether it already happened. That is [the lost acknowledgement test](#the-lost-acknowledgement-test), applied to a button.

- **One desktop per worker, inside its chamber.** An agent never shares Lewis's screen, cursor or logged-in browser.
- **Payments, passwords, terms and identity stop the worker.** The step goes to Lewis as a takeover with everything else ready.
- **Compile the clicks.** When the same screen routine succeeds a few times, generate a small typed adapter from the recording and retire the clicking. This is the factory design's rule of [turning repeated reasoning into software](docs/superpowers/specs/2026-12-24-scarlett-factory-design.md#42-recursive-factory-improvement), applied to hands.
- **Point it at our own products first.** The best use of a computer-using agent in a software factory is to be the user: install the thing, click through it and try to break it.

Today Scarlett's [browser tools](crates/scarlett-server/src/api/browser/browser.rs) let an agent open a page, go back, read the accessibility tree, take a screenshot and close. They cannot click or type. Adding named-target click and type with a postcondition is the smallest useful next step. Full desktop control can wait for a product that needs it.

## 10. The awakening order — one scheduler

"Scheduler" means three different things. Keep them apart in the code and joined in one place for Lewis.

| Question | Owner | Example |
|---|---|---|
| **When** should work begin? | Clock and events | Every night, when a check fails, when a seller's price drops |
| **What** is ready? | The workflow engine | Both reviews are in, so certification can start |
| **Where** does it run, and may it? | Placement | This proof goes to the CPU host, inside budget, after the release check |

Three rules make it a factory scheduler and not a cron table.

- **Pull from the constraint.** Nothing starts unless the gate has room to check it. Five hundred finished drafts waiting for a verifier are inventory, not progress.
- **Lewis's attention is a scheduled resource.** It has a budget, like GPU hours. If this week's plan needs nine decisions from him, the plan is wrong. Replan, batch the questions or find a reversible default.
- **Reserve capacity for recovery and verification first.** Then planned work, then experiments. Anything speculative yields at once.

Scheduled work is ordinary work. It gets a lease, a budget, a grant and a receipt. A missed slot is recorded and handled by a stated rule: run once, skip or ask. It never fires a backlog of six at once.

Main has several starting points and no single scheduler. [Schedules](crates/scarlett-server/src/api/schedules/schedules-worker.rs) fire agents and workflows. [Automations](crates/scarlett-server/src/api/run_api/automations/model.rs) store their own schedule triggers, and no code was found that fires them. The newer [fleet scheduler](crates/scarlett-runtime/src/pg/fleet/scheduler.rs) already chooses where work runs, from each worker's reported CPU, memory, disk, GPU memory, price and toolchains. Build on that one and fold the others into it. The [factory design](docs/superpowers/specs/2026-12-24-scarlett-factory-design.md#37-hierarchical-scheduling-and-resource-optimization) covers placement across machines.

## 11. The Orrery and the stasis vault — search and cache

### Code search that answers the question

An agent burns most of its context finding out where it is. Give every worker one resident service that already knows. It answers four questions well:

1. **Where is this decided?** Not every match. The place.
2. **What breaks if I change it?** Callers, contracts, tests, effects and other repositories.
3. **Have we been here before?** Past failures, counterexamples and rejected approaches for this code.
4. **Why is it like this?** The clause, decision or incident behind the line.

Build it in layers, and keep each layer only if it beats the one below on held-out changes: text, then Rust symbols and references, then call and effect edges, then history and evidence. Put embeddings last. They help a vague question find a starting point. They should never be the reason an agent believes a caller does not exist.

**Every answer states what it could not resolve.** "Fourteen callers, and two dynamic calls I could not follow" is useful. "Fourteen callers" is a trap.

Main already [searches text, symbols and Rust item shapes](crates/scarlett-server/src/api/agents/agent-workspace-search.rs), parsing files as it goes. It has no persistent index of code. Index by file content hash, so a branch costs only what it changed. The factory design has the full [search](docs/superpowers/specs/2026-12-24-scarlett-factory-design.md#30-the-software-search-superengine) and [graph](docs/superpowers/specs/2026-12-24-scarlett-factory-design.md#29-the-engineering-intelligence-graph) plans.

### A cache that can be thrown away

The vault stores finished work under a key made of everything that could change the answer: inputs, toolchain, flags, policy and trust scope. Ask the same question twice and the second answer is free.

- **Deleting the whole cache must change nothing except speed.** If losing it loses a fact, that fact was in the wrong place.
- **A cached result is a claim with a history, never a verdict.** The gate decides whether it may be reused, and rechecks a random sample from scratch.
- **Identical questions in flight are asked once.** Fifty workers needing the same build wait for one build.
- **A model's own prompt cache is a different thing.** That state lives on one GPU. Treat "this GPU already holds this prefix" as a placement hint for the scheduler.

**Open decision for Lewis: where the cache lives.** The workflow engine is PostgreSQL only, by his decision. A cache is not the engine, so a second store would not break that rule. It would bend the reason behind it, which is one thing to run, back up and reason about.

| Option | Good | Cost |
|---|---|---|
| **PostgreSQL plus files** (recommended): an in-memory layer, keys in an unlogged table, large results in the existing [artifact store](crates/scarlett-runtime/src/artifacts.rs) | Nothing new to run. Works on one host and several | Slower per lookup than a dedicated store |
| **A separate server**, such as Valkey | Fast and shared across many machines | Another service, another failure mode, another thing to secure |
| **Embedded store per machine** | Fastest locally | Every machine learns alone |

Start with the first. Move only if a measurement shows lookups holding back accepted work, not because a benchmark looks better.

## 12. The Canoptek swarm — small specialists, not a swarm of managers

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

## 13. The arsenal — overwhelming power applied with precision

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

## 14. The repair contract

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

## 15. Silence you can trust

A healthy tomb world does not require its ruler to inspect every Scarab. Lewis should be able to close Rig, turn off the monitor and leave. Another dashboard would only give him more to stare at. What lets him stop is evidence, arranged so that a missing piece is impossible to overlook.

### The trust receipt

Every finished run ends in one receipt that fits on a phone screen. Scarlett fills it from her records. No model writes any of it.

| Question | Answered by |
|---|---|
| What was asked for? | The frozen contract and who approved it |
| What exactly was made? | One candidate, by content hash |
| Who checked it? | A verifier that did not write it, by identity |
| What was checked, and how strongly? | Each clause with its level: tested, fuzzed, model-checked or proved |
| **What was not checked?** | Every skipped, unavailable or assumed item, by name |
| What did it touch? | Every outside effect, each confirmed, absent or unresolved |
| What did it cost? | Actual spend against the reservation, and minutes of Lewis's time |

**A blank field means unproven, not done.** The run parks and the blank is the reason. The fifth question matters most. A system that says plainly what it does not know is one you can walk away from.

### When it interrupts him

| Situation | Response |
|---|---|
| Routine failure corrected within policy | Record it; include it in the digest if useful |
| Several workers blocked on one cause | Group them into one incident |
| Waiting on a known cooldown or scheduled dependency | Resume when eligible; no interruption |
| A worker needs information already present in the repository | Supply the evidence and continue |
| A real choice changes the objective or authorization | **Next brief.** One precise question with a recommendation. Unaffected work continues |
| A budget is about to run out on work he cares about | **Next brief**, with the cost to finish and the option to stop |
| An irreversible effect has an uncertain outcome | **Now**, if reconciliation cannot settle it. Hold that effect |
| The factory cannot recover safely, or integrity is in doubt | **Now.** One actionable summary through the independent channel |

Only the last two rows may buzz his phone. Plan for no more than one of those a week. Going over is an incident in its own right, and it never mutes a real alarm.

A notification should explain what happened, what was tried, what remains safe, the recommended decision and what happens if Lewis does nothing. Repeated observations should update the same incident instead of producing a stream of alerts.

### When it must stop

These stops are ordinary code in the control plane or Sentinel. No model can argue with them, and none of them waits for Lewis to notice.

| Trip wire | What stops | What it takes to resume |
|---|---|---|
| The gate accepts a planted defect | All acceptance that gate gives for that kind of work | A fixed gate, then a recheck of what it passed since its last good canary |
| Two owners could act on the same work | Effects for that work | One proven owner at a newer generation |
| Evidence names a different tree, policy or toolchain | That candidate | New evidence for the exact candidate |
| Spending without a reservation, or unresolved charges past a limit | New paid work | Reconciled charges |
| A required sandbox control is missing | Admission to that chamber | The control demonstrated again |
| The policy, gate or core changed outside a release | Every outside effect | Lewis |
| A failure keeps returning after its recovery budget is spent | That line of work | A new cause or a new plan, not another retry |
| Lewis says stop | Whatever he names, until he says otherwise | Lewis |

Stop the smallest thing that contains the doubt. Unrelated work continues.

### Silence must be able to fail loudly

Quiet has two causes: nothing is wrong, or the thing that would say so is dead. Lewis has to be able to tell them apart without checking.

- A daily signal from a machine that is not Scarlett says: *running, last accepted result at this time, last canary caught at this time, nothing unresolved.*
- If that signal does not arrive, his phone raises the alarm by itself. It does not need the factory's help to do so.
- Once a month, break something on purpose and see whether the right message arrives. An alarm nobody has tested is a decoration.

### Example morning report

> **While you were away**
>
> Twelve objectives completed with evidence. Two candidate branches await review. One verifier failed overnight; Hermes identified the shared cause and Scarlett resumed the affected jobs after a verified repair. No duplicate submissions were observed.
>
> All 9 planted defects were caught. One of the twelve results was pulled for a deep audit and held up.
>
> **One decision needs you.** A dependency update changes the minimum supported Rust version. Recommendation: keep the current version until the downstream build is qualified. Other work is continuing.

This is an example of the desired experience, not a report from a live run. Remote decisions need authenticated, scoped approval and expiry. A message alone must not authorize a sensitive operation.

## 16. What to take from Orca

This document takes "Orca" to mean [Stably AI's Orca](https://github.com/stablyai/orca), the open-source app for running many coding agents side by side. Nothing in this repository defines it. Its documentation was read, not its source.

Orca makes watching agents pleasant. Scarlett should make watching them unnecessary. Borrow what serves the second goal.

| Orca feature | Verdict | In Scarlett |
|---|---|---|
| [Each attempt has its own identity](https://orca.dev/docs/cli/orchestration), and only the live attempt can complete a task | **Already ours** | Generations and fences. Keep one shared definition |
| A question blocks one task, and the first recorded answer wins | **Take** | Same rule for every question to Lewis, on every screen |
| Agents keep working when the laptop sleeps; pair a server, use SSH or give a workspace its own VM | **Take** | The data plane from [section 3](#3-two-planes-and-one-gate) |
| Phone app to answer and steer | **Take, smaller** | Receipts, questions and stop. No terminal |
| Notes on exact changed lines go back to the agent | **Take** | A note becomes a clause or a test, so it is never needed twice |
| Schedules and triggers, such as a failed check or a webhook | **Take** | One scheduler ([section 10](#10-the-awakening-order--one-scheduler)) |
| Click an element in the browser to hand it to an agent | **Take, later** | Useful for our own UI work |
| Everything in the app can be done from the command line | **Take** | Agents and scripts need the same controls Lewis has |
| Desktop control by element, not coordinate | **Take the idea** | [Section 9](#9-the-warriors-body--the-agent-runtime), with postconditions and receipts |
| Dozens of supported agents, plugins, themes, editors, split panes, emulators | **Leave** | Each one is upkeep for a screen we want him to close |

## 17. Ideas from the far end

Ranked by how much each one shrinks Lewis's need to look, for what it costs. The factory design already covers the software search engine, the engineering graph, incremental proof, recursive improvement and distributed inference. These are additions to it, not new names for the same things.

| Rank | Idea | In one line | Mark |
|---|---|---|---|
| 1 | Blind canaries | The factory is attacked with known defects all day, and proves it catches them | Build now |
| 2 | Earned silence | Each kind of work earns the right not to be looked at, and can lose it | Build now |
| 3 | Questions with both answers built | By the time he is asked, each choice already exists | Build now, two branches |
| 4 | Code on a lease | Everything expires unless evidence renews it | Build now |
| 5 | Undo rehearsed before do | Nothing runs unattended until its reversal has worked on a copy | Build now for Git and databases |
| 6 | The factory dreams | Idle machines replay today with tomorrow's failures | Build now small, research at scale |
| 7 | Products that file their own work | Shipped software checks its own contract and reports when reality disagrees | Research |
| 8 | Delete it and grow it back | Code becomes a build output of intent and evidence | Research |
| 9 | Proof that travels | Anyone can recheck a change in seconds without trusting who built it | Research |
| 10 | Night school | Local models train each night on what the gate accepted | Research |
| 11 | A forecast of Lewis | Scarlett predicts his answer and shows her hit rate | Speculation |

### 1. Blind canaries

**What it gives him.** A number in place of a feeling: of the defects planted this week, how many were caught, by which check and how fast.

Scarlett copies a real candidate, plants a known defect and sends the copy down the same line as everything else. Neither the reviewers nor the gate can tell. Defects come from three pools: mutations such as those in [Titania](https://github.com/lprior-repo/titania)'s mutation lane, real bugs that once escaped, and small lies such as a claim that a skipped test passed.

**Why it is first.** Every other form of trust rests on the gate, and this is the only idea here that measures the gate while it works. It also measures Hermes, if some canaries are stuck runs instead of bad code.

**What has to be true.** A canary can never be published. It carries a mark only the publisher can read, and the publisher refuses it even with a valid signature.

**Where it is weak.** Planted bugs are easier than real ones. A perfect score means "catches what we know how to plant". Keep adding the real escapes.

### 2. Earned silence

**What it gives him.** Permission to stop looking, one kind of work at a time, based on a record instead of a mood.

| Level | Lewis sees | Scarlett may |
|---|---|---|
| 0 Watched | The plan and the result | Propose |
| 1 Reviewed | Every result | Work unattended, then wait |
| 2 Sampled | A random share, audited deeply | Hand over candidates without waiting for a look |
| 3 Exceptions | Only what trips a rule | Act within the release policy already granted |
| 4 Silent | A line in the monthly ledger | The same. Silence adds no authority |

Track a level for each kind of work in each repository. Going up takes a clean run of audited samples. Any escape drops it at once. A new model, tool or policy drops it to Sampled until a replay comparison passes.

**Be honest about the numbers.** If 60 audited results show no escape, the 95% upper bound on the true rate is still about 5%. At 300 it is about 1%. That assumes the next runs resemble the last ones, which a new model breaks. Random audits therefore never stop, even at level 4.

**Measure the staring too.** Record each time Lewis opens a live run and whether looking changed anything. If ninety glances changed nothing, show him that. If one glance caught something, that is a missing check. Build it, and he never has to catch it again.

**What has to be true.** Kinds of work small enough to be alike and common enough to count. Rare work stays at level 1, and that is fine.

### 3. Questions with both answers built

**What it gives him.** Ten-second decisions. The question arrives as two working results with their costs and consequences, not as a paragraph to imagine from.

When an open decision is consequential and both options are cheap to try, Scarlett builds both in isolation and keeps going on each. Lewis picks one. The other is archived with the reason.

**Why it earns its place.** Waiting on Lewis stops costing time, so Scarlett has no reason to nag. It also exposes fake decisions. If both branches produce the same observable result, the question disappears without ever reaching him.

**What has to be true.** Neither branch may touch the outside world before the choice. Both draw on the same budget. Two branches, not ten. Questions about intent, such as what the product is for, still come first and come alone.

### 4. Code on a lease

**What it gives him.** A factory that gets smaller while it gets better, without him hunting for things to delete.

Every module, feature, rule, prompt and scheduled job names the objective it serves and the evidence that it is used. The lease runs out. Evidence renews it. Without evidence, Scarlett opens a deletion change, runs the gate on it and puts it in the queue.

**Why it earns its place.** Agents make code nearly free to write, and none of the cost of owning it has moved. At `9afacd24` there are about a million lines of Rust under `crates/*/src`, tests included, and more than 1,500 commits are dated 1 January alone. No one can read at that speed. Size is now the main threat to trust.

**What has to be true.** Usage evidence that covers rare but vital paths. Recovery code is almost never used, so its evidence is a drill, not traffic. Scarlett already [counts lines deleted with checks green](crates/scarlett-requirements/src/economy.rs), which is the right number to praise.

### 5. Undo rehearsed before do

**What it gives him.** A short list of things that are truly final, and no worry about the rest.

Before any effect may run unattended, Scarlett performs it and its reversal on a copy and checks that the copy is back where it started. If the reversal fails or does not exist, the effect is final and belongs to Lewis. A release goes live behind a switch. A migration keeps the old shape until the new one has earned its place.

**Why it earns its place.** Most fear of unattended agents is fear of the irreversible. It is cheaper to shrink that set than to approve things in it faster.

**Where it is weak.** A sent message and a spent dollar have no undo, and a perfect rollback does not recall what a user already saw. Say so on the receipt.

### 6. The factory dreams

**What it gives him.** Fixes for outages that have not happened.

At night, take the day's real event record with secrets removed. Replay it through the real decision code with fake workers and a virtual clock, and add a fault at a different moment each time: a crash here, a duplicate there, a seller that lies. Anything that breaks a safety rule is reduced to its smallest form and filed as work.

**Why it earns its place.** Invented tests probe what someone imagined. Yesterday's record probes what this factory actually does. The [workflow engine](crates/scarlett-flow/src/simulation.rs) already has seeded faults, replay and trace shrinking. The [digital twin](crates/scarlett-runtime/src/digital_twin.rs) adds faults such as a lost machine, a verifier outage and a spent budget, and can [read past starts](crates/scarlett-runtime/src/digital_twin/historical.rs) to compare two worker limits. What is missing is the two together: real history with faults added.

**What has to be true.** Decisions depend only on recorded inputs. Today that holds best inside the workflow engine and the fleet planner, so dream there first.

### 7 to 11, in brief

| Idea | What has to be true | Where it is weak |
|---|---|---|
| **Products that file their own work.** Contracts ship inside the product as light monitors. A broken promise becomes a work item with the evidence attached | Contracts that can be checked at run time, and reports with no private user data in them | A noisy monitor recreates the alert flood. Start with one product of ours |
| **Delete it and grow it back.** Once a quarter, remove one small crate and have a different model rebuild it from contracts, tests and recorded behaviour alone. Any difference is a hole in the specification | Specifications complete enough to rebuild from, and holdouts the builder never sees | Costly, and hidden behaviour that users rely on will be lost the first few times. That is the lesson, so do it on a copy |
| **Proof that travels.** Each change carries a certificate that a small trusted checker can verify in seconds on any machine | Checkers small enough to trust. [Agents have built such checkers for solver results](https://arxiv.org/pdf/2611.28704), and that paper says agents under the same account could still switch its gates off | It proves the change meets the specification, not that the specification is right |
| **Night school.** Fine-tune local models on accepted changes and rejected attempts, then keep the new model only if it wins on unseen work | Enough clean examples, and training rights to them. Some hosted providers restrict training on their output | A better base model may arrive before the tuning pays off. Retrieval is cheaper, so beat that first |
| **A forecast of Lewis.** Predict his answer from past decisions. Use it to order questions and choose the default | A measured hit rate, shown every time | The most seductive idea here and the most dangerous. It may choose which branch to build first. It may never answer for him on authority, money, publication or intent |

### If it really runs until 2050

Twenty-three years is long enough for every format, signature scheme and company name in this document to go stale. A few cheap habits now would save a painful rescue later. **Build now.**

- Put the name of the algorithm in every signature and hash, and rehearse re-signing the archive. Receipts use Ed25519 today, which a large quantum computer would break.
- Export contracts, decisions, receipts and incidents as plain text on a schedule. Read one back each time.
- Keep an offline kit that can rebuild Scarlett from nothing: source, toolchain, dependencies and one local model.
- Make retiring a vendor an ordinary drill. Once a quarter, run a day without one named part.

## 18. What to cut, and what never to build

A vision needs a list of things it refuses.

**Cut or merge**

- **Three ways to run work.** Board cards go through the [dispatcher](crates/scarlett-server/src/api/dispatch/dispatch-runtime.rs), stored workflows through the [dynamic runner](crates/scarlett-server/src/api/workflows/workflow-dynamic-run.rs) and API runs through the [workflow engine](crates/scarlett-server/src/run_engine.rs). End with the engine alone.
- **Overlapping schedules,** as described in [section 10](#10-the-awakening-order--one-scheduler).
- **The leftover [GitHub Actions workflow](.github/workflows/fuzz.yml).** Checks run locally through Moonrepo.
- **Compatibility surface without a user.** An endpoint kept only because a reference project has it should be first in line for a lease that expires.
- **Two workflow languages.** Scarlett YAML is what runs. Flowlang is a specification with an early compiler in progress in its own repository. Keep YAML until Flowlang can run a real card, then replace it. Never support both for long.

**Never build**

- **A bigger swarm as a goal.** If the gate is the constraint, more workers make the queue longer.
- **A committee of agents that votes on truth.** Ten copies of one model agreeing is one opinion.
- **A model that grants permissions,** its own or anyone else's.
- **Our own hypervisor, database or model server.** Own the contracts. Use maintained parts behind them.
- **A general robot for Lewis's desktop.** Chambers have desktops. His is his.
- **An always-thinking overseer.** Hermes wakes on a signal. Constant inference about a healthy factory is a cost with no output.
- **A second Scarlett written differently to check the first.** Independent versions tend to fail in the same hard places. Spend the effort on the small core, its model and its proofs.

## 19. Where this fits in Scarlett today

Read from the source at [`9afacd24`](https://github.com/lprior-repo/scarlett-factory/tree/9afacd2468fd6567a0d551bf20646715b741d244) on 2 January 2027. The code was read, not built or run, so "in the code" means exactly that. Check again before relying on a row, because main is moving fast.

| Part of the vision | In the code | Half built | Only words |
|---|---|---|---|
| Work board, plans, approvals | [Board](crates/scarlett-runtime/src/boards/work_seed.rs), dispatcher, leases, station limits | | |
| Durable workflow engine | [Engine](crates/scarlett-runtime/src/flow/owner/api.rs), journal, replay, [crash and lost-acknowledgement tests](crates/scarlett-runtime/tests/durable_flow), [starts with the server](crates/scarlett-server/src/run_engine.rs) | The server's policy refuses `judge` and `publish` steps, so it cannot yet finish a verified change. Cards do not run on it | |
| Independent gate | [Verifier service](deploy/systemd/scarlett-native-verifier.service), signed receipts, holdouts, refusal cases, [paths only the owner may change](crates/scarlett-core/src/protected_core.rs) | Both services run under one user account. Give the gate its own | Canaries |
| Evidence and reporting | [Goals](crates/scarlett-runtime/src/goals.rs), [daily report](crates/scarlett-runtime/src/daily.rs), near misses, unaided counts, [attention list](crates/scarlett-server/src/api/attention/attention-list.rs), [controller notifications](crates/scarlett-server/src/api/agents/controller-notifications.rs) | No single receipt per run | Earned silence |
| Agent runtime | Turn loop on Rig, sessions, tool approvals, budgets | Checkpoints and forks are not one shared ability across the three ways to run work | |
| Computer use | [Browser](crates/scarlett-server/src/api/browser/browser.rs) with an accessibility tree and a live view a person can control | Agents can open and read pages, not click or type. Sandbox drivers can show a remote desktop to a person | Desktop control by an agent |
| Sandboxing | [Bubblewrap](crates/scarlett-runtime/src/sandbox/bwrap.rs) for pinned builds and checks | Docker and Daytona drivers for API runs. Local sessions still [run as the service user](README.md#install-and-start) | MicroVMs, NemoClaw |
| Scheduler | [Schedules](crates/scarlett-server/src/api/schedules/schedules-worker.rs) for agents and workflows, station capacity, [fleet placement](crates/scarlett-runtime/src/pg/fleet/scheduler.rs) by machine, price and toolchain | Automations store schedule triggers, and no code was found that fires them | One scheduler for everything |
| Code search | [Text, symbol and item search](crates/scarlett-server/src/api/agents/agent-workspace-search.rs), a knowledge base, vector storage | A [findings graph](crates/scarlett-runtime/src/knowledge/findings.rs) links findings to their evidence. It does not index code or effects | Persistent code index, effect graph |
| Cache | [Verification evidence](crates/scarlett-runtime/src/artifacts/verification.rs) and compiled targets, each keyed by content | | One shared result cache |
| Hermes, Sentinel, progress snapshot | | systemd restarts both services | Everything in sections 5 and 7 |
| Local-only routing | [Seller approvals](crates/scarlett-router/src/approvals.rs) per project | `SCARLETT_ROUTER_LOCAL=true` allows local GPUs but [does not keep prompts local](README.md#model-routing) | A wall between private and marketplace work |

The pattern is clear. Scarlett has most of the parts of a trustworthy factory and no single run that passes through all of them. The next work is joining, not adding.

## 20. Proving the living metal works

### Safety properties

- At most one effective owner can authorize a given recovery action at a time.
- A stale generation cannot mutate a replacement's work.
- A potentially billed or published effect is not blindly replayed after uncertainty.
- No recovery path expands permissions, disables an acceptance gate or clears an operator stop.
- A worker cannot approve its own repair. A different harness alone is not evidence of independent review.
- No incident closes solely because a heartbeat returned.
- Every automated repair consumes a bounded budget and leaves evidence.
- Nothing in the data plane holds a credential that outlives its lease.
- A planted defect is never published, whatever else fails.
- An accepted run has no blank field on its receipt.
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
| Plant a defect in a real candidate | The gate refuses it and the publisher would have refused it anyway |
| Cut a worker's access to the control plane | It finishes its lease, hands in its work and starts nothing new |
| Kill the daily signal | Lewis's phone raises the alarm without the factory's help |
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

Measure human minutes consumed, avoidable interruptions, looks that changed nothing, canaries caught, unaided verified completions, recurrence, time to useful recovery, unresolved effects and cost per accepted outcome. Report failures and abandoned work alongside successes. Separate required approvals from avoidable manual rescue. A published branch is not a merge, and a merge is not evidence that the user got value.

## 21. Build order

Each slice must leave the factory usable and remove a reason to look. If a slice adds code without removing one, question the slice.

### First slice: the unwatched card

**One small, real card goes from approval to a verified candidate branch while nobody watches, and the receipt proves it.**

1. Use the path that can finish today: the board, the sandboxed checks, the independent verifier and a test remote. No new engine work.
2. Lewis approves the plan and closes the client.
3. Kill the server once in the middle of the run.
4. Publish the branch. Do not merge it.
5. Produce the trust receipt from existing records, in typed Rust, with every blank shown.
6. Send the same card down the line again with one planted defect. The gate must refuse it.

**New code:** the receipt and one canary. Nothing else.

**Done when** ten real cards in a row finish with no blank fields and no human action between approval and publication, and all ten planted copies are refused. Count the failures honestly. Every blank field and every rescue is the next item on the list, already ranked by reality.

### Then, in this order

| Slice | What it adds | What Lewis stops doing |
|---|---|---|
| 2. One way to run work | Let the engine's server policy admit `judge` and `publish`, move one kind of card onto it, compare, move the rest, delete the old paths | Wondering which system a run is in |
| 3. The Cryptek's eyes | The signed snapshot and Hermes on another machine, observing only. Plant stuck runs and score what it catches and misses | Checking whether Scarlett is alive |
| 4. The Cryptek's voice and the lifeboat | Expiring, deduplicated nudges that Scarlett may refuse. Sentinel with one reversible recovery, stop precedence and a daily signal that alarms when it is absent | Being the restart button |
| 5. Earned silence | Levels, random audits, and the record of whether looking helped | Reading every result |
| 6. One scheduler | Merge the schedules, pull from the gate, give Lewis's attention a budget | Starting work by hand |
| 7. The first Tomb World | One hostile chamber for guest agents. Prove escape, limits and teardown before a second | Worrying about what a strange agent can reach |
| 8. The Orrery and the vault | A persistent symbol and reference index, then the result cache, each kept only if it beats what it replaces | Explaining the codebase to agents |
| 9. Hands and eyes | Click and type by named target with postconditions, used first to test our own product | Clicking through the app to see if it works |
| 10. Reanimation at night | The overnight fault campaign, then dreaming from real records. Large arsenal campaigns only where a smaller check has shown a reason | Worrying about Monday |

Code on a lease has no slice of its own. It starts with the first one and never finishes.

Hermes may start in parallel, because it only reads. Everything that acts waits its turn. Keep recovery authority disabled until Hermes has explained real stalls correctly, and have it suggest correctly before it can invoke anything. A proposed change in authority always returns to Lewis.

Ideas 7 to 11 in [section 17](#17-ideas-from-the-far-end) wait until the first six slices have been running long enough to supply their evidence.

## The destination

Scarlett does the work. The gate decides whether it is good. Hermes notices when the work stops making sense and gives Scarlett the smallest useful nudge. Sentinel keeps the basic recovery mechanisms alive when neither intelligence can help. NemoClaw gives risky or experimental work a place to fail without damaging the factory. BTR supplies inference without making every maintenance decision a paid model call.

By 2050 most of those names will have changed. The shape should not: a small part that decides, a large part that does, an honest gate between them, and a record good enough that nobody has to take anyone's word.

The Necron image worth keeping is not an army marching forever. It is the silent tomb complex that has maintained itself while its ruler was away, and can wake exactly the machinery required when a real objective arrives.

**The factory should be relentless about the work and quiet about everything Lewis does not need to handle.**
