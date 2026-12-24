# Scarlett Outcome Layer: Roadmap and Library Map

**Revised 2026-12-13.** The first version of this roadmap planned a Rust rewrite from nothing. The repository already holds a Rust implementation under `rust/` (about 65 standalone crates), checked against recorded behavior from source code at revision f342fd8c07f68339b254d15efa4ce91028efb116. This version plans only what the implementation does not have.

**Spec:** `docs/superpowers/specs/2026-12-13-scarlett-factory-design.md` (exported copy of the design spec, revision 111). Its Section 19 ("Scarlett today") and Section 22 (build plan) were rewritten on 2026-12-15 to match the Rust implementation; where they and this roadmap disagree, this roadmap wins.

## Decisions already made

| Decision | Source |
|---|---|
| Rust only. No TypeScript, JavaScript or Python is added. | Lewis; also `AGENTS.md` |
| Agents and model calls use `rig-core`. | Lewis; already true in `rust/factory-turn` (`rig-core =0.47.1`) |
| YAML is parsed with saphyr (`serde-saphyr`). | The Rust implementation already uses `saphyr` and `serde-saphyr` |
| Scarlett never runs a shell and does not start external programs. | Lewis |
| Git goes through gix (gitoxide). | Lewis |
| Cargo goes through library crates, not the `cargo` program. | Lewis |
| A maintained crate does the job wherever one exists. | Lewis |

## Repository rules this work follows (`AGENTS.md`)

- Each crate under `rust/` is its own package with its own `Cargo.lock`. No workspace at the repository root.
- No code comments.
- Lints: `unsafe_code = "forbid"`; Clippy denies `unwrap_used`, `expect_used`, `panic`.
- Gate for a touched crate: `cargo test --locked --manifest-path rust/<crate>/Cargo.toml`, `cargo clippy --locked --all-targets --manifest-path … -- -D warnings`, `cargo fmt --manifest-path … --check`.
- Compatibility work needs replay against captured reference output. The outcome layer is new capability without a reference implementation, so it has no replay; it is tested by spec clauses and property tests instead.
- Postgres access uses `sqlx` 0.8 with `chrono`. Tests that need a database are `#[ignore]` and run with `-- --include-ignored`.

## What the Rust implementation already has (do not rebuild)

| Need from the design | What exists | Where |
|---|---|---|
| Stations | Board phases, stored per project. The Work board is `intake` (resting), `triage`, `planning`, `execute`, `pr-review` (working), `done`, `canceled` (terminal). | `factory_board_phases`; seed in `rust/factory-boards/src/work_seed.rs` |
| "Entered station X at time T" | `stage_history` on every card: `{stage, enteredAt, exitedAt, by}` | `factory_board_items.stage_history` (jsonb) |
| Throughput, lead time, work in progress | Computed for the metrics page | `rust/parity/factory-metrics.rs`, `factory-metrics-storage.rs` |
| Run start and end | `factory_open_runs`, written at one point in the code. Rows are deleted 24 hours after they close. | `rust/parity/factory-dispatch-runtime.rs` (`Effects::run`), run start and end storage |
| WIP limits | Dispatcher lanes with caps (interactive, automated, bookkeeping) | Dispatcher policy and `rust/factory-dispatcher/src/slots.rs` |
| Model choice | Per project and per mode pack (build, plan, fast roles) with a pack fallback chain | Model-selection contracts and settings packs |
| Sandbox for Cargo | Bubblewrap, started as a program | `rust/factory-sandbox` |
| Audit trail | `audit_events`, append-only, human moves only | `rust/parity/factory-audit-write.rs` |

## What does not exist (this roadmap)

Per-phase wait and flow efficiency. The constraint. Durable run history with model and cost. Failure classes. Objectives and key results. Cheap, mid and smart tiers with escalation. A phase-to-model table. Holdout checks. A daily scoreboard.

## Order of work

The one ordered list for this roadmap, the design's Section 22 and the open v4 requirements. At most three items run at once. An item is done when its tests pass, it is on `main` and it is visible in the running app.

