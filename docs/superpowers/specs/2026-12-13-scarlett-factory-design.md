# Scarlett Factory: Output to Outcome Operating System

> Design spec, exported on 2026-12-13 from the live doc at https://claude.ai/artifact/SLcePhKxSKSNinaK5V4NEN (revision 111).
> The live doc is the working copy. Re-export after it changes. Section numbers were added to the headings in this copy so that "Section N" references resolve. Two diagrams are not included.

## 1. Purpose

Machine-verified, and matching what the user specified. The Output to Outcome principles are how it gets there: the spec is the input, the code is only output, and the outcome is spec clauses proven within budget (Section 17).

**Scope.** The design of the loops, cycles, metrics, controls and build order for Scarlett (the self-hosted Mastra Factory in `lprior-repo/scarlett-factory`) and the Rust code its lanes write. It does not change Scarlett's code. Code changes follow the build plan near the end.

**How to read it.**

- **Sections 2 to 14** explain the book's model, one loop per section. Each one has the same three parts: *What the book says* (in our own words), *Rules*, and *In Scarlett*.
- **Sections 15 to 18** add what the book doesn't cover: one-piece flow, tiered model routing, the Rust excellence standard that defines what a good outcome is for code, and the control design that keeps evaluation permanent and generation replaceable.
- **Sections 19 to 22** are the engineering: current state, data model, review templates, build plan.
- **Sections 23 to 25** are reference: anti-patterns, glossary, and the decisions still open for Lewis.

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

Today Scarlett runs only the delivery part. The goal of this design is to close the loop.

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
- **Executable specs are the default user.** For Rust libraries and services, the users are executable specs: property tests, a reference implementation to compare against, recorded real inputs, and benchmark harnesses.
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
- **Start with 15 to 20% of capacity** reserved for improvement, adjusted every month.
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

**Temporary by design.** The tier map and the escalation ladder suit today's models. They live in `factory.yaml` and are the first candidates in the scaffolding removal experiment (Section 18, part 8).

**Why this is the core**

Cheap models usually fail by drifting from what was asked, not by producing broken syntax. The fix is to make the request executable: the smart tier turns intent into locked tests and types. The cheap tier's output is then checked by machines against those, not by a model's opinion. Smart tokens are expensive. Checking compute is cheap. This is the book's control idea applied at the level of a single bead: the contract is the bead's local version of an objective and its key result.

**Roles by tier** (tier assignments are assumptions until Lewis confirms them; see Section 25)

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

1. **Cheap tier gets K tries** (default 3), each with the full gate output and the mid tier's notes.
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

**Fit with today's code.** Factory's `contextModels` (in `src/mastra/index.ts`) already accepts one model per runner context: `triage`, `work`, `review`, `run`, `session`. So the mid tier for triage and review is a config change. Lanes are projects pinned to a model, so lanes become tiers, and the feeder routes and escalates by moving a bead to a higher-tier lane along with its failure history.

**In the Rust version.** The same mapping is one table in `factory.yaml`, from station to model. No other code names a model.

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

A failure at any step stops the bead there, and the failure output plus the clause ID goes back to the worker. Cheap failures return in seconds, so most bad output never costs reviewer tokens.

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

| Control term | In Scarlett | Today |
| --- | --- | --- |
| Desired state | Spec clauses, key result targets, budgets | A bead description |
| Controlled system | The product's code on `main` | Exists |
| Sensors | Gate, holdout tests, outcome samples | Luna review, `moon ci` at merge |
| Actuators | Agents working in lanes | Local GPU lanes |
| Controller | Feeder, merger and their policies | Retry once, then park |
| Error signal | Failing clause, missed key result, budget overrun | Red CI, review rejection |
| Controller update | The improvement loop (Section 11) | None |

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

**Near-miss accounting.** When an expensive station (Loom, Miri, fuzzing, holdout) catches a defect, two facts are logged: the check worked, and the process produced a dangerous change. The weekly Pareto (Section 11) counts near misses by cause. A cause that repeats gets an upstream fix: a type, a contract template or a skill.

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

