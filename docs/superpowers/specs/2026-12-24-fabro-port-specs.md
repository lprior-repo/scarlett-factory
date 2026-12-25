# Fabro port specs

One spec for each port in the [plan](../plans/2026-12-24-fabro-harvest.md). Sources and commits are listed there. Requirement numbers are stable, so a card can name the ones it covers.

**In every spec:** "Take" is the source to copy or port. "Into" is where Scarlett calls it. "Remove" is what the same change deletes.

## S0. First batch (in the patch)

**Built:** the engine, graph types, workflow reader, secret scanner and commit labels.

- **S0.1** Cargo output is scanned for secrets before it is cut to size, so half a key can't survive a cut.
- **S0.2** Text read from repository files is not scanned. Changing it would break edits that must match the file.
- **S0.3** Candidate commits end with `Scarlett-Task: <task id>`. Protected commits keep the exact message their release owner approved.
- **S0.4** Saved graphs load when serde_json's `arbitrary_precision` is on, as it is in the server.
- **S0.5** The runner refuses a workflow that uses a step it can't perform.

## S1. Run workflows on Petri

**Built:** Petri's whole run layer is copied to `vendor/petri`: store, driver, execution, runtime and the steps that need no sandbox. `scarlett-workflow` adds Scarlett's own steps, and `scarlett-runtime/src/pg/workflow_store.rs` saves runs in Postgres. The three tables are created at startup.

**Not built:** the dispatcher doesn't start workflows yet. See S1.10.

### Saving

- **S1.1** Events are stored as `json`, not `jsonb`, and sent as text. `jsonb` rewrites numbers, reorders keys and refuses some text, so a replay would not match.
- **S1.2** One writer owns a run. It holds a Postgres lock on its own connection and writes only through that connection. If the connection drops, the lock ends and the old writer can't write again. There is no timeout or heartbeat.
- **S1.3** Writing the same event twice stores it once. A different event in the same place stops the run.
- **S1.4** Every earlier event is saved before a step calls a model or runs a test.
- **S1.5** A run keeps its own copy of the workflow. Editing the file never changes a run in progress.

### Steps

- **S1.6** Each model call and test run has a key that stays the same after a crash. The worker must return the first result for a key it has already finished.
- **S1.7** A script is read as `cargo test --locked -p <package> [<filter>]` or `cargo check --locked -p <package>`. Anything else is refused before the run starts.
- **S1.8** No workflow text reaches a shell. The environment that Petri gives each step refuses every process.
- **S1.9** Each model gets a short summary of the steps before it, including the last test output.

- **S1.16** A step result over 100 KB is stored once, and later events hold only its name. So do fork results over 4 KB. Without this, a loop around a fork copied every earlier result into every branch: one 47-step run used 3 GB.
- **S1.17** When a reply is rejected, the correction carries on the same conversation. `Ask.continues` names the earlier call, and the worker must add to that conversation.
- **S1.18** Steps at `full` fidelity on one thread share a conversation. After a failed step, a restart or a change of model, the next step gets a summary instead.
- **S1.19** `Ask.access` is `ReadOnly`, `ReadWrite` or `Full`. The worker must enforce it. Only `Full` may run commands.
- **S1.20** If the caller drops a run, its model calls and open questions stop, and the run can be continued.

### What a workflow file can declare

| Works, and is tested through the whole engine | Refused when the file is read, with the reason |
|---|---|
| Model, provider, effort, speed, token limit and fallbacks, by step, stylesheet or `workflow.toml` | Any script except the two Cargo commands |
| Goals, inputs and defaults from `workflow.toml` and `.fabro/project.toml` | Languages other than shell, and `stdin`, `env` or `output_schema` on a script |
| Prompts, imports and child workflows from other files | Outside agents (`acp`), MCP servers and hooks |
| Replies held to a JSON Schema, with corrections | A file that approves its own questions, picks a dry run or sets sandbox variables |
| Shared conversations between steps | Conditions with brackets, or on `internal.*` values such as `internal.node_visit_count` |
| Conditions, labels, weights, random choice and default paths | Settings and attributes Fabro doesn't have |
| Side-by-side steps, one step per list item, and joins | |
| Loops, visit limits, goal gates and restarts | |
| Retries, timeouts, waits and three access levels | |
| Questions with choices, several choices or free text, deadlines and defaults | |

