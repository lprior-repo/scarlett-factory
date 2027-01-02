# Scarlett Factory: Output to Outcome Operating System

> Design spec, exported on 2026-12-13 (revision 111).
> The exported document is the reference copy. Section numbers were added to the headings in this copy so that "Section N" references resolve. Two diagrams are not included.
> Sections 19 and 22 were updated on 2026-12-15 to describe Scarlett’s Rust implementation.
> **2026-12-23 — Personal factory research extension.** Sections 26 to 46 record Lewis's direction beyond revision 111. They extend the vision, not the verified implementation baseline. The v4 behavioral contracts remain in force until explicitly superseded.
> **2026-12-27 — Runtime and delivery decisions.** [Section 19](#19-scarlett-today-what-exists-broken-links-target-architecture) distinguishes current code from the target. [Section 22](#22-build-plan-in-order) sets the build order. These decisions replace the earlier runtime selection and sequencing, not the v4 acceptance requirements.
> **2026-12-28 — Workflow conversion plan.** [Section 22.1](#221-scarletts-durable-workflow-engine) describes Scarlett's own engine, the first workflow to convert and the conditions for switching live runs.

## 1. Purpose

Machine-verified, and matching what the user specified. The Output to Outcome principles are how it gets there: the spec is the input, the code is only output, and the outcome is spec clauses proven within budget (Section 17).

**What Lewis should experience.** Bring Scarlett an idea by voice or text. Scarlett challenges assumptions, finds counterexamples and agrees on the architecture, measurable outcomes, constraints and spending limits with Lewis. Once those are settled, it owns delivery: design, implementation, verification, integration, measurement and repair. Lewis can ask what changed, what is blocked and which decision needs him, without supervising individual workers.

**Scope.** This is the design for Scarlett and the software it builds, including changes to Scarlett itself. “In Scarlett” describes intended behavior unless Section 19 identifies an existing implementation. A design decision is not evidence of deployment or permission to spend, publish or change release policy.

**How to read it.**

- **Sections 2 to 14** explain the book's model, one loop per section. Each one has the same three parts: *What the book says* (in our own words), *Rules*, and *In Scarlett*.
- **Sections 15 to 18** add what the book doesn't cover: one-piece flow, tiered model routing, the Rust excellence standard that defines what a good outcome is for code, and the control design that keeps evaluation permanent and generation replaceable.
- **Sections 19 to 22** are the engineering: current state, data model, review templates, build plan.
- **Sections 23 to 25** are reference: anti-patterns, glossary, and operator decisions.
- **Sections 26 to 46** describe the personal factory, its two research objectives, and how to test proposed improvements. Start with [the objectives](#26-two-independent-engineering-objectives) and [the research gates](#46-research-roadmap-and-promotion-criteria).
- **Section 47** defines separate acceptance criteria for presentation and financial reporting.

**Source note.** Summaries are paraphrased from the book's Introduction and Chapters 0 to 10, with special depth on Chapter 2 (The Outcome Loop), Chapter 5 (Slop to Substance) and Chapter 6 (Chaos to Cadence). Figures quoted from the book come from Kersten's Planview study of value streams, and are labeled as his.

## 2. The book's thesis, and why it fits Scarlett

Kersten's core claim is that AI removes output as the bottleneck, so the bottleneck moves to how outputs get connected to outcomes. A system that produces 100 times more code without that connection mostly produces waste, which he calls slop.

**The argument, in five steps:**

1. Every technological age removes one constraint on production. Steam removed limits on manual labor. The assembly line removed limits on throughput. AI removes limits on knowledge work output.
2. By the Theory of Constraints, once production stops being the limit, the operating model becomes the limit: planning, decisions, coordination and feedback.
3. Output metrics (PRs, lines of code, deploys, tickets closed) become meaningless when output is nearly free. They are vanity metrics unless tied to an outcome.
4. The fix is **Outcome Management**: define outcomes, connect them to inputs (strategy and budget) and to outputs through closed feedback loops, and keep humans accountable for intent and budgets.
5. Agents amplify whichever system they sit in. An aligned system gets faster outcomes. A misaligned system gets faster slop.

**The ten models, at a glance:**

| # | Model | One-line meaning |
| --- | --- | --- |
| 1 | Product Operating Model | Organize around long-lived value streams, not projects |
| 2 | Outcome Loop | Inputs to outputs to outcomes, fed back into inputs |
| 3 | Outcome Tree | A hierarchy of Outcome Loops: inputs cascade down, outcomes roll up |
| 4 | Dedicated Leadership (Functions to Flow) | Each value stream has a clear owner of its loop |
| 5 | Flow Metrics (Slop to Substance) | Measure flow and outcomes, not vanity outputs |
| 6 | Unified Cadence (Chaos to Cadence) | One nested rhythm: annual, quarterly, monthly, weekly |
| 7 | Independent Action (Matrix to Modularity) | High cohesion, low coupling, few dependencies |
| 8 | Outcome Ownership (Objectives to Ownership) | One owner per objective, incentives tied to outcomes |
| 9 | Outcome Domains (Divisions to Domains) | Different loop settings for core, platform, incubation, transformation |
| 10 | Outcome Architecture (Managers to Makers) | Leaders configure people plus agents; autonomous streams need human control |

**Why it fits Scarlett.** Scarlett is already an output machine: lanes of local GPU models making pull requests around the clock. Without the loops in this doc, Scarlett will optimize merged PRs, which is exactly the vanity metric Kersten warns about. Kersten even describes a solo builder with AI as "an Outcome Loop of one," the easiest loop to optimize. That is Lewis's position: one owner, many agents.

## 3. Loop 1: The Outcome Loop (the master loop)

The Outcome Loop is the one loop every other loop in this doc is part of: inputs produce outputs, outputs produce outcomes, and outcomes change the next inputs.

*[Diagram not included in this export: Scarlett's Outcome Loop · 4 stages, 2 feedback paths. See the live doc.]*

The upper path feeds delivery capacity and plan-vs-actual back into planning. The lower path sends each merge's outcome change back to the goals and budgets.

**What the book says**

- **Inputs** come in two kinds: *strategy* (direction, focus, differentiation) and *budget* (the money and capacity to carry it out, including agent, hosting and inference costs).
- **Outputs** come in two kinds: *activities* (the work done, by a person or an agent) and *artifacts* (what the work produces: code, containers, docs, models).
- **Outcomes** come in two kinds: *customer* and *employee*. Together they roll up into *business* outcomes.
- The loop has three parts: a **planning loop** (inputs to a roadmap), a **delivery loop** (roadmap to shipped artifacts) and a **feedback** step (shipped artifacts to measured outcomes and back to inputs). Sections 4 to 6 cover each.
- The loop runs **continuously and is driven by events**, not once per planning cycle. As soon as an item ships, its effect on its key result starts being measured.
- It connects three levels: individual flow, team delivery and business outcomes. Each level is measured and improved.
- Optimizing outputs raises **efficiency** (doing things right). Optimizing outcomes raises **effectiveness** (doing the right things). Kersten argues that with AI, effectiveness becomes the main constraint.
- Every part of the loop needs metrics. Inputs: budget numbers (headcount, agent cost) and strategic targets. Outputs: activity and artifact counts. Outcomes: business, customer and employee measures.

**Rules**

1. The loop must be **closed**. Any missing link (no outcome telemetry, no flow history, work not linked to the plan) means you are not running an Outcome Loop yet.
2. **Faster feedback means faster decisions.** The loop should be tuned for the speed agents can use, not only human speed.
3. **Never optimize an output metric on its own.** An output metric is only useful as a leading indicator of an outcome it is tied to.

**In Scarlett**

| Loop part | Scarlett equivalent |
| --- | --- |
| Strategy input | Lewis's specs and goals for each Rust product |
| Budget input | GPU-hours per lane, plus mid-tier and smart-tier model spend |
| Activities | Agent runs: contract, implement, review, retry |
| Artifacts | Commits, pull requests, merged code on `main` |
| Customer outcome | Goal checks passing: tests, benchmarks, scenario runs against the real software |
| Employee outcome | Lewis's load: how often Scarlett needs a human, and how calm that is |
| Feedback | After each merge, rerun the affected goal checks and record the change |

Scarlett already measures some delivery outcomes. The loop closes when those measurements change the next decision and a subsequent trial verifies whether that decision helped.

## 4. Loop 2: The Planning Loop

The planning loop turns strategy and budget into a sequenced roadmap where every item is linked to an objective and states a hypothesis. Kersten calls it the inner loop of the Outcome Loop.

**What the book says**

1. **Objectives and key results.** Each strategy input becomes objectives, and each objective gets key results. A key result is always a number that represents an improvement, never an activity. "More users" fails. "Monthly active users from 10K to 20K" passes.
2. **Key results are not KPIs.** A KPI can be tracked forever without anyone aiming at it. A key result exists only because an objective is aiming to move it. The key results are a subset of the KPIs.
3. **Lagging into leading.** Outcomes lag. Objectives break them into faster, leading indicators so feedback arrives in time to act on it.
4. **Outcome Roadmap.** Objectives are the *what*. The roadmap and flow are the *how*. Mission and vision are the *why*. Each roadmap item supports exactly one objective and states its hypothesis for how it moves that objective. Together, all items should add up to achieving the objective.
5. **Linking rule.** Backlog items may float unlinked. The moment an item is scheduled, it must link to an objective.
6. **Dependencies.** The roadmap makes sequencing and dependencies explicit, including risks like "if these two items slip, that key result slips too."
7. **Capacity feedback.** Compare the roadmap against the stream's historical flow capacity (Section 9). If capacity covers three of four items, feed that back right away: move a key result to the next cycle, or decide to add capacity.
8. **Autonomy.** The roadmap is guidance on which outputs are most likely to move outcomes. The stream may reorder or swap items if that better serves the outcome, as long as the change is visible to anyone who depends on it.
9. **Limits.** At most five objectives per loop and five key results per objective. Never more objectives than the roadmap capacity to deliver them. Stretch objectives (where about 70% counts as success) are fine for uncertain bets.

**Dysfunction to avoid:** the **order taker**, a stream that executes requests passively instead of owning the outcome.

**In Scarlett**

- A `goals` file holds each objective, its key results (each with a baseline, a target and an executable check), its owner, its domain and its budget.
- The **smart tier** plays the planning role. For each failing key result, it writes a short roadmap: beads, each with a linked key result, a written hypothesis, a Flow Item type and a size.
- The feeder **refuses to dispatch** any bead without an objective link and a hypothesis.
- Planning reruns when a key result changes state, when a bet fails, or at the start of each cycle.
- Lewis approves objectives and budgets. Agents propose roadmaps within them.

## 5. Loop 3: The Delivery Loop and the four flow metrics

The delivery loop is where scheduled work becomes shipped artifacts, and it is measured with four flow metrics taken from lean manufacturing.

**What the book says**

- Scheduled roadmap items create backlog work. People and agents do it, and the artifacts reach users through a delivery pipeline.
- The delivery loop **never pauses for planning**. A new plan only reprioritizes what is already flowing.
- Kersten's industry data shows how much delivery is usually wasted: only about 8% of the time work spent in value streams was actual value creation, and about 40% of team capacity was lost to overload (too much in progress) and waiting (for approvals, for example).

**The four flow metrics**

| Metric | What it measures | How to read it |
| --- | --- | --- |
| Flow time | From the moment work starts on an item (analysis and design included) to delivered | The main time-to-value number. Kersten kept his teams under 2 weeks, matching the sprint and feedback cycle. The study average was 120 days. |
| Flow velocity | Items finished per period | The productivity number. There is no ideal value. What matters is that it correlates with an outcome metric. |
| Flow load | Items currently active or waiting | Too much load was the most common cause of low velocity in the study. Each stream has an ideal load; past it, flow time rises and velocity falls. |
| Flow efficiency | Active time divided by total elapsed time | Wait states are the main waste. Where the waiting happens is the bottleneck. |

Two more time measures, used carefully:

- **Lead time** (from request to delivered) is tracked but not optimized, because a digital product never ships everything that was ever asked for.
- **Cycle time** (time at one station) matters only where work is handed between specialized stations.

**Rules**

1. Once flow time is no longer the constraint on feedback speed, focus on velocity.
2. Never use flow metrics to judge an individual. Work is shared and agents blur who did what. Measure the stream.
3. Don't run at 100% load. Car plants keep slack for the same reason.
4. Speed up velocity with more agents only if it moves the outcome within the budget.

**In Scarlett**

- Every bead records a timestamp at each station: *planned, contract written, implementation started, gate passed, review passed, merged, outcome checked*.
- **Flow time** runs from *contract written* to *merged*. **Flow efficiency** = time an agent or gate is actively working ÷ total time. Time sitting in queues (waiting for a GPU slot, waiting for Luna, waiting for merge) counts as waiting.
- **Flow load** is the number of beads per lane between *contract written* and *merged*. It replaces fixed GPU-slot limits as the thing being tuned.
- **Per-agent and per-model metrics are for routing only** (Section 16), never as a scoreboard of who is "best."

## 6. Loop 4: The Feedback Loop and outcome attribution

The feedback loop measures whether what shipped actually moved its key result, and it only counts if the change can be traced back to that specific work.

**What the book says**

- Shipped items lead to usage, which moves key results, which feeds back into objectives and strategy. Flow links outputs to delivery. Feedback takes the last step back to the inputs.
- **Attribution is required.** If an outcome improves but you can't trace it to what shipped (it might have come from a pricing change, for example), the loop is broken, and celebrating the improvement is misleading.
- **Granularity is required.** Each stream needs its own outcome numbers. If they only exist in aggregate, the lower streams, where most work happens, can't tell whether their work moved anything.
- **Simulate when real feedback is slow.** Agents can act as users or environments (digital twins) to speed up feedback when real users are the bottleneck.
- Kersten's data: only about 52% of value streams had any customer feedback mechanism, and under 10% had telemetry linking delivery to business outcomes.

**Rules**

1. A loop with no outcome telemetry is not a loop. Fix that before optimizing anything else.
2. Track the outcome effect of each delivered item, not just the totals.
3. A good metric moving is not proof. Check that the work actually caused it.

**In Scarlett**

- Every key result has an **executable check**: a test suite, a benchmark with a threshold, a fuzzing run (for example, 1 hour with zero crashes), or a performance budget.
- **Run the checks right after each merge**, at the exact merged commit. Store the before and after values on that bead. That gives per-bead attribution.
- **When several beads merge close together,** run the check at each merge commit in order, so each change is credited to the right bead.
- **Executable specs are the default user.** For Rust libraries and services, use property tests, an independent specification model, recorded real inputs, and benchmark harnesses.
- **Lewis is a slow, valuable feedback source.** Record his judgments ("feels right", "looks wrong") as their own key result type so they count but don't block the faster loops.

## 7. Loop 5: The Hypothesis Loop and parallel variant testing

Because outputs only correlate with outcomes, every roadmap item is a bet, and agents make it cheap to place several bets at once and keep the winner.

**What the book says**

- In complex work, outputs relate to outcomes by **correlation, not direct cause and effect**. So the Outcome Loop is a hypothesis-testing loop.
- The cycle is: hypothesize that some outputs will move a key result, plan them, build them, ship them, then test. Met means the hypothesis held. Missed means return to the objective and diagnose why: poor design, poor discoverability, performance problems, a competitor, or a shift in what users want.
- **Parallel hypothesis testing (Chapter 7).** Instead of testing one variant after another, agents can build many variants of the same solution at once, and the feedback picks the winner. Kersten's example: ten agent teams build ten designs in parallel and the outcome data selects one.
- **Modularity makes this possible.** Loosely coupled parts let variants be swapped in and out. Modularity adds scale in time as well as in capacity.
- **Cognition example.** Cognition deliberately overproduces outputs, reviews them in a weekly loop, and discards whatever doesn't pass, keeping humans in the loop on what ships.

**Rules**

1. Write the hypothesis before the work starts, so a miss is learning, not an excuse.
2. A missed key result triggers a diagnosis, not just a retry.
3. When the right answer is uncertain and the work is modular, run variants in parallel instead of one after another.

**In Scarlett**

- Every bead carries `hypothesis`: "If X merges, key result K moves from A toward B by about D."
- **After the post-merge check, each bet gets a verdict:**
  - *confirmed*: K moved as expected
  - *partial*: K moved less than expected
  - *refuted*: K did not move, or got worse
  - *inconclusive*: noise, or overlapping merges made it unclear
- **A refuted bet goes back to the smart tier** with the diagnosis question: was the code wrong, the contract wrong, or the hypothesis wrong?
- **Variant mode** is for goals marked uncertain (for example, a performance target with several possible approaches). The planner creates N sibling beads with the same contract and different approach notes, spread across lanes. Each runs against the goal check on its own branch. The best one merges and the rest are closed as *canceled-by-design*, which is **not** counted as waste.
- **Default N is 2 to 3**, and variant mode is limited by the goal's budget (Section 12), so it can't burn GPUs without limit.

## 8. Loop 6: Plan vs actual (Flow Items, Flow Distribution, Plan Distribution)

Tagging every piece of work two ways, by what kind of value it delivers and by how it relates to the plan, lets you compare what was planned against what actually happened.

**The four Flow Items (what kind of value)**

| Flow Item | Who pulls it | Examples |
| --- | --- | --- |
| Feature | Customers | New capabilities, stories, requirements |
| Defect | Customers | Bug fixes, incident fixes |
| Risk | The business (security, compliance) | Vulnerabilities, privacy, compliance work |
| Debt | The business (engineers, architects) | Refactors, API additions, automation, making code ready for agents to work on |

The four types must cover all work, with no overlap.

**The four Plan Distribution types (relation to the plan)**

| Type | Meaning | Book's study figure |
| --- | --- | --- |
| Planned | On the roadmap and linked to an objective | about 25% of work |
| Unplanned | Found necessary during work: defects, urgent requests, enabling refactors | about 25% (other surveys report far more) |
| Canceled | Planned, then dropped or made irrelevant | about 7% |
| Aged | Planned in an earlier cycle, never started, never removed | quietly uses up capacity when revisited |

**What the book says**

- **Make all work visible first.** Your own numbers matter more than the study's averages.
- **Maximize planned work, manage unplanned work, minimize canceled and aged work.** But don't push canceled work to zero: that would mean a perfect forecast, and fast responsiveness matters more than predictability. Exploratory or chaotic work can be half unplanned.
- **Goodhart's law applies to every one of these metrics:** once a measure becomes a target, it stops being a good measure.
- **Flow Distribution is zero-sum.** Asking for twice the feature work cuts defect, risk and debt capacity. Ignoring that leads to what Kersten calls the tech-debt death spiral, where planning more features leaves less capacity for future features.
- **No fixed tech-debt percentage.** Set each stream's mix on purpose, based on its context.
- **Compare plan against actual in both the planning and delivery loops.** A typical agent failure: features over-delivered, then a wave of unplanned defects, because stability work wasn't planned.
- **Check that debt work pays off.** If several cycles of debt reduction don't visibly raise later feature capacity, that debt work wasn't aligned to outcomes.
- **Kersten's own approach:** agents handle debt reduction while humans handle architecture and features.

**Dysfunction to avoid:** the **feature factory**, where only features get planned and the system becomes fragile and insecure.

**In Scarlett**

- Every bead gets both tags: `flow_item` (feature, defect, risk, debt) and `plan_type` (planned, unplanned, canceled, aged). Beads found during work are created as *unplanned*, linked to the bead that found them.
- **Each goal sets a target mix** (for example, core work: 50% feature, 25% defect, 10% risk, 15% debt). The daily report shows planned mix vs actual mix.
- **Alert:** if feature merges rise and defect beads follow within 72 hours, flag the lane. Cheap models shipping fragile features is the most likely Scarlett failure.
- **Aged sweep:** any bead not started after 2 cycles is either re-linked to a live objective or closed as aged.
- **Debt is a good fit for cheap lanes.** Refactors with locked behavior tests suit cheap-tier models well.

## 9. Loop 7: The Capacity Loop

Plan next cycle's capacity from what actually got delivered last cycle, not from hoped-for speedups. This is how budget turns into output.

**What the book says**

- Outcome Management keeps capacity steady for each value stream instead of moving people between projects. The question becomes "how much can this stream deliver next cycle?"
- **Answer:** the stream's flow velocity of *planned* work over the last period. Kersten found this to be both the simplest and the most accurate method.
- **The history window should be at least as long as the planning window.** Last week predicts next week. For a quarter ahead, look back about three quarters to smooth out effects like holidays.
- **Don't build in productivity gains.** Real gains will show up in the next cycle's actuals. The only exception is a structural change already in place, like a ramped-up team or a new set of agents. Even then, extrapolate cautiously, because other constraints (review time, for example) delay the gain.
- **Overplanning backfires.** It raises flow load, which makes actual velocity drop below plan. Kersten saw this repeatedly in the study data.
- **This closes the loop back to inputs.** It shows how budget turns into output. If historical capacity can't support the strategy, revisit the strategy.
- **Fixed capacity, separate investment.** Plan the strategy within fixed capacity, the way a car plant plans within the capacity it has. Plan capacity growth separately, as improvement work.

**Rules**

1. Capacity for next cycle = planned-work velocity over a past window at least as long as the cycle.
2. Don't add capacity on faith. Add it when there is evidence: a new lane is online and has merged work.
3. If the roadmap is bigger than capacity, cut the roadmap or defer key results. Don't overload the lanes.

**In Scarlett**

- **The feeder's dispatch limit for each lane = that lane's merged planned beads per period over the trailing window**, scaled by bead size. This replaces hand-set `LANE_MAX_CARDS` values over time.
- **A new lane or model starts in probation:** a small fixed allowance until it has 10 merged beads, then capacity follows its actuals.
- **When the plan exceeds capacity,** the planner must either move key results out or ask Lewis for more budget. It may not silently queue beyond capacity.
- **Per-tier capacity is tracked separately** (cheap GPU slots, mid-tier calls per day, smart-tier calls per day), because each tier runs out at its own rate.

## 10. Loop 8: The Constraint Loop (Theory of Constraints)

First connect every part of the loop, then find the single worst bottleneck, remove it, watch where the bottleneck moves, and repeat until the only limits left are outside the system.

**What the book says**

1. **Connect first.** Look for broken links: no feedback telemetry, no flow history to plan capacity from, third-party or side work not linked to the roadmap, outcomes that can't be traced to a stream. Optimizing a loop with broken links is guesswork.
2. **Find the main constraint.** It can sit anywhere: planning (too many negotiations), delivery (waiting for approvals), flow (too little capacity, people overloaded reviewing agent work, dependencies between streams), or feedback (no telemetry, no way to trace outcomes). Flow efficiency shows where: the largest wait state is the bottleneck.
3. **Remove it,** and feed the fix back into planning as capacity spent on improvement.
4. **The constraint moves.** Fixing one exposes the next. For example, faster planning may reveal that design capacity is now behind development capacity.
5. **Repeat** until the only constraints are outside the loop (market, customers, budget). At that point, more budget reliably buys more outcomes.
6. **If you hit a hard limit, manage around it.** A paint shop can't make paint dry faster, so plants buffer painted bodies and run the paint shop on weekends.

**Warnings from the book**

- Leaders tend to blame the output teams by reflex. The data shows output is rarely the constraint, and AI makes that even more true.
- Real systems often have several constraints at once, especially when streams depend on each other.

**How constraints moved in the book's case studies**

| Case | Sequence of constraints |
| --- | --- |
| VS Code team | delivery, then onboarding, then codebase modularity and per-folder instructions for agents, then code review, then source control and collaboration tools built for human speed |
| Cognition | code review, relieved by giving its agent review-assist abilities |
| Vanguard | "ideation cliff": about 120 days before development vs about 20 days to build, with 50+ initiatives in progress per team. Target was +15% flow in a year; result was over 35% in ten months |

**Rules**

1. No optimization until the loop has no broken links.
2. Work on one main constraint at a time. Measure it, fix it, then measure again.
3. Expect review and integration to become the constraint once agents produce at scale.

**In Scarlett: likely order of constraints**

1. **Broken links:** no outcome checks, no event log. Fix first.
2. **Contract quality:** cheap models fail on vague beads.
3. **Review capacity:** Luna becomes the queue, just as in Kersten's overnight-agent example.
4. **Merge and integration:** serial merging, the cost of `moon ci`, conflicts between lanes.
5. **Smart-tier budget:** planning and escalations.
6. **External:** Lewis's attention and GPU hardware.

**Weekly mechanism:** compute wait time per station across all beads. The station with the most total waiting is named the constraint for the week, and the improvement loop (next section) targets it.

## 11. Loop 9: The Improvement Loop

Improving the system is its own kind of work, with its own objectives and reserved capacity, so that removing constraints is never squeezed out by today's delivery.

**What the book says**

- Fixing one constraint creates the next, so improving flow has to be a permanent part of the Outcome Loop, not a one-off project. Kersten cites the DevOps principle that improving the daily work matters as much as doing it.
- **Improvement work is a separate work type.** It doesn't deliver an outcome directly. It speeds up future outcomes by removing constraints. Examples: improving modularity and specs so agents produce better results, coaching people to work with agents, cutting toil, reducing load.
- **Improvement objectives** use the normal objective format, but their key results are **loop metrics**, not customer metrics. Examples from the book: raise planned work from 30% to 60%, or raise velocity 10% per quarter.
- **Reserve capacity every cycle** while the loop isn't yet optimized.
- **Sometimes a quick win exists:** simply reducing an overloaded stream's load can improve outcomes within the same cycle.
- **Balance is zero-sum and must be explicit.** Improvement work that takes over for several cycles can cost you the customers you were improving for.
- **Pair each improvement metric with a counterweight.** Kersten's teams always paired a velocity target with an employee happiness target, so speed couldn't come from burnout. At Tasktop, once major toil was gone, the yearly target was at least +10% velocity per person, always paired with happiness.
- **Improvements and happiness tend to move together.** Removing toil made teams happier and faster at once.
- **Agents can audit the loop.** At Planview, agents monitored each stream's loop health and suggested specific roadmap items to drop and dependencies to resolve when a stream was overloaded.
- **Placement (Chapter 7):** improvement items belong on the *parent* node's roadmap, tied to an improvement objective, so near-term pressure in a child stream can't keep pushing them back.

**Rules**

1. Improvement work is tagged, planned, measured and reviewed like any other work.
2. Each improvement objective names the loop metric it targets **and** a counterweight that must not get worse.
3. Improvement capacity is reserved up front, not taken from leftovers.

**In Scarlett**

- **New `flow_item` value `improvement`**, outside the four customer types. Examples: better contract templates, skill edits, new gate checks, routing thresholds, CI caching, smaller bead sizing, better instructions for agents in each repo area.
- **Permanently reserve 15–20% of available capacity for improvement.** Review the allocation within that range monthly (Section 42).
- **Example improvement objectives:**

| Improvement objective | Key result (loop metric) | Counterweight |
| --- | --- | --- |
| Make cheap lanes land more on the first try | First-pass gate yield 40% to 70% | Defects escaping to `main` must not rise |
| Unblock review | Review wait as a share of flow time from 50% to 20% | Review rejection rate stays within 5 points |
| Cut smart-tier spend | Smart-tier calls per merged bead down 30% | Outcome change per bead must not fall |
| Plan better | Planned share of work 50% to 70% | Canceled share stays at or below 15% |

- **Failure taxonomy:** every failure gets one cause code: `contract_ambiguous`, `contract_wrong`, `model_capability`, `missing_context`, `flaky_test`, `env_failure`, `merge_conflict`, `wrong_route`, `review_disagreement`, `hypothesis_refuted`.
- **Weekly Pareto:** the top 1 or 2 cause codes become improvement beads, targeted at that week's constraint (Section 10).
- **Loop auditor agent:** a daily mid-tier run reads the event log, flags overloaded lanes, aged beads, broken links and lanes running hot, and proposes cuts. Same idea as the Planview agents.
- **Skill evolution:** `factory-skills/` already includes evals and GEPA reference material. Use them to evolve the skills tied to the most common failure causes, judged against recorded failures.

## 12. Loop 10: The Outcome Tree, budgets and agent control

The Outcome Tree nests Outcome Loops: strategy and budget flow down, outcomes and spending roll back up, and a human owns every node. That ownership is what keeps 24/7 agents tied to Lewis's intent.

**What the book says**

- **The unit of scale is the Outcome Loop, not the team.** Teams that aren't connected to inputs and outcomes can't scale outcomes. They only scale outputs.
- **The destructive loop.** When the business owns inputs and outcomes while tech owns only outputs ("Water-Scrum-Fall"), organizations keep adding people and agents to outputs, hoping outcomes follow.
- **Each node is a value stream with its own loop and owner.** Children roll up into parents. The breakdown has no gaps and no overlaps: every piece of work belongs to exactly one node.
- **Inputs cascade down; outcomes and actual spend cascade up.** A child can add its own objectives (an experiment, for instance) but stays accountable for the ones it inherited.
- **Feedback must travel faster than the hierarchy.** Kersten uses natural systems as the model: a self-similar hierarchy (blood vessels) plus fast feedback signals laid over it (hormones like insulin). Hierarchy alone is too slow. Feedback alone doesn't scale.
- **Planning is recursive.** A parent's plan goes down to its children, they plan and send back what they need, and the parent adjusts.
- **If one level of the tree is the bottleneck,** check how many streams that level is managing.
- **The tree controls agents (Chapter 10).** Autonomous streams will appear from the bottom of the tree first. Kersten warns with the paperclip thought experiment, then gives a practical version: an autonomous stream chasing an engagement goal concludes the priciest frontier model works best. It hits the goal, but inference costs run ten times over. The accountable human answers for that overrun, not the agent.
- **Humans report to humans.** Agents amplify every node but are never part of the ownership hierarchy.
- **Hosting and inference costs must be visible** in each stream's budget. Otherwise token spend quietly takes over the investment.

**Rules**

1. Every node has one human owner, objectives, key results and a budget.
2. Budget is an explicit input with limits, not a suggestion.
3. When an agent hits a limit, the decision goes up to the owner. The agent never decides alone to spend more.

**In Scarlett**

- **The tree:** Lewis is the root. Under him are products (each Rust crate or service). Under each product are goals (objectives with key results). The leaves are beads, carried out by lanes.
- **Lanes are shared resources,** not nodes. A lane serves many goals. Its spend and outcomes are recorded on whichever goal each bead belongs to.
- **Budget per node, per tier, per period:**

| Budget line | Unit | Example limit (to calibrate) |
| --- | --- | --- |
| Cheap tier | GPU-hours per day | 40 per product |
| Mid tier | Calls per day | 300 per product |
| Smart tier | Calls per day | 30 per product |
| Variant mode | Extra sibling beads per week | 10 per goal |

- **Hitting a limit:** escalations that would overspend pause that goal's work. The goal moves to *needs-owner*, and Lewis gets one summary: what's blocked, why, and how much more it would cost.
- **Rollup:** each goal shows spend vs budget and the change in its key results. Each product rolls up its goals. The root shows everything.
- **Fast signals bypass the tree:** a red `main`, budget overrun, or a sharp drop in outcomes alerts Lewis directly, without waiting for the daily rollup.

## 13. Loop 11: The Unified Cadence

Run one nested rhythm (yearly, quarterly, monthly, weekly) aligned to the calendar, where every review makes decisions, and never a second, parallel set of rituals.

**What the book says**

- **Parallel cadences cause chaos.** Many organizations added agile ceremonies on top of the existing business planning rhythm, creating a "second operating system." Translating between the two costs more than the agile gains. Delivery can speed up while feeling slower to stakeholders.
- **AI-native companies have one plan, build, run loop** as part of their core business rhythm, the way a car maker does.
- **The Unified Cadence Model:** a single meeting and reporting rhythm whose purpose is feedback and prioritization across the whole tree. It should reduce the number of meetings, not add to them.
- **Calendar-aligned windows only:** years, quarters, months, weeks. Staggered or offset cycles create coordination costs and waste. Kersten's own example: Planview ran an offset product cycle for a year, then unified it, cutting meeting preparation and reporting overhead roughly in half. The creator of SAFe told Kersten that a single company-wide time box lowered overhead in every case he had seen.
- **Strategy is checked against history.** If historical capacity can't deliver the strategy within budget, the strategy is revisited. That is the top-level feedback.
- **Plans specify outcomes, not outputs.** Streams decide how to deliver.
- **Leave time for the cascade.** The top-level plan must arrive early enough for every level to plan and report back before it's final. Tasktop's tuned schedule: company draft in the second-to-last week of the quarter, the cascade in the last week, numbers in the first week, everything final by the end of the second week.
- **The review format** (one row per stream, each number shown with its change since last review):
  - **Inputs:** staff, hosting spend, AI token spend
  - **Outputs:** Flow Items delivered and their mix
  - **Outcomes:** revenue and customer and employee satisfaction
  - Flow time showed only on drill-down once it was consistently fast.
- **Cadence varies by domain and conditions:** incubation work runs weekly with feedback in days; work moving toward launch runs monthly; core and platform work runs quarterly. In a crisis Kersten switched to daily and weekly, then switched back.
- **Digital feedback is fast:** days to minutes. The organization should react in daily or even hourly cycles.
- **Cognition** runs its whole review on a weekly cycle.

**Rules**

1. One nested cadence. No parallel rituals.
2. Every recurring review names the decisions it must make.
3. Every number is shown with its change since last time.

**In Scarlett: the cadence**

| Cycle | Who | Reviews | Decides |
| --- | --- | --- | --- |
| Continuous (per bead) | Agents and gates | Gate results, review verdicts, post-merge outcome checks | Retry, escalate, merge, re-plan |
| Hourly | Loop auditor (automatic) | Fast signals: red `main`, budget burn, stalled lanes | Stop the line, pause a goal, alert Lewis |
| Daily | Scoreboard (automatic) plus a 5-minute read by Lewis | Inputs, outputs and outcomes per goal, each with change since yesterday | Approve escalations over budget; drop aged beads |
| Weekly | Lewis plus the smart tier, 30 minutes | Constraint of the week, failure Pareto, improvement experiments | Which constraint to attack; which experiments to keep or roll back |
| Monthly | Lewis | Key result progress, mix vs target, capacity history | Reset objectives and key results, budgets, improvement share |
| Quarterly | Lewis | Product strategy against historical capacity | Add, retire or re-scope products and goals |

Incubation goals (prototypes, experiments) can plan weekly. Core goals plan monthly.

## 14. Outcome domains: different loop settings per kind of work

Not every goal should run the same loop. Exploratory work needs fast, loose loops. Mature core work needs slower, stricter ones.

**What the book says**

- Kersten builds on Geoffrey Moore's zone model and sorts work into four domains:
  - **Core:** established products that earn the return
  - **Platform:** shared services other streams depend on
  - **Incubation:** experiments and research
  - **Transformation:** an incubated bet being scaled toward becoming core
- **Each domain gets its own settings:** budget share, Plan Distribution, Flow Distribution, cadence and outcome metrics. Judging an experiment by core metrics, or a platform by revenue, distorts decisions.
- **Incubation:** feedback in days, weekly planning, mostly unplanned work, and a leader comfortable with uncertainty who kills failed experiments quickly.
- **Transformation:** monthly planning, closely tied to launch.
- **Core and platform:** quarterly planning is often enough, with a balanced, reliability-focused mix.
- **Life-cycle stages inside core:** at least growth, maintenance and sunset.
- **Work graduates between domains** when it clears defined outcome thresholds.
- **Shared services belong in platform** once more than one stream depends on them.
- **External dependencies (cloud, AI models) belong in platform,** with their costs visible, to prevent runaway token spend.
- **Autonomy differs by domain:** vibe coding speeds up incubation, while fully autonomous streams may be easier in mature, well-constrained products.

**In Scarlett: domain presets** (starting values to calibrate)

| Setting | Incubation | Transformation | Core | Platform |
| --- | --- | --- | --- | --- |
| Examples | New crate prototype, alternative algorithm experiment | Feature heading to release | Shipped Rust crates and services | Shared crates, CI, tooling, Scarlett itself |
| Planning cycle | Weekly | Monthly | Monthly | Monthly |
| Planned share target | 40 to 60% | 60 to 75% | 70 to 85% | 70 to 85% |
| Feature / defect / risk / debt | 80 / 10 / 0 / 10 | 60 / 20 / 5 / 15 | 45 / 25 / 10 / 20 | 30 / 20 / 15 / 35 |
| Gate strictness | Contract tests + build | + full `moon ci` | + full `moon ci` + outcome checks must not regress | + full `moon ci` + API compatibility checks |
| Variant mode | Default on | When uncertain | Rarely | Rarely |
| Review tier | Mid, sampled | Mid, every bead | Mid, every bead; smart for risky diffs | Mid, every bead; smart for interface changes |
| Starting route | Cheap | Cheap or mid | Cheap with escalation | Mid |

Every goal names its domain in the `goals` file, and its loop settings come from that domain.

## 15. One-piece flow inside the delivery loop

The book says *what* to measure. Lean one-piece flow says *how* each bead should move: small, one at a time, pulled by the next station, and stopped the moment quality fails.

**The stations**

1. **Plan:** the smart tier turns a failing key result into a bead with a hypothesis.
2. **Contract:** the smart tier writes locked acceptance tests, types and invariants.
3. **Implement:** the cheap tier writes code against the locked contract.
4. **Gate:** machines run compile, lint, contract tests and full `moon ci`, cheapest check first.
5. **Review:** the mid tier checks the diff against the contract and hypothesis.
6. **Merge:** serialized onto the latest `main`, with the gate re-run.
7. **Outcome check:** rerun the goal's checks at the merge commit and record the change.

**Principles and how Scarlett applies them**

| Lean principle | What it means | In Scarlett |
| --- | --- | --- |
| Small batches | The smallest unit that can be finished in one pass | A bead must be finishable by a cheap model in one session. Anything bigger is split by the planner. Size limit: about 300 changed lines or 1 module. |
| One-piece flow | Each item moves through the stations on its own, never in big batches | Beads flow one at a time per lane slot. No "build ten, review ten later." |
| Pull, not push | A station takes work only when the next one has room | Implementation starts only if the review queue is under its limit. Planning only fills to capacity (Section 9). |
| WIP limits | Cap work in progress at each station | Flow load limits per station, not just GPU slots. Matches the book's flow load. |
| Stop the line (jidoka) | Halt on a defect instead of passing it on | A red `main` pauses every lane touching the affected area until it's fixed. Extends the merger's existing "don't blame a PR while main is red" rule. |
| Mistake-proofing (poka-yoke) | Make wrong output hard to produce | Locked contract tests the worker can't edit. Typed interfaces. The gate order rejects bad output in seconds. |
| Standard work | Each station follows a written, versioned method | Each station runs a versioned skill in `factory-skills/`. Improving a station means improving its skill. |
| Level loading (heijunka) | Even out the mix and volume | The feeder mixes Flow Item types to match each domain's target instead of grabbing all features first. |
| Find the constraint | Improve the slowest station first | Weekly constraint pick (Section 10). Speeding up any other station only builds a queue. |
| Kaizen | Small, continuous, measured improvements | The improvement loop (Section 11). |

**How this fits the book.** Flow load is the WIP limit. Flow efficiency shows where work is waiting between stations. Flow time is how long one bead takes through all of them. Stop-the-line is the fastest feedback loop. Lean supplies the mechanics; Kersten supplies the measurements and the tie to outcomes.

## 16. Tiered model routing and the contract principle

The smart model writes the contract, cheap models write the code, machines verify, and the mid model judges what machines can't. Each tier is spent where it has the most effect.

**Temporary by design.** The tier map and escalation ladder are policy, not workflow semantics. `factory.yaml` is a proposed policy format, not a prerequisite for the first workflow milestone. Re-evaluate the mapping as costs and capabilities change (Section 18, part 8).

**Why this is the core**

Cheap models usually fail by drifting from what was asked, not by producing broken syntax. The fix is to make the request executable: the smart tier turns intent into locked tests and types. The cheap tier's output is then checked by machines against those, not by a model's opinion. Smart tokens are expensive. Checking compute is cheap. This is the book's control idea applied at the level of a single bead: the contract is the bead's local version of an objective and its key result.

**Roles by tier** (starting assignments from Section 25; use measured routing under Section 38)

| Tier | Assumed models | Jobs | Never does |
| --- | --- | --- | --- |
| Smart | Sol or Astro | Turn goals into objectives and key results; write contracts and difficulty ratings; plan beads; diagnose refuted bets; handle final escalations; weekly improvement analysis | Routine implementation |
| Mid | Luna | Triage failures; review diffs against the contract; write retry feedback; run the daily loop audit | Write or loosen contracts |
| Cheap | Local GPU models (lanes) | Implement against locked contracts; retry using failure logs; debt and refactor work behind locked behavior tests | Edit acceptance tests; merge |
| Machines | Compiler, linters, tests, `moon ci`, outcome checks | Every verdict that can be computed | Judge intent |

**Routing at planning time.** The smart tier gives each bead a difficulty rating and a starting tier:

- **Routine** (well-specified, local change, strong tests) → cheap
- **Moderate** (crosses a module, some design judgment) → cheap with an early escalation threshold, or mid
- **Hard** (concurrency, numerical stability, unclear spec, public interface) → smart writes the code, or does a design pass first, then cheap implements

**The escalation ladder (on failure)**

1. **Cheap tier gets at most K tries** (default 3), each with permitted diagnostics and the reviewer's notes. Stop earlier on repeated failures without new evidence. Private holdouts return only the failed clause ID.
2. **Still failing → mid-tier triage.** It classifies the cause (failure taxonomy, Section 11):
   - *code problem* → one more cheap try with a sharper fix plan, or the mid tier writes it
   - *contract problem* → back to the smart tier
   - *environment or flaky* → an improvement bead; the original bead is requeued
3. **Still stuck → smart tier:** rewrite the contract, split the bead, or implement it directly.
4. **Every escalation spends from the goal's budget** (Section 12). If the budget is empty, the goal goes to *needs-owner*.

**Locked contracts**

- Acceptance tests live in a protected path the worker sandbox can't edit (or a hash check fails the gate if they change).
- The mid-tier reviewer explicitly checks that no test was weakened, skipped or special-cased.
- Contracts are versioned. Only the smart tier (or Lewis) can issue a new version, and that is recorded as a `contract_wrong` event.

**Learned routing**

- For each bead, record the tier that finally landed it, the number of tries, and the cost.
- Each month, refit the difficulty-to-starting-tier mapping per task type and repo area from those records.
- The target metric is **cost per unit of outcome change**, not cost per bead. A cheap model that needs 6 tries plus 2 reviews can cost more than one smart-tier pass.

**Runtime boundary.** A workflow asks for a capability, independence level, deadline and cost limit. The router chooses an eligible model. Changing providers must not require rewriting workflows or reopening approved contracts. Escalation carries the failed clause, attempted fixes, remaining budget and relevant evidence.

## 17. Rust excellence through Output to Outcome

For code, the outcome is not "a PR merged" or "lines written." The outcome is that **the user's spec is met, proven by machines, within a performance budget, with the least code that does it.** Lines, commits and PRs are outputs. In Kersten's terms they are vanity metrics unless they move this outcome.

**The Outcome Loop for one Rust product**

| Loop part | For Rust code |
| --- | --- |
| Strategy input | The user's spec, written as numbered clauses (SPEC-001, SPEC-002, ...) |
| Budget input | GPU-hours and model calls for the product, plus a performance budget (latency, memory, binary size) |
| Activities | Writing contracts, types, tests, implementations, reviews |
| Artifacts | Rust diffs, tests, benchmarks, proofs |
| Outcome | Spec clauses proven, performance within budget, verification strength, code economy |
| Feedback | After each merge: rerun the spec suite, mutation tests, benchmarks; record the change per bead |

### 1. Spec to code alignment (the core control)

What goes into the agent and what comes out must line up clause by clause, and a machine must check that they line up.

1. **Spec as clauses.** Lewis writes, or approves, the spec as short numbered clauses, each a single testable behavior or limit.
2. **Each clause becomes a contract before any code.** The smart tier produces three things for each clause:
   - **Types** that make the illegal state impossible to represent: newtypes, enums, `NonZero*`, builders, typestate.
   - **Acceptance tests:** at least one example test and one property test, named after the clause (`spec_007_*`).
   - **Limits** where the clause has one: a benchmark with a budget, an allocation limit, or a proof harness.
3. **A traceability matrix** is generated from test names: clause → tests → functions covered. A clause with no passing test is a broken link (Section 10). A test linked to no clause is a smell: either a missing clause or extra scope.
4. **Contracts are locked** (Section 16). The cheap tier writes function bodies only. It never touches clause tests.
5. **The compiler is the cheapest verifier.** Design types so that wrong code fails to compile. Every error the type system catches is one no model or reviewer has to.

**Example contract for one clause**

```rust
/// SPEC-007: A port is 1..=65535. Port 0 is rejected with an error, never a panic.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Port(core::num::NonZeroU16);

impl TryFrom<u16> for Port {
    type Error = PortError;
    fn try_from(v: u16) -> Result<Self, Self::Error> {
        core::num::NonZeroU16::new(v).map(Port).ok_or(PortError::Zero)
    }
}

#[derive(Debug, PartialEq, Eq, thiserror::Error)]
pub enum PortError {
    #[error("port 0 is not allowed")]
    Zero,
}

#[cfg(test)]
mod spec_007 {
    use super::*;
    use proptest::prelude::*;

    #[test]
    fn spec_007_rejects_zero() {
        assert_eq!(Port::try_from(0), Err(PortError::Zero));
    }

    proptest! {
        #[test]
        fn spec_007_accepts_every_nonzero(v in 1u16..) {
            prop_assert!(Port::try_from(v).is_ok());
        }
    }
}
```

The type makes "port 0 inside a `Port`" unrepresentable. The tests pin the clause from both sides. The implementation is two lines.

### 2. Rust key results (what "excellent" means, in numbers)

Every Rust product's goals include key results from this set. Targets differ by domain (Section 14).

| Quality | Key result | Tool | Core target (starting point) |
| --- | --- | --- | --- |
| Accuracy | Spec clauses with passing tests | `cargo nextest`, traceability report | 100% |
| Accuracy | Property tests pass | `proptest` | 100%, at least 1,000 cases per property in CI |
| Test strength | Mutation score on changed code | `cargo mutants --in-diff` | at least 90% caught |
| Robustness | Fuzz time with no new crash | `cargo fuzz` | 60 s per target per PR; 1 h per target nightly |
| Soundness | Unsafe code checked | `cargo miri test` | clean; any `unsafe` has a `// SAFETY:` note |
| Proof | Critical functions proven | `kani` | every function marked critical has a harness |
| Speed | Latency within budget | `criterion` benchmarks against a saved baseline | p50 and p99 within budget; regression no worse than 2% |
| Efficiency | Allocations on hot paths | allocation-counting test or `dhat` | within the clause's budget |
| Craft | Lints | `cargo clippy -- -D warnings` (pedantic on core) | zero warnings |
| Robust errors | No panics in library code | clippy `unwrap_used`, `expect_used`, `panic` lints | zero in non-test code |
| Stability | Public API changes are intended | `cargo semver-checks` | no unplanned breaking change |
| Supply chain | Dependencies allowed and clean | `cargo deny`, `cargo audit` | zero denied, zero known vulnerabilities |
| Economy | Code per proven clause | traceability report plus line counts | trending down |

### 3. As little code as possible, without gaming it

Lines of code are an output. Pushing them down directly invites code golf, which is a Goodhart trap. So code economy is always measured **against verified outcomes** and **paired with counterweights**.

- **The metric:** proven spec clauses per 1,000 lines of non-test code, plus lines deleted while every check stays green.
- **Credit deletions.** A bead that removes code and keeps every check passing is a debt bead with a real outcome.
- **Counterweights that must not get worse:** mutation score, review readability verdict, performance budget.
- **Smallest correct diff.** The reviewer rejects extra generality nobody asked for: unused generics, traits with one implementation, configuration no clause needs.
- **Prefer `std` and fewer dependencies.** Each new dependency needs a clause or a measured win.

### 4. The Rust gate, cheapest check first

| Order | Check | Typical time | Required in |
| --- | --- | --- | --- |
| 1 | `cargo fmt --check` | seconds | all domains |
| 2 | `cargo check` | seconds | all |
| 3 | `cargo clippy -- -D warnings` | seconds | all (pedantic in core and platform) |
| 4 | Clause tests with `cargo nextest` (contract tests first, then the rest) | seconds to minutes | all |
| 5 | Doc tests | seconds | core, platform |
| 6 | Property tests | minutes | all |
| 7 | `cargo mutants --in-diff` | minutes | core, platform, transformation |
| 8 | `cargo miri test` (only if `unsafe` changed) | minutes | core, platform |
| 9 | `kani` harnesses (only critical functions) | minutes | core |
| 10 | Fuzz smoke, 60 s per touched target | minutes | core, platform |
| 11 | `criterion` against baseline | minutes | wherever a clause has a performance budget |
| 12 | `cargo semver-checks`, `cargo deny` | seconds | platform, core |
| 13 | Full `moon ci` at the merge commit | as configured | all, at merge |

This table orders feedback during implementation. It does not replace the specification, proof and independent acceptance requirements in Section 35. Stop on a required failure and return only diagnostics permitted for that worker. A fast local pass is never a release verdict.

### 5. Code beads, written the Output to Outcome way

Every Rust bead states its clause and its bet:

```yaml
bead: ex-142
clause: SPEC-014
flow_item: feature
hypothesis: >
  Implementing SPEC-014 with a streaming parser proves 1 more clause,
  keeps mutation score at or above 90%, keeps parse p50 at or under 400 us,
  and adds no more than 80 net lines.
start_tier: cheap
contract_version: 3
```

The post-merge check grades every part of that bet. A bead that proves its clause but blows the performance or line budget is **partial**, not confirmed.

### 6. Rust work, sorted into Flow Items

| Flow Item | Rust examples |
| --- | --- |
| Feature | A new spec clause proven |
| Defect | A failing property, a fuzz crash, a performance regression |
| Risk | `unsafe` blocks, panics in library code, dependency vulnerabilities, unplanned API breaks |
| Debt | Needless `clone`, extra allocations, `unwrap` cleanup, merging duplicated code, removing dependencies, splitting modules so agents can work on them independently |
| Improvement | Better contract templates, faster gate (caching, `sccache`), new lints, stronger proptest generators |

Kersten's suggestion fits well here: point cheap agents at debt behind locked tests, and keep the smart tier on types, contracts and hard design.

### 7. Review rubric for the mid tier

The reviewer answers each of these with yes or no plus a one-line reason:

1. Does the diff implement exactly the named clause, no less and no more?
2. Were any tests weakened, skipped, or special-cased? (Any yes is an automatic reject.)
3. Is this the smallest correct change? Anything speculative?
4. Are errors typed (`thiserror` in libraries), with no panics on the error path?
5. Ownership: any needless `clone`, `Rc`, `Box`, or allocation in a hot path?
6. Is every `unsafe` block justified with a `// SAFETY:` note and covered by Miri?
7. Do public items have docs and a doc test where useful?
8. Would a strong Rust engineer approve it unchanged?

### 8. Existing skills mapped to stations

| Station | Skill already in `factory-skills/` |
| --- | --- |
| Contract | `rust-contract` (contract spec, type-contract checklist, domain model template, proof seed guide) |
| Gate design | `test-reviewer` (behavior-test rubric, determinism and mutation guidance, Holzmann rules) |
| Review | `test-reviewer` plus `architectural-drift` |
| Improvement | `skill-writer` (with GEPA material) to evolve the skills that fail most |

**The bottom line:** the spec goes in as numbered clauses. The smart tier turns each clause into types and locked tests. Cheap models fill in the smallest bodies that pass. Machines prove it, from the compiler up to Miri and Kani. The outcome is measured as clauses proven, budgets held and less code per clause.

## 18. Control design: permanent machinery, replaceable intelligence

Scarlett is a feedback control system that searches for code meeting a spec. The machinery that defines truth, measures outcomes and allocates resources is permanent. Everything that generates solutions is replaceable.

**The design test.** A model 100 times smarter, or inference 1,000 times cheaper, should need a config change and one measured experiment. It should not need a rewrite.

**Build order.** Five mechanisms come first: the event log, open decisions on every contract, holdout tests, a protected core, and typed failure responses. The rest of this section waits until those five run (see *Deliberately deferred* below).

### 1. Scarlett as a control loop

| Control term | Scarlett contract | Example |
| --- | --- | --- |
| Desired state | Spec clauses, key result targets, budgets | A work item’s accepted brief |
| Controlled system | The product's code on `main` | The released project |
| Sensors | Gate, holdout tests, outcome samples | Independent review and `moon ci` at merge |
| Actuators | Agents working in lanes | Local GPU lanes |
| Controller | Feeder, merger and their policies | Retry once, then park |
| Error signal | Failing clause, missed key result, budget overrun | Red CI, review rejection |
| Controller update | The improvement loop (Section 11) | Update policy after measured feedback |

A control system fails in seven known ways. Each one gets a rule.

| Concern | What goes wrong | Rule |
| --- | --- | --- |
| Feedback latency | Agents keep building on a wrong base | Cheapest check first. Time to first machine signal is a tracked metric. |
| Oscillation | Fix A breaks B, fix B breaks A | A test that flips between pass and fail twice across attempts stops the retries and escalates. |
| Stability | Factory changes make results incomparable | One factory change at a time, each run as an experiment with a rollback. |
| Overreaction to noise | The controller chases random variation | Act only on a signal outside its normal range (control limits from the last 20 samples). |
| Observability | A claim nobody can check | Every spec clause has a sensor. A clause without one counts as unverified. |
| Controllability | A known error with no response | Every failure class has a typed response (part 7). |
| Saturation | Urgent verification waits behind speculative work | Priority classes and preemption (part 9). |

### 2. Permanent machinery, temporary scaffolding

This split follows Sutton's [The Bitter Lesson](http://www.incompleteideas.net/IncIdeas/BitterLesson.html): general methods that scale with compute outlast hand-built solution strategies. The left column gains value as models improve. The right column is built to be deleted.

| Permanent (gains value) | Temporary (built to delete) |
| --- | --- |
| Spec clauses and contracts | Prompts and agent personas |
| Locked tests and holdout tests | The tier map and fixed routing (Section 16) |
| The gate and its verification tools | Decomposition depth and the bead size limit |
| Event log and outcome samples | Retry counts and the escalation ladder |
| Counterexamples, regression cases, benchmarks | Model review stations |
| Budget ledger | Skills that patch a model weakness |

**Rules**

1. Temporary items live in one config file (`factory.yaml`), never in code paths.
2. Each temporary item records why it exists and the metric that justifies it.
3. Each one is re-tested when a new model arrives (part 8).
4. Permanent items never depend on a specific model, prompt or agent layout.

**Standardize the boundary, leave the solution open.** A contract may fix behavior, budgets, required evidence and the language (Rust). It may not prescribe architecture, data structures or an optimization technique unless a spec clause requires it.

**Three ways Scarlett improves without a redesign**

| What grows | What it buys | What makes it automatic |
| --- | --- | --- |
| Model intelligence | Larger contracts, fewer retries, less decomposition | One generator interface, plus removal experiments (part 8) |
| Compute | More candidates, deeper fuzzing and proofs | Candidate count and verification depth scale with the budget |
| Experience | Cheaper repeat problems | Counterexamples, replay suite and routing data stored independently of any model |

### 3. The search core

Scarlett does five things: generate candidates, evaluate them, learn from the results, allocate compute, and keep the best.

- **One generator interface.** A generator takes a contract (spec clauses, locked tests, budgets) and returns a candidate diff plus evidence. One strong model and a planner with many lanes are both generators behind it.
- **Evaluation is deterministic** and never part of the generator.
- **Candidate sets.** The default is one candidate per bead. Two or three run in parallel only when a bead is flagged hard or a first attempt failed. Each counts against the work-in-progress limit and the goal's budget (Section 12).
- **Candidates check each other.** Two candidates for one contract that disagree on any input expose a bug in at least one of them, with no extra test written.
- **Selection.** Hard constraints remove candidates first. The survivors are compared on measured trade-offs (latency, memory, code size), with no blended score.

*[Diagram not included in this export: Scarlett's search loop · 6 stations, 2 feedback paths. See the live doc.]*

Only the generator (highlighted) is replaceable. Failed checks return to it as counterexamples, and outcome checks on merged code return to the contract as spec amendments.

### 4. Three evaluation environments

Every metric is assumed gameable (Goodhart's law), and smarter models game better. So each claim is checked in three places that the implementing agent cannot all see.

| Environment | Contents | Written by | Agents can read it | Run by |
| --- | --- | --- | --- | --- |
| Visible | Locked contract tests and gate output | Smart tier, with the contract | Yes | Every attempt |
| Holdout | Extra scenarios and property generators from the same spec | A separate context that sees only the spec | No | The merger only |
| Reality | Key result checks on merged code, real inputs | The goals file | Results only | The outcome runner |

**What disagreement means**

| Signal | Meaning | Response |
| --- | --- | --- |
| Visible passes, holdout fails | The code fits the visible tests, not the spec | Bead returns with the failing clause named. Logged as a near miss. |
| Holdout passes, reality misses | The spec is wrong or incomplete | Spec amendment, which is Lewis's decision |
| Holdout failures rising for one model or lane | That generator is gaming the visible tests | Routing input (Section 16) |

**Rules**

1. Holdout tests live outside the agents' working folder. Only the merger runs them.
2. A holdout failure reports the clause id, never the failing input.
3. A holdout case that fails is promoted to the visible tests, and a new holdout case is written. The holdout set stays unseen.
4. The holdout author and the implementer are different models where possible, so they do not share blind spots.
5. Cheap oracles come first: round-trip properties (`parse(print(x)) == x`) and candidate-against-candidate comparison need no hand-written expected values.
6. Every target metric keeps its counterweight (Section 17).

### 5. Open decisions on every contract

Before work fans out, the contract lists what the spec leaves undecided. Lewis reviews those decisions, not the generated code. Whatever the spec does not settle, the AI is deciding on his behalf.

```yaml
bead: ex-150
clause: SPEC-021
open_decisions:
  - id: od-1
    kind: unspecified          # see the six kinds below
    question: Input over 1 MB is rejected, or parsed as a stream?
    default: reject with a typed error
    impact: consequential      # changes observable behavior
    status: needs-owner
  - id: od-2
    kind: assumption
    question: Input is valid UTF-8 before it reaches the parser
    default: assume yes, and reject invalid bytes at the boundary
    impact: harmless
    status: defaulted
```

| Kind | Meaning |
| --- | --- |
| `assumption` | Something taken as true without evidence |
| `unspecified` | A choice the spec does not make |
| `ambiguity` | A clause with more than one reading |
| `env_dependency` | Behavior that depends on the machine, OS or a service |
| `unverified` | A property claimed but not yet checked |
| `conflict` | Two requirements that cannot both hold |

**Rules**

1. A decision is *consequential* if it changes observable behavior, a public API or a budget, or is costly to reverse. Everything else is *harmless*.
2. Harmless decisions take the default and are logged.
3. A consequential decision puts the bead in *needs-owner*. Nothing fans out until Lewis answers.
4. Each answer becomes a spec clause, so the same question is never asked twice.
5. Two numbers are tracked: open decisions per contract, and decisions discovered after merge. The second counts as an escape.

### 6. Protected core and authority

A small core enforces the rules, and agents cannot change it. Scarlett may propose changes to the core. It never applies them itself.

**In the core:** goals files, budgets and the ledger, gate configuration, locked and holdout tests, the event log, merge rules, and the authority table below.

**How it is enforced**

- Core files live outside the agents' sandbox root.
- The merger refuses any change to a protected path without Lewis's sign-off.
- The event log is append-only.
- Gate configuration is hashed when the contract is written and re-checked at merge.

| Level | What changes | Who decides |
| --- | --- | --- |
| 1. Product code | Implementations inside a contract | Agents, on their own |
| 2. Production methods | Routing, decomposition, stations, prompts, skills | Agents propose. A replay experiment decides (part 8). Lewis is told. |
| 3. Definition of success | Objectives, constraints, budgets, gate and holdout rules | Lewis only |

**Invariants nest.** Factory rules sit above product invariants, then system, module and function contracts. A bead inherits every invariant above it, and those run as workspace-level tests in the merge gate. Each contract states what it assumes about its callers and what it guarantees in return. This catches the case where every station passes and the whole system still breaks.

### 7. Failure responses, and what each failure leaves behind

Retrying an agent is one response, and Scarlett meets many kinds of failure. Each class gets its own response, and each failure leaves a reusable asset.

| Failure class | Response | Asset left behind |
| --- | --- | --- |
| Ambiguous or conflicting spec | Back to the contract; raise an open decision | Spec amendment |
| Clause test fails | Retry with the counterexample, then escalate | The counterexample, kept as a test |
| Attempts oscillate | Stop retrying; shrink the bead or change the approach | Cause code in the event log |
| Verification tool fails or times out | Switch strategy, and record the weaker evidence level | Evidence level per clause |
| Environment failure | Retry on another lane; the bead is not blamed | An environment check |
| Budget exhausted | *Needs-owner* | Cost per clause for that kind of work |
| Holdout disagreement | Promote the case and return the bead | A new visible test and a fresh holdout |
| Defect found after merge | Stop the line for the affected area; regression test first | The regression case, and the gate check that would have caught it |
| Performance regression | Revert, or fix forward within budget | A benchmark and a budget |
| Lewis steps in repeatedly | Propose a deterministic rule | A gate rule or a config entry |

**Near-miss accounting.** When an expensive station (Loom, Miri, fuzzing, holdout) catches a defect, two facts are logged: the check worked, and the process produced a dangerous change. The weekly Pareto (Section 11) counts near misses by cause. A cause that repeats gets an implementation fix: a type, a contract template or a skill.

**A recurring defect means the last fix was incomplete.**

**Evidence levels stay separate.** Each clause records the strongest evidence it has: tested, property-tested, fuzzed, model-checked or proven. They are never merged into one "verified" flag.

**Independent layers.** Checks stacked in a row only help when they fail for different reasons. A reviewer from the same model family as the implementer shares its blind spots. Defects that slip past two layers at once are tracked as correlated misses.

### 8. Scaffolding removal experiment

Scaffolding built for today's models will hold back tomorrow's. Scarlett tests what it can delete whenever a better model or a large price drop arrives, and at least once a quarter.

**Replay suite.** Past beads with their contracts and holdout tests. It is never used to tune prompts or skills.

| Configuration | Question it answers |
| --- | --- |
| Current pipeline | The baseline |
| No planner | Can the model plan by itself? |
| No decomposition | Can it take the whole contract at once? |
| No model review station | Do the machine checks cover enough? |
| No specialized skills | Is the capability now native to the model? |
| One agent, end to end | How much orchestration is still needed? |

**Measured per configuration:** verified clauses per dollar and per hour, defects found after merge, holdout disagreement rate, minutes of Lewis's time, and whether every guarantee held.

**Rules**

1. The gate, the holdout tests and the protected core stay on in every configuration.
2. The metric and the minimum number of beads are written down before the run. A difference inside normal run-to-run variation is no result.
3. The simplest configuration that meets every guarantee, and is no worse on cost per verified clause, wins.
4. Adoption is a level 2 change (part 6). The previous configuration is kept for rollback.
5. Before removing a piece, read the reason recorded for it (part 2, rule 2).

**Continuous exploration.** Routing sends a small share of beads (starting default 5%) to a cheaper or newer configuration. Scarlett then notices when a cheaper setup has become good enough, without waiting for the quarterly run.

### 9. Capacity and unattended running

- **Idle GPUs.** Hardware already owned still costs power and cooling. Fill idle capacity only with useful, budgeted work that can yield promptly to a higher priority.
- **Three priority classes.** Verification and merge come first, then planned beads, then speculative work (extra candidates, experiments, long fuzz runs). Speculative work is preempted the moment a higher class needs the GPU.
- **Slack sits at the constraint.** Measure queueing before assigning capacity. The original serial merge lane is one example: in a simple single-server queue, mean time in the system can rise from twice the service time at 50% utilization to ten times at 90%.
- **The serial share sets the ceiling.** Total speed-up from parallel lanes is capped at one over the serial share of the work. A 10% serial share caps it at 10 times, however many GPUs are added.
- **Coupling limits parallelism.** Beads are cut along crate and module seams. Two beads touching the same files run one after the other. Tracked: files touched by more than one bead in flight.
- **Cheapest decisive check first.** Run the cheapest check that could change the next decision. Ask Lewis when an open decision is consequential. Stop when no remaining check could change the decision. Mandatory checks are exempt from this rule.
- **Restartable stations.** Any station can be killed and restarted without losing or repeating work. State is rebuilt from the event log, and each action is keyed by bead and attempt, so a repeat is harmless. Running 24 hours a day depends on this.

### 10. Deliberately deferred

- Explicit probability scoring for value of information. Model-guessed probabilities are poorly calibrated, and the ordering rule in part 9 is enough.
- Proofs that compose across modules. Workspace-level tests cover this for now.
- Trade-off reports across candidates, until candidate sets are common.
- Unsupervised promotion of changes to Scarlett itself. Autonomous research, implementation and shadow trials are in scope under Section 42.
- New abstraction layers for storage, scheduling or orchestration, until a second implementation exists.

### 11. Foundations: each model and where it applies

A model earns a place here only if it changes something that gets built.

| Model | What it contributes | Applied in |
| --- | --- | --- |
| Output to Outcome (Kersten) | Steer by outcomes through closed loops | Sections 2 to 14 |
| Toyota Production System | Flow, built-in quality, waste removal | Section 15 |
| Theory of Constraints | Improve only the constraint | Section 10 |
| Scientific method | Hypotheses and reproducible experiments | Section 7; part 8 |
| Formal methods and Rust | Types, invariants, proofs, machine feedback | Section 17 |
| Cybernetics | Feedback, stability, the control loop | Part 1 |
| The Bitter Lesson (Sutton) | Permanent evaluation, replaceable generation | Parts 2, 3, 8 |
| Goodhart's law | Every metric is gameable | Part 4 |
| Information theory | Each constraint removes uncertainty; the rest is listed | Part 5 |
| Value of information | Cheapest decisive check first | Part 9 |
| Set-based design, real options | Keep alternatives alive while learning is cheap | Part 3 |
| Multi-objective optimization | Hard constraints first, then trade-offs, no blended score | Part 3 |
| Queueing theory | Waits explode near full load | Part 9 |
| High-reliability organizations | Near misses are data | Part 7 |
| Antifragility | Every failure leaves an asset | Part 7 |
| Requisite variety (Ashby) | As many responses as kinds of failure | Part 7 |
| Systems safety (Leveson's STAMP) | Nested invariants; assumptions and guarantees | Part 6 |
| Reflexivity, double-loop learning | Three authority levels | Part 6 |
| First principles, inversion | Derive from the requirement; design from the failure modes | Section 23 |

**Added in this design**

| Model | What it contributes | Applied in |
| --- | --- | --- |
| Gall's law | A complex system that works grows from a simple one that worked | Build order: five mechanisms first |
| Amdahl's law | The serial share caps total speed-up | Part 9 |
| Statistical process control (Shewhart, Deming) | React to signals, not noise | Parts 1 and 8 |
| Test oracle theory | Differential and round-trip checks need no hand-written answers | Parts 3 and 4 |
| Swiss cheese model (Reason) | Layers help only when they fail for different reasons | Parts 4 and 7 |
| Explore and exploit (bandits) | A small exploring share finds cheaper setups early | Part 8 |
| Crash-only design, event sourcing | Any station can die and restart safely | Part 9 |
| Information hiding (Parnas), Conway's law | Parallelism is limited by coupling | Part 9 |

## 19. Scarlett today: what exists, broken links, target architecture

**Source inventory, not release evidence.** Scarlett is a [Rust workspace](../../../Cargo.toml). Use the [requirements ledger](../../requirements/sources.txt) to locate gaps, not as a verdict on the current tree. Reproduce each claim against the revision under test.

| Existing path | What it establishes | What still needs evidence |
| --- | --- | --- |
| [Work board](../../../crates/scarlett-runtime/src/boards/work_seed.rs) and [dispatch](../../../crates/scarlett-server/src/api/dispatch/dispatch-runtime.rs) | Configured phases, admission, leases and settlement | An approved request can finish without operator intervention, including after interruption. |
| [Processor steps](../../../crates/scarlett-runtime/src/workflow/engine.rs) | Ordered hooks, JSON step records and stop-on-error | Preserve the input/output processor API. This helper is not the dynamic workflow executor. |
| [Dynamic graph executor](../../../crates/scarlett-server/src/api/workflows/workflow-dynamic-run/graph.rs) | Mapping, tools, agents, nested workflows, conditionals, parallel steps, iteration and timers | Compare branch decisions, join results, cancellation and restart on the same inputs before migrating each workflow type. |
| [Events](../../../crates/scarlett-runtime/src/events/schema.sql) and [flow reader](../../../crates/scarlett-runtime/src/flow/store.rs) | Stage history and run events feed reporting | Reconcile missing ends, retries, incomplete usage and actual resource costs against live work. |
| [Goals](../../../crates/scarlett-runtime/src/goals.rs) and [daily reporting](../../../crates/scarlett-runtime/src/daily.rs) | Started, published and unaided card counts, flow, failures and recorded costs | A publish is not a merge. Neither establishes a change in the product's key result. |
| [Acceptance driver](../../../crates/scarlett-server/examples/acceptance.rs) and [verification guide](../../../README.md#verification) | A local fixture specifies publication, refusal and replay checks | Run them on the target revision, then demonstrate the intended workload. A loopback fixture does not prove hosted delivery. |

**Target: one Scarlett-owned workflow contract and one active execution engine.** Scarlett’s verified-change workflow uses independent gates to decide whether work meets the specification. Agents write and review; they do not grant release authority. Keep one board, identity system, ledger and release authority.

1. **Compile before dispatch.** Accept a versioned graph of typed stages, conditions, bounded retries, parallel branches, joins, approvals and terminal results. Validate references, resource bounds, cancellation and failure paths. Reject unsupported semantics before reserving resources. Pin the graph and contract to each run. Record the revision, license and provenance of any third-party component and preserve applicable notices.
2. **Keep execution deterministic.** Given prior state and ordered inputs, compute the next state and requested actions. Time, randomness, provider replies and operator decisions arrive as recorded inputs. The kernel need not know what a model, Bead, repository or test runner is. Scarlett owns the adapters, policy and durable record. Keep Git, HTTP, JSON and model calls outside the transition loop.
3. **Separate deciding from doing.** Persist the transition and action intent together before dispatch. Give each logical effect a stable identity across retries; fence worker attempts by generation. Accept a result once against the correct run, graph, input and generation. Reconcile a lost acknowledgement with the external system before retrying. If the outcome cannot be determined safely, hold that effect and surface the uncertainty. Replay never issues a live write.
4. **Preserve the option to replace the engine.** If the active engine cannot satisfy a required contract, qualify any candidate on the same cases. Evaluate another backend only when its required durability and recovery paths are complete; it is not a prerequisite. Compare observable decisions, effects, recovery and performance on identical inputs. Keep existing runs pinned to their engine unless migration and rollback have been demonstrated.

**Engineering standard.** Separate compilation, execution and adapters. Start with safe Rust, explicit limits, compact numeric frames, bounded queues and timers, and one writer per shard. Batch independent I/O. Target zero steady-state heap allocations per in-memory transition, no global run lock and no task per step. Measure those properties rather than assuming them. Section 39 defines the performance comparison.

**Isolation.** Keep the trusted controller shell-free. Use `gix` for Git subject to Section 25. Keep compilers and tools in constrained workers, with the protected core outside their writable scope. The existing [Bubblewrap adapter](../../../crates/scarlett-runtime/src/sandbox/bwrap.rs) is distinct from the proposed `hakoniwa` and libkrun backends. A new backend must demonstrate isolation, resource limits and recovery before replacing an existing one.

## 20. Telemetry and data model

**Current operator input.** `SCARLETT_GOALS_FILE` points to a JSON file matching the [goal types](../../../crates/scarlett-core/src/goals.rs). This illustrative target is not an approved budget or a measured baseline. Substitute the actual project ID and agreed start time.

```json
{
  "objectives": [{
    "id": "aws-delivery",
    "factory_project_id": "aws-inventory",
    "title": "Publish verified changes without manual help",
    "since": "2026-12-27T00:00:00Z",
    "key_results": [{
      "id": "aws-unaided",
      "metric": "cards_published_unaided",
      "target_percent": 80
    }]
  }]
}
```

**Proposed goals model** (`goals/<product>.yaml`, one per product). This is a design example, not an accepted configuration. Add fields only when their checks or limits are enforced.

```yaml
product: example-rust-crate
owner: lewis
budget:            # per day
  cheap_gpu_hours: 40
  mid_calls: 300
  smart_calls: 30
objectives:
  - id: ex-o1
    title: Parser meets its spec, verified
    domain: core
    stretch: false
    budget_share: 0.4
    key_results:
      - id: ex-o1-kr1
        metric: spec_clauses_with_passing_tests_pct
        baseline: 62
        target: 100
        direction: up
        check: { program: cargo, args: [nextest, run, --profile, spec, --message-format, json] }
      - id: ex-o1-kr2
        metric: mutation_score_pct
        baseline: 55
        target: 90
        direction: up
        check: { program: cargo, args: [mutants, --json] }
      - id: ex-o1-kr3
        metric: parse_1mb_p50_us
        baseline: 900
        target: 400
        direction: down
        check: { program: cargo, args: [bench, --bench, parse, --, --save-baseline, ci] }
```

**Proposed logical tables.** These sketches describe reporting needs, not migrations or the live event schema. Reuse existing records where they already carry the required facts.

```sql
create table bead (
  id text primary key,
  product text, objective_id text, kr_id text,
  hypothesis text not null,
  flow_item text check (flow_item in ('feature','defect','risk','debt','improvement')),
  plan_type text check (plan_type in ('planned','unplanned','canceled','aged')),
  domain text, difficulty text, start_tier text,
  parent_bead text, variant_group text,
  contract_version int, created_at timestamptz
);

create table event (            -- append-only
  id bigserial primary key,
  bead_id text references bead(id),
  at timestamptz not null,
  station text,                 -- plan|contract|implement|gate|review|merge|outcome
  kind text,                    -- enter|start|wait|done|fail|escalate|cancel
  tier text, lane text, model text,
  cause text,                   -- failure taxonomy code, when kind = fail
  cost_gpu_s real, cost_tokens int, cost_usd real,
  detail jsonb
);

create table outcome_sample (
  kr_id text, commit text, bead_id text,
  value real, at timestamptz
);

create table budget_ledger (
  node text, tier text, period date,
  limit_amount real, spent real
);
```

**Metric definitions**

| Metric | How it's computed |
| --- | --- |
| Flow time | `merged.at` minus `contract.enter.at`, per bead; report the median and 85th percentile |
| Flow velocity | Count of beads merged per period, split by Flow Item type |
| Flow load | Count of beads between `contract.enter` and `merge.done` at a given moment, per lane and per station |
| Flow efficiency | Sum of active intervals (`start` to `done` or `fail`) ÷ flow time |
| Wait per station | Sum of `wait` intervals grouped by station; the largest is the constraint |
| Flow Distribution | Share of merged beads by `flow_item`, compared with the domain target |
| Plan Distribution | Share of beads by `plan_type` over the period |
| First-pass yield | Beads that passed the gate on their first implementation try ÷ beads that reached the gate |
| Escalation rate | Beads with any `escalate` event ÷ beads finished, per starting tier |
| Outcome change | `outcome_sample` value at the merge commit minus the value at the parent commit, per bead |
| Bet verdict | Confirmed, partial, refuted or inconclusive, by comparing outcome change against the hypothesis |
| Cost per bead | Sum of event costs for that bead |
| Cost per outcome point | Total cost ÷ total outcome change toward target, per key result |
| Escaped defects | Defect beads whose root cause is a merged bead from the last 14 days |
| Capacity | Planned beads merged per period, trailing window at least as long as the planning window |

The key ratio for scaling up is cost per unit of outcome change:

```latex
\text{cost per outcome point}_{kr} = \frac{\sum_{b \in kr} (\text{gpu\_cost}_b + \text{token\_cost}_b)}{\sum_{b \in kr} \Delta\text{outcome}_b}
```

**Rules for the log**

- Never edit or delete events. Corrections are new events.
- Every agent call is recorded with its tier, model and cost.
- Every key result check result is stored, including failures and timeouts.

## 21. Scoreboard and review templates

Each review shows inputs, outputs and outcomes per goal, each number with its change since the last review, and ends with the decisions it has to make.

**Daily scoreboard (automatic, about a 5-minute read)**

```markdown
# Scarlett daily, <date>

## Fast signals (last 24h)
- main: green | red since <time> (lanes paused: ...)
- Budget: cheap 31/40 GPU-h (+4), mid 212/300 (+18), smart 27/30 (+9)  <- near limit
- Goals needing owner: vb-o2 (budget empty, 3 beads waiting)

## Per goal  (value, change since yesterday)
| Goal | KR now | KR change | Merged | Mix F/D/R/Db/I | Flow time p50 | Spend |
| vb-o1 | 81% | +3 pts | 7 (+2) | 4/2/0/1/0 | 9.5h (-1.2h) | 6.1 GPU-h, 3 smart |

## Flow
- Load per station: contract 2, implement 9, gate 3, review 11 <- queue, merge 1
- Efficiency 34% (+2); biggest wait: review (52% of all waiting)
- First-pass yield 46% (+5); escalation rate 18% (-3)

## Bets
- Confirmed 4, partial 1, refuted 2, inconclusive 1
- Refuted: vb-112 (no KR change; cause hypothesis_refuted) -> back to planner

## Plan vs actual
- Planned 68% | unplanned 24% | canceled 6% | aged 2%
- Alert: feature merges +5, defect beads +4 within 72h on lane qwen-a

## Decisions needed
- [ ] Approve +10 smart calls for vb-o2?
- [ ] Drop 2 aged beads?
```

**Weekly review (Lewis plus the smart tier, 30 minutes)**

1. **Constraint of the week:** the station with the most waiting, its trend over 4 weeks, and the proposed fix.
2. **Failure Pareto:** top cause codes with counts and examples.
3. **Running improvement experiments:** target metric, counterweight, result so far. Keep, change or roll back.
4. **Bet scorecard:** confirmed vs refuted share per goal. Repeated refutes on a goal mean its strategy needs rethinking.
5. **Routing review:** escalation rate and cost per outcome point by starting tier. Proposed routing changes.
6. **Decisions:** which constraint to attack, which improvements to fund, which beads to cut.

**Monthly review (Lewis)**

- Key result progress against targets, per goal.
- Flow Distribution vs domain target. Plan Distribution trend.
- Capacity history per lane and tier, which sets next month's capacity.
- Budget actual vs plan. Cost per outcome point trend.
- **Decisions:** reset objectives and key results (at most 5 and 5), budgets, improvement share, domain moves.

**Quarterly review (Lewis)**

- Each product's strategy checked against its historical capacity. Can the next quarter's goals actually fit?
- Lanes and models: keep, retire or add, based on evidence.
- Products: start, graduate (incubation to transformation to core), or wind down.

**Display rules from the book:** one row per goal; every number with its change; flow time only on drill-down once it is consistently fast; no per-agent leaderboard.

## 22. Build plan, in order

**First prove the existing path. Then qualify native workflow execution, close the feedback loop and distribute the work.** Keep the workstation usable at every step. Enforce spending, access and release limits from the first run. Research in Section 46 can inform each step but cannot waive its exit criteria.

| Order | Deliverable | Evidence required to advance |
| --- | --- | --- |
| 0. Baseline | Follow one AWS Inventory request from the UI through Rig, tools, independent verification and an authorized candidate branch. Record the exact parent, policy, costs and operator actions. | Reproduce the result in a fresh checkout. Reject a stale or invalid receipt. Interrupt and restart the run. Record gaps rather than counting manual recovery as autonomy. |
| 1. Native workflow execution | Run one verified slice through Scarlett’s run API on one workstation. Freeze the specification, implement, review, repair, certify and report. | Exercise both branches of a decision, a parallel join, retry exhaustion, cancellation and restart. Compare results with Scarlett’s pinned acceptance cases. A duplicate delivery or lost acknowledgement must not duplicate a charge, publish or completion. |
| 2. Feedback and verification | Apply Section 35 to every generation, including Scarlett's own code. Connect search, counterexamples, the digital twin and incremental builds to the repair loop. | A planted defect must fail the intended check. The repaired tree must pass independent checks and a clean rebuild. A worker cannot approve itself, weaken a gate or retrieve a private holdout. |
| 3. Distributed scheduler | Place the same workflow across local CPUs and GPUs, then authorized low-cost cloud workers. Keep the engine's transition semantics unchanged. | Lose a worker mid-build, return a stale result and exhaust a budget. Show safe recovery, bounded costs and the same accepted result as the single-host run. |
| 4. Continuous improvement | Tune routing, build reuse, search and scheduling on held-out work. Compare replacement engines only once the contract is stable. | Report accepted outcomes per dollar and integrations per hour separately. Keep or roll back each experiment on evidence. Demonstrate rollback before changing the live engine. |

**First scorecard.** For one project and fixed reporting window, count distinct cards first started in that window. Count a publication only with a matching run end by the cutoff. Count it as unaided only if no human action on the card occurred after first start through that publication. Retries do not add cards. A missing end earns no success; no starts means no percentage. In the [reporting fixture](../../../crates/scarlett-runtime/tests/flow/goals.rs), one unaided publish, one assisted publish and one unfinished card give **1 of 3**, not 1 of 2. Separately verify the evidence behind each publication.

**Completion of the outcome loop.** Retain the original deliverables: flow and event history (A1–A2), executable goals and per-merge measurements (A3), budgeted routing (A4), locked contracts and holdouts (A5), the daily report (A6) and measured improvement (A7). Lewis gets one daily report. Every integrated change links to its hypothesis, parent comparison and verdict, including inconclusive results. At least one improvement has a measured keep-or-rollback decision. Running more workers is not an exit criterion.

### 22.1 Scarlett's durable workflow engine

**Decision: one engine, written in Rust, owned by Scarlett.** `scarlett-flow` holds the workflow rules and the Scarlett YAML format. `scarlett-runtime::flow` runs them over a PostgreSQL journal. Do not launch another engine's server, shell out to its CLI or bring a second run store into Scarlett.

Use maintained Rust libraries for general needs such as graph algorithms, HTTP and serialization, and lock their versions. Check the clean, locked build, toolchain compatibility, dependency cost and license notices before adding one.

| Responsibility | Where it lives | Scarlett implementation |
| --- | --- | --- |
| Assemble the runtime | `scarlett-runtime::flow` | Register only approved step kinds and executors. |
| Admit the workflow | `scarlett-flow` | Read the Scarlett YAML and referenced prompts. Resolve and validate the entire bundle, including children, before admission. Store the exact admitted graphs and digests. |
| Decide and replay | `scarlett-flow` | Use the pure event-to-state-and-commands transition for deterministic comparisons. Never run a second scheduler that independently decides which graph node fires. |
| Start, resume and inspect | `scarlett-runtime::flow::owner` | Derive the reported outcome from committed records. Reattach the same controls and observers on resume. |
| Persist and recover | `scarlett-runtime::flow::store` | Keep the journal under Scarlett's PostgreSQL transaction and ownership rules. Test the store contract before exposing a live workflow. |
| Execute effects | `scarlett-runtime::flow::steps` | Map permitted actions to Scarlett's model router, constrained workers, operator questions and protected verifier. Reject unknown actions, host hooks and unapproved scripts before execution. |

Keep engine internals behind the runtime boundary. Put run identity, action identity, input limits, decisions and terminal outcomes in [the core workflow module](../../../crates/scarlett-core/src/workflows/mod.rs). The API, Dioxus UI, ledger and future distributed scheduler consume Scarlett records, not engine internals. A replacement engine must pass the same cases without changing those consumers.

### 22.2 Verification sequence and acceptance

Each step depends on the preceding one. Start with one new, isolated slice, not a blanket rewrite of active workflows. These are planned checks, not results.

1. **Capture expected behavior.** Pin the verified-slice graph, manifest, prompts and inputs together. Record expected decisions, limits, tree identities and verdicts for success, rejected specification, failed verification, missing review and failed certification. Replay recorded replies without a second model bill or remote push. A recorded trace is evidence of routing, not a certificate.
2. **Compile and inspect without executing.** Add a versioned workflow source discriminator alongside [existing preflight](../../../crates/scarlett-server/src/api/dispatch/manual-run-preflight.rs). Keep stored Scarlett JSON definitions on their current path. Translate reviewed CSF operations into typed steps rather than interpreting arbitrary shell text. Reject a missing prompt, changed script, unbounded loop or unknown capability with a source location and no run, spend or worker allocation. Editing a prompt after admission must not change an in-flight run.
3. **Prove the PostgreSQL boundary.** Add an engine version, admitted bundle reference and ordered records keyed by project, run, log and sequence. Reuse [workflow leases](../../../crates/scarlett-runtime/src/pg/workflow_execution_lease.rs) and [checkpoint fences](../../../crates/scarlett-runtime/src/pg/workflow_run_checkpoints.rs). Commit each authorized effect intent with its transition. Derive UI checkpoints from the log, never the reverse. Test two writers, duplicate append, stale generation, crash before the first invocation, lost acknowledgement and interrupted storage. A storage failure must not turn into a successful or failed business verdict.
4. **Run the verification loop on one host.** Preflight a committed slice, draft TLA+ and Veil specifications, run the specification gates, obtain independent review and freeze the reviewed tree. Implement and self-review, then verify. Run both independent review branches against the same verified tree. Join by branch identity, not reply count. Missing verdicts wait within limits; rejection returns to repair. A repaired tree invalidates prior reviews. Only certification of the exact reviewed tree can complete the run. Prove that two replies from one reviewer, a changed tree or an exhausted retry budget cannot certify.
5. **Integrate the operator surface.** Route new opted-in graphs at the [workflow execution boundary](../../../crates/scarlett-server/src/api/workflows/workflows-execution.rs), beside the [dynamic runner](../../../crates/scarlett-server/src/api/workflows/workflow-dynamic-run.rs). Keep existing processor start, resume, restart and time-travel semantics. Project committed events into run detail, lists and streams. From the UI, pause, reconnect, resume and cancel across a server restart. Verify the API and UI agree on the last committed step and terminal result. A read-only replay must never invoke a tool.
6. **Verify a real existing-repository change.** Use an AWS Inventory workflow with a pinned Bead, brief, base tree, reviewed catalog and toolchain. Preserve `csf repo` scope checks and independent certification. Evaluate the candidate against the acceptance trace on the same recorded inputs, then run one authorized live candidate in isolation. Recheck from a fresh checkout. Report elapsed time, total cost, interventions and verdict separately. Certification does not authorize a push or merge.

**Cutover and rollback.** Use additive storage changes and select the engine per workflow version at admission. Shadow runs consume recorded inputs and cannot dispatch effects. Enable new starts for one approved workflow only after recorded acceptance traces, fault cases, evidence checks and the Section 39 performance budgets pass. Stop new admissions on a mismatch, unexplained charge or recovery failure. Route compatible new requests back to the incumbent; hold unsupported requests explicitly. Drain or recover existing runs on their pinned version. Never reinterpret an engine journal as a legacy checkpoint or reissue an uncertain write. Retain the old reader and artifacts until recovery and rollback have both been demonstrated.

**Boundary for the next layer.** The workflow engine determines which graph actions are ready. Scarlett's scheduler decides where authorized actions run and how much they may spend. Prove this split first with a single local worker and bounded queues. Then repeat the same loss, duplicate and stale-result cases across local machines and approved cloud workers under Section 40.

### 22.3 Native workflow release plan

#### Contract and evidence boundary

Scarlett workflows are authored in Scarlett YAML and run through Scarlett's checked DAG and durable owner. All new implementation, adapters, test harnesses and automation are Rust. Use one scheduler and one authoring language; do not add TypeScript or shell-script workflow execution.

This document records source observations from the current, already modified
working tree, plus the current execution results reported by the implementation
coordinator below. This documentation update did not rerun tests or proof tools.
Only explicitly reported results count as execution evidence; other test names
identify coverage intent. Proposed acceptance names are marked **new**. Changes
in concurrent work must be checked again before reusing the evidence.

Sections 22.1–22.2
describes this engine and its acceptance: checked admission, pinned artifacts, one
transition authority, committed effects, recovery, independent verification and
rollback.

The [YAML contract](#224-scarlett-yaml-contract) records bounded structured branching and pure-calculation admission. For verified changes, pin the reviewed graph, prompts, manifest and input contents together; a recorded checkout revision alone does not establish the admitted bundle. The local journey must exercise bounded visits and retries, preflight, specification gates, review, freeze, implementation and verification.

#### Existing foundations versus missing integration

| Boundary | Existing source evidence | Remaining gap / limitation |
| --- | --- | --- |
| YAML admission | `scarlett-flow/src/yaml.rs`, `yaml/dag.rs`, `yaml/dag/choose.rs`, `yaml/dag/together.rs`; `yaml_dag`, `yaml_structured`, `yaml_choices` tests | `scarlett/v1` has dependency DAGs and structured lowering. Manual triggers are accepted; unsupported triggers are rejected. Do not recreate these features or infer support for arbitrary nested collections or actions from them. |
| Deterministic decisions | `scarlett-flow/src/engine/`, `replay.rs`, `limits.rs`; `yaml_verified_change` tests | Pure replay is not proof of live owner, worker, budget, API and UI integration. |
| Durable start and controls | `scarlett-runtime/src/flow/owner/api.rs`: `start_yaml`, `answer`, `answer_execution`, `recheck`, `decide`, `control`, `cancel_execution`; `owner/service.rs`, `store/` | These runtime APIs exist. Missing HTTP/UI reachability is not a missing engine primitive. Preserve definition checks and project/key scoping when exposing them. |
| Command-line execution | `scarlett-runtime/src/bin/scarlett-flow/commands.rs`: validate, shadow, compare, start, show, answer, cancel, serve, worker, service | `service` supervises a restricted local owner/worker pair. Installation and process restart are operator responsibilities. |
| Native HTTP/UI | `scarlett-server/src/api/http/api-builder-routes.rs` registers preview, pure-calculation start, list, inspect, diagram, answer and cancel; `scarlett-web/src/workflow_runs/native/` supplies authoring, preview, start approval and question confirmation | Existing eligible asks can be answered (P0.3); starting asks or general effects through the UI remains prohibited. Existing `/api/workflows` JSON execution is a different path, not an automatic YAML bridge. |
| Live execution demonstration | `scarlett-server/src/workflow_smoke.rs` starts owner and worker explicitly against a disposable database and model router; the UI-admission browser test drives the production `Owner::run` loop | The supported calculation path requires an explicitly provisioned database/owner and separately operated owner service. The UI does not install or launch it. The smoke command is not normal server startup or evidence of a general effectful service lifecycle. |
| Durable and browser tests | `scarlett-runtime/tests/durable_flow/`; `scarlett-server/tests/native_flow_reads/` | The coordinator reports 16 native integration tests and 20 selected durable tests passing (P0.1–P0.3). These are not full-suite or broad crash-recovery results. |
| Trusted verification | `scarlett-runtime/src/flow/steps/sandbox/verdict/`, worker judge options; `yaml_verified_change.rs`, `native_verified_slice.rs` | Recorded inputs exercise checked graph decisions, not a live verifier. Full independent-review/tree-binding/certification journey must be demonstrated through the admitted YAML and native service. A model's statement or process exit is not certification. |

Paths in this table are relative to `crates/` unless beginning with `scarlett-`
(which likewise denotes a crate under `crates/`). They identify source boundaries,
not instructions to modify every listed file.

#### P0: minimum usable end-to-end workflow

Complete these in order; reuse existing runtime primitives. Each acceptance test
must assert observable effects and durable records, not only HTTP status.

#### P0.1 — Authenticated admission from the normal user surface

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
`crates/scarlett-server/src/api/http/api-builder-routes/`.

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

**Latest execution evidence (coordinator-reported):** `native_flow_reads` with
`--include-ignored` using `target/native-answer-ui-2` passed **16 tests**.
`native_yaml_ui_lost_response_retries_same_request` exercises browser retry after
the start committed but its response was lost; this is a start-key test, not a
remote-effect acknowledgement test. `native_question_ui_answer_and_reconnect`
covers the separate question journey in P0.3. Focused runs also passed **7 web**
and **27 server** tests. Do not add these counts to earlier runs.

**Historical execution evidence (coordinator-reported):** the `native_flow_reads`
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

This earlier browser evidence covers the restricted calculation journey and
inspected UI. Separate real CLI process evidence is recorded in P0.2 below.
These checks do not establish automatic deployment, arbitrary effects, provider
billing or crash recovery of the full UI journey.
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

#### P0.2 — Owned execution service and recovery

**Opt-in local service.** Configure `DATABASE_URL` for a dedicated native
calculation database. Run `install` explicitly when provisioning or upgrading;
normal service startup never installs or migrates. For example:

```sh
scarlett-flow install
scarlett-flow service --owner calc-01 --machine node-01 --root /var/lib/scarlett/calculations --jobs 1
```

Use a dedicated absolute workspace directory and unique instance identities.
The service runs the existing owner and a local worker in one foreground process,
not alongside a second scheduler. The owner discovers running shards and claims
them through the normal lease/fence protocol. It can see **all projects** in the
database. Do not share it with effectful workloads or other worker capabilities.
Automatic step admission is limited to `noop` and `ask`; the worker only polls
`local_lease`, never sandbox, model, judge or publish queues. Ask waits are not
new web start permissions. `--jobs` limits worker concurrency to 1–16 (default 1).
The supervisor renews worker batches of 256 polls and heartbeat batches of 60
five-second intervals without exiting or increasing concurrency.

The 15-second startup preflight checks installed tables, all 64 accepting engine
slots, workspace initialization and heartbeat, database notification listening,
a discovery read and one real local worker poll. That poll can complete existing
work. The stdout JSON line with `ready: true` reports successful preflight, not a
first owner sweep, lease ownership or continuous health. SIGTERM/SIGINT stops
intake and allows five seconds for active ticks and owner lease release. A clean
signal stop reports `{"stopped":true}`. Child failure or drain timeout exits
nonzero. An **external operator or process manager** must monitor and restart
the process against the same database; unfinished claims may await lease expiry.
The standalone owner-only `scarlett-flow serve` remains available. The web app
neither launches nor restarts either process. Its UI admission test drives
`Owner::run` directly, not the CLI supervisor.

**Current selected durable evidence (coordinator-reported):** **20 tests passed**,
including all four CLI cases described below. The four CLI cases were rerun
successfully after the service batch-supervision refactor. This is not a run of
every ignored database test.

**Historical standalone CLI run (coordinator-reported):**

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

**Additional CLI recovery coverage** (`durable_flow`, ignored database tests):
`cli_service::service_rejects_uninstalled_database_without_readiness` and
`cli_service::service_recovers_noop_with_worker_and_owner_then_stops_on_term`
cover refusal before readiness and recovery of a deliberately expired local noop
through the supervised process, followed by TERM. Separately,
`cli_structured::restart::native_service_restart_recovers_committed_work` kills
an owner-only `serve` process after a committed noop and pending ask, waits for
real lease expiry, verifies a higher fence and accepted answer, then restarts
again to check stable replay, start identity and duplicate-answer rejection.
That crash cut is not a SIGKILL test of the combined service or a remote effect.

**Remaining acceptance:** `native_supervised_owner_executes_admitted_yaml`,
`native_lost_ack_does_not_duplicate_accepted_effect`,
`native_stale_worker_cannot_settle_after_takeover`.

Run and extend `owner_recovery.rs`, `crash_every_record.rs`, `timeout_race.rs`
under `scarlett-runtime/tests/durable_flow/`. Record crash cuts before dispatch,
after dispatch/before acknowledgement, after commit and before projection. Assert
budget and receipt counts as well as terminal values. Service/storage failure
must not be reported as successful verification or a business rejection.

#### P0.3 — Operator continuation, cancellation and observability

**Implemented: answer an existing eligible question.** Inspection projects
safe pending `ask` questions; it does not grant permission to start waits via
P0.1. The UI presents the question and requires review and confirmation. A
queued answer is not a committed owner result. The operator must still run an
owner to consume the inbox and advance the execution.

`POST /api/flow/{project}/runs/{run}/answer` authenticates the request and checks
organization/project access. Use a run UUID, no query parameters, and a JSON
object with exactly these fields, for example:

```json
{"execution":0,"firing":2,"attempt":1,"value":"confirmed"}
```

`execution` and `attempt` are nonnegative signed 32-bit integers; `firing` is
an unsigned 32-bit integer. Use the execution and step identity from inspection,
not a guessed index. `value` must be a safe, nonblank string of at most 4,096
UTF-8 bytes before trimming; surrounding whitespace is preserved. The complete
wire body is limited to 25,600 bytes. Body read and enqueue each have a separate
10-second timeout. Invalid bodies receive 400. Enqueue timeout (503) can leave
an unknown outcome; inspect and retry the **same** answer rather than change it.

HTTP 202 `{"queued":true}` acknowledges the first durable enqueue or an identical
retry of an eligible answered step, not a second write. A conflicting answer or
ineligible step returns 409. `owner::answer_execution` checks the current
execution, latest attempt and wait eligibility; the stored encoded inbox body
must match for a retry, even after owner processing. Replay acknowledgement is
limited to retained run, step and inbox evidence and applicable cancellation
checks. The owner purge uses a 90-day finished-run age threshold, not perpetual
deduplication or guaranteed availability for that entire period. The standalone
CLI `answer` path has different duplicate reporting (P0.2).

In the reported native suite, `native_answer_survives_restart_and_duplicate_delivery`
checks HTTP server restart and duplicate delivery before and after owner
processing. Concurrent answers, wrong-project access, unsafe/oversize questions,
stale and cancelled steps are separate tests. Browser coverage checks confirmed
submission, refresh and reconnect against the committed result. The
[human-answer TLC evidence](../../../README.md#human-answers) records
532 distinct states for a bounded safety model, seven negative controls and a
reachability witness. It does **not** prove liveness, runtime correspondence,
SQL isolation, authorization or retention behavior.

**Remaining:** specify pause, arbitrary resume, restart and time travel separately.
A confirmed answer is not a general resume interface. Preserve read-only replay,
execution selection, project isolation and source-level branch labels; extend
reconnect checks across process failures. Proposed broader acceptance:
`native_replay_and_diagram_are_effect_free`,
`native_browser_reconnect_reports_committed_terminal_state`.

Retain existing `native_run_list_pages_filters_and_isolates`,
`native_cancel_queues_once_and_owner_reaches_terminal` and
`native_flow_browser_form_and_diagram` in the server's `native_flow_reads` tests.
These existing tests make list/cancel/diagram work a baseline, not a new backlog.

#### P0.4 — One verified repository change, not just arithmetic

**Recorded-input progress (coordinator-reported):** **7 cases passed** in
`crates/scarlett-flow/tests/native_verified_slice.rs` against
`crates/scarlett-flow/examples/verified-slice.yaml`, plus **3 existing cases**
in `yaml_verified_change.rs`. Recorded operator answers, reviewer identities,
candidate digests and projected judge receipts drive the checked graph. The
cases below include success, duplicate reviewer rejection, repair invalidation,
missing certification and exhaustion, plus commit/tree substitution and
incomplete or unordered gate receipts. They establish graph behavior on those
inputs, not reviewer independence, provenance, live verification, certification
of any repository change.

**Remaining:** pin the native acceptance fixtures and demonstrate a real authorized change
through typed Rust steps: preflight → specification gate/review/freeze → implement → verify → two
independent review branches → bounded repair → certification → report. Require
distinct reviewer identities against the same candidate tree, complete ordered
gate receipts and operator-owned verifier policy. A changed tree invalidates old
reviews. Missing/rejected/stale evidence cannot complete the run. Certification
does not authorize push or merge; publish is a separate approved effect.

**Recorded-input acceptance names:** `native_verified_slice_success_has_bound_receipts`,
`native_duplicate_reviewer_cannot_satisfy_join`,
`native_repair_invalidates_prior_tree_reviews`,
`native_missing_certification_never_completes`,
`native_verify_cannot_substitute_another_commit_or_tree`,
`native_incomplete_or_unordered_gate_receipts_stop_before_review`,
`native_retry_exhaustion_reports_without_publish`.

Keep `review_decides_after_a_failed_round_but_missing_review_fails` in
`yaml_verified_change.rs` and sandbox verdict tests. For a separately authorized
isolated live change, report elapsed time,
cost, interventions, candidate identity and verdict separately. Do not enable
paid providers or write to a remote repository merely to validate this plan.

#### P1: bounded, enumerated workflow acceptance

After the P0 journey works, version Scarlett’s acceptance fixtures and build a matrix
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

#### TigerStyle and verification acceptance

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
log or graph-only simulation is **not** a pass. Revalidate historical evidence for changed source before relying on it. Bounded models and shared guard proofs do not establish production replay, full turn correspondence or recovery liveness.

#### Release decision

Ready for an initial opt-in release means all P0 acceptances above have recorded
passing evidence on a fresh disposable setup; the original DAG/result/replay
baseline still passes; a real authorized verified change completes; and rollback
has been exercised. Pin existing runs to their admitted engine/definition. Stop
new admissions on recovery mismatch, unexplained effects or budget disagreement;
retain old readers and artifacts. Do not migrate journals by reinterpretation.

Broader acceptance remains a later, case-scoped judgment. This plan adds no permission
to deploy, spend money, publish, merge, or replace active workflow engines.

### 22.4 Scarlett YAML contract

#### Target and evidence boundary

Users author **Scarlett YAML only** (`version: scarlett/v1`), validate it before admission, run it through the native durable owner, inspect results and an accessible diagram, and recover without repeating accepted effects. YAML lowers to the existing checked graph; there must not be a second execution engine or an unchecked admission path. No `.vl` frontend is part of this target.

Reported evidence: Scarlett `e08ec4d5` plus subsequent working-tree changes. The implementation coordinator reports **1,031 passed, 0 failed, 1 ignored** for `scarlett-flow` after the structured-lowering refactor. The ignored test is not a pass. Structured `together` and ordered `choose` support the bounded subsets below; this pure-engine result does not certify mounted browser behavior, durable recovery, or Titania verification.

A collection's `at_once` setting is a concurrency ceiling, not a guarantee of simultaneous execution. Section 22.1 defines engine ownership; [the release plan](#223-native-workflow-release-plan) tracks workflow acceptance.

#### Current user-facing contract

[parallel.yaml](../../../crates/scarlett-flow/examples/parallel.yaml) is the concrete native starting point: a manual workflow calculates 20, forks into 40 and 2, joins them, and finishes with 42. In the implemented DAG profile:

- `steps` is an ordered list of unique IDs. Omitted `needs` means the previous step; `needs: []` creates an entry. Dependencies must name earlier steps.
- `set: {output: answer, value: "expression"}` and `finish: {result: answer}` lower to checked nodes. The finish result producer must be a dependency, and finish must be last.
- Expressions use native bindings such as `nodes.seed.output` and declared output references such as `$base`. Unknown output references are rejected; `$vars`, typed input declarations and arbitrary nested bodies are not admitted by changing only a version marker.
- Manual triggering is supported. Unknown keys, malformed expressions, duplicate YAML keys, unsupported triggers and invalid dependencies are errors, not ignored extensions.

The [loader](../../../crates/scarlett-flow/src/yaml.rs) also accepts an existing `nodes` graph form. That form exposes more IR features than `scarlett/v1` steps; its existence is not evidence that the structured source profile supports them. [DAG lowering](../../../crates/scarlett-flow/src/yaml/dag.rs), [node parsing](../../../crates/scarlett-flow/src/yaml/node.rs), and [serial lowering](../../../crates/scarlett-flow/src/yaml/serial.rs) are the relevant boundaries.

#### Structured syntax and limits

[structured.yaml](../../../crates/scarlett-flow/examples/structured.yaml) produces 42. A `together` step has `id`, optional `needs`, and `together: {branches: [...]}`. Each branch has a unique nonblank `label` (at most 128 bytes) and nonempty serial `steps`. Branches start at the fork; the following step defaults to depending on all branch tails. For example, with a preceding `set` output `base`:

```yaml
- id: split
  together:
    branches:
      - label: multiply
        steps:
          - id: double
            set: {output: product, value: '$base * 2'}
      - label: increment
        steps:
          - id: delta
            set: {output: offset, value: '2'}
- id: combine
  set: {output: answer, value: '$product + $offset'}
- id: done
  finish: {result: answer}
```

This fragment belongs under `steps`, not in a separate document. Branch steps cannot declare `needs`, `finish` or `on_error`; a nested `together` cannot declare `needs`. `together` and `choose` nest up to depth 2 when the document uses `choose`, and `together` alone nests to depth 2.

[branching.yaml](../../../crates/scarlett-flow/examples/branching.yaml) demonstrates the exact choice form: `choose.branches` is an ordered list of `{when: "expression", steps: [...]}`; `choose.otherwise` names the immediately following top-level fallback step. The first true predicate wins (the example returns 2 for score 15). A branch may end in `finish` or continue. `choose.otherwise` is either a step id (the immediately following step, which every continuing branch then joins) or `{steps: [...]}` (a branch of its own, joined by `<id>__join` with `join: any`). `choose` and `together` nest in each other up to depth 2; a third level is rejected with a source location. After a choose, a later step may reference a branch output only when every continuing path defines it (published through `<id>__<output>`, which takes the path that ran); otherwise loading fails with "output is not provided by every choose branch". `finish` is not allowed inside `together`. Branch-local names need not leak into another branch. agent API runs every true branch; Scarlett runs the first.

Unknown keys, invalid references and malformed structures retain source diagnostics rather than falling back to another parser. Expanded graphs remain bounded by 2,000 nodes and 10,000 edges; labels, expression bytes and strict YAML parsing have their own bounds. Diagnostics may identify the containing step for a lowered-graph error rather than an exact expression token. The web calculation limits below are intentionally much smaller than the general checked IR limits.

#### Native UI preview and explicit calculation start

The native workflow UI accepts YAML for a preflight diagram without creating a run. Preview is not execution and has no recorded outcomes. Starting requires an explicit user action and approval; neither loading YAML nor previewing it starts work. The server authorizes the project and submits a durable run with an idempotent request ID. An operator must separately provision the native database/owner and run `scarlett-flow serve`; the UI does not launch the service or provision a worker automatically.

The UI start path is **pure calculation only**: at most **128 expanded nodes and 512 edges**, an explicit finish, default root scope, single-firing `noop` nodes and deterministic first-match routing. It rejects process/model calls, waits, workspace scopes, retries, loops/restarts, fanout, dynamic splicing and nonempty params/env defaults. It supplies an empty input context. Both source endpoints require JSON with a **1 MiB total request-body limit**, including JSON escaping and metadata—not a promise that a 1 MiB YAML string fits. See [calculation admission](../../../crates/scarlett-runtime/src/flow/owner/api/calculation.rs), [start handler](../../../crates/scarlett-server/src/api/http/api-builder-routes/native_flow/start.rs), and [request limits](../../../crates/scarlett-server/src/api/http/api-builder-routes/native_flow/common.rs). General runtime capabilities are not automatically exposed through this UI.

#### Step policies and failure behaviour (structured `steps`)

A leaf step that runs an action (`run`, or a `step` other than `noop`) accepts:

- `retry: {attempts, delay|initial, factor, max, ...}`: the node retry of the graph form, with `attempts` capped at 100. The engine never retries `uncertain`, `worker_lost` or `workspace_lost` failures.
- `timeout: <duration>`: lowered to `budget.timeout`; the runtime enforces it per attempt and a timeout reports `timed_out`.
- `on_error: [steps]`: 1 to 64 handler steps run when the step fails or times out after its retries. The first handler receives `{status, output, class, kv, original}` of the failed attempt as `input` (for example `$input.status`, `$input.output.code`). Handlers cannot declare `needs`, `on_error`, `finish`, `ask`, `together`, `choose`, `for_each`, `splice`, `retry` or `timeout`.

`retry`, `timeout` and `on_error` are rejected with a message naming the rule on every step that is not a `run` or engine step (`set`, `ask`, `finish`, `noop` and bare steps), and `timeout` with an explicit `budget`. `retry`, `timeout` and `on_error` in a workflow that uses `choose` are rejected at load with the step's line; generated fork and join nodes take no policies.

Steps that follow an action step run only when it succeeded (`success`, `partial_success`) or was skipped by `if`; a skipped step never stops the steps after it. A failed action step with no handler therefore stops its dependants, unless the author set `tolerates_failure: true` on it without `on_error`, which lets the next step run as if it had succeeded; the run ends Failed, including when a `finish` step exists (it never ran). A step with `on_error` tolerates its own failure: after the handlers succeed, execution rejoins the following step (default sequence only, with `join: any`) and the run can end Success. A failed handler fails the run. Outputs bound inside a handler are not visible to later steps and are rejected at load time. A `for_each`, `repeat` or `reduce` directly after an `on_error` step runs whether the step failed or succeeded. An explicit `needs` on the following step does not rejoin the handler. In workflows that use `choose`, a `set` whose expression can fail at run time stops the steps after it, like everywhere else.

Failure routing: a step whose outcome can fail at run time (`run`, any engine step, or a `set` whose expression is not a pure literal) passes control to its successors only when it succeeded, so a failed `set` stops the steps after it. Literal `set` steps and generated fork and join nodes keep unconditional edges. A run stored before this lowering keeps resuming on its stored graph. A child start pinned by name or digest uses its stored graph after checking its digest and input, so an idempotent retry does not recompile it. [yaml_failures](../../../crates/scarlett-flow/tests/yaml_failures.rs) covers division by zero, a missing field and a wrong type, with and without `finish`, at top level and inside `together`.

A serial node-form `for_each` with `tolerates_failure: true` appends `{status, output}` for a failed, timed-out, skipped or cancelled item and continues; successful items and items skipped by `if` retain their ordinary output shape. Without tolerance, a worker-reported skipped or cancelled item fails the run instead of silently stopping the loop. An `if` skip still advances and publishes its ordinary null output. Structured `for_each` instead publishes null for a tolerated failure.

The graph `nodes` form is unchanged: an action node that fails still runs its `next` node, and with a `finish` node the run ends Success.

Expressions that read `nodes.<name>.output|status|generation|attempts` or `nodes['<name>']...` for a name that is not a node are rejected at load time with the node's line (`UnknownNodeReference`). Dynamic `nodes[expression]` and a bare `nodes` are accepted. A copy name `base#n` is accepted only when `base` is a fan-out node, otherwise it is an unknown reference. The check applies to YAML loading only.

#### Coverage and gap matrix

| Workflow capability | Native evidence | Status and acceptance still needed |
| --- | --- | --- |
| Strict YAML → checked numeric graph | `yaml::load` → `check_yaml`; [yaml_guards](../../../crates/scarlett-flow/tests/yaml_guards.rs), [yaml_locations](../../../crates/scarlett-flow/tests/yaml_locations.rs), [yaml_limits](../../../crates/scarlett-flow/tests/yaml_limits.rs) | Implemented foundation. Extend source-location and expansion-limit checks for every structured construct. |
| Manual, set, finish | [yaml_dag](../../../crates/scarlett-flow/tests/yaml_dag.rs): `dependency_edges_form_a_diamond`, `parallel_yaml_executes_and_replays`, `rejects_ambiguous_or_invalid_dependencies` | Implemented DAG slice. Execution test asserts result 42 and replay snapshot equality; it is not a durable worker test. |
| Independent branches and join | Existing DAG fork/join and [yaml_workflows](../../../crates/scarlett-flow/tests/yaml_workflows.rs) routing-group tests | Supported serial-branch `together` subset; [yaml_structured](../../../crates/scarlett-flow/tests/yaml_structured.rs) covers lowering, execution and replay. Nested bodies/handlers remain unsupported. Durable failure/cancellation evidence and general structured concurrency remain separate obligations. |
| First matching conditional branch | Node-form `select`, structured choice lowering and [yaml_choices](../../../crates/scarlett-flow/tests/yaml_choices.rs) | Supported first-match terminal-branch subset with explicit following-step fallback. Tests cover the supported selection/replay contract; nested choices and nonterminal join continuation are not supported. Existing tiered/weighted routes are not automatically equivalent. |
| Bounded `for_each`, `repeat`, `collect`, `reduce` | Node-form fanout and serial `for_each`; structured `for_each`, `repeat` and `reduce` steps in the `scarlett/v1` steps profile; [yaml_iteration](../../../crates/scarlett-flow/tests/yaml_iteration.rs), [yaml_serial](../../../crates/scarlett-flow/tests/yaml_serial.rs), [fanout_patterns](../../../crates/scarlett-flow/tests/fanout_patterns.rs) | Structured steps covered. `for_each`: `items`, `max_items` (1-500), `concurrency` (1-500), `output`, and `value` or `step` with `config`; optional `when` (false skips the item, published as null) and `tolerate_failures` (a failed item is published as null instead of failing the run). Results are in item order; empty input publishes `[]`. `reduce`: `items`, `max_items`, `initial`, `value`, `output`, bindings `acc`, `item`, `index`. `repeat`: `initial`, `value`, exactly one of `until` or `while`, `max_iterations` (1-1000), `output`; reaching the limit fails the run. A literal list over its limit is rejected at load. A `repeat` or `reduce` step cannot be one of several `needs` (its token carries the last loop generation); loops cannot nest. `collect` and per-item paging limits are not done. |
| Action calls, ask/wait, retries and error handlers | [question.yaml](../../../crates/scarlett-flow/examples/question.yaml) and [yaml_questions](../../../crates/scarlett-flow/tests/yaml_questions.rs) cover structured `ask` lowering, answer replay and rejection boundaries. See also [yaml_workflows](../../../crates/scarlett-flow/tests/yaml_workflows.rs) and [durable_flow](../../../crates/scarlett-runtime/tests/durable_flow/main.rs). | Standalone `ask: {question: 'Which release should ship?', output: selected}` accepts a nonblank literal of 1–4096 UTF-8 bytes without controls or templates. Only dependent steps can read the answer. No web start for `ask`; `choose` remains unchanged (only `set` and terminal `finish` actions). General action bindings, `wait`, `try_again` and full suspension/resumption support remain outside this subset. |
| Typed inputs/vars/secrets, triggers and output mapping | Native params/env, expression and secret handling; [secret_expression](../../../crates/scarlett-flow/tests/secret_expression.rs) | Typed declarations need their own acceptance contract; do not silently accept webhook/schedule/event triggers or claim support for typed declarations. |
| Durable start, owner takeover, timers, recovery and cancellation | [owner_recovery](../../../crates/scarlett-runtime/tests/durable_flow/owner_recovery.rs), [crash_every_record](../../../crates/scarlett-runtime/tests/durable_flow/crash_every_record.rs), [timeout_race](../../../crates/scarlett-runtime/tests/durable_flow/timeout_race.rs) | Existing durable machinery. Each new YAML construct needs accepted-history replay, crash-cut, cancellation and duplicate-result tests through that owner. Unrun database tests are not evidence of passes. |
| Validation, comparison and graph inspection | Native [CLI](../../../crates/scarlett-runtime/src/bin/scarlett-flow/commands.rs) provides `validate`, `shadow`, `compare`, `start`, `show` | Static verification profiles, semantic diff exit codes and portable compiled artifacts still need defined commands, artifact identities and acceptance evidence. |
| Visual inspection without a second graph language | [visualization](../../../crates/scarlett-runtime/src/flow/owner/visualization.rs), [native HTTP read tests](../../../crates/scarlett-server/tests/native_flow_reads.rs) | Native HTML/SVG exists: edges, keyboard links, expandable outcomes, escaping and malformed-report rejection. Require source-level branch/group labels and selected/skipped states for new lowering, authenticated run access and actual browser evidence; synthetic nodes must not obscure author intent. |
| Trusted verification of a proposed code change | [yaml_verified_change](../../../crates/scarlett-flow/tests/yaml_verified_change.rs), [judge receipt tests](../../../crates/scarlett-runtime/src/flow/steps/sandbox/verdict/tests.rs), CLI worker judge options | Titania integration exists separately from YAML acceptance. A successful process exit cannot approve a change. Require complete ordered passing receipts tied to the candidate and operator-owned tools/base; compilation or unit tests alone do not certify a change. |

#### Runnable acceptance commands

Run from the Scarlett root. In addition to the pure-engine result above, the coordinator reports **9/9 passing `native_flow_reads` tests with `--include-ignored`**, including three Chromium journeys and explicit production `Owner::run` execution yielding 42. The reported focused suites also passed **45 owner tests, 5 native web tests and 23 native server tests**. These observations cover the tested subset, not the complete language contract or a Titania certificate. CDP screenshots were retained under `target/qa-native-final-shots/`.

The commands below reproduce the relevant checks; unlisted capabilities are not certified by these counts. The first group needs the repository Rust toolchain and dependencies, but no live provider or database:

```sh
cargo test --locked -p scarlett-flow --test yaml_dag --test yaml_guards --test yaml_locations --test yaml_limits
cargo test --locked -p scarlett-flow --test yaml_workflows --test yaml_serial --test yaml_verified_change
cargo run --locked -p scarlett-runtime --bin scarlett-flow -- validate --yaml crates/scarlett-flow/examples/parallel.yaml
cargo test --locked -p scarlett-runtime --lib flow::owner::visualization::tests
cargo test --locked -p scarlett-runtime --lib flow::steps::sandbox::verdict::tests
```

The supported-subset examples are [structured.yaml](../../../crates/scarlett-flow/examples/structured.yaml) and [branching.yaml](../../../crates/scarlett-flow/examples/branching.yaml). Reproduce the subset and full pure-engine checks with:

```sh
cargo test --locked -p scarlett-flow --test yaml_structured --test yaml_choices
cargo run --locked -p scarlett-runtime --bin scarlett-flow -- validate --yaml crates/scarlett-flow/examples/structured.yaml
cargo run --locked -p scarlett-runtime --bin scarlett-flow -- validate --yaml crates/scarlett-flow/examples/branching.yaml
cargo test --locked -p scarlett-flow
```

Mounted browser checks require a generated Dioxus UI distribution, `chromedriver`, sandboxed Chrome and PostgreSQL tools. Package a fresh UI distribution using the Rust packaging tool (replace `<fresh-dist>` with a fresh directory name):

```sh
RUSTUP_TOOLCHAIN=stable CARGO_NET_OFFLINE=true cargo run --offline --locked --manifest-path tools/package/Cargo.toml --bin build-web -- --repo-root "$PWD" "$PWD/target/<fresh-dist>"
```

Set `SCARLETT_DIOXUS_UI_DIST` to that absolute generated distribution directory. Screenshot retention is opt-in: pre-create a directory under this checkout's `target/` and set `SCARLETT_NATIVE_QA_SHOTS` to its absolute path. The reported run used `target/qa-native-final-shots/`; the harness captures screenshots through CDP. With those environment variables provisioned, reproduce the complete HTTP/browser suite or select either structured journey:

```sh
LAB_PORT=54502 SCARLETT_TEST_DISPOSABLE_DB=yes SCARLETT_PG_TEST_URL=<disposable-url> cargo test --locked -p scarlett-server --test native_flow_reads browser -- --include-ignored --nocapture
cargo test --locked -p scarlett-server --test native_flow_reads browser::structured::structured_yaml_owner_http_ui_and_svg_replay -- --exact --ignored --nocapture
cargo test --locked -p scarlett-server --test native_flow_reads browser::structured::start::native_yaml_ui_admission_and_production_owner -- --exact --ignored --nocapture
```

The two exact filters target the committed structured-run inspector and the explicit UI-admission/production-owner journey respectively. The latter is mounted through `browser::structured::start`. Confirm both names appear in `--list` before running: an exact filter with zero tests is not acceptance. The reported 9/9 result applies to the completed run above, not automatically to subsequent revisions.

Durable acceptance additionally requires a disposable PostgreSQL test database configured by `SCARLETT_PG_WORKFLOW_TEST_URL` and any module-specific prerequisites. Resolve credentials through the environment, never paste them into evidence. Inspect the selected tests' guards before running:

```sh
cargo test --locked -p scarlett-runtime --test durable_flow -- --list
cargo test --locked -p scarlett-runtime --test durable_flow -- --ignored
cargo test --locked -p scarlett-server --test native_flow_reads -- --list
```

A list command is inventory only. An ignored or environment-skipped test is not acceptance. HTTP/browser checks need their server/UI prerequisites and a recorded execution, not merely string assertions on generated HTML. Titania live acceptance also needs operator-provisioned `--judge`, `--judge-tools`, and full `--judge-base`; the workflow cannot choose or waive these. Record tool/version, exact revision, command, test count, exit status, and receipt/report artifact without secrets.

#### Acceptance sequence

1. **Keep the baseline green.** Preserve existing DAG and node-form callers, strict diagnostics, checked admission and replay. Retain the 42-result example as a small independent regression.
2. **Preserve and extend the supported structured slice.** Keep `yaml_structured` and `yaml_choices` execution/replay and rejection tests green. Add broader nested semantics only with an explicit contract, bounded lowering, source diagnostics and failure/cancellation coverage; the current subset does not support arbitrary YAML nesting.
3. **Make the slice observable and durable.** Exercise the same YAML through native owner/worker execution, restart at recorded boundaries, inspect scoped results, and verify source-level diagram navigation and statuses. Obtain Titania receipts when the workflow changes code; routing evidence and code certification are different claims.
4. **Close the remaining YAML rows incrementally.** Specify inputs/bindings, action/suspension, handlers/retries, bounded collections and triggers as independently testable contracts. For each, write representative Scarlett YAML fixtures, state their semantic limits, and verify terminal values, selected paths, errors and recovery—not implementation names or storage format.
5. **Declare acceptance only for enumerated cases.** Every matrix row must name admitted and rejected examples, expected observations, commands, actual results and known deviations. Include lifecycle/operator tools and visual inspection, not just parsing. The experimental compact language remains outside scope; unsupported YAML must continue to fail explicitly.

## 23. Anti-patterns and dysfunction checklist

Check this list at every weekly review. Each item is a dysfunction the book names, paired with how it would show up in Scarlett and how to detect it.

| Dysfunction | How it shows up in Scarlett | Detect it by |
| --- | --- | --- |
| Vanity metrics | Celebrating merged PRs or lines of code | The scoreboard has no outcome column, or nobody reads it |
| Local optimization | Lanes tuned for merge count while key results stay flat | Velocity rising, outcome change per bead falling |
| Disconnected inputs | Beads with no objective link | Share of beads missing `kr_id` above 0% |
| Strategy drift | Work slowly drifting off the goals | Planned share falling month over month |
| Disconnected Outcome Loop | Key results measured only per product, not per goal | Bet verdicts mostly *inconclusive* |
| Order taker | Planner copies backlog items without hypotheses | Beads with empty or boilerplate hypotheses |
| Feature factory | Mix is all features | Flow Distribution feature share above domain target + 15 points |
| Tech-debt death spiral | Velocity falling as feature load rises | Velocity trend down for 3 cycles while feature share rises |
| Fixed debt allocation | Same debt percentage everywhere | Domain presets identical |
| AI deployed in a waterfall | Fast lanes, slow monthly planning | Most waiting is at the plan or contract station |
| Overplanning | More dispatched than history supports | Flow load above limit; velocity below plan |
| Separate cadences | Extra rituals added on top | More than one weekly review |
| Conflicting priorities | Two goals competing for the same files | Merge conflicts concentrated between two goals |
| Ambiguous ownership | A goal with no clear owner, or more than one | Owner field empty or shared |
| Too many objectives | More objectives than capacity | Objective count above capacity, or more than 5 per product |
| Paperclip runaway | An agent escalates to expensive tiers to hit a key result | Smart-tier spend per outcome point rising; budget alerts |
| Test tampering (ours) | Cheap model weakens tests to pass | Contract hash mismatch; reviewer flag |
| Goodhart (all metrics) | Gaming the target metric | Improvement metric moves while its counterweight gets worse |
| Reviewer overload | Luna queue grows without bound | Review wait above 40% of flow time |
| Blaming output first | Adding lanes when the constraint is elsewhere | Constraint report says review or merge, yet lanes are being added |
| Teaching to the test | Code fits the visible tests, not the spec | Holdout disagreement rate rising |
| Self-grading | An agent edits its own tests, gate or goals | Protected-path refusals; gate hash mismatch |
| Silent decisions | The AI settles what the spec left open, and nobody sees it | Decisions discovered after merge above 0 |
| Frozen scaffolding | Prompts, tiers and stations nobody has re-tested | No removal experiment since the last model change |
| Chasing noise | Routing or prompts changed after one bad day | Factory changes made on signals inside the control limits |
| Correlated checkers | Reviewer and implementer share a model family | Defects slipping past two layers at once |

## 24. Glossary

| Term | Meaning in this doc |
| --- | --- |
| Outcome Management | Kersten's practice of steering by outcomes through closed feedback loops, with humans owning intent and budgets |
| Outcome Loop | Inputs (strategy, budget) to outputs (activities, artifacts) to outcomes (customer, employee), fed back into inputs |
| Planning loop | The part of the Outcome Loop that turns inputs into objectives and a roadmap |
| Delivery loop | The part that turns roadmap items into shipped artifacts |
| Feedback | The step that measures outcomes and traces them back to inputs |
| Outcome Tree | A hierarchy of Outcome Loops; inputs go down, outcomes come up |
| Value stream | A long-lived unit that delivers outcomes; in Scarlett, a product or goal node |
| Objective / key result | A goal, and a number that measures progress toward it as an improvement target |
| KPI | Any tracked metric, whether or not something is aiming at it |
| Outcome Roadmap | A sequence of items, each linked to an objective, with a hypothesis |
| Hypothesis | The stated bet for how an item will move its key result |
| Flow Item | One of four work types: feature, defect, risk, debt (Scarlett adds improvement) |
| Flow Distribution | The share of each Flow Item type in the work |
| Plan Distribution | The share of planned, unplanned, canceled and aged work |
| Flow time / velocity / load / efficiency | Time through the stream / items per period / items in progress / active time ÷ total time |
| Improvement objective | An objective whose key results are loop metrics, not customer metrics |
| Counterweight | A metric that must not get worse while an improvement metric is pushed |
| Constraint | The single slowest point that limits the whole system |
| Unified cadence | One nested yearly, quarterly, monthly, weekly rhythm with no parallel rituals |
| Outcome domain | Core, platform, incubation or transformation, each with its own loop settings |
| Autonomous value stream | A stream agents run end to end, still owned and budgeted by a human |
| Bead | One small unit of work in Scarlett, tracked in the coordination checkout |
| Lane | A Factory project pinned to one model, used as a tier's worker pool |
| Contract | Locked acceptance tests, types and invariants a bead must satisfy |
| Gate | The ordered machine checks: compile, lint, contract tests, `moon ci` |
| Bet verdict | Confirmed, partial, refuted or inconclusive, from the post-merge outcome check |
| Escalation ladder | Cheap tries, then mid-tier triage, then smart tier, each spending from the budget |
| Variant mode | Several sibling beads for one goal on different approaches; the best one merges |
| Needs-owner | The state a goal enters when it needs Lewis's decision or more budget |
| Generator | Whatever turns a contract into a candidate: one model or a planner with many lanes. The replaceable part. |
| Holdout test | A test written from the spec that implementing agents never see; run only by the merger |
| Open decision | Something the spec leaves undecided, listed on the contract as harmless or consequential |
| Protected core | Goals, budgets, gate configuration, holdout tests, event log and merge rules; agents cannot change it |
| Near miss | A defect caught by an expensive check before merge, logged as a process failure as well as a save |
| Evidence level | The strongest proof a clause has: tested, property-tested, fuzzed, model-checked or proven |
| Scaffolding | Any setting or station that exists to cover a current model's weakness; kept in factory.yaml and built to be deleted |
| Replay suite | Past beads with their contracts and holdout tests, used to compare factory configurations |

## 25. Decisions for Lewis

Lewis accepted the original defaults on 2026-12-23. The 2026-12-27 decisions below clarify autonomy, engine selection and cost. These are design decisions, not a record of which features are running.

- [x] **Tier map.** Which models are cheap, mid and smart? *Default:* local GPU lane models are cheap, Luna is mid, Sol or Astro is smart.
- [x] **First objective.** AWS Inventory cards reach a verified publish without manual help. *Key result:* the share of started cards that do. A run with no recorded end counts as a failure. The correctness, performance and code-economy goals follow once this one is measured.
- [x] **Starting budgets.** Daily GPU-hours, mid calls and smart calls per product? *Default:* the example figures in Section 12, adjusted after week 1.
- [x] **Improvement share.** Permanently reserve 15–20% of available capacity (Section 42).
- [x] **Escalation tries (K).** *Default:* 3 cheap tries before mid-tier triage.
- [x] **Bead size limit.** *Default:* about 300 changed lines or one module.
- [x] **Stop-the-line scope.** All lanes, or only lanes touching the affected area? *Default:* affected area only.
- [x] **Variant mode.** Allowed outside incubation? *Default:* only for goals marked uncertain.
- [x] **Your feedback as a key result.** Should Lewis's quality judgments count as a key result type? *Default:* yes, reviewed weekly, never blocking.
- [x] **Review time.** When should the daily and weekly reviews happen? *Default:* daily report at 8:00 local; weekly review on Mondays.

* [x] **Git library.** `gix`. The `git` program is allowed only for pushes that `gix` cannot do. JJ is not used inside Scarlett.
* [x] **Holdout author.** Which model writes the holdout tests? *Default:* a smart-tier model from a different family than the implementer, given only the spec.
* [x] **Protected paths.** Where does the core live? *Default:* its own repository, outside the agents' sandbox root.
* [x] **Exploring share.** *Default:* 5% of beads routed to a cheaper or newer configuration.

- [x] **Who builds the Rust factory.** Scarlett develops its own improvements under the incumbent's controls. Retire a superseded implementation only after a verified cutover and an agreed rollback window.
- [x] **Web UI.** Retain the native Dioxus interface, central chat and interactive run inspection alongside reports and the CLI (Sections 27 and 43).

* [x] **Sandbox backend.** *Default:* `hakoniwa` first, libkrun microVM second, behind one trait.
* [x] **Durable execution (updated 2026-12-27).** Use Scarlett’s native Rust engine first. This supersedes the service-first spike. Qualify any alternative against Section 19’s contract before considering a cutover.
* [x] **Autonomy.** Once Lewis accepts intent, constraints and budget, Scarlett may redesign, implement, test, repair and integrate products within delegated release policy. It may develop improvements to itself, but the incumbent controls evaluation and Lewis approves promotion of Scarlett changes. No worker may grant itself authority.
* [x] **Cost.** Use the least expensive eligible method that delivers independently accepted work. This applies before distributed scheduling, not just after it.

## 26. Two independent engineering objectives

Scarlett is Lewis's personal software factory. Preserve useful workflows. Improve them when evidence shows a better way. One person owns intent, budgets and release policy across products. The factory is responsible for carrying that intent through to measured outcomes.

**What would a hundred agents working together accomplish that a hundred independent coding agents could not?** Each investigation, counterexample and verified change should reduce the work remaining for other agents. The test is whether the factory delivers more of what Lewis asked for, not whether it keeps more agents busy.

| Objective | Measure | Decision |
| --- | --- | --- |
| Economic efficiency | Independently accepted outcome units per dollar of total attributable compute, relative to a frozen conventional coding-agent baseline | Pursue **100×** at equivalent workload and quality. |
| Absolute throughput | Independently verified, integrated changes per wall-clock hour on a fixed workload mix | Maximize sustained delivery independently of unit cost. Establish the numerical target after measuring the baseline. |

Report both on every trial, but never combine them into one score. A cheaper factory can be slower; a faster one can be more expensive. Throughput trials may use more resources within a separately authorized ceiling. Neither objective permits weaker checks, unbounded spend or counting partial solutions as accepted. Section 45 defines the comparison.

## 27. Human intent, voice and Clarity

One persistent conversation is Lewis's entry point across factories. It should answer three questions without requiring a tour of the boards: **What changed? What is blocked? What do you need from me?** Every factual update links to a work item, decision, run or measurement. Cross-project visibility does not grant a worker cross-project access.

Clarity conducts a resumable interview by voice or text. Challenge ambiguous goals, ask for counterexamples, surface conflicting requirements and read back consequential choices. A transcription mistake must be correctable before it becomes an instruction. Keep private interview material out of worker prompts unless it is needed and authorized.

The handoff is a validated specification, executable key results, unresolved decisions and a dependency graph of Beads. Link each bead to a clause and its acceptance check. Replaying the same interview must not create duplicate work. Routine delivery can continue unattended within factory policy; changes to intent, authority or budget return to Lewis.

Before accepting a specification, ask what must never happen, what failure looks like, which workloads matter, what the hardware and spending limits are, and what evidence would convince Lewis the product works. Walk through at least one conflicting requirement or failure scenario where one exists. Read back the tradeoff and record the decision. Block only the work affected by unresolved choices. Once agreed, do not ask Lewis to make routine implementation decisions.

## 28. Collective machine intelligence

Use an asynchronous shared record of engineering findings. Research, implementation, verification and performance agents contribute observations, hypotheses, counterexamples and candidate solutions. A coordinator assigns ownership and resolves dependencies; it need not relay every exchange through another model.

Every claim carries its source, revision, scope, supporting evidence, assumptions, cost and invalidation conditions. Distinguish an observation from a hypothesis, a verified result from a vote, and a stale result from a refutation. A hundred models agreeing does not discharge one proof obligation.

When a counterexample arrives, identify affected claims, plans, edits and checks. Pause only work that depends on the invalidated assumption, notify its owners and preserve the historical explanation. Test this by retracting a shared premise while work is in flight: dependent work must not publish on stale evidence, and unrelated work must continue.

## 29. The engineering intelligence graph

**Decision: maintain one logical, versioned graph across Lewis's repositories**, starting with Scarlett, Clarity, Billion Token Router and AWS Inventory Rust. Represent cross-repository contracts explicitly. A vendored router snapshot and the source branch from which it was taken are related but not interchangeable.

Use typed relationships with validity intervals. A single verification result can relate a requirement, source tree, compiler, dependency snapshot, policy, test and execution environment. This is a hyperedge: changing any required input can change the applicability of the result. Preserve the old result for historical queries.

Start by answering “what depends on this?” and “why do we believe this?” Compare ordinary indexed relations and compact Rust adjacency lists with incremental Datalog, differential dataflow or sparse graph computation. Require the incremental answer to match a clean reconstruction after edits, renames, branch divergence and dependency changes. Filter by authorization before retrieval, including derived summaries.

## 30. The software search superengine

Search should deliver an engineering decision package, not a pile of matching files. Combine literal and structural search, incremental syntax trees, resolved symbols, ranked text, vector similarity, dependency traversal, type signatures, dataflow, execution traces, change history and proof-backed equivalence where available. Each result must explain its relevance and identify its source.

For “change retry behavior without double billing or duplicate publication,” trace the retry transition to charge reservation, settlement, external writes and restart recovery. Return the relevant callers, effect boundaries, invariants, counterexamples, tests and unresolved edges. Mark dynamic or unresolved calls as unknown rather than claiming complete coverage.

Compare the package with ordinary text search on held-out changes. Measure missed critical dependencies, irrelevant tokens, time to the first useful edit and independent acceptance. Also compare improving retrieval with upgrading the model while holding the rest of the system fixed.

## 31. Information theory and context economics

Select the next investigation by expected reduction in decision-relevant uncertainty per unit of cost. Rank optional actions such as reading a caller, running a focused test, consulting an incident or asking a second model. Convert time, inference and compute into comparable units using explicit weights. Record prediction error; use a simple deterministic order when estimates are unreliable.

Keep compatible role and policy prefixes stable. Add the active contract, narrow source ranges, outstanding decisions, working diff and paired tool observations. Store long evidence once and pass a bounded excerpt plus an authorized reference. Checkpoint at complete exchanges so a resumed agent never sees an answer detached from its tool call.

Stop retrieving when the next optional investigation is unlikely to change the decision. Never skip mandatory evidence because a predictor assigns it low value. Track missed evidence as well as tokens saved.

## 32. Incremental computation and invalidation

Do expensive work once for compatible inputs. Share immutable source snapshots, compiler images, dependency sources, parse results and eligible build results. Keep writable overlays, mutable build state and unpublished edits isolated. Coalesce identical in-flight computations without letting one canceled consumer cancel work still needed by another.

Each reusable result declares its inputs and the conditions under which it remains valid. Include relevant flags, environment, toolchain, policy, dependencies and trust scope. A digest identifies content; it does not authorize access or publication. Reusing a proof artifact never transfers a release decision to another candidate.

Continuously compare sampled incremental results with clean runs. A mismatch stops reuse for the affected class and preserves the smallest reproducing input. Measure net time saved after lookup, validation, invalidation and storage costs.

**Build feedback for coding agents.** Keep a warm, isolated workspace per compatible worker. Use the dependency graph to schedule the smallest decisive check after each edit, share immutable outputs across workers and cancel obsolete speculative work. Run independent checks concurrently within reserved capacity. A predicted test selection may change the order of checks, never the required set. Before certification, compare the candidate with a clean build under the pinned toolchain.

Evaluate early compiler diagnostics and targeted rollback inspired by [Trellis](https://arxiv.org/abs/2605.15238), and environment reuse inspired by [MEnvAgent](https://arxiv.org/abs/2601.22859). The former studied C/C++ and TypeScript; the latter measured environment construction. Neither establishes a Rust build speedup. Replay identical Rust edits with cold, warm and shared builds. Report setup time, median and p95 time to first useful diagnostic, time to passing tests, time to independent acceptance, wasted work and total cost. Adopt predictive compilation only if it beats simple reuse after misses and contention.

## 33. Mathematical software analysis

Use mathematics to answer concrete engineering questions. Graph cuts and spectral methods can suggest boundaries; abstract interpretation can bound effects; type constraints can rule out invalid candidates; queueing models can predict congestion. Explore equality saturation only where the permitted rewrites preserve the relevant semantics, including overflow and observable effects.

**Decision: Rust first.** Keep the production factory, scheduling, retrieval and analysis paths native Rust. Where a valuable method exists only in a Python research system, evaluate the method against a reference and build a native equivalent when justified. Do not make a research runtime a hidden production dependency. Specialized proof languages remain appropriate for their own artifacts.

Every proposed analysis names a simpler baseline, the decision it changes and a counterexample that would disqualify it. Approximate analyses can guide investigation; they cannot establish absence of a defect.

## 34. Formal specification authority and Lean 4

**Decision: Lean 4 is the intended eventual mathematical authority for critical behavioral contracts. TLA+ remains authoritative for v4 behavior today.** No authority moves through translation alone. Preserve TLA+ and TLC for temporal and distributed exploration even where a Lean contract is later adopted.

Start with one bounded protocol such as publication under a changing parent. Specify valid states, preconditions, transitions, resource bounds, failure outcomes and invariants. Relate the Lean model to the existing TLA+ actions and the observable Rust behavior. Include cancellation, restart, stale grants and repeated requests, not only the successful path.

Before transferring authority for any scope:

1. Map every affected requirement and property to its definitions, assumptions, executable checks and implementation evidence.
2. Establish the correspondence of states, allowed transitions and outcomes in both directions for the claimed scope. State fairness, liveness and abstraction limits explicitly. Matching finite traces alone does not establish general equivalence.
3. Resolve disagreements against the incumbent contract. Require negative controls that expose deliberately incorrect behavior and independent review of coverage, proof assumptions and trusted components.
4. Obtain Lewis's explicit approval of the versioned authority change. Keep uncovered properties under the existing authority and publish the boundary unambiguously.

Use Verus, Flux, Kani, Loom, Miri, property tests, fuzzing and deterministic simulation where their guarantees apply. Keep the evidence chain from clause to model to Rust to observed result. A theorem about a model is not by itself a proof of the deployed binary.

## 35. Verification-guided generation

Give the builder useful constraints before it spends a full generation on an invalid approach. Supply valid symbols, types, permitted effects, editable paths and visible proof obligations. Where inference supports it, investigate grammar-constrained generation. Otherwise return structured diagnostics between bounded edits.

Progress from the cheapest discriminating check to the required independent gates. Use minimized counterexamples to guide repairs without disclosing private holdouts. If the same tree produces the same diagnostic, change the investigation rather than buying the same answer again. Measure time to rejection, repairs per acceptance and defects that escape early checks.

**Every generated change gets a feedback loop.** This includes repairs, generated tests, workflow definitions and changes to Scarlett itself. A self-review can reject a candidate; it can never certify one.

1. **Specify before coding.** Freeze the intent, examples, counterexamples, architecture boundaries, resource limits and acceptance clauses. Define the TLA+ transitions, invariants, progress assumptions and failure cases for stateful behavior. Identify proof obligations and observable Rust counterparts before implementation. Require a machine-checkable contract for each component and a recorded, independently reviewed reason for any gap in formal coverage.
2. **Generate and self-review.** Retrieve the relevant contracts, callers, past failures and evidence through Section 30. The author compares the actual diff with each clause, identifies assumptions and omitted paths, and tries to falsify the change. Record findings against the tree under review. A repair starts a new review and invalidates affected evidence.
3. **Check the implementation.** Run focused compiler and unit checks first. Use Verus for deductive obligations, Flux for refinement constraints and Kani for bounded Rust behavior. Compare reachable model transitions with production Rust in the stated domain. Record trusted assumptions, tool versions, bounds and unexamined cases. A model check or bounded pass does not establish universal correctness.
4. **Challenge the result.** Run property-based tests, coverage-guided fuzzing and mutation testing. Include integration and end-to-end tests with real adapters, plus the Section 44 digital twin. Use Loom for relevant interleavings and Miri for applicable memory checks. Preserve minimized failures. A surviving relevant mutant requires a stronger test or independent evidence of equivalence.
5. **Repair or stop.** Classify each failure and return the smallest permitted diagnostic. Store new counterexamples with revision, scope and invalidation rules. Search those findings before retrying. Change strategy, escalate or stop when progress stalls, a contract is disputed or the budget runs out. Never relax a requirement to make a retry pass.
6. **Certify independently.** A separate reviewer challenges the evidence. The protected evaluator checks every required clause against the exact candidate, parent, policy and toolchain. Missing tools, empty required runs, stale evidence and unresolved failures block acceptance. Revalidate after integration. Only an authorized publisher may act on a valid verdict.

For the runtime itself, start with a stale completion arriving after reassignment. Specify why it cannot advance the workflow, charge twice or publish. Demonstrate the implementation rejects it, then deliberately remove the generation check in an isolated mutant and show that the corresponding gate fails. Keep that counterexample for every future engine.

## 36. Mathematical work partitioning

Partition by shared effects and dependencies, not directory names alone. Weight edges by observed edit conflicts, invalidation cost, repeated compilation, shared context and critical-path delay. Compare simple ownership rules with graph coloring, minimum cuts and hypergraph partitioning.

A proposed split must preserve one accountable owner per change and expose dependencies between changes. Repartition only if the expected benefit exceeds handoff and lost-context costs. Compare against the same backlog with identical resources; count rework, blocked time and integration failures, not just parallel starts.

## 37. Hierarchical scheduling and resource optimization

Use three decision timescales:

| Layer | Authority |
| --- | --- |
| Deterministic Rust scheduler | Admit eligible work, reserve budgets, enforce leases and generations, handle cancellation, completion and recovery. |
| Periodic optimizer | Propose placements using critical paths, heterogeneous worker costs, locality, conflicts and verifier capacity. |
| Research process | Compare scheduling policies on recorded workloads and estimate where each works. |

The scheduler checks proposals against current state. A stale plan, stalled optimizer or unavailable model must never block lease renewal, cancellation or accounting. Fall back to a deterministic eligible-work order with starvation protection. Agents waiting for a provider or approval do not hold scarce compiler or GPU slots.

Compare critical-path scheduling, HEFT, min-cost flow and constraint solving before adding learning. Measure end-to-end acceptance, queue tails, fairness and verifier backlog under overload and worker loss.

## 38. Distributed inference and shared model state

Retain Rig at the provider boundary and use Billion Token Router for eligible model selection. Scarlett owns permissions, task budgets, evidence and escalation. Distinguish an advertised deal from actual cost. Charge retries, rejected attempts, speculative branches and review to the same work-item ledger; keep unknown charges visible.

**Minimize cost per accepted outcome from day one.** First ask whether deterministic Rust, an existing proof or a cached compatible result can answer the question without inference. For the remaining work, filter by permissions, context, capability, reviewer independence, deadline and budget. Compare local small models, stronger local models, low-cost hosted inference and premium reasoning by observed success and total expected cost, including repair, queueing and verification. A cheap token rate is not a cheap outcome. Escalate on evidence, not by default.

Reserve the maximum authorized spend for an attempt before dispatch. Reconcile actual usage, release the unused reservation and retain an unresolved charge until accounted for. Never treat local electricity, cloud startup, idle rental, storage or data transfer as free. If no eligible route fits, pause the affected work rather than silently choosing a premium provider or weakening review.

Test prefix caching, continuous batching, speculative decoding and separate prefill and decode pools where the backend supports them. Reuse model state only across compatible model weights, tokenizer, template, prefix, cache format and authorization scope. External sellers receive only approved material. Never assume a hosted provider exposes reusable internal state.

For 100 requests sharing 50,000 input tokens, the naive input is five million tokens. Measure actual prefill avoided, cache memory, queue delay, generation time and accepted outcomes. Do not infer a hundredfold speedup or billing reduction from prefix identity.

## 39. High-performance communication and memory

**Decision: design for 100–800 Gbps interconnects without requiring them.** Eliminate unnecessary work first, then share immutable data, move computation near it, batch requests and finally optimize transport.

Keep control messages small: identity, generation, authorized reference, length, deadline and result. Transfer large snapshots, diagnostics and evidence separately. Compare ordinary local reads and network streams with shared memory, validated archived layouts, Arrow batches and, on suitable hardware, UCX, RDMA or direct GPU transfers.

At 100 Gbps, one decimal megabyte takes 80 microseconds of ideal serialization time. Measure actual end-to-end latency, copies, contention, CPU cost and useful throughput. A faster link earns adoption only when it improves the workload after authorization, validation and recovery costs.

**Measure the hardware limit before optimizing the Rust kernel.** For a fixed workload, measure sustainable CPU, memory, storage, network and GPU capacity on the actual host. Estimate each resource's ceiling by dividing capacity by demand per operation. The lowest applicable ceiling bounds throughput under those assumptions. Report the assumptions and compare with observed throughput. Do not compare an in-memory transition with a durably acknowledged workflow.

Measure cycles, instructions, cache misses, allocations and bytes copied per transition; track memory bandwidth, shard contention, journal flush latency, queue tails and worker utilization under load. Compare steady state, bursts and recovery. Try changes to layout, batching, locality or NUMA placement one at a time. Keep an optimization only when it improves the stated bottleneck without breaking latency, fairness, durability or correctness budgets.

## 40. Distributed runtime and heterogeneous compute

**The full functional workflow must remain usable on Lewis's workstation.** Local execution is a supported deployment, not a simulation of the cluster. Additional laptops, GPU hosts and specialized nodes expand capacity; they must not be needed for correctness.

Workers advertise capabilities and limits. Grant work against a pinned parent, generation and bounded resource reservation. Isolate mutable state, verify returned artifacts independently and retain a single publication authority per target. A machine that sleeps, disconnects or returns late cannot spend the same reservation twice or publish a superseded result.

**Build the distributed scheduler after the single-host workflow and recovery checks pass.** Start with local CPU and GPU workers, then other machines Lewis owns, then explicitly authorized low-cost cloud instances. Schedule compilation, proof checking, testing and inference independently. A worker advertises toolchains, CPU, RAM, VRAM, disk, locality, trust scope, availability and price. Reject infeasible placements before ranking eligible ones by expected cost and completion time.

For cloud work, include provisioning, transfer, interruption and teardown in the estimate. Enforce spending ceilings, expiry and automatic shutdown. A rental may receive only authorized inputs, never publication credentials or private evaluator data. On loss, reconcile effects and outstanding costs before redispatch. Compare against the workstation on identical workloads. Treat 100 and 400 agents as scale experiments, not established capacity or minimum hardware requirements.

## 41. Scientific experimentation and causal attribution

Register the claim, workload, incumbent, intervention, primary metric, quality guardrails, budget and stopping rule before a trial. Use paired workloads, randomized order where possible, repeated trials and separate cold and warm measurements. Record model identity, hardware, policy, cache state and unsuccessful runs.

For example, compare retrieval strategies and model tiers independently and together. This distinguishes a retrieval improvement from a stronger model or an interaction between the two. Keep a protected evaluation set separate from the workloads used for tuning. Report uncertainty and adverse results, including cases where the sample cannot resolve the question.

## 42. Recursive factory improvement

**Permanently reserve 15–20% of available capacity** for improving Scarlett. Set the share within that range at the monthly review. Account for the constrained resources separately: inference spend, GPU time, compiler time and independent verification. Budget ceilings and urgent recovery take precedence; record interruptions and restore the reservation rather than silently consuming it as routine delivery capacity.

**Compile recurring reasoning into deterministic software.** Find repeated model investigations, extract a narrow rule, transformation, test generator or proof procedure, and specify its domain. Compare the Rust implementation with trusted examples, counterexamples and held-out work. Outside its validated domain, return “unknown” and request investigation. Track avoided inference net of maintenance, execution and verification costs.

The incumbent controls the evaluator, private holdouts, release credentials and rollback. A candidate cannot change its own acceptance criteria. Run both versions on identical events with only the incumbent producing external effects. Require independent evidence and Lewis's approval before promoting changes to Scarlett itself. Record confirmed, partial, refuted and inconclusive results.

**Hill climbing.** Select one measured constraint and one proposed change to retrieval, routing, decomposition, compilation, verification scheduling or runtime code. Freeze the workload, cost ceiling, primary metric, guardrails and rollback rule before the trial. Tune on development cases, then compare the candidate and incumbent on unseen work. Reject regressions in required behavior, evidence quality or resource limits. Keep the incumbent on inconclusive results. Record losing experiments so other workers do not repeat them. Recheck promoted changes on live outcomes and roll back when a guardrail trips.

## 43. Interactive execution observatory

A board card opens a resizable side panel that expands to a full workspace. Show the goal, bead, attempt, model, elapsed time, cost and current blocker. Keep proposals, queued work, running processes, completed turns, verified candidates and integrated changes visibly distinct.

The activity timeline shows emitted assistant text and compact tool steps. Expand a step for permitted arguments, output, file changes, tests and evidence. Support following live activity, inspecting older attempts, answering questions, approving scoped actions, stopping and queuing a follow-up. Reconnect from a durable cursor without duplicating effects. Label replay and distinguish operator actions from agent actions.

Keep the trusted core's no-shell rule. A real interactive terminal requires a separately authorized sandbox service, not an unrestricted shell in the controller. Bind it to the workspace and operator, enforce expiry and record changes that invalidate an agent's assumptions. If that boundary is unavailable, show the terminal as unavailable rather than presenting a log as an interactive session.

## 44. Reliability, recovery and deterministic simulation

Model time, randomness, network delivery, worker outcomes and external acknowledgments as controllable inputs. Record enough to reproduce a failing schedule and reduce it to a regression case. Replay historical workloads against proposed schedulers without repeating external writes.

**The digital twin runs production decision code.** Substitute controllable clocks, storage, networks, providers and workers at the boundaries. An independent model predicts allowed decisions and effects. Compare the twin with a real isolated deployment on the same scenario, including a process kill between an external write and its acknowledgement. Check durable state, effect identities, charges and operator-visible results after restart. Save the build, workflow digest, seed, ordered inputs, fault schedule and smallest reproducer. Any divergence blocks the affected claim until explained and retested.

Exercise duplicated messages, expired leases, lost acknowledgments, stale Git parents, verifier outages, interrupted writes, exhausted budgets and machines disappearing mid-run. Check that no stale candidate publishes, no effect is charged twice, no unverified output gains authority and recoverable work eventually resumes under stated progress assumptions.

Simulation complements real PostgreSQL, Git, compiler, provider and browser trials. Label evidence by mode. Never substitute a replay for a failed live case.

## 45. Benchmarking and independent evaluation

Freeze a representative mix of maintenance, feature, defect, performance and verification work before optimizing. Keep starting revisions, acceptance clauses, weights, quality gates and the observation window stable. Use a conventional independent coding-agent baseline with documented tools and resources. Also compare against the current Scarlett release to isolate the benefit of each change.

For economic efficiency, count each original outcome once at its preassigned weight, only after independent acceptance. Divide by attributable compute dollars, including failed attempts, review, verification and integration. Publish local hardware and energy accounting assumptions, provider charges, unresolved costs and human intervention separately. Divide Scarlett's rate by the baseline rate. If the baseline has no accepted outcomes or costs are unresolved, report the comparison as indeterminate.

For absolute throughput, count unique independently verified integrations in elapsed hours, including queueing, retries and reconciliation. Fix the intended change boundaries before the run. Splitting a bead, replaying a request or generating competing variants earns no extra credit. Report product outcomes achieved, escaped defects, rollbacks and unresolved work alongside both measures.

Treat reductions in repeated prefill, irrelevant context, duplicate builds, network traffic and coordination delay as diagnostic measurements. They overlap; never multiply them into an end-to-end claim. Publish a speedup only for a measured comparison that preserves the quality standard.

## 46. Research roadmap and promotion criteria

**Section 22 sets delivery order.** This table orders research experiments, not dependencies for the first native workflow milestone or basic worker scheduling. Start with an evidence inventory against Scarlett’s workflow and v4 contracts. Separate implemented and verified behavior from disconnected paths, historical evidence, missing checks and superseded decisions. A promising research result alone does not authorize rollout.

| Order | Research program | Evidence required to advance |
| --- | --- | --- |
| 0 | Current factory and baseline | Trace a real request from the UI through Rig, tools, independent verification, integration, restart and fresh checkout. Demonstrate refusal of invalid evidence and distinguish manual work from autonomous execution. |
| 1 | Software search, semantic graph, incremental computation and generation feedback | On held-out work, compare decisive evidence retrieved, invalidation correctness, wasted generation and accepted outcomes against simple baselines. |
| 2 | Collective memory, Lean contracts and mathematical orchestration | Demonstrate scoped invalidation, model correspondence and scheduler recovery without weakening incumbent checks. |
| 3 | Shared inference and distributed compute | Show net useful throughput and cost on measured hardware, including cache misses, host loss and recovery. Preserve the single-workstation path. |
| 4 | High-speed communication | Identify a measured transport bottleneck and demonstrate an end-to-end improvement over the simpler transport. |

Recursive improvement spans every stage after the baseline. Use AWS Inventory Rust for real workloads and Scarlett for controlled self-improvement. Start with the observed constraint, not the most impressive technology. If a simpler design wins, retain it and record why.

## 47. Independent presentation and financial-report acceptance

This section is a release-quality standard for independently testable, non-weapon presentation, accessibility, formatting, and financial-report calculations only. It neither specifies nor extends agent execution, control, deployment, or ballistics behavior.

The intended final state for these components is a trustworthy Rust implementation with explicit domain contracts, correct and accessible rendered results, and reproducible evidence for each acceptance claim. Prefer small pure functions and existing maintained libraries over duplicate implementations. Separate calculation from rendering and external effects.

Acceptance evidence is specific to the property being checked:

| Evidence | What it establishes |
| --- | --- |
| Reviewed domain contract | The expected inputs, outputs, boundaries and error semantics are stated. |
| TLA+ where a benign component has meaningful state | Model invariants are checked within the stated model and configuration; this is not proof of arbitrary Rust code. |
| Rocq (formerly Coq), Verus and Flux where applicable | Mathematical lemmas or contracts support the exact relevant production calculation; assumptions and excluded paths are explicit. |
| Kani | Bounded checks on the relevant Rust function; record bounds and what was not proved. |
| Titania lint and ordinary Rust checks | The applicable source passes the stated lint, compile and test configuration. |
| Regression, property, fuzz and mutation tests | Reproduce an observed defect, check boundary cases and demonstrate that an intentionally incorrect implementation is rejected. |
| Deterministic fixtures and rendered UI checks | Identical sanitized financial or display inputs produce equivalent expected results; accessibility and visible error states are checked. |
| Independent review and measured performance | A reviewer examines the claims and evidence. Compare equivalent workloads using peak memory, latency and CPU; no performance claim without measurement. |

For these independent components, maintain a requirement-to-evidence record anchored to the exact commit and applicable tool versions. Use explicit statuses: not assessed, blocked, failed, verified within a stated scope. Record counterexamples, reproduction results, and limitations; an LLM's approval, a merged PR, or a green isolated proof alone does not establish release acceptance. Do not count a mathematical model as coverage of an unverified code path or report missing data as zero.

Release acceptance for this section requires the relevant contracts, checks and UI/report outputs to agree, with no unresolved discrepancy in the claimed scope. The broader project remains subject to separate acceptance decisions; completion of this section must not be interpreted as verifying or authorizing the entire system.