- **Idle GPUs.** The local GPUs are a fixed cost, so an idle GPU is waste whenever preemptible work is waiting.
- **Three priority classes.** Verification and merge come first, then planned beads, then speculative work (extra candidates, experiments, long fuzz runs). Speculative work is preempted the moment a higher class needs the GPU.
- **Slack sits at the constraint.** Today that is the merge lane, which takes one change per pass. Waits grow sharply as a serial station nears full load: in a simple queue model, about 2 times the service time at 50% load and about 10 times at 90%.
- **The serial share sets the ceiling.** Total speed-up from parallel lanes is capped at one over the serial share of the work. A 10% serial share caps it at 10 times, however many GPUs are added.
- **Coupling limits parallelism.** Beads are cut along crate and module seams. Two beads touching the same files run one after the other. Tracked: files touched by more than one bead in flight.
- **Cheapest decisive check first.** Run the cheapest check that could change the next decision. Ask Lewis when an open decision is consequential. Stop when no remaining check could change the decision. Mandatory checks are exempt from this rule.
- **Restartable stations.** Any station can be killed and restarted without losing or repeating work. State is rebuilt from the event log, and each action is keyed by bead and attempt, so a repeat is harmless. Running 24 hours a day depends on this.

### 10. Deliberately deferred

- Explicit probability scoring for value of information. Model-guessed probabilities are poorly calibrated, and the ordering rule in part 9 is enough.
- Proofs that compose across modules. Workspace-level tests cover this for now.
- Trade-off reports across candidates, until candidate sets are common.
- Scarlett changing its own code beyond `factory.yaml` experiments.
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

Scarlett already runs a solid delivery loop. What it lacks is the planning loop, the outcome feedback and the telemetry, which are exactly the broken links Kersten says to fix before optimizing anything.

**What exists (from the repo)**

| Part | Where | What it does |
| --- | --- | --- |
| Factory server | `src/mastra/index.ts` | Mastra Factory, local auth bound to loopback, Postgres storage and vectors, local sandbox per session, GitHub and GitLab integrations, dispatcher max 8 in flight, review on Luna through `contextModels` |
| Feeder | `scripts/<repo>-factory.ts` (about 765 lines) | One lane per local GPU model on the target repo; claims beads; tops up to `LANE_GPU_SLOTS` and `LANE_MAX_CARDS`; retries once; parks unretryable cards; closes a bead when its PR merges |
| Merger | `scripts/<repo>-merge.ts` (about 274 lines) | Merges PRs Luna approved, one per pass, in an isolated Git+JJ worktree; runs `moon ci`; pushes `main` without force; doesn't blame a PR while `main` is red |
| Skills | `src/mastra/factory-skills/` | `rust-contract`, `test-reviewer`, `architectural-drift`, `skill-writer` (with GEPA material), Blender and Makepad skills, and more |

**Broken links (fix these first)**

| # | Broken link | Book reference | Effect today |
| --- | --- | --- | --- |
| 1 | No goals with key results and executable checks | Planning loop | Beads aren't tied to outcomes; the only success signal is "merged" |
| 2 | No outcome checks after merge | Feedback loop | Can't tell whether merged work moved anything |
| 3 | No event log with station timestamps | Flow metrics, telemetry | Can't compute flow time, efficiency or load, or find the constraint |
| 4 | No Flow Item or Plan Distribution tags | Plan vs actual | Feature-factory and death-spiral risks are invisible |
| 5 | Capacity set by hand-tuned constants | Capacity loop | Overloading or idling with no feedback |
| 6 | No per-goal budgets or spend tracking | Tree and control | Escalations and variants have no cost ceiling |
| 7 | No failure cause codes | Improvement loop | Kaizen can't be prioritized |
| 8 | No locked contracts or smart-tier planning | Contract principle | Cheap models drift; reviews judge intent by guesswork |