1. **A2 follow-ups.** A failure class on every failed run, an end event for every started run, and a flow report that reads run events. The first goal cannot be measured without them.
2. **IMP-003: one turn loop.** Done: `controller_turn.rs` and `responses_tool_loop.rs` share `round_driver::drive`, and the unused `turn_loop.rs` is gone.
3. **A3: goals.** Starts with the first goal: AWS Inventory cards reach a verified publish without manual help.
4. **A5: holdout tests.**
5. **A4: tiered routing.** After A5, so a cheaper model is never judged only by tests it can see.
6. **A6: daily report.**
7. **A7: improvement engine.**

Smaller v4 gaps fill free slots: the competing-publish replay (IMP-004), one certificate rule set for server and web (A07), a publish check against recorded GitHub replies (A16), and the stale HTTP contract files (IMP-011, IMP-012).

Parked: v4 milestones M6 to M8 (several hosts), and the design's Sections 28 to 45.

## Track A: the outcome layer (new code)

Each plan ships something that works alone. Plans are written in full just before they run.

| # | Plan | Delivers | Touches existing code? |
|---|---|---|---|
| A1 | **Flow report** (`2026-12-13-scarlett-outcome-01-flow-report.md`). **Built and merged 2026-12-13** as `rust/scarlett-flow-rs`. | `scarlett-flow`: flow time, velocity, load, dwell per phase, efficiency (upper bound) and the constraint, read from `stage_history` | No. Read-only on Postgres. |
| A2 | **Outcome events**. **Built 2026-12-15**, merged and live in `crates/scarlett-runtime/src/events/`. | Append-only `scarlett.event` table. Run start and end recorded with model, tokens, cost and failure class at the one run choke point. Stage moves recorded by a database trigger on `factory_board_items`, so the 13 places that update it stay untouched. Gives true efficiency, first-pass yield and cost per card. | Yes: one call site in `factory-dispatch-runtime.rs`, one migration |
| A3 | Goals and key results | `goals.yaml` (objectives, key results, budget, domain), validated with `serde-saphyr` and `garde`. Outcome check after merge, stored per commit. | Hooks into the merge worker |
| A4 | Tiered routing | Tiers mapped onto mode packs; a phase-to-model table; escalation after N failed tries; a 5% exploring share. Every setting states a reason and a removal metric. | Yes: model selection |
| A5 | Contracts and holdout checks | Open-decisions record on each contract; holdout tests the generator never sees; failures report the clause id only | Yes: review phase |
| A6 | Daily scoreboard | One report per day from A1 to A3 data | No |
| A7 | Improvement engine | Weekly constraint pick, failure-class counts, scaffolding removal experiment on a replay suite | No |

### Status

| Plan | State |
|---|---|
| A1 Flow report | Built, reviewed and merged (pull requests 23 and 29). 30 tests pass against a local Postgres. Not yet run against real Factory data. |
| A2 Outcome events | Merged and live. `scarlett.event` is append-only (update, delete and truncate are refused). A trigger on `factory_board_items` records every stage entry and exit; a malformed history is skipped and never blocks the card write. The app installs the schema at start-up and backfills existing history once. The run choke point records run start, and run end as complete, error or interrupted. 13 tests pass against a local Postgres. Recording real Factory runs since 2026-12-22. |
| A2 follow-ups | Run ends now carry the model, tokens and list-price cost (empty when a reply had no catalog price). Usage from a reply that failed mid-stream is not counted. Failure class is set for runs that end before a model is called (`env_failure`) and runs retired because their base branch moved (`merge_conflict`). Failed turns carry one too: `model_capability` for a used-up turn budget or a failed repair, `env_failure` for a provider that was busy or down. A run whose provider outcome is unknown still has no class. `scarlett-flow` does not read run events yet, so efficiency is still an upper bound. |
| A3 to A7 | Not started. |

What A1 taught us, for the plans that follow:

- A card can sit in several stages at once (`stages` is an array, and several writers stamp every starting stage with one timestamp). Load counts a card in every phase where it is still open.
- The constraint is the phase where started work spends the most time. Time before a card first enters a working phase is left out, or the intake backlog would win almost every time.
- Flow efficiency stays an upper bound until A2 records run start and end, because queue time inside a working phase cannot be told apart from work.
- The Rust implementation starts external programs in 46 places across 25 source files, not counting tests (Track B).