`run.environment` and `run.clone` are ignored with a warning, because Scarlett chooses the sandbox and makes the checkout.

Petri accepts brackets and `internal.*` in conditions, but the condition then never holds and a loop runs to its limit. Fabro's own tutorial does this, so Scarlett refuses it. Use `max_visits`.

A failed step still follows a plain arrow. That is Fabro's rule, so a workflow must say what happens on failure. Set `on_failure="exit"`, or add a path with `outcome=failed`.

### Reaching a run from outside

- **S1.21** `Controls` cancels a run, pauses and continues it, or talks to one agent step. A pause survives a restart.
- **S1.22** Guidance waits for the model's current answer, then joins the same conversation. An interrupt stops the model at once.
- **S1.23** Prompt steps and tests can't be talked to. A message to one is accepted and has no effect, as in Fabro.
- **S1.24** `Workflow::dry_run` follows a workflow with no model, test or person. `Workflows::inspect` replays a saved run and reports every step.

### How closely it matches Fabro

| Check | Result |
|---|---|
| 24 runs recorded from the real Fabro program | 24 end the same way, with the same path, outcomes and values. Three of them record where Petri differs from Fabro on purpose, and Scarlett matches Petri. |
| Fabro's order for settling the last retry | 10 cases match |
| 118 workflow files in Fabro's repository | 62 run in a dry run. 29 more would, but use shell scripts. The other 27 are refused with a reason. |
| 35 files Petri also publishes results for | Same final status for all 35, with their shell scripts swapped for Cargo |

`FABRO_CHECKOUT=<path> cargo test -p scarlett-workflow --test fabro_parity -- --ignored` repeats the third check.

### Connecting the dispatcher

- **S1.10** Write a `Worker` in the server. `ask` queues a normal kickoff with the step's key as its kickoff key, then waits for `scarlett.kickoff_completion`. The existing spending limits, leases and model checks then apply without changes.
- **S1.11** Built: `turn/workflow_check.rs` runs a check in the build sandbox. A run where no test passed is a failure, even if Cargo succeeds.
- **S1.12** Two changes are needed first. A kickoff must accept the model its workflow step chose, and finishing a kickoff must not move the card until its workflow ends.
- **S1.13** A project setting names the workflow. With no setting, the old path runs.
- **S1.14** A finished workflow means "ready to publish". The signed verifier still decides.
- **S1.15** After 20 cards publish this way, make it the default and delete the old engine.

**Remove:** Scarlett has an older workflow engine: `scarlett-core/src/board_workflow` and `workflows` (8,400 lines), `scarlett-runtime/src/pg/workflow_*` apart from the new store (6,100 lines), and the workflow API files in the server (9,600 lines). These counts include comments and tests. Check each caller before deleting.

**Tested with made-up workflows** (`tests/random.rs`): each one runs twice and must match, then crashes again and again until it finishes, then is cancelled at a random moment. `SCARLETT_RANDOM_RUNS` sets how many. The reader also gets damaged files, and the script reader gets hostile commands.

**Tested by hand-written cases:** a crash after every write ends the same way with no second model call. The Postgres store passes Petri's own store tests. A run survives losing its database connection at three different steps. One card runs through `implement.dot` with real Cargo, the real sandbox and Postgres, with a crash halfway. Only its models are scripted.

## S2. Stop repeated failures

**Built:** Petri's circuit breaker runs in every workflow.

- **S2.1** The same step failing with the same reason counts toward a limit. Numbers and commit hashes are ignored when comparing reasons.
- **S2.2** A failed test always counts as a real failure, even if its output contains a word like "timeout".
- **S2.3** Set the limit with `loop_restart_signature_limit`. The default is 3. The new workflows use 2.
- **S2.4** Moving to a stronger model is written in the workflow, as `implement.dot` does. The breaker only ends loops.

## S3. Notice stalled runs