**Target architecture: new pieces**

- **`goals/` (repo files):** the Outcome Tree as data. Products, objectives, key results with check commands, domain, budget, owner.
- **Event log:** an append-only Postgres table (Scarlett already has Postgres). Every station transition, verdict, cost and outcome change.
- **Planner (smart tier):** failing key results become beads with hypotheses, contracts and difficulty ratings.
- **Router and escalator** (in the feeder): starting tier, ladder, budget checks.
- **Outcome runner:** after each merge, runs the affected goal checks at that commit and records the change.
- **Loop auditor (mid tier):** hourly fast signals, daily audit, weekly Pareto draft.
- **Scoreboard:** a daily report built from the event log. The format is in Section 21.

* **Protected core:** goals, budgets, gate configuration and holdout tests, kept outside the agents' reach (Section 18, part 6).
* **Holdout runner:** the merger runs tests the implementing agents never see (Section 18, part 4).

**Language: Rust only.** Scarlett's own code is Rust, with no TypeScript anywhere. Mastra Factory, the feeder script and the merger script are replaced by one Rust workspace, and the old code is deleted at cutover.

| Today (TypeScript) | Rust replacement |
| --- | --- |
| Mastra dispatcher, 8 in flight | A `tokio` scheduler with per-station limits and priority classes |
| Mastra agent runtime | A generator behind one interface. The first is built on rig-core, with typed tools and no shell tool. |
| `contextModels` | A station-to-model table in `factory.yaml` |
| Local sandbox per session | A worktree per attempt, an allow-listed environment, its own temp directory |
| Postgres storage | The same Postgres through `sqlx`, plus the event log |
| GitHub and GitLab integrations | `octocrab` and the `gitlab` crate |
| Feeder script | The scheduler |
| Merger script | The merger, inside the protected core |
| Skills folder (Markdown) | Kept as Markdown, moved out of `src/mastra/` |
| Mastra web UI | Dropped. The daily report and a `scarlett` command line replace it. |

**Workspace layout**

```text
scarlett-core/     protected, in its own repository
  gate             ordered checks and the gate hash
  holdout          holdout test runner
  merge            one change per pass, never force-push
  log              append-only event log and budget ledger
scarlett/          the replaceable side
  sched            scheduler: lanes, limits, priority classes
  gen              generator interface and the first generator
  plan             contracts, open decisions, goals loader
  report           daily scoreboard and replay
  cli              the scarlett binary
```

**Sandbox.** Agent commands, build scripts and procedural macros all run arbitrary code, so every attempt runs in a sandbox behind one `Sandbox` trait. The first backend is the light one; the microVM backend is added without touching callers.

| Backend | Isolation | Start-up | Sharing the worktree | Use it for |
| --- | --- | --- | --- | --- |
| `hakoniwa` (namespaces, Landlock, seccomp, cgroups) | Shared host kernel | Milliseconds | Direct bind mount | Phase 1 default: Scarlett's own agents on its own repositories |
| libkrun microVM | Own guest kernel, hardware virtualization | Slower, with more memory per lane | virtio-fs mount | Untrusted third-party code; second backend |
| Firecracker microVM | Own guest kernel, hardware virtualization | Fast for a VM | Block-device image, not a shared folder | Not planned: suited to multi-tenant hosting |

In every backend the protected core is not mounted, the toolchain and the crate registry are read-only, and the network is closed except for the model endpoint.

**No shell.** Scarlett never runs a shell, and never calls an external program for a job a crate can do. Git, GitHub, YAML, HTTP and the database are library calls. The one thing that has to be a separate program is the toolchain under test: `cargo`, `rustc`, the verification tools and `moon`. Scarlett starts those by program name and argument list inside the sandbox, never through a shell. Agents get typed tools such as *run tests* and *check*, with no shell tool.

**Crates.** Choices that avoid long-term trouble. Versions are pinned exactly and `Cargo.lock` is committed.