`rust/outcome/types` (built and reviewed before the existing Rust implementation was identified) holds the failure classes, evidence levels and ids. A2 does not depend on it at run time: it uses `jiff` and a newer `serde`, and adding it to the app would move the app's `serde` and `serde_json` versions under the replay fixtures. `scarlett-events-rs` keeps its own `FailureClass`, and a test checks it against this crate's list. Its `Station` enum is wrong for this repository (phases are per-board data, not a fixed list); A2 stores phase keys instead.

## Track B: remove shell and program starts from the Rust implementation

Inventory of `Command::new` in production code, and the library that replaces each. Every replacement must keep that crate's replay fixtures passing. Nothing here is started until Lewis confirms the scope.

| Where | Starts | Replace with | Status |
|---|---|---|---|
| `rust/parity/factory-turn-checkout.rs` | `git` clone, checkout, apply, push | `gix` for clone, checkout and commit | **Blocked on push:** gix 0.91.0 has no push. See open decisions. |
| `rust/app` | `gh auth token` | The stored GitHub credential already managed by the Rust implementation | Small |
| `rust/factory-sandbox` | `bwrap`, `prlimit`, `pkill`, then `cargo test` or `cargo check` | `hakoniwa` (namespaces, Landlock, seccomp, limits as a library); the `cargo` crate for build and test | The sandboxed side is still a separate process: our own binary re-executed inside the sandbox. The `cargo` library itself starts `rustc` and the test binaries. |
| Shell compatibility tools | `/bin/sh -c`, `bash -c` | Nothing: these tools provide command execution | Under the no-shell rule they are not wired into agents. See open decisions. |
| `rust/replay-db-rs`, `browser-parity`, `parity-harness-rs` | `initdb`, `pg_ctl`, `chromedriver` | Left alone: test labs, not the product | Out of scope |

## Track C: standalone runtime cutover

Owned by the existing port slices (`AGENTS.md`, "Cutover definition of done"). Not planned here. Track A does not block it and does not depend on it.

## Library map: what we do not write

