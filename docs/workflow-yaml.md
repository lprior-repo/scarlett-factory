# Native YAML workflow parity

## Target and evidence boundary

Users author **Scarlett YAML only** (`version: scarlett/v1`), validate it before admission, run it through the native durable owner, inspect results and an accessible diagram, and recover without repeating accepted effects. YAML lowers to the existing checked graph; there must not be a second execution engine or an unchecked admission path. No `.vl` frontend or DOT implementation is part of this target. Comparison-project names belong in this document, not production identifiers or user-facing workflow syntax.

Baseline comparison: Scarlett `e08ec4d5`, sibling Velvet `ffbbbc288`, plus subsequent working-tree changes. The implementation coordinator reports **1,031 passed, 0 failed, 1 ignored** for `scarlett-flow` after the structured-lowering refactor. The ignored test is not a pass. Structured `together` and ordered `choose` now support the bounded subsets below; this pure-engine result does not certify mounted browser behavior, durable recovery, Titania verification or full reference parity.

The reference is the **existing YAML runtime**, not the experimental compact-language specifications. Read its [runtime quickstart](../../Velvet/README.md#existing-yaml-runtime), [examples](../../Velvet/examples/README.md), [step parser](../../Velvet/crates/vb_yaml/src/yaml_ast/parse_steps.rs), and [checkpoint fixtures](../../Velvet/crates/vb_runtime/tests/fixtures/checkpoint). These sibling links require the adjacent checkout. Reference documentation itself limits collection concurrency: `at_once` is a ceiling and the current deterministic driver processes items serially. Parity must compare observable behavior, not imply concurrency the reference does not deliver.

The broader destination is near RunApi and AgentApi workflow feature parity, **YAML first**, not merely this reference YAML subset. See the existing [design §22.1](superpowers/specs/2026-12-24-scarlett-factory-design.md#221-port-run-api-workflows-through-petri) for integration ownership and engine-adoption constraints. This document does not silently change that architecture decision. The separate `docs/native-workflow-goals.md` checklist tracks cross-framework goals; this matrix tracks the native YAML slice and its evidence.

## Current user-facing contract

[parallel.yaml](../crates/scarlett-flow/examples/parallel.yaml) is the concrete native starting point: a manual workflow calculates 20, forks into 40 and 2, joins them, and finishes with 42. In the implemented DAG profile:

- `steps` is an ordered list of unique IDs. Omitted `needs` means the previous step; `needs: []` creates an entry. Dependencies must name earlier steps.
- `set: {output: answer, value: "expression"}` and `finish: {result: answer}` lower to checked nodes. The finish result producer must be a dependency, and finish must be last.
- Expressions use native bindings such as `nodes.seed.output` and declared output references such as `$base`. Unknown output references are rejected; `$vars`, typed input declarations and arbitrary reference nested bodies are not automatically migrated by changing a version marker.
- Manual triggering is supported. Unknown keys, malformed expressions, duplicate YAML keys, unsupported triggers and invalid dependencies are errors, not ignored extensions.

The [loader](../crates/scarlett-flow/src/yaml.rs) also accepts an existing `nodes` graph form. That form exposes more IR features than `scarlett/v1` steps; its existence is not evidence that the structured source profile supports them. [DAG lowering](../crates/scarlett-flow/src/yaml/dag.rs), [node parsing](../crates/scarlett-flow/src/yaml/node.rs), and [serial lowering](../crates/scarlett-flow/src/yaml/serial.rs) are the relevant boundaries.

### Structured syntax and limits

[structured.yaml](../crates/scarlett-flow/examples/structured.yaml) produces 42. A `together` step has `id`, optional `needs`, and `together: {branches: [...]}`. Each branch has a unique nonblank `label` (at most 128 bytes) and nonempty serial `steps`. Branches start at the fork; the following step defaults to depending on all branch tails. For example, with a preceding `set` output `base`:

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

[branching.yaml](../crates/scarlett-flow/examples/branching.yaml) demonstrates the exact choice form: `choose.branches` is an ordered list of `{when: "expression", steps: [...]}`; `choose.otherwise` names the immediately following top-level fallback step. The first true predicate wins (the example returns 2 for score 15). A branch may end in `finish` or continue. `choose.otherwise` is either a step id (the immediately following step, which every continuing branch then joins) or `{steps: [...]}` (a branch of its own, joined by `<id>__join` with `join: any`). `choose` and `together` nest in each other up to depth 2; a third level is rejected with a source location. After a choose, a later step may reference a branch output only when every continuing path defines it (published through `<id>__<output>`, which takes the path that ran); otherwise loading fails with "output is not provided by every choose branch". `finish` is not allowed inside `together`. Branch-local names need not leak into another branch. AgentApi runs every true branch; Scarlett runs the first.

Unknown keys, invalid references and malformed structures retain source diagnostics rather than falling back to another parser. Expanded graphs remain bounded by 2,000 nodes and 10,000 edges; labels, expression bytes and strict YAML parsing have their own bounds. Diagnostics may identify the containing step for a lowered-graph error rather than an exact expression token. The web calculation limits below are intentionally much smaller than the general checked IR limits.

### Native UI preview and explicit calculation start

The native workflow UI accepts YAML for a preflight diagram without creating a run. Preview is not execution and has no recorded outcomes. Starting requires an explicit user action and approval; neither loading YAML nor previewing it starts work. The server authorizes the project and submits a durable run with an idempotent request ID. An operator must separately provision the native database/owner and run `scarlett-flow serve`; the UI does not launch the service or provision a worker automatically.

The UI start path is **pure calculation only**: at most **128 expanded nodes and 512 edges**, an explicit finish, default root scope, single-firing `noop` nodes and deterministic first-match routing. It rejects process/model calls, waits, workspace scopes, retries, loops/restarts, fanout, dynamic splicing and nonempty params/env defaults. It supplies an empty input context. Both source endpoints require JSON with a **1 MiB total request-body limit**, including JSON escaping and metadata—not a promise that a 1 MiB YAML string fits. See [calculation admission](../crates/scarlett-runtime/src/flow/owner/api/calculation.rs), [start handler](../crates/scarlett-server/src/api/http/api-builder-routes/native_flow/start.rs), and [request limits](../crates/scarlett-server/src/api/http/api-builder-routes/native_flow/common.rs). General runtime capabilities are not automatically exposed through this UI.

### Step policies and failure behaviour (structured `steps`)

A leaf step that runs an action (`run`, or a `step` other than `noop`) accepts:

- `retry: {attempts, delay|initial, factor, max, ...}`: the node retry of the graph form, with `attempts` capped at 100. The engine never retries `uncertain`, `worker_lost` or `workspace_lost` failures.
- `timeout: <duration>`: lowered to `budget.timeout`; the runtime enforces it per attempt and a timeout reports `timed_out`.
- `on_error: [steps]`: 1 to 64 handler steps run when the step fails or times out after its retries. The first handler receives `{status, output, class, kv, original}` of the failed attempt as `input` (for example `$input.status`, `$input.output.code`). Handlers cannot declare `needs`, `on_error`, `finish`, `ask`, `together`, `choose`, `for_each`, `splice`, `retry` or `timeout`.

`retry`, `timeout` and `on_error` are rejected with a message naming the rule on every step that is not a `run` or engine step (`set`, `ask`, `finish`, `noop` and bare steps), and `timeout` with an explicit `budget`. `retry`, `timeout` and `on_error` in a workflow that uses `choose` are rejected at load with the step's line; generated fork and join nodes take no policies.

Steps that follow an action step run only when it succeeded (`success`, `partial_success`) or was skipped by `if`; a skipped step never stops the steps after it. A failed action step with no handler therefore stops its dependants, unless the author set `tolerates_failure: true` on it without `on_error`, which lets the next step run as if it had succeeded; the run ends Failed, including when a `finish` step exists (it never ran). A step with `on_error` tolerates its own failure: after the handlers succeed, execution rejoins the following step (default sequence only, with `join: any`) and the run can end Success. A failed handler fails the run. Outputs bound inside a handler are not visible to later steps and are rejected at load time. A `for_each`, `repeat` or `reduce` directly after an `on_error` step runs whether the step failed or succeeded. An explicit `needs` on the following step does not rejoin the handler. In workflows that use `choose`, a `set` whose expression can fail at run time stops the steps after it, like everywhere else.

Failure routing: a step whose outcome can fail at run time (`run`, any engine step, or a `set` whose expression is not a pure literal) passes control to its successors only when it succeeded, so a failed `set` stops the steps after it. Literal `set` steps and generated fork and join nodes keep unconditional edges. A run stored before this lowering keeps resuming on its stored graph. A child start pinned by name or digest uses its stored graph after checking its digest and input, so an idempotent retry does not recompile it. [yaml_failures](../crates/scarlett-flow/tests/yaml_failures.rs) covers division by zero, a missing field and a wrong type, with and without `finish`, at top level and inside `together`.

A serial node-form `for_each` with `tolerates_failure: true` appends `{status, output}` for a failed, timed-out, skipped or cancelled item and continues; successful items and items skipped by `if` retain their ordinary output shape. Without tolerance, a worker-reported skipped or cancelled item fails the run instead of silently stopping the loop. An `if` skip still advances and publishes its ordinary null output. Structured `for_each` instead publishes null for a tolerated failure.

The graph `nodes` form is unchanged: an action node that fails still runs its `next` node, and with a `finish` node the run ends Success.

Expressions that read `nodes.<name>.output|status|generation|attempts` or `nodes['<name>']...` for a name that is not a node are rejected at load time with the node's line (`UnknownNodeReference`). Dynamic `nodes[expression]` and a bare `nodes` are accepted. A copy name `base#n` is accepted only when `base` is a fan-out node, otherwise it is an unknown reference. The check applies to YAML loading only.

## Coverage and gap matrix

| User capability / reference evidence | Native evidence | Status and acceptance still needed |
| --- | --- | --- |
| Strict YAML → checked numeric graph; reference `vb_yaml` and `vb_compile` | `yaml::load` → `check_yaml`; [yaml_guards](../crates/scarlett-flow/tests/yaml_guards.rs), [yaml_locations](../crates/scarlett-flow/tests/yaml_locations.rs), [yaml_limits](../crates/scarlett-flow/tests/yaml_limits.rs) | Implemented foundation. Extend source-location and expansion-limit checks for every structured construct. |
| Manual, set, finish; reference `examples/minimal.yaml` | [yaml_dag](../crates/scarlett-flow/tests/yaml_dag.rs): `dependency_edges_form_a_diamond`, `parallel_yaml_executes_and_replays`, `rejects_ambiguous_or_invalid_dependencies` | Implemented DAG slice. Execution test asserts result 42 and replay snapshot equality; it is not a durable worker test. |
| Independent branches and join; reference `checkpoint/together.yaml` | Existing DAG fork/join and [yaml_workflows](../crates/scarlett-flow/tests/yaml_workflows.rs) routing-group tests | Supported serial-branch `together` subset; [yaml_structured](../crates/scarlett-flow/tests/yaml_structured.rs) covers lowering, execution and replay. Nested bodies/handlers remain unsupported. Durable failure/cancellation evidence and general structured concurrency remain separate obligations. |
| First matching conditional branch; reference [branching.yaml](../../Velvet/examples/branching.yaml) | Node-form `select`, structured choice lowering and [yaml_choices](../crates/scarlett-flow/tests/yaml_choices.rs) | Supported first-match terminal-branch subset with explicit following-step fallback. Tests cover the supported selection/replay contract; nested choices and nonterminal join continuation are not supported. Existing tiered/weighted routes are not automatically equivalent. |
| Bounded `for_each`, `repeat`, `collect`, `reduce`; reference `parse_steps` and checkpoint fixtures | Node-form fanout and serial `for_each`; structured `for_each`, `repeat` and `reduce` steps in the `scarlett/v1` steps profile; [yaml_iteration](../crates/scarlett-flow/tests/yaml_iteration.rs), [yaml_serial](../crates/scarlett-flow/tests/yaml_serial.rs), [fanout_patterns](../crates/scarlett-flow/tests/fanout_patterns.rs) | Structured steps covered. `for_each`: `items`, `max_items` (1-500), `concurrency` (1-500), `output`, and `value` or `step` with `config`; optional `when` (false skips the item, published as null) and `tolerate_failures` (a failed item is published as null instead of failing the run). Results are in item order; empty input publishes `[]`. `reduce`: `items`, `max_items`, `initial`, `value`, `output`, bindings `acc`, `item`, `index`. `repeat`: `initial`, `value`, exactly one of `until` or `while`, `max_iterations` (1-1000), `output`; reaching the limit fails the run. A literal list over its limit is rejected at load. A `repeat` or `reduce` step cannot be one of several `needs` (its token carries the last loop generation); loops cannot nest. `collect` and per-item paging limits are not done. |
| Action calls, ask/wait, retries and error handlers; reference `webhook_approval.yaml`, checkpoint `question`, `wait`, `handler`, `retry_*` fixtures | [question.yaml](../crates/scarlett-flow/examples/question.yaml) and [yaml_questions](../crates/scarlett-flow/tests/yaml_questions.rs) cover structured `ask` lowering, answer replay and rejection boundaries. See also [yaml_workflows](../crates/scarlett-flow/tests/yaml_workflows.rs) and [durable_flow](../crates/scarlett-runtime/tests/durable_flow/main.rs). | Standalone `ask: {question: 'Which release should ship?', output: selected}` accepts a nonblank literal of 1–4096 UTF-8 bytes without controls or templates. Only dependent steps can read the answer. No web start for `ask`; `choose` remains unchanged (only `set` and terminal `finish` actions). General action bindings, `wait`, `try_again` and full suspension/resumption parity remain outside this subset. |
| Typed inputs/vars/secrets, triggers and output mapping; reference YAML field/trigger parsers | Native params/env, expression and secret handling; [secret_expression](../crates/scarlett-flow/tests/secret_expression.rs) | Different source contract. Plan explicit native equivalents; do not silently accept webhook/schedule/event triggers or claim typed declaration parity. |
| Durable start, owner takeover, timers, recovery and cancellation | [owner_recovery](../crates/scarlett-runtime/tests/durable_flow/owner_recovery.rs), [crash_every_record](../crates/scarlett-runtime/tests/durable_flow/crash_every_record.rs), [timeout_race](../crates/scarlett-runtime/tests/durable_flow/timeout_race.rs) | Existing durable machinery. Each new YAML construct needs accepted-history replay, crash-cut, cancellation and duplicate-result tests through that owner. Unrun database tests are not evidence of passes. |
| Validation, comparison and graph inspection; reference CLI `validate`, `verify`, `diff`, `compile`, `graph`, `run-compiled` | Native [CLI](../crates/scarlett-runtime/src/bin/scarlett-flow/commands.rs) provides `validate`, `shadow`, `compare`, `start`, `show` | Different tool contract. Static verification profiles, semantic diff exit codes and portable compiled artifacts are not established equivalents. Decide native commands and artifact identities before claiming parity. |
| Visual inspection without a second graph language | [visualization](../crates/scarlett-runtime/src/flow/owner/visualization.rs), [native HTTP read tests](../crates/scarlett-server/tests/native_flow_reads.rs) | Native HTML/SVG exists: edges, keyboard links, expandable outcomes, escaping and malformed-report rejection. Require source-level branch/group labels and selected/skipped states for new lowering, authenticated run access and actual browser evidence; synthetic nodes must not obscure author intent. |
| Trusted verification of a proposed code change | [yaml_verified_change](../crates/scarlett-flow/tests/yaml_verified_change.rs), [judge receipt tests](../crates/scarlett-runtime/src/flow/steps/sandbox/verdict/tests.rs), CLI worker judge options | Titania integration exists separately from language parity. A successful process exit cannot approve a change. Require complete ordered passing receipts tied to the candidate and operator-owned tools/base; compilation or unit tests alone do not certify a change. |

## Runnable acceptance commands

Run from the Scarlett root. In addition to the pure-engine result above, the coordinator reports **9/9 passing `native_flow_reads` tests with `--include-ignored`**, including three Chromium journeys and explicit production `Owner::run` execution yielding 42. The reported focused suites also passed **45 owner tests, 5 native web tests and 23 native server tests**. These observations cover the tested subset, not full language parity or a Titania certificate. CDP screenshots were retained under `target/qa-native-final-shots/`.

The commands below reproduce the relevant checks; unlisted capabilities are not certified by these counts. The first group needs the repository Rust toolchain and dependencies, but no live provider or database:

```sh
cargo test --locked -p scarlett-flow --test yaml_dag --test yaml_guards --test yaml_locations --test yaml_limits
cargo test --locked -p scarlett-flow --test yaml_workflows --test yaml_serial --test yaml_verified_change
cargo run --locked -p scarlett-runtime --bin scarlett-flow -- validate --yaml crates/scarlett-flow/examples/parallel.yaml
cargo test --locked -p scarlett-runtime --lib flow::owner::visualization::tests
cargo test --locked -p scarlett-runtime --lib flow::steps::sandbox::verdict::tests
```

The supported-subset examples are [structured.yaml](../crates/scarlett-flow/examples/structured.yaml) and [branching.yaml](../crates/scarlett-flow/examples/branching.yaml). Reproduce the subset and full pure-engine checks with:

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

## Progression to feature parity

1. **Keep the baseline green.** Preserve existing DAG and node-form callers, strict diagnostics, checked admission and replay. Retain the 42-result example as a small independent regression.
2. **Preserve and extend the supported structured slice.** Keep `yaml_structured` and `yaml_choices` execution/replay and rejection tests green. Add broader nested semantics only with an explicit contract, bounded lowering, source diagnostics and failure/cancellation coverage; current subset support does not imply arbitrary reference YAML compatibility.
3. **Make the slice observable and durable.** Exercise the same YAML through native owner/worker execution, restart at recorded boundaries, inspect scoped results, and verify source-level diagram navigation and statuses. Obtain Titania receipts when the workflow changes code; routing evidence and code certification are different claims.
4. **Close the remaining YAML rows incrementally.** Specify inputs/bindings, action/suspension, handlers/retries, bounded collections and triggers as independently testable contracts. For each, port representative reference YAML into native syntax, state deliberate semantic differences, and compare terminal values, selected paths, errors and recovery—not implementation names or storage format.
5. **Declare parity only against an enumerated corpus.** Every matrix row must name admitted and rejected examples, expected observations, commands, actual results and known deviations. Include lifecycle/operator tools and visual inspection, not just parsing. The experimental compact language and DOT remain outside scope; unsupported YAML must continue to fail explicitly.