| Job | Library | Code it saves |
| --- | --- | --- |
| Model calls, agent loop, structured output | `rig-core`, `schemars` | Provider clients, tool calling, output schemas. Pre-1.0, so pinned and kept behind the generator interface. |
| Prompts | `minijinja` | Prompts are template files, so they stay deletable scaffolding |
| Tool protocol | `rmcp` | Model Context Protocol for external tools |
| Async runtime | `tokio`, `tokio-util` | Cancellation tokens for preemption |
| Station limits, timeouts, retries | `tower`, `backon` | Each station is a `tower` service. The work-in-progress limit is a concurrency layer. |
| Budgets and rate limits | `governor` |  |
| Durable bead lifecycle | `restate-sdk`, after a spike | Crash recovery, retries, timers and waiting on Lewis, with no hand-written state machine. Needs the Restate server. |
| Postgres and the event log | `sqlx`, `jiff`, `jiff-sqlx` |  |
| Config and validation | `serde`, `serde-saphyr` with its `miette` and `garde` features, `schemars` | YAML errors with source locations, and field rules written as attributes |
| Git | `git2` | Worktrees, merges, fetch and push in-process |
| GitHub, GitLab | `octocrab`, `gitlab` |  |
| Sandbox | `hakoniwa`, later libkrun |  |
| Protected paths | `globset` |  |
| Hashes for contracts and gate config | `blake3` |  |
| Bead ordering and coupling | `petgraph`, `guppy` | Dependency order, and which crates a change touches |
| Code size metric | `tokei` | Lines per proven clause |
| Advisory and API checks in-process | `rustsec`, `public-api` |  |
| Code tools for agents | `ignore`, `grep-searcher`, `tree-sitter`, `ast-grep-core` | Search, parsing and structural edits |
| Errors, command line, builders | `thiserror`, `miette`, `clap`, `bon` |  |
| Logs and traces | `tracing`, `opentelemetry` |  |
| Secrets | `zeroize`, `aes-gcm` |  |
| Live terminal view | `ratatui` | Replaces the web UI if a live view is wanted |
| Tests for Scarlett itself | `proptest`, `bolero`, `turmoil`, `loom`, `insta`, `rstest`, `assert_cmd`, `wiremock` | `turmoil` simulates scheduler crashes and restarts deterministically |
| Benchmarks on a busy machine | `gungraun` | Instruction counts in place of wall-clock time, for the 2% regression rule |
| Build speed | `sccache`, the `wild` or `mold` linker, one target directory per lane | Fresh worktrees otherwise rebuild everything |

**Cutover.** The TypeScript factory keeps running until the Rust factory passes the Phase 1 exit check on the same beads. Then `src/mastra/`, `scripts/*.ts`, `package.json` and the vendored Mastra packages are deleted in one change, and `AGENTS.md` is rewritten. Scarlett is held to the Section 17 standard, as the first product built under its own rules.

## 20. Telemetry and data model

One append-only event log plus three small tables is enough to compute every metric in this doc. Everything else is a query.

**Goals file** (`goals/<product>.yaml`, one per product)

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

*(Example values only. Real objectives are an open decision, Section 25.)*

**Tables**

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

Record first, then protect the rules, then align spec and code, then close the outcome loop, then control and optimize. Each phase has an exit check, and the next phase starts only when it passes.

**Phase 0: Decisions (Lewis, about 1 hour).** Answer the open decisions in Section 25.

- *Exit:* tier assignments, the first 2 or 3 objectives with checks, and starting budgets are written down.

**Phase 1: Rust foundation, event log and tagging (about 2 to 4 weeks).** Fixes broken links 3 and 4.

- [ ] Cargo workspace, with the protected core in its own repository and the Section 17 gate applied to Scarlett itself
- [ ] Scheduler replaces the Mastra dispatcher and the feeder script: lanes, per-station limits, restartable
- [ ] First generator: a rig-core agent with typed tools and no shell tool, run in a worktree per attempt with an allow-listed environment
- [ ] Merger ported: isolated worktree, `moon ci`, one change per pass, never force-push
- [ ] Pull requests and the mid-tier review station through `octocrab`