**Built:** Petri's watchdog runs in every workflow.

- **S3.1** A run with no activity for `stall_timeout` is cancelled. The default is 30 minutes.
- **S3.2** The clock stops while a run waits for a person.
- **S3.3** Not built: a long model call or test must report progress, or it looks stalled. The worker in S1.10 has to send it.

## S4. Changing models after an error

**Dropped.** `scarlett-router` already retries, paces itself and moves to another seller. A second set of rules would compete with it.

## S5. Spend fewer tokens in a turn

**Built, and live in every agent turn:**

- **S5.1** When a model repeats the same tool calls in a cycle of one, two or three rounds, it is told so. Ported from Pebble, with a window of 6 rounds instead of 10 so a local model hears sooner.
- **S5.2** A patch still applies when its context has the wrong indentation, or curly quotes and dashes.
- **S5.3** If a loose match fits two places, the patch is refused.

**Dropped:** Scarlett already limits tool output by its JSON size, and its own compaction reuses the provider's cache.

## S6. Settings for each model family

**Take:** the design of `pebble-coding-agent/src/profiles`, plus the `gpt6` profile.
**Into:** `turn/role_config.rs` as a `ModelProfile`.

- **S6.1** A profile sets the system prompt, the edit tool, the tool list, the history limits and the compaction point.
- **S6.2** The role decides what an agent may do. The profile decides how it is asked. A profile can never add a tool the role forbids.
- **S6.3** Ship three profiles: local Qwen, GPT-6 (Luna and Sol) and a default.
- **S6.4** The Qwen profile is new, because pebble has none. Start with fewer tools, shorter instructions and one edit format.
- **S6.5** Each run records its profile name and version.

**Tests:** run 20 cards with and without the Qwen profile. Keep it only if more publish unaided for the same or lower cost.

## S7. Workflows

**Built** in `crates/scarlett-workflow/workflows`. All three are tested with scripted answers, not real models.

| File | What it does |
|---|---|
| `implement.dot` | Local model, local repair, Luna, Sol, with tests after each |
| `simplify.dot` | Three reviews side by side, then one step applies them and repairs the tests |
| `definition-of-done.dot` | Checks a spec clause by clause and fixes gaps until all are met |

- **S7.2** A model that is down never counts as finished work. `implement.dot` skips to the next model, and the other two fail the run.
- **S7.3** `definition-of-done.dot` ends only on a clear Done.
- **S7.1** Not built: check that `simplify.dot` really removed lines, and keep the earlier version if it didn't. The prompt only asks for it.

## S8. Ask a person

**Built** in the engine: a `hexagon` step pauses the run, offers one choice for each path, and never treats silence as a yes. A restart asks again.

- **S8.1** Not built: show the question in the decision queue. Write an `Interviewer` in the server that creates a decision and waits for its answer.

## S9. Fork a run

**Built** as `Workflows::fork`. It copies a run up to a step and runs that step again. The source run doesn't change.

- **S9.1** Not built: an operator command, and restoring the Git tree from that step.
- **S9.2** A fork uses the source's workflow, so trying another model needs a way to override it.

## S10. Fake model servers

**Take:** `twin-core` and `twin-openai` from `lithoscomputer/twins`.
**Into:** a test-only crate.

- **S10.1** Tests script replies, errors, slow streams and cut-off streams.
- **S10.2** The fake server records each request, so tests can check exactly what was sent.
- **S10.3** Tests never reach the internet.
- **S10.4** First list what `verification/legacy-rust/parity/fake-provider` covers (1,287 lines). If it already does S10.1 to S10.3, skip this port.

**Remove:** the fixture that loses the comparison.

## What to do next

| Order | Spec | Why |
|---|---|---|
| 1 | S1.10 to S1.14 | Nothing in S1, S2, S3, S7, S8 or S9 helps a real card until the dispatcher uses it |
| 2 | S3.3, S8.1 | Needed before long runs or human steps |
| 3 | S1.15 | Deletes the older engine |
| 4 | S6 | Needs real cards on your GPUs to measure |
| 5 | S9.1, S9.2, S10 | Useful once workflows are in daily use |
