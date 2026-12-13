# Scarlett Rust Rewrite: Roadmap and Library Map

This is the index for the tactical plans. Each plan below produces working, tested software on its own and is written out in full just before it is executed, so later plans can use what earlier ones learned.

**Spec:** https://claude.ai/artifact/SLcePhKxSKSNinaK5V4NEN (the design doc, "Scarlett Factory: Output to Outcome Operating System"). Section numbers below refer to it.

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

## Open decisions that later plans need

| Decision | Needed by | Default if Lewis says nothing |
|---|---|---|
| Sandbox backend | Plan 2 | `hakoniwa` first, libkrun microVM later behind the same trait |
| Model names and endpoints per tier | Plan 3 | Placeholders in `examples/factory.yaml`; real values stay out of the repository |
| Durable execution | Plan 5 | One-day Restate spike, then decide |
| Own repository for the protected core | Design Phase 2 | Stays in `scarlett-core/` in this repository until then |