| Job | Library | Used in |
|---|---|---|
| Postgres | `sqlx` 0.8 (the Rust implementation's version) | A1, A2 |
| Time | `chrono` (the Rust implementation's choice) | A1, A2 |
| Command line | `clap` | A1 |
| Errors | `thiserror` | A1 |
| Property tests | `proptest` | A1, A2 |
| YAML with line-accurate errors | `serde-saphyr` | A3, A4 |
| Field validation | `garde` | A3, A4 |
| JSON Schema for config files and tool arguments | `schemars` | A3, A4 |
| Enum to string and back | `strum` | A2 (already in `rust/outcome/types`) |
| Builders | `bon` | A2 (already in `rust/outcome/types`) |
| Git | `gix` | Track B |
| Cargo build, test, workspace graph | `cargo` (library) | Track B, A5 |
| Lock file and manifest parsing | `cargo-lock`, `cargo-util-schemas` | A3, A5 |
| Process isolation | `hakoniwa` | Track B |
| Model calls | `rig-core` (already in `factory-turn`) | A4 |
| Path allow and deny lists | `globset` | A5 |
| Content hashes | `blake3` | A5 |
| Changed-line counts | `tokei` | A4 |

Dropped from the first version: `git2` (replaced by gix), `octocrab` (the Rust implementation already talks to GitHub with `reqwest`), `cargo_metadata` and `guppy` (both start `cargo metadata` as a program), `jiff` (the Rust implementation uses `chrono`), `tower` and `restate-sdk` (the Rust implementation has its own dispatcher).

## Where each principle lands

| Principle (design section) | Mechanism | Built in |
|---|---|---|
| Outcome over output (1, 17) | Key results with executable checks; `spec_NNN_*` test names | A3; naming from A1 on |
| Outcome Loop and feedback (3, 6) | Outcome check at the merge commit, stored per card | A3 |
| Hypothesis on every card (4, 7) | Hypothesis field required when a card is planned | A3 |
| Four flow metrics and the constraint (5, 10) | `scarlett-flow` over `stage_history` | A1 |
| Plan vs actual, Flow Distribution (8) | Velocity grouped by the card's `triage_type`; planned or unplanned flag | A1 (grouping); A3 (flag) |
| Capacity from history (9) | Velocity from A1 feeds planning | A1, A3 |
| Improvement loop (11) | Failure-class counts; one constraint picked per week | A2, A7 |
| Outcome Tree and budgets (12) | Budget in `goals.yaml`; spend per goal from run events | A2, A3 |
| Unified cadence (13) | Daily scoreboard, weekly constraint pick | A6, A7 |
| Outcome domains (14) | `domain` on every objective | A3 |
| One-piece flow, pull, WIP limits (15) | Existing dispatcher lanes; load per phase reported | Exists; A1 reports it |
| Small batches (15) | Changed-line limit per card, counted with `tokei` | A4 |
| Tiered routing with escalation (16) | Tiers on mode packs, phase-to-model table, escalation | A4 |
| Contract principle (16) | Locked tests behind protected paths | A5 |
| Rust excellence standard (17) | Clippy denials, replay or spec tests, property tests, mutation testing on pure code | Every plan |
| Control loop: sensors, actuators (18.1) | Sensors: `stage_history` and run events. Actuators: lane caps and routing settings. | A1, A2 (sensors); A4 (actuators) |
| Bitter Lesson: scaffolding is temporary (18.2) | Each routing setting carries a reason and a removal metric, or the config is rejected | A4 |
| Generator behind one interface (18.3) | `rig-core` stays inside `factory-turn` | Exists |
| Goodhart: visible, holdout, reality (18.4) | Holdout checks | A5 |
| Open decisions on every contract (18.5) | Typed record on the contract | A5 |
| Protected core, authority levels (18.6) | Outcome crates and gates behind protected paths | A5 |
| Typed failure responses (18.7) | `FailureClass` on every failed run event | A2 (record); A4 (response) |
| Near-miss accounting, evidence levels (18.7) | Fields on run events | A2 |
| Independent layers (18.7) | Sandbox gate, review phase, holdout, outcome check | Exists (first two); A5, A3 |
| Scaffolding removal experiment (18.8) | Replay suite with one setting switched off | A7 |
| Exploring share (18.8) | 5% of cards routed to a cheaper configuration | A4 |
| Slack at the constraint (18.9) | Merge worker takes one change per pass; its dwell is measured | Exists; A1 measures |
| Crash-only, event sourcing (18.11) | Append-only events with idempotent keys | A2 |
| Test oracles (18.11) | Property tests on the flow calculation; the port's replays are differential tests | A1; exists |
| Amdahl's law (18.11) | The serial phase shows up as the constraint | A1 |
| Statistical process control (18.11) | Control limits before reacting to a metric | A6 |
| Gall's law (18.11) | A1 reads data that already exists before anything is added | This roadmap |
| Information hiding (18.11) | One crate imports each unstable library (`rig-core`, `cargo`, `gix`) | Track B, A4 |
| No shell | Track B inventory; new crates deny `std::process::Command::new` in `clippy.toml` | A1 on; Track B |

## Open decisions for Lewis

| Decision | Why it is open | Recommendation |
|---|---|---|
| Push without the `git` program | gix 0.91.0 cannot push. | Current Rust behavior pushes to GitHub and to plain HTTPS Git servers. | GitHub and GitLab: create the commit through their APIs. Plain HTTPS remotes: keep `git push` as the one listed exception until gix ships push. |
| `moon ci` in the merge worker | `moon` is a program with no library. | Replace the gate with the `cargo` library plus the checks `moon ci` runs, listed explicitly. |
| `bd` in the feeder | Beads is a program. | Read its store directly, once the format is confirmed. |
| The shell compatibility tools | They provide command execution in the reference implementation. | Keep them for parity tests; do not register them as agent tools. |
| Does Track B start now or after cutover? | Changing how the Rust implementation runs Git and Cargo while cutover evidence is being collected risks both. | After cutover, except the small `gh auth token` fix. |
