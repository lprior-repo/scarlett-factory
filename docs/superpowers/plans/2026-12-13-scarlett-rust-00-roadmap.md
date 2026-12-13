# Scarlett Rust Rewrite: Roadmap and Library Map

This is the index for the tactical plans. Each plan below produces working, tested software on its own and is written out in full just before it is executed, so later plans can use what earlier ones learned.

**Spec:** `docs/superpowers/specs/2026-12-13-scarlett-factory-design.md` (exported copy of the design doc; live copy at https://claude.ai/artifact/SLcePhKxSKSNinaK5V4NEN). Section numbers below refer to it.

## Decisions already made

| Decision | Source |
|---|---|
| Scarlett is Rust only. No TypeScript remains after cutover. | Lewis |
| Agents and model calls use `rig-core`. | Lewis |
| Config files are YAML, parsed with `serde-saphyr`. | Lewis |
| Scarlett never runs a shell. | Lewis |
| Write as little code as possible: a maintained crate does the job wherever one exists. | Lewis |
| Port everything, delete the TypeScript, then fix forward. The port may be buggy on the day of cutover. | Lewis ("fully cleaned out") |

## What "no shell" means in code

1. No `sh`, `bash`, `cmd` or `pwsh` is ever started, by Scarlett or by an agent.
2. No external program is started for a job a crate can do. Git is `git2`. GitHub is `octocrab`. File search is `ignore` and `grep-searcher`. Line counts are `tokei`.
3. The only programs Scarlett starts are the toolchain under test: `cargo`, `rustc`, the verification tools and `moon`. They cannot be linked as libraries. They are started by program name and an argument list, inside the sandbox, from exactly one crate (`scarlett-sandbox`, Plan 2).
4. Agents get typed tools (read file, write file, search, run check). They get no "run command" tool.
5. Key-result checks in `goals.yaml` are `{ program, args }`, never a command string.

Two things enforce this mechanically from Plan 1 onward:

- `clippy.toml` lists `std::process::Command::new` under `disallowed-methods`, and the workspace denies that lint. Plan 2 adds the single `#[expect]` in the sandbox crate.
- `deny.toml` bans the crates `xshell`, `duct`, `cmd_lib` and `subprocess`.

**Consequence for Git:** `jj-lib` starts a `git` subprocess for fetch and push, and `gix` push support is unconfirmed. So Scarlett uses `git2` (libgit2, linked in) and does not use JJ internally. Lewis can still use JJ by hand on the same repositories.

## Plan sequence

| # | Plan | Delivers | Main libraries | Replaces |
|---|---|---|---|---|
| 1 | **Foundation** (`2026-12-13-scarlett-rust-01-foundation.md`) | Workspace, shared types, validated `factory.yaml` and `goals.yaml`, append-only event log, flow report, `scarlett` CLI | serde-saphyr, garde, schemars, sqlx, jiff, strum, clap, miette, proptest | Nothing yet (new capability: Section 20) |
| 2 | Sandbox and typed execution | `Sandbox` trait, `hakoniwa` backend, argv-only `run_check`, one worktree per attempt | hakoniwa, git2, tokio, globset, blake3 | Mastra workspace and shell tool |
| 3 | Generator | One `Generator` trait; a `rig-core` agent with typed tools; prompts as templates; replay tests against a fake model server | rig-core, schemars, minijinja, ignore, grep-searcher, wiremock | Mastra agents |
| 4 | Version control and GitHub | Branch, commit, rebase, push, pull request, review comment | git2, octocrab | `gh` and `git` calls in the TypeScript scripts |
| 5 | Scheduler | Stations with WIP limits, pull, retries, crash-restart from the event log | tokio, tower, backon, governor (or restate-sdk after the one-day spike) | `scripts/velvet-factory.ts`, Mastra dispatcher |
| 6 | Gate and merger | Cheapest-check-first gate, serialized merge onto latest `main`, gate re-run | scarlett-sandbox, git2, petgraph, guppy | `scripts/velvet-merge.ts` |
| 7 | Cutover | Delete `src/mastra/`, `scripts/*.ts`, `package.json`, `vendor/`; rewrite `AGENTS.md`, `README.md`, the systemd unit | none | All TypeScript |
| 8+ | Design phases 2 to 8 | Protected core in its own repository, contracts and holdout tests, goals and outcome feedback, daily scoreboard, routing and typed failure responses, flow controls, improvement engine | see Section 19 crates table | none |

Plans 2, 3 and 4 depend only on Plan 1 and can run in parallel. Plan 5 needs 1 to 4. Plan 6 needs 2, 4 and 5. Plan 7 needs all of them.

## Library map: what we do not write

Versions are the newest on crates.io on 2026-12-13. Entries marked *checked* were compiled together in a scratch project that day.

| Job | Library | Hand-written code it removes | Plan |
|---|---|---|---|
| YAML parsing with line-accurate errors | `serde-saphyr` 3.0.0 (*checked*) | A config parser. Duplicate keys and unknown fields are rejected by the library. | 1 |
| Field validation | `garde` 0.23 through `serde_saphyr::from_str_valid` (*checked*) | Range, length and pattern checks | 1 |
| Error reports with source snippets | `miette` 7.6 (*checked*) | Error formatting | 1 |
| JSON Schema for config files and for tool arguments | `schemars` 1.2 (*checked*) | Schema documents, editor completion, tool definitions | 1, 3 |
| Enum to string and back | `strum` 0.28 (*checked*) | Every `match` that maps a name to a variant | 1 |
| Postgres, migrations, per-test databases | `sqlx` 0.9.1 (*checked*) | Connection pool, migration runner, test database setup | 1 |
| Time | `jiff` 1.1 + `jiff-sqlx` 1.0 (*checked*) | Timestamp math and time zone handling | 1 |
| Command line | `clap` 4.6 (*checked*) | Argument parsing, help text, usage errors | 1 |
| Builders | `bon` 3.10 | Constructors with many optional fields | 1 |
| Property tests | `proptest` 1.12 | Hand-picked edge cases | 1 |
| Snapshot tests | `insta` 1.49 | Expected-output strings | 1 |
| Process isolation | `hakoniwa` 1.8 | Namespace, Landlock, seccomp and cgroup setup | 2 |
| Git | `git2` 0.22 | Calls to the `git` program | 2, 4 |
| Path allow and deny lists | `globset` 0.4 | Protected-path matching | 2 |
| Content hashes | `blake3` 1.8 | Contract and artifact fingerprints | 2 |
| Model calls, agent loop, tool calling | `rig-core` 0.48 | Provider clients, retry on tool errors, streaming | 3 |
| Prompt templates | `minijinja` 3.1 | String building | 3 |
| File walk that honours `.gitignore`, and search | `ignore`, `grep-searcher` | The agent's find and grep tools | 3 |
| Fake HTTP server for tests | `wiremock` | A fake model server | 3 |
| GitHub | `octocrab` 0.55 | Calls to the `gh` program | 4 |
| Concurrency limits, timeouts, retry with backoff | `tower` 0.5, `backon` 1.7 | WIP limits and retry loops | 5 |
| Rate limits | `governor` 0.10 | Token buckets for hosted model quotas | 5 |
| Durable execution (if the spike passes) | `restate-sdk` 0.13 | Crash recovery and exactly-once steps | 5 |
| Dependency graph of the crate under work | `guppy` 0.19, `petgraph` 0.8 | "Which lanes does this change touch" | 6 |
| Changed-line counts | `tokei` 15 | The bead size check | 6 |
| Advisory database | `rustsec` 0.34 | Calling `cargo audit` | 8+ |
| Public API diff | `public-api` 0.53 | Calling `cargo public-api` | 8+ |
| Deterministic network simulation | `turmoil` 0.7 | A fault-injection harness for the scheduler | 5 |
| Terminal dashboard | `ratatui` | A web UI | 8+ |

Rules for adding a library:

- Prefer one already in Lewis's catalog of 348.
- Pin the version in `[workspace.dependencies]`. Crates never pin their own.
- `rig-core` is before 1.0 and changes often. Only `scarlett-gen` may import it, behind the `Generator` trait, so an upgrade touches one crate.

## Where each principle lands

Every principle in the design has a concrete mechanism and a plan that builds it. A principle with no row here is not being built.

| Principle (design section) | Mechanism in Scarlett | Built in |
|---|---|---|
| Outcome over output: the outcome is spec clauses proven within budget (1, 17) | `SPEC-NNN` clauses, `spec_NNN_*` test names, key results with executable checks | Plan 1 (naming, `goals.yaml`); design Phase 4 (outcome station) |
| Outcome Loop and feedback (3, 6) | Rerun each goal's checks at the merge commit; store the change per bead | Plan 1 (`outcome_sample` table); design Phase 4 |
| Planning loop, hypothesis on every bead (4, 7) | `bead.hypothesis` is `not null`; `variant_group` for candidate sets | Plan 1 (schema); design Phase 4 |
| Four flow metrics and the constraint (5, 10) | Append-only event log; `scarlett report flow` gives time, velocity, load, efficiency, wait per station and the constraint | Plan 1 |
| Plan vs actual, Flow Distribution (8) | `flow_item` and `plan_type` on every bead | Plan 1 (schema); design Phase 5 (scoreboard) |
| Capacity from history, not hope (9) | Velocity from the log feeds planning | Plan 1 (data); design Phase 4 |
| Improvement loop (11) | Failure classes counted per week; one constraint picked | Plan 1 (classes on events); design Phase 8 |
| Outcome Tree and budgets (12) | Budget in `goals.yaml`; `budget_ledger` per node, tier and period | Plan 1 (schema, file); design Phase 6 |
| Unified cadence (13) | Daily scoreboard, weekly constraint pick | Design Phase 5 |
| Outcome domains (14) | `domain` on every objective and bead | Plan 1 (types); design Phase 4 (presets) |
| One-piece flow, pull, WIP limits (15) | Per-station `limit` in `factory.yaml`; a station pulls only when the next has room | Plan 1 (config); Plan 5 (enforcement) |
| Stop the line (15) | Red `main` pauses lanes that touch the affected crates | Plan 6 |
| Small batches (15) | `bead.max_changed_lines: 300`, counted with `tokei` | Plan 1 (config); Plan 6 (check) |
| Tiered routing with escalation (16) | Station-to-tier table and `cheap_tries` in `factory.yaml` | Plan 1 (config); Plan 5; design Phase 6 |
| Contract principle: locked tests the worker cannot edit (16) | Protected paths matched with `globset`; contract fingerprint with `blake3` | Plan 2; design Phase 3 |
| Rust excellence standard (17) | Clippy denials, `cargo-deny`, nextest `spec` profile, mutation testing, property tests | Plan 1 (applied to Scarlett itself); Plan 6 (applied to products) |
| Control loop: sensors, actuators, error signal (18.1) | Sensors are the event log; actuators are the settings in `factory.yaml`; the error signal is key-result gap | Plan 1 (sensors, settings); Plan 5 (acting on them) |
| Bitter Lesson: permanent machinery, temporary scaffolding (18.2) | Every model station must state a `reason` and a removal `metric` or the config is rejected | Plan 1 (`Rule::ScaffoldingUnjustified`) |
| Generator behind one interface (18.3) | `Generator` trait; `rig-core` imported by one crate only | Plan 3 |
| Goodhart: visible, holdout and reality checks (18.4) | Holdout runner the generator never sees; failures report the clause id only | Design Phase 3 |
| Open decisions on every contract (18.5) | Typed record: assumption, unspecified, ambiguity, env dependency, unverified, conflict | Design Phase 3 |
| Protected core and three authority levels (18.6) | `scarlett-core/` crates; later its own repository; agents cannot write protected paths | Plan 1 (layout); Plan 2 (path guard); design Phase 2 |
| Typed failure responses (18.7) | `FailureClass` is a closed enum; a `fail` event without a class cannot be built or stored | Plan 1 (type and database check); design Phase 6 (responses) |
| Near-miss accounting and evidence levels (18.7) | `near_miss` and `evidence` on every event | Plan 1 |
| Independent layers (Swiss cheese) (18.7) | Gate, review, holdout and outcome check fail for different reasons | Plan 6; design Phase 3 and 4 |
| Scaffolding removal experiment (18.8) | Replay suite run with one piece of scaffolding switched off | Design Phase 8 |
| Exploring share (18.8) | `routing.exploring_share: 0.05`, capped at 0.5 by validation | Plan 1 (config); design Phase 6 |
| Capacity, slack at the constraint, preemption (18.9) | Merge limit fixed at 1; priority classes | Plan 1 (`Rule::MergeLimit`); Plan 5 |
| Crash-only stations, event sourcing (18.11) | State is rebuilt from the log; `append` is idempotent on `bead:station:kind:attempt` | Plan 1 (log); Plan 5 (restart) |
| Test oracles: property, round-trip, differential (18.11) | `proptest` invariants on ids and on the flow calculation | Plan 1; design Phase 3 (for products) |
| Amdahl's law and coupling (18.11) | Lanes split by crate dependency graph (`guppy`); the serial merge is measured as the constraint | Plan 1 (measurement); Plan 6 |
| Statistical process control (18.11) | Control limits on flow time and first-pass yield before reacting | Design Phase 5 |
| Gall's law (18.11) | Each plan ships something that works alone; nothing is built on an untested layer | This roadmap |
| Information hiding (18.11) | One crate per decision likely to change (`rig-core`, sandbox backend, Git library) | Plans 2, 3 and 4 |
| No shell | Clippy denies `Command::new`; `cargo-deny` bans shell crates; checks are argv | Plan 1 |

## Open decisions that later plans need

| Decision | Needed by | Default if Lewis says nothing |
|---|---|---|
| Sandbox backend | Plan 2 | `hakoniwa` first, libkrun microVM later behind the same trait |
| Model names and endpoints per tier | Plan 3 | Placeholders in `examples/factory.yaml`; real values stay out of the repository |
| Durable execution | Plan 5 | One-day Restate spike, then decide |
| Own repository for the protected core | Design Phase 2 | Stays in `scarlett-core/` in this repository until then |
