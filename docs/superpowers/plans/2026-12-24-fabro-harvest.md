# Taking Fabro's best code into Scarlett

**Goal:** move the valuable parts of Fabro and its sister repos into Scarlett as code Scarlett owns, and delete what they replace.

The [specs](../specs/2026-12-24-fabro-port-specs.md) give the exact requirements for each part, what is built and what is not.

## Rules for every step

1. **Port into the live path.** A step is done when Scarlett calls the code, not when it compiles.
2. **Delete the old version in the same step.** If nothing can be deleted, say why on the card.
3. **Pin the source.** Copy from the commits below and record each change in `vendor/README.md`.
4. **Keep the licenses.** Copied files keep their copyright and license text.
5. **Use Petri as the workflow library, from a pinned copy.** Don't write a second engine. A direct dependency doesn't work yet: it brings a sandbox and a model client that Scarlett doesn't use, and it can't load saved workflows with Scarlett's JSON settings.
6. **Checks run locally through Moon.** Skip their GitHub workflows, `mise` tasks and Python scripts.
7. **Test with Scarlett's JSON settings.** The server turns on serde_json's `arbitrary_precision`, which broke five Petri tests that pass on their own. Test copied crates together with `scarlett-core`.

| Source | Commit | License |
|---|---|---|
| `fabro-sh/fabro` | `f4df4ee328ed9b094a94a4b41c079d5d214c7b98` | MIT |
| `lithoscomputer/petri` | `6953f64718626bade77fe01238e3af5fce58494e` | MIT or Apache-2.0 |
| `lithoscomputer/pebble` | `9a4a14e8b53eb5e59ece5cf5e6625612ae0a2a4e` | MIT |
| `lithoscomputer/lithos-llm` | `ade83a2ca266cf540b3d331a374f2a6a8a03da4b` | MIT or Apache-2.0 |
| `lithoscomputer/twins` | `86b4e0e178eaabb61d71019c878bc75f28b7eaca` | MIT |

## Taken

| Piece | From | Where it runs today |
|---|---|---|
| Secret scanner | Fabro | Every Cargo job, before a model or the database sees the output |
| Commit labels | Fabro | Every candidate commit |
| Repeated tool call warning | Pebble | Every agent turn |
| Looser patch matching | Pebble | Every patch an agent sends |
| Workflow engine, storage rules, retries, loop limits, stall watchdog, questions, forks, parallel steps | Petri | `scarlett-workflow`, tested but not called by the dispatcher |
| Running a workflow's Cargo checks in the build sandbox | Scarlett | `turn/workflow_check.rs`, same limit as above |
| Settings files, JSON Schema replies, shared conversations, steering, pausing, dry runs, storage for large results | Petri | Same limit as above |
| 24 recorded runs of the real Fabro program | Petri | Test suite |
| Simulator, store, parallel and step tests | Petri | Test suite |
| `simplify.dot`, `definition-of-done.dot` | Fabro | `scarlett-workflow`, same limit as above |

## Next

1. **Connect the dispatcher** (specs S1.10 to S1.14). It touches spending limits and how cards change phase, so do it as its own card with the full release gate.
2. **Send progress and questions** from the worker (S3.3, S8.1).
3. **Delete Scarlett's older workflow engine** (S1.15), about 24,000 lines with comments and tests.
4. **Add a Qwen profile** (S6) and measure it on your GPUs with 20 cards.

## Still worth taking later

| Part | From | When |
|---|---|---|
| Outside agents as workers (`acp`, about 1,500 lines) | Petri | If you want Claude Code or Codex to do a step |
| Fake OpenAI and Anthropic servers (7,350 lines) | `twins` | If the 1,287-line one in `verification/legacy-rust` falls short |
| SWE-bench workflow and score history | Fabro `evals` | When you want an outside measure of Scarlett |
| `patch-cves` and `semantic-port` prompts | Fabro | Once workflows run on real cards |

## Leave behind

| Part | App lines | Why |
|---|---|---|
| Hooks, MCP servers and skills in a workflow file | 2,600+ | They run commands or tools a workflow file chose. Scarlett decides that per role. |
| Fabro server, CLI and web UI | 60,000+ | Scarlett has its own |
| `sandbox-driver` and Petri's sandbox layer | 48,000 | Scarlett has a 6,000-line sandbox. Look again when jobs must run on other machines. |
| The rest of `pebble` | 40,000+ | Bigger than Scarlett's 24,000-line turn loop, and its tools run shell commands |
| `lithos-llm`, with its model fallback | 23,000 | `scarlett-router` already does this |
| GitHub Actions support | 14,000 | You don't use GitHub Actions |
| `sqly` and Fabro's SQLite stores | 7,000+ | Scarlett uses Postgres |

## Other engines

Checked on 24 December 2026. All three run workflows written as Rust functions. None reads workflow files.

| Engine | What it needs | Catch |
|---|---|---|
| `durare` | A library on Postgres or SQLite | Young: version 0.3 |
| `dbos` | A library on Postgres | Its makers call 0.6 a pre-production release |
| Temporal | Its own server, with a Rust SDK | Another service to run |

Petri costs about 45,000 lines in the repository. In return, a workflow is a file that can change without a rebuild, and Fabro's files, loop limits, goal checks, forks and questions work as they do in Fabro. If workflows can be Rust code instead, one of the libraries above would replace most of it.

## Size

The copied code is about 45,000 lines without comments, plus 27,000 lines of its own tests. Scarlett adds about 2,000 lines to connect it. Pay it back in this order:

1. Datasets, scores, experiments and vectors: about 19,800 lines with tests.
2. The older workflow engine: about 24,000 lines with comments and tests.
3. Generic agents, A2A and responses APIs: about 36,600 lines with tests.