* [ ] Create the `bead`, `event`, `outcome_sample` and `budget_ledger` tables in Scarlett's Postgres
* [ ] Scheduler and merger write an event at every station transition, with tier, model and cost
* [ ] Tag beads with `flow_item` and `plan_type` (back-fill open beads, defaulting to planned and feature)

- [ ] Events carry a failure class, an evidence level and a near-miss flag (Section 18, part 7)
- [ ] Stations are restartable: state is rebuilt from the event log, and actions are keyed by bead and attempt

* [ ] Cutover: run the same beads through both factories, then delete all TypeScript and the vendored Mastra packages

- *Exit:* the Rust factory has merged 20 beads unattended, no TypeScript remains in the repository, and a query returns flow time, load, efficiency and wait per station for the last 24 hours.

**Phase 2: Protected core (about 1 to 2 days).** Built from Section 18, part 6.

- [ ] Move goals, budgets, gate configuration and holdout tests outside the agents' sandbox root
- [ ] Merger refuses any change to a protected path without Lewis's sign-off
- [ ] Event log made append-only
- [ ] `factory.yaml` holds every temporary setting (tier map, tries, bead size, stations on or off), each with its recorded reason

* *Exit:* a test change that edits a protected path is refused, and the refusal shows in the event log.

**Phase 3: Contracts, open decisions and holdout tests (about 5 to 8 days).** Fixes broken link 8.

- [ ] Planner skill: failing key result becomes beads with hypothesis, difficulty, starting tier and Flow Item (build on `rust-contract`)
- [ ] Locked acceptance tests: protected path, plus a gate hash check
- [ ] Review rubric checks the diff against contract and hypothesis, and flags weakened tests

* [ ] Rust gate in the Section 17 order, plus the clause traceability report (clause → tests → functions)
* [ ] Spec clause format and the `spec_NNN_*` test naming rule, enforced by the gate

- [ ] Open-decisions list on every contract; a consequential one moves the bead to *needs-owner* (Section 18, part 5)
- [ ] Holdout tests written from the spec by a separate context, stored in the protected core, run only by the merger
- [ ] Holdout failures report the clause id only; a failed case is promoted and replaced
- [ ] Round-trip properties and candidate-against-candidate comparison used as oracles where the spec allows

* *Exit:* 20 consecutive beads go through the contract stage with zero test-tampering escapes, each with an open-decisions list and a holdout run at merge.

**Phase 4: Goals and outcome feedback (about 2 to 3 days).** Fixes broken links 1 and 2.

- [ ] Add the `goals/<product>.yaml` schema, a loader and a validator
- [ ] Outcome runner: after each merge, run the affected key result checks at the merge commit and store samples
- [ ] Link every new bead to an objective and key result, with a hypothesis. The feeder refuses beads without them.

* *Exit:* every merged bead from that day has an outcome change and a bet verdict.

**Phase 5: Daily scoreboard and loop auditor (about 1 to 2 days).**

- [ ] Generate the daily report in the Section 21 format
- [ ] Hourly fast signals (red `main`, budget burn, stalled lanes) alert Lewis

* [ ] Report holdout disagreements, near misses by cause, and open decisions waiting on Lewis

- *Exit:* Lewis gets one daily report and alerts only when needed.

**Phase 6: Routing, typed failure responses and budgets (about 3 to 5 days).** Fixes broken link 6.

- [ ] Lanes mapped to tiers; mid-tier triage through the station table that replaces `contextModels`
- [ ] Escalation ladder with failure cause codes (fixes broken link 7)
- [ ] Budget ledger checks; *needs-owner* state; one summary message to Lewis

* [ ] A typed response per failure class, replacing retry-then-park (Section 18, part 7)
* [ ] Oscillation check: a test that flips twice stops the retries
* [ ] All routing settings read from `factory.yaml`, with a 5% exploring share

- *Exit:* no tier exceeds its budget without Lewis's approval; escalations show up in the log.

**Phase 7: Flow controls (about 2 to 3 days).** Fixes broken link 5.

- [ ] Pull-based limits per station; capacity from trailing velocity; probation for new lanes
- [ ] Stop the line on a red `main`, scoped to affected areas
- [ ] Level the Flow Item mix to each domain's target

* [ ] Three priority classes, with speculative work preempted by verification and merge

- *Exit:* flow load stays within limits for 7 days, and the review queue no longer grows without bound.

**Phase 8: Improvement engine (ongoing, about 4 to 5 days to set up).**

- [ ] Weekly Pareto and constraint report; improvement beads with reserved capacity
- [ ] Improvement objectives, each with a counterweight
- [ ] Variant mode for incubation goals
- [ ] Learned routing refit each month

* [ ] Replay suite built from past beads, with their contracts and holdout tests
* [ ] First scaffolding removal experiment (Section 18, part 8)
* [ ] Candidate sets for beads flagged hard, counted against the work-in-progress limit

- *Exit:* one completed improvement experiment with a measured result kept or rolled back.

**Total:** roughly 6 to 10 weeks of focused work with heavy AI help. These are rough estimates, not measurements. Scarlett is Rust only, and no TypeScript remains after Phase 1.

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

## 25. Open decisions for Lewis

These answers unlock Phase 0. Each has a recommended default so work can start even if a question waits.

- [ ] **Tier map.** Which models are cheap, mid and smart? *Default:* local GPU lane models are cheap, Luna is mid, Sol or Astro is smart.
- [ ] **First objectives.** What are 2 or 3 objectives for the first Rust product, and what command checks each key result? *Default:* one correctness goal (spec conformance, machine-verified), one performance goal (benchmarked against a budget), one code-economy goal (less verified code per spec item).
- [ ] **Starting budgets.** Daily GPU-hours, mid calls and smart calls per product? *Default:* the example figures in Section 12, adjusted after week 1.
- [ ] **Improvement share.** *Default:* 15 to 20% of capacity.
- [ ] **Escalation tries (K).** *Default:* 3 cheap tries before mid-tier triage.
- [ ] **Bead size limit.** *Default:* about 300 changed lines or one module.
- [ ] **Stop-the-line scope.** All lanes, or only lanes touching the affected area? *Default:* affected area only.
- [ ] **Variant mode.** Allowed outside incubation? *Default:* only for goals marked uncertain.
- [ ] **Your feedback as a key result.** Should Lewis's quality judgments count as a key result type? *Default:* yes, reviewed weekly, never blocking.
- [ ] **Review time.** When should the daily and weekly reviews happen? *Default:* daily report at 8:00 local; weekly review on Mondays.

* [ ] **Git library.** `git2` or `gix`? *Default:* `git2`. Push support in `gix` is unconfirmed, and `jj-lib` runs the `git` program for fetch and push, which the no-shell rule forbids. JJ is not used inside Scarlett.
* [ ] **Holdout author.** Which model writes the holdout tests? *Default:* a smart-tier model from a different family than the implementer, given only the spec.
* [ ] **Protected paths.** Where does the core live? *Default:* its own repository, outside the agents' sandbox root.
* [ ] **Exploring share.** *Default:* 5% of beads routed to a cheaper or newer configuration.

- [ ] **Who builds the Rust factory.** *Default:* the current factory builds it lane by lane as its first Rust product, and is deleted at cutover.
- [ ] **Web UI.** Mastra's web UI goes away with Mastra. *Default:* the daily report and the `scarlett` command line only.

* [ ] **Sandbox backend.** *Default:* `hakoniwa` first, libkrun microVM second, behind one trait.
* [ ] **Durable execution.** Restate, or `tower` stations over Postgres only? *Default:* a one-day Restate spike before the scheduler is planned. Adopt it if a killed worker resumes a bead with no duplicate events.
