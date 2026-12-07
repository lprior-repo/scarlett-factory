# Scarlett Rust migration

This map tracks the **Scarlett-shipped Mastra Factory** in the wider Rust migration: the Factory service and background runtime, Dioxus/Wasm browser client, both Velvet workers, and their dependencies. The wider migration also covers packages in the pinned public Mastra workspace that Scarlett does not call. Until the lift and cutover pass, the existing Node entry points remain authoritative. The temporary N-API bridge is a test adapter, not a dependency of the target binary.

| Surface | Status | Evidence or next gate |
| --- | --- | --- |
| Merge approval eligibility | Native Rust library used by the merge worker | [`review-approval-rs`](review-approval-rs/) matched all 289 recorded cases and 100 generated/perturbed inputs. |
| Merge worker | Native Rust CLI and wrapper; TypeScript entry point removed | [`velvet-merge-rs`](velvet-merge-rs/) matched all 20 isolated CLI cases. The [service replay](parity/README.md#bounded-worker-service-loops) covers startup, saved deferral across restart, and SIGTERM during a gate. Signaling only the worker leaves the gate alive in both runtimes; signaling its process group also stops and reaps the gate. Effect parity against recorded original output is proven for empty boards and an HTTP 503 (request sequence, stdout, exit); malformed-JSON matches except the V8 `SyntaxError` wording. Effect parity for the git/gh/gate paths is proven against a stubbed toolchain (every tool call with its working directory, the saved state file, stdout, exit) for: merge and push in a fresh workspace, conflict refusal, gate failure with green main (refused and commented) and with red main (deferred), a moved head, a closed pull request, a refused push, and skipping already-refused or deferred heads. Real git/gh/moon behavior, live systemd behavior, real providers, and the full cadence remain unverified; a failed command's message matches the original's first lines but not its Node stack frames. |
| Factory feeder worker | Native Rust CLI and wrapper; TypeScript entry point removed | [`velvet-feeder-rs`](velvet-feeder-rs/) matched 15/15 isolated CLI cases. A [bounded service check](parity/README.md#bounded-worker-service-loops) covers startup, state after restart with Factory unavailable, and idle SIGTERM. Request-for-request parity with the original (bodies, stdout, `bd` calls) is recorded for lane provisioning with no ready bead, claiming and dispatching one ready bead, a retried then parked failed decision, a refused retry, decision paging, a canceled card (claim released) and a merged card (bead closed); live dependencies, the full cadence and other card/decision shapes remain unverified. |
| Factory HTTP process | [Checked-in loopback candidate](app/); selected native routes and Dioxus static assets in the lab | The broad comparison at `0060467` matched 128/128, with 96 cases using Node. The candidate matched 43 populated read cases, 16 intake and UI ingress cases, 17 local build cases, and 22 project settings writes with no fallback on those cases. See [the HTTP experiment](parity/README.md#native-http-experiment). |
| Factory storage, boards, and agent runtime | Project settings writes and selected reads are native; most writes and runtime still in Mastra | The [lifecycle scenario](parity/README.md#stateful-factory-lifecycle) covers project creation, the seeded Work board, card cancellation, and rejected stale and illegal moves through Node. Authentication modes, long-lived backend feed handling, real provider calls, sandbox lifecycle, and external webhooks remain unported or unverified. |
| Factory browser client | Dioxus/Wasm candidate, not the default bundle | [Isolated Chromium acceptance](parity/README.md#dioxus-browser-acceptance) covers onboarding, switching factories, live board and card workflows, board deletion and stale revisions, intake, Overview, sessions, repositories, attention, knowledge-disabled behavior, theme, model pack and scope changes, and factory details. The original client's route table (read from the installed `mastra/dist/factory` bundle) has 40+ addresses; the Dioxus router now also answers `settings`, `settings/board`, `work/config[/phase]`, `boards/:id/config[/phase]`, `cards/:workItemId` and `cards/:workItemId/new/:draftSessionId`, and bare `/threads/:id`, and unknown addresses open home as the original does. It also lands `activity`, `metrics` and `audit` on the factory home and `work|boards/:id/rules|moves` on the board configuration, as the original does. `settings/skills[/:name]` and `settings/new-skill` list, create, edit, revert and delete skills through the native skill routes (driven in headless Chromium against the native-only front door: create, save, edit and revert a shipped skill, delete); `work|boards/:id/skills`, `skills/:name` and `new-skill` redirect there. Still missing: the standalone `rules` page, `review`, new-session pages (`new`, `workspaces/:id`, `user/new/:draft`). Legacy settings section aliases (`settings/preferences` → `settings/account`, `settings/personal-models` → `settings/models`, `settings/factory-memory` → `settings/memory`, `settings/environment` → `settings/repositories`) redirect to their canonical sections, matching the shipped bundle's settings route table. Connected-account authorization flows for Linear, Jira, Slack, GitHub (OAuth and PAT), and GitLab are implemented on the Connections settings page, initiating the appropriate provider authentication redirects and platform-integration connect sessions. None of these auth flows are native server routes; they delegate to the original server for actual authentication. `settings/connections` and `settings/connections/slack` show Linear, Jira, GitHub, GitLab, and Slack status from the `/web` status routes. The standalone `rules` page ("Rule decisions") lists durable rule effects with the group filter, cursor paging, and Dismiss, Run and Retry actions (checked in headless Chromium against the native front door with seeded decisions). Full visual, route, and interaction parity is unproven. |

Rust Anything's source analyzer calls Scarlett a library and does not enumerate the routes mounted by the vendored Factory package. Use the HTTP recorder for this server, and check the installed package's `dist/routes/contracts` and route implementations against the obligation ledger. Do not treat its incomplete inventory or the 128-case baseline as the app's contract.

Bundled provider and model registries are the locked `@mastra/core` package's (`vendor/mastra-core-1.87.0-alpha.12.tgz`; `rust/parity/refresh-factory-provider-registries.sh`). Online, the original instead refreshes its registry from models.dev and rewrites its installed copy; that live refresh, and the catalogs it produces, are unported and unverified. Replays and oracles run the original offline, and `run-all-replays.sh` refuses a lab whose installed registry has drifted from the locked package.

Characterize each service boundary, wire it into the native candidate, and replay the original cases. The full migration requires `rust-anything obligations . --check` and `rust-anything app lift . --json` to pass without waivers. For Scarlett, run the release build with no Node, npm, or vendored JavaScript available: exercise boot and restart against a copy of existing Factory data, an intake-to-completion lifecycle with a real provider and sandbox, live browser updates, and both worker service loops. Cutover also requires native deployment entry points. No coverage waivers, family attestations, or live cutover were applied.

See [isolated recording and replay](parity/README.md) for commands and observed results.

## Scope inventory

Use the patched Factory bundle Scarlett ships as the Scarlett behavior reference, including its feature-gated and disabled-mode behavior. Trace the Core, Code SDK, server, storage, and provider functionality Factory invokes without treating that call graph as the full Mastra inventory. Standalone Studio, the Mastra Code TUI, and unrelated CLI commands and adapters belong to the upstream inventory. External services such as PostgreSQL and model and source-control APIs remain external.

The installed packages do not contain the full authored source. The public `@mastra/factory@0.32.0-alpha.12` [npm provenance](https://registry.npmjs.org/-/npm/v1/attestations/@mastra%2ffactory@0.32.0-alpha.12) identifies [upstream commit `f342fd8`](https://github.com/mastra-ai/mastra/tree/f342fd8c07f68339b254d15efa4ce91028efb116). Use it to read source, not as proof that it matches `vendor/*.tgz`. The Scarlett lockfile lists 33 distinct Mastra package names; a dependency appearing there is not evidence Factory calls it.

### Public upstream source inventory

Run from Scarlett with a Mastra checkout that contains the pinned commit:

```bash
bash rust/parity/inventory-mastra-upstream.sh /path/to/mastra-checkout > mastra-inventory.json
```

The census reads Git objects at the pin, not the checkout's working files. It lists all 26,806 tracked paths and 363 `package.json` files: the root, 196 pnpm workspace members, and 166 outside the workspace, including examples, templates, tests, and an intentionally invalid manifest fixture. It keeps export conditions and wildcard patterns, CLI and build entries, and package visibility. It also lists Scarlett's 33 locked Mastra package entries, same-name upstream paths, and the identities and checksums of its three vendor archives. A name match does not prove version or behavior parity; use the archive and its installed route registrations as the shipped reference.

Each `exportTargets` record keeps its selector (including conditions and fallback-array indexes) and distinguishes tracked targets, sourced build entries and patterns, blocked targets, and unresolved targets. The census traces pinned `tsdown` entries for Core, server, SDKs, internal libraries, and provider packages, including build-only entries. React hook, server handler, public Factory, and Code SDK patterns list their concrete source-backed subpaths, honoring the pinned exclusions. The public Factory mapping describes the upstream checkout, not Scarlett's patched archive. `legacyTargets` separately classifies declared `main`, `module`, `types`, `typings`, string `browser`, and `bin` paths, including packages with no `exports`. A mapping identifies source provenance, not proof that the bundle or declaration file was built.

Playground UI's Vite mappings distinguish library entries and patterns from tracked public assets. They trace the `es`, `cjs`, and declaration export paths back to the same named sources and trace `style.css` to its stylesheet input. Tests and stories excluded by Vite do not become wildcard exports.

The vendored AI wrappers map ESM outputs to pinned wrapper sources and copied declarations to external `ai` artifacts at the exact pnpm-locked versions. Declaration-only wildcard matches are not evidence of matching JavaScript. The declared `index.cjs` targets are flagged separately: the pinned wrapper recipes build ESM only.

The CLI's `./dist/*` export records retain both manifest array targets. They list known bundle entries and copied sources, plus the recipes for generated declarations, chunks, UI distributions, and prepack docs. The generated recipes do not enumerate artifacts that require a build. Nor does the second array target promise an extensionless import will resolve if the first target's file is missing.

This is a source and package inventory, not a completed obligation ledger. Generated artifact paths and unresolved legacy targets still need verification, non-package paths need their behavior classified, and each reachable contract needs native code and replay evidence before it counts as ported.

### Rust Anything discovery

Measured with Rust Anything 5.1.1. These are discovery counts, not validation or port progress.

| Analyzer input | Observations |
| --- | --- |
| Scarlett checkout | `analyze --whole-app` lists 5 units and classifies the checkout as a library. `obligations --check` exits 1: 68 uncovered obligations and 6 incomplete inventory families. |
| Patched Factory distribution | The installed package root exposes no units to the analyzer. Copying its `dist` into `src` in a disposable probe gives 393 inventoried files, 75,576 generated-source lines, and 81 units. The obligation detector finds 3,063 entries but recognizes only 1 route. |

Use the Scarlett obligation check alongside the shipped Factory registration inventory and scoped recordings. The analyzer's route list is incomplete; neither its unit count nor the installed dependency count is a denominator for Factory port progress.

### Native Mastra contracts

[`mastra-contracts`](mastra-contracts) ports the CLI EU-region classifier, Factory feed topics and branch parsers, session status precedence and audit page validation, workspace setup markers, Core reasoning cache keys, and the MCP task key. The library has no JavaScript runtime or generated bindings. These are leaf contracts, not a replacement for the package runtimes that call them.

`cargo test --locked --manifest-path rust/mastra-contracts/Cargo.toml --test original_replay` compares the crate with unchanged Rust Anything recordings of the original. It matched all 2,965 cases representable in the native API; 15 malformed dynamic inputs were explicitly checked as outside the Rust input types. The native test binary also passed in a network namespace with no Node executable.

[`vector_filter::validate`](mastra-contracts/src/vector_filter.rs) validates JSON vector-filter operators against the pinned Mastra Core rules. It preserves ordered validation errors and uses an explicit stack for nested filters. `cargo test --locked --manifest-path rust/mastra-contracts/Cargo.toml --test vector_filter_replay` replays unchanged original Rust Anything recordings and checks a deeply nested native filter. This is the shared validator, not a port of the store clients or provider query dialects.

[`workflow_state`](mastra-contracts/src/workflow_state.rs) computes ordered changes between JSON workflow states and replays journals with dense array writes. `cargo test --locked --manifest-path rust/mastra-contracts/Cargo.toml --test workflow_state_replay` checks recorded diffs and direct apply cases against the pinned Core implementation. Rust Anything also matched 20 recorded state transitions and 50 held-out inputs for diff followed by apply. Arbitrary JavaScript patch values, copy-on-write identity, and workflow execution are not covered.

[`workflow_journal`](mastra-contracts/src/workflow_journal.rs) reconstructs the JSON state of an ordered run journal at its latest, historical, or draft version. It reports the referenced parent version but does not fetch its state from storage. [`workflow_steps`](mastra-contracts/src/workflow_steps.rs) rebuilds the latest step results in first-write order with later patches. [`workflow_checkpoint`](mastra-contracts/src/workflow_checkpoint.rs) tracks patch counts and UTF-16 JSON sizes for checkpoint decisions. The `workflow_journal_replay`, `workflow_steps_replay`, and `workflow_state_columns` tests check these contracts against the pinned Core; journal database adapters and workflow execution are not covered.

[`workflow_projection`](mastra-contracts/src/workflow_projection.rs) rebuilds a run's context and value from journal entries, selects requested state keys, and summarizes step results. `workflow_projection_replay` compares these projections against the pinned Core implementation for portable JSON.

[`workflow_retention`](mastra-contracts/src/workflow_retention.rs) identifies entries no longer needed by live versions. The `workflow_retention_replay` test checks the discard list and shows that retained versions still rebuild correctly. The function does not delete anything from storage.

[`workflow_foreach`](mastra-contracts/src/workflow_foreach.rs) identifies new foreach results and sizes their portable JSON patches. [`workflow_stored_steps`](mastra-contracts/src/workflow_stored_steps.rs) reads a run header, a full run, guarded step selections, or selected state keys at the latest or a historical sequence. The `workflow_foreach_replay` and `workflow_stored_*_replay` tests compare these cases with pinned Core. The caller still reads the store and resolves referenced base state at the requested version.

### Scarlett's central Factory HTTP contracts

Cross-check `FACTORY_ROUTE_CONTRACTS` in the patched Factory `dist/routes/contracts.js` against `parity/factory-router.rs` and `parity/factory-board-routes.rs`. A key is a unique method and path. A native branch can still delegate based on request, auth mode, or storage state.

| Family | Contract keys | At least one native branch | No native branch |
| --- | ---: | ---: | ---: |
| Projects | 5 | 5 | 0 |
| Environment and builds | 5 | 5 | 0 |
| Sandbox environment variables | 4 | 4 | 0 |
| Metrics and thresholds | 2 | 2 | 0 |
| Boards | 7 | 7 | 0 |
| Intake | 15 | 15 | 0 |
| Work items and sessions | 12 | 12 | 0 |
| Runs and automations | 2 | 2 | 0 |
| Decisions and run queue | 5 | 5 | 0 |
| Attention | 5 | 5 | 0 |
| Skills | 4 | 4 | 0 |
| **Total** | **66** | **66** | **0** |

The 66-key total excludes separately registered routes, including auth, OAuth, provider webhooks, MCP, feed and agent-controller transport, audit, and organization intake. It also excludes the browser's routes and background behavior. The latest focused work-item replay matched 103 of 103 cases with 1 fallback. For activity and filter options, direct checks also compared exact JSON and conditional responses. The existing broad replay at 128 cases is neither a fresh fallback measurement nor the full route contract.

The [local project creation replay](parity/README.md#local-project-creation) covers the creation response, immediate project and board reads, today's Work phases, and the project's explicit intake order. The [local deletion replay](parity/README.md#local-project-deletion) compares removal of sessionless projects and their intake subscriptions, including a late failure after repository cleanup. Hosted creation and session retirement remain separate.

The [local Work card creation replays](parity/README.md#local-work-card-creation) cover explicit Work Intake filing of source-less cards and GitHub/GitLab issues, including repeat issue filing, parent links, session ownership, and the durable initial-entry receipt. Automatic placement, other source types, and other boards still require the original.

The [resting transition replay](parity/README.md#local-resting-work-item-transitions) covers same-board human moves on guarded custom boards, including durable receipts, audit, feed, and no-recipient stage-message recovery. Work/Review transitions, cross-board moves, and live session effects still require the original.

The [local work-item PATCH replay](parity/README.md#local-work-item-edits) matches 14 refusal recordings without fallback and compares successful edits, audit targets, concurrent requests, and rollback against PostgreSQL. It includes source metadata across the shipped provider adapters and custom providers, scoped parent links, cycle prevention, and first assignment to an installed Work or custom board. It also verifies the local feed stream and board-cache invalidation for native card edits. Legacy Review placements still require the original.

The [local work-item DELETE replay](parity/README.md#local-work-item-deletion) covers nine matching responses, including scoped refusals, and compares rollback, child detachment, cleanup, audit and feed effects in PostgreSQL. Cross-process feed delivery and other writers outside these native paths still require the original broker.

The [working pull request replay](parity/README.md#local-working-pull-request-selection) matched 12 refusal responses without fallback and compared successful selection, repetition without a revision change, and a stale concurrent writer against the original. It covers local split cards; legacy placements and hosted authorization still require the original.

The [session repository replay](parity/README.md#local-session-repository) covers selection from persisted GitHub and GitLab links, explicit card and Linear settings, and unlinked results without fallback. It does not start or retire sessions.

The [project session activity replay](parity/README.md#project-session-sidebar) compares cards awaiting a person in the quiescent profile, including session visibility, decision precedence, and the cache validator. Live runs and parked sessions remain on the original controller.

The [manual session title replay](parity/README.md#manual-session-titles) covers persisted conversation selection, normalization, ownership, and pinning in the quiescent native-only profile. Model-generated titles and live session behavior are separate.

The [work-item starters replay](parity/README.md#factory-work-item-starters) covers starter counts for migrated Work projects without fallback, including the latest decision page and current-head review verdicts. Work board migrations and nonlocal authorization still require the original.

The [run queue replay](parity/README.md#factory-run-queue) matched all eight cases without normalization or fallback. The launcher ran the candidate in native-only mode with Node off `PATH`; it did not establish that Node was unavailable by absolute path. It verifies the queue read against quiescent fixtures, not live dispatcher slot accounting.

The [decision list](parity/README.md#factory-decision-list), [dismissal](parity/README.md#factory-decision-dismissal), and [approval and retry](parity/README.md#factory-decision-approval-and-retry) replays cover migrated Work projects in native-only mode. They verify listing, proposal consent audit, receipt cleanup, card arming, retry eligibility, and atomic rollback. Legacy Review projections and live dispatch are not covered.

The [automation-run ingress replay](parity/README.md#factory-automation-run-ingress) compares local enqueue, exact retries and collisions, and persisted decisions and audit records. It does not exercise live skill execution or the separate manual start route.

The [manual run preflight replay](parity/README.md#manual-run-preflight) compares project, request, source-session, repository, and shared-memory refusals. It covers local denial for untrusted issues and pull-request checkouts in a session that already shares memory. Preparing an accepted session and starting a run still require the original controller.

The [local project environment replay](parity/README.md#local-project-environment-settings) covers settings and repository-link changes, including reordered links, stale settings, and rollback when the project write fails. This is separate from sandbox environment variables.

The [sandbox environment replay](parity/README.md#sandbox-environment-variables) matched 21 native-only HTTP cases and verified persisted changes, audits, revisions, and ciphertext compatibility. The [attention receipt replay](parity/README.md#factory-attention-receipts) matched nine native-only recordings and compared the full receipt lifecycle against PostgreSQL. These are lab profiles, not proof of live workspace refresh or parked agent handling.

The [attention read-all replay](parity/README.md#factory-attention-read-all) matched 16 native-only cases and compared each resulting PostgreSQL snapshot with the original. The [attention list replay](parity/README.md#factory-attention-list) matched 60 native-only requests without fallback. Both cover persisted decisions in a quiescent Factory; live parked agents remain separate.

The [skill catalog replay](parity/README.md#factory-skill-catalog) matched 18 native-only requests, including folder skills and project overrides. The [skill mutation replay](parity/README.md#factory-skill-mutations) matched ten local HTTP refusals and compared successful create, edit, and revert effects against PostgreSQL, including concurrency and rollback. Some YAML syntax and diagnostics still require the original; runtime invocation is separate.

The [intake replays](parity/README.md#factory-intake-order) cover native order reads and updates, rule lists, reordering, individual rule changes, and reroute preview and apply. PostgreSQL checks persisted rule state and audits, plus card placement, conflicts, and decision retirement on reroute. Chromium exercises board order, rule order, and rule creation, editing, and deletion through native requests, with changes visible after reload. Nonlocal authorization still requires the original.

The [intake dry-run replay](parity/README.md#factory-intake-dry-run) covers saved rules and unsaved drafts, the newest 200 outside items, recent filing counts, and why matching rules lost to an earlier board. The [single-item tester](parity/README.md#factory-intake-test) also replays stored card events and evaluates a trial event without saving it. Both compare initialization for a cold project without filing cards or writing decisions or audits. Fresh provider lookup is separate.

The [intake history and Route Again replays](parity/README.md#factory-intake-history) cover oldest-first unresolved items, 30-day skipped-rule summaries, ten native refusals, and accepted requests that survive a restart and use the current rules. Two accepted requests can file one new card across resting phases. Existing Jira origins with a different projected integration id settle without moving the card or resolving the arrival. A canonical Jira origin already in one installed resting phase on Work instead fills missing Jira facts and resolves the arrival without moving the card, including a card parked outside the initial phase. Working-phase routes, other existing-source reconciliation, and nonlocal authorization still require the original.

The [board replays](parity/README.md#factory-board-catalog-and-stored-definitions) cover the local catalog, stored definitions, custom board creation, revision-checked edits and removal, and Work reset. The phase view also runs natively, including text search, labels, source and Linear project picks, pull-request presence, author trust, person filters, phase windows, anchored cards, related cards, and conditional requests. Work edits, Review takeover and legacy placements still require the original.

For the route inventory, start at `MastraFactory.prepare` in the shipped `dist/factory.js`: its `buildApiRoutes` adds auth, conditional MCP, telemetry, projects, sandbox environment, feed, audit, and connect routes as well as `assembleFactoryApiRoutes`. Follow the latter in `dist/routes/surface.js` for filesystem, config and credentials, OAuth, voice, skills, source-control sessions and settings, configured integrations and their disabled responses, intake, conditional knowledge, work items, boards, and automation runs. Trace controller and host-registered routes and server middleware separately. Record the method, path, and relevant registration/auth/readiness conditions; a handler present in Rust is not proof that every request variant avoids fallback.

### Source-control configuration

`src/mastra/index.ts` `sourceControlIntegrations()` is ported as `SourceControlConfig` in [`app/src/environment.rs`](app/src/environment.rs), exported from the `dev` library target. It is built once at startup; a missing `requiredEnv` key stops startup. The loopback GitLab probe reads its token and base URL from it. The GitHub App and GitLab token-type and webhook-secret fields have no consumer in the candidate yet: the GitHub and GitLab integration handlers (Mastra slices 11 and 12) will consume them, and they stay `pub` on the library type until then. `factory-route-registry.rs` still reads `GITLAB_ACCESS_TOKEN` directly; it is outside this port's scope.

### Independent inventory and replay lanes

| Lane | Source boundary | Remaining evidence |
| --- | --- | --- |
| Factory HTTP | `dist/factory.js` → `dist/routes/surface.js` → route and integration registrations | Inventory registered routes and conditional variants. Port project and board writes, intake mutations, decisions, and other remaining routes with authorization and persisted-effect evidence. |
| Factory runtime | `dist/factory.js` startup and shutdown; `dist/rules`, `dist/session`, `dist/sandbox`, `dist/board-engine`, `dist/environment` | Prove dispatch and approvals, feed delivery, idle and parked sessions, sandbox lifecycle, build jobs, and recovery after restart. |
| Agent execution | Factory's controller, workflows, and tools from Core and Code SDK | Replace the execution path Factory calls: model selection and provider streaming, tool and workspace execution, memory and transcripts, cancellation, and session resumption. Track other Core and SDK contracts in the upstream inventory. |
| Launch and workers | Factory process startup, shutdown, and both Velvet workers | Own production config, startup health and teardown in Rust. Isolated worker checks do not cover live dependencies, the full service cadence, or cutover. |
| Storage and providers | Factory storage domains, `@mastra/pg` behavior Factory uses, and Factory integrations | Prove schema reconciliation and compatibility on existing data, writes, memory/vector behavior where used, and provider effects. Trace from Factory wiring rather than the lockfile. |
| Ingress and identity | `dist/auth.js`, `dist/mcp/routes.js`, integration registration and server adapters | Built-in local, bearer, and organization-scoped requests, webhook validation, and stream/connection lifecycle need independent evidence. |
| Browser | Shipped Factory SPA routes and `rust/web` | Compare routes and flows, not just route counts. Record browser and HTTP evidence separately; a Dioxus flow that works through Node is not native backend evidence. |

### Agent session identity and persistence

[`mastra-sessions`](mastra-sessions) ports the pure rules of the original Factory session layer: session titles, the memory resource and worker-session checks, thread-session stamps, title mirroring, session threads to move and list, the factory-session create and reuse decisions (including the unique-violation outcome), and the unloader's idle ledger with its exclusive unload gate. `tests/js_captured.rs` compares titles, legacy work-item branches and memory resources with captured original output; the other tests cover success and refusal paths of each rule.

Not ported: the PostgreSQL reads and writes that surround these rules (session create and rename rows, branch lookups, thread listing and stamping queries, and the unloader's timers and unload I/O). The crate decides and does not touch storage. Those I/O paths remain in the Mastra runtime until a storage slice takes them. Unwatch once-semantics are left to the caller, which must track the released flag as the original does. PostgreSQL at 127.0.0.1:54347 was unreachable, so no database-backed test ran.

## mastra-agent tools (slice 3): residual

`rust/mastra-agent` ports the pure tool-boundary rules from `tools/session-tools.js`, `tools/side-sessions.js`, `session/source-control-tools.js`, `session/shell-commands.js`, `boards/phase-runner.js` and the environment-repository lookup. Each is checked against captured original output in `tests/fixtures/original_tools.json` (captured once by running the installed `@mastra/factory` dist under Node; no capture script is kept) by `tests/original_replay.rs`; refusal paths (missing review body, reviewed head mismatch, outside-environment message) are covered by `tests/refusals.rs`. Covered: shell `executable_command` and `runs_pull_request_create`; the 22 `FACTORY_TOOLS_WITHOUT_APPROVAL` names and plan grants; `phaseRunDecision` and work-item references; `lastReport` and `newestNotification` (strictly newer wins, so the first of equal timestamps is kept); review verdict line normalization, verdict/event mismatch and reviewed-head extraction (`Absent`, `Malformed` or `Sha`); environment repository lookup by trimmed, case-insensitive slug.

**residual: tool registry is not ported.** Tool registration, zod input schemas, dispatch, and result/error serialization depend on Core's `createTool` and the Code SDK tool-call contract, which are not reimplemented here. No tool is invoked through a Rust registry yet.

**residual: work-item-repository resolution is not ported.** It performs provider and database I/O; only its pure reference shaping is covered by the phase-runner tests.

**residual: diff-comment zod refinement and `listSideSessions` I/O are not ported.** The side-session selection rules are ported; the store read is not.

**residual: JS string edge cases.** `trim` and `\s` follow the Unicode definitions in the JS engine. The Rust port uses the same character classes for the captured inputs, but no fuzzing against Node has been done for arbitrary Unicode whitespace.

Dispatcher lanes (slice 8) are classified by `decision_lane` in `mastra-contracts`, which matches the original `decisionFilter` predicates for all 2,460 cases in `mastra-contracts/parity/dispatch_lanes.json`. Those cases were captured by executing the original `dispatcher.js` predicates under Node v26.13.1, not Node 20. The `mastra-pg` lease layer claims by the same lanes; its eight ignored PostgreSQL tests pass against a disposable cluster. Only four captured cases are interactive, so that lane is thinly covered. Slice 7 (board workflow run lifecycle) is a dependency: running a claimed decision through the board workflow is not ported. Dispatch execution, live slot accounting, and wake scheduling remain unverified.

## Skill and parity helper scripts

The Python helpers that shipped with the Factory skills now live in [`skill-tools-rs`](skill-tools-rs/), one `skill-tools` binary with `validate`, `package`, `run-eval`, `aggregate-benchmark`, `generate-report`, `improve-description`, `run-loop`, `generate-review`, `check-eval-suite`, `trust-scan` and `rust-clean` subcommands. Its outputs were compared with the Python originals before they were deleted: identical `validate` results for all 97 skills, identical `.skill` archive entries, identical `check-eval-suite` and `trust-scan` text and JSON (including multi-line attributes, non-ASCII sources and repeated scope flags), identical `run-eval`, `run-loop` and `improve-description` artifacts with a stub runner, identical `generate-report` HTML, identical review-page data and server responses (except that a request whose body is shorter than its `Content-Length` now answers 400 where the Python server answered 200), and identical `rust-clean --dry-run` candidates. `aggregate-benchmark` matched except for floating-point rounding in timing means. Its tests are in `skill-tools-rs/tests/cli.rs`.

The loopback fixtures used by the parity scripts are in [`parity-harness-rs`](parity-harness-rs/): `factory-feed-checks` (run by `replay-factory-work-item-patch.sh`) and `worker-service-parity` (run inside the bubblewrap lab by `run-worker-service.sh`). `run-worker-service.sh` stages the removed TypeScript workers from git history (`049d691^`, override with `PARITY_ORACLE_REV`) and ran end to end with Node 26 and the debug Rust workers: all six modes passed for both the TypeScript and native flavors, and the active-gate results matched between them. The native flavor gave the same results under the Python harness it replaced.

`generate-factory-request-gate-routes` (in [`parity-harness-rs`](parity-harness-rs/)) replaces the Python route-table generator. On a synthetic copy of the shipped `dist/routes` layout it produced byte-identical output to the Python original, including duplicate contract names, camelCase parameters, unknown-contract errors (exit 2) and `--check` staleness (exit 1); it was not run against the real `@mastra/factory` package because it is not installed in this checkout. `run-factory-request-gate-http-oracle.sh` now takes the generator binary as a third argument.


`skill-tools planner` ([`skill-tools-rs`](skill-tools-rs/)) replaces the Nushell `planner.nu`. Run against the original (nu 0.116.1, real `cue`, stub `bd`) over init, add-task (valid and rejected), show-tasks, review-task, quality-gate, generate-bead, validate, create, refresh-created, process, report, list and reset, its standard output matched line for line, and session files written by either implementation load in the other. Deliberate differences: the bead's "Planner engine" line, the usage/hint text and the cutover docs name `skill-tools planner`; `add-task --task-json -` now actually reads stdin (the Nushell script never saw it); session ids are validated on every command, not only the mutating ones; the unreachable CUE-format bead expander after `return` in `expand-template` was dropped; `process` prints a failed step's message where Nushell printed its error record; and errors go to stderr as `ERROR: <message>` with exit 1 instead of a miette report. Its markdown bead template lives in `skill-tools-rs/src/planner_bead.md`.

`skill-tools redqueen` ([`skill-tools-rs`](skill-tools-rs/)) replaces the Nushell `red-queen/liza-advanced.nu` (the Red Queen adversarial-QA state machine). Run against the original (nu 0.116.1, stub `bd`, HOME sandbox) over init, task-add, claim, gen-start/survivor/discard/end across five generations, equilibrium, regress (with and without `--force`), validate, coder-submit, approve, merge, show, findings, lineage, verdict, landscape, carnage, allocate, escalate, lineage-replay, export-json, spec-mine, mutate and quality-gate, its standard output matched line for line apart from the deliberate differences below; the YAML blackboard (`~/.local/share/liza/blackboard.yml`) is read and written compatibly. Deliberate differences: locked ratio-gate checks call `skill-tools redqueen check-ratio` instead of `nu -c`, so locked checks no longer need Nushell; passing gates always record `tests_run`; `assert-no-test-weakening` covers both `test/` and `tests/`; `lineage-replay` sorts the scorecard numerically; the happy-path error regex now alternates correctly (Nushell's `\|` was literal under ripgrep); `rca` output may be concatenated JSON documents and is parsed as such; counts are native rather than `rg | paste | bc`; `mutate` parses the real nested cargo-mutants `outcomes.json` shape; quality gates capture both stdout and stderr snippets; on one README input (fenced `echo hello` and `true` commands) the Nushell `spec-mine` exited 1 straight after "Mining README..." while the native command locked the checks and finished. Cause: the script's `open README.md` makes Nushell 0.116 parse the Markdown into a table, so `lines` fails (`only_supports_this_input_type`); the native command reads the README as text. This is also what made the earlier whole-transcript `lineage` count differ. Flags keep their exact names (`--spec_ref`, `--expect_exit`, `--actual_exit`, `--survivors_this_gen`) with hyphenated aliases.

The planner no longer shells out to `cue`: the `#Task` contract from `task-schema.cue` is compiled into [`planner_task_schema`](skill-tools-rs/src/planner_task_schema.rs), and `task-schema.cue`, `bead-template.cue` and `enhanced-bead.cue` are removed (the last two were never read by the Nushell or Rust planner beyond an existence check). Against the real `cue vet ... -d '#Task'` (cue from mise), 3,191 mutants of a complete task (every path deleted, set to 36 values of other types and shapes, plus an unknown key in every object and non-object tasks) produced the same accept/reject verdict in every case. The comparison found one CUE quirk, now kept on purpose: entries of `ears.event_driven` and `ears.unwanted` (lists also bounded with `list.MinItems`) accept unknown fields, while every other level is closed. Error text is CUE-style (`path: message`) but not identical to CUE's wording or file positions. The per-bead `<bead>.cue` file that `generate-bead` writes is still emitted as a bead artifact; no authored `.cue` source remains.

## blender-skill-tools-rs: residual Blender-side Python

`blender-skill-tools-rs` (the `blender-tools` CLI) keeps native Rust for arguments, validation, planning, report formatting and every judgement (loop checks, kit checks, garment penetration bands, retarget map and plan). The Blender-side programs below are Python strings run inside Blender because `bpy` and `mathutils` exist only as Python APIs. **residual: bpy is Python-only, not natively ported.** Line counts are the string bodies.

- `src/bpy.rs` `PRELUDE`: 24 lines (shared bootstrap for every program).
- `src/env.rs` `BODY`: 40 lines (environment probe).
- `src/garment.rs` `BODY`: 186 lines (garment fit, penetration probes).
- `src/kit.rs` `BODY`: 81 lines (kit piece measurement).
- `src/loop_check.rs` program: 67 lines (seam and pose sampling).
- `src/bake_action.rs` programs: 55 + 73 lines (bake and list/follow/unmute).
- `src/retarget.rs` `DUMP_PROGRAM`: 6 lines; `BAKE_PROGRAM`: 85 lines (rig dump and keyframe write).
- `src/qa.rs` `BODY`: 328 lines (mesh measurement: topology, UV, coplanar and back-to-back pairs, floating islands); Rust judges the facts.
- `src/bind.rs` `CLEANUP`: 29 lines (weight cleanup, shared with rig-check fix); `BODY`: 62 lines (bind-mesh: auto/proxy/envelope/group weights).
- `src/rig_check.rs` `BODY`: 110 lines (skeleton, root, weight and KD-tree symmetry measurement; `CLEANUP` shared with bind-mesh); Rust judges against the profile.
- `src/stress_poses.rs` `BODY`: 85 lines (bone role lookup, world-axis rotation and keying); the pose table and role patterns are Rust data.
- `src/terrain.rs` `BODY`: 217 lines (noise field, heightmap import, erosion, flatten, mesh and attributes, material, PNG16/raw/splat exports); Rust owns args, grid checks and the engine-grid warning.
- `src/scatter.rs` `BODY`: 214 lines (GN node-group build, layer exclusion, instance slope/height verification, point export); Rust owns args, validation, the default `ENV_<collection>` name and the empty-result warning.
- `src/rigify_build.rs` `BODY`: 148 lines (metarig add/fit/face removal, Rigify generate, game-skeleton build and mesh retarget).
- `src/review.rs` `BODY`: 129 lines (multi-view Workbench render and contact-sheet tiling); Rust owns the view grid and output path.
- `src/addon.rs`: four `r#` raw strings (28 + 24 + 32 + 29 lines) are Python text written into a generated add-on, not executed by Rust; they are output templates, not residual execution.

Total executed residual: 24 + 40 + 186 + 81 + 67 + 55 + 73 + 6 + 85 + 328 + 129 + 29 + 62 + 110 + 85 + 148 = 1508 lines. Do not describe these as ported to Rust in commit messages or SKILL.md.

## Blender skill tools (group B): residual embedded Blender-side Python

Crate `blender-skill-tools-b-rs` (binary `blender-tools-b`). Argument parsing, budget math, glTF/JSON analysis, report shaping and the Blender subprocess launch are native Rust. The `bpy`/`bmesh` operations themselves are emitted at runtime from typed builders in `src/py.rs` and executed by a headless Blender. Those emitted programs are **residual: bpy is Python-only, not natively ported**. Line counts are the Rust source that builds the Blender-side program, not the output size.

- `src/helpers.rs`: 145 lines total; shared emitted prelude (`_emit`, object mode, selection, tri counts, save). Residual.
- `src/skills/make_lods.rs`: 239 lines total; emitted decimate/cleanup programme. Residual.
- `src/skills/mesh_stats.rs`: 314 lines total; emitted mesh/material/texture inspection programme. Residual.
- `src/skills/export_asset.rs`: 944 lines total; emitted export and scene-prep programme. Residual.
- `src/skills/shapekeys.rs`: 429 lines total; emitted face shape-key programme (create, split, mirror, report, drivers). Residual.
- `src/skills/geometry_nodes.rs`: 792 lines total; emitted node-tree build, modifier apply and socket describe programme. Residual.
- `src/skills/hair_grooming.rs`: 956 lines total; emitted hair-curves and hair-cards programme (Generate/Interpolate/asset stack, card ribbons, Cycles atlas). Residual.
- `src/skills/hardsurface_stack.rs`: 311 lines total; emitted modifier-stack programme (booleans, Bevel, Weighted Normal or Subdivision + Smooth by Angle, triangulate, apply). Residual.
- `src/skills/retopo_uv.rs`: 924 lines total; emitted auto-retopo (Quadriflow, Decimate, planar), texel-density measure/set and uv-pack (smart, seams, min_stretch, lightmap) programmes. Residual.
- `src/skills/turntable.rs`: 603 lines total; emitted look-dev programme (studio/HDRI rigs, cyclorama, framed camera, looping pivot). Residual.
- `src/skills/lightning.rs`: 855 lines total; emitted storm programme (cleanup, keyed multi-stroke envelope, flash light, branching emissive bolt, sky flash). Residual.
- `src/skills/pbr_materials.rs`: 577 lines total; emitted Principled node-graph programme (texture hookup, DirectX normal flip, ORM split, preset values, material assign). Map classification and DX detection are native Rust. Residual.
- `src/skills/batch_process.rs`: 517 lines total; file gathering, sharding, exporter kwargs and `run` are native Rust. The emitted report/convert bpy programme is residual.
- `src/skills/render_batch.rs`: 484 lines total; frame-spec parsing, preset/format/device tables, the GPU backend probe, and the render-settings and per-camera frame loop are typed Rust builders. The emitted bpy programme is residual.
- `src/skills/sculpt_ops.rs`: 350 lines total; emitted object-level sculpt ops (voxel remesh, mirror, multires, displace, smooth, apply) programme. Op parsing is native Rust. Residual.
- `src/skills/scene_audit.rs`: 508 lines total; emitted scene facts and fix programme (unit, scale, names, root objects, images, orphans, far origins; purge, scale, paths). Fix parsing, classification and the report are native Rust. Residual.
- `src/py.rs`: 561 lines; the typed Python emitter itself (native Rust, not residual).

Blender-skill scripts ported so far: `blender-export-pipelines` (52d9ade), `blender-game-optimization` (2a49047, `mesh-stats`, `make-lods`), `blender-facial-shapekeys` (`shape-keys`; its `shapekeys.py` and `_bpyx.py` removed), `blender-geometry-nodes` (`geometry-nodes`; its `gn_builder.py` and `_bpyx.py` removed), `blender-hair-grooming` (`hair-grooming`; its `groom.py` and `_bpyx.py` removed), `blender-hardsurface-modeling` (`apply-stack`; its `apply_stack.py` and `_bpyx.py` removed), `blender-lighting-lookdev` (`turntable`; its `turntable.py` and `_bpyx.py` removed), `blender-pbr-materials` (`pbr-material`; its `build_pbr_material.py` and `_bpyx.py` removed), `blender-pipeline-automation` (`batch-process`; its `batch_process.py` and `_bpyx.py` removed), `blender-rendering` (`render-batch`; its `render_batch.py` and `_bpyx.py` removed), `blender-retopology-uv` (`auto-retopo`, `texel-density`, `uv-pack`; its `auto_retopo.py`, `texel_density.py`, `uv_pack.py` and `_bpyx.py` removed). Their SKILL.md wording and commit messages describe the Rust entry points; the embedded bpy programme stays residual as above.

Blender-skill scripts ported, continued: `blender-scene-setup` (`scene-audit`; its `scene_audit.py` and `_bpyx.py` removed).

Also ported: `blender-sculpting` (`sculpt`; its `sculpt_ops.py` and `_bpyx.py` removed).

Also ported: `blender-simulation` (`sim-setup`; its `sim_setup.py` and `_bpyx.py` removed).
- `src/skills/sim_setup.rs`: emitted rigid-body, classic-cloth, node-cloth, collider and bake programme; preset/shape tables, `--set` parsing and option wiring are native Rust. Residual.

Also ported: `blender-stylized-npr` (`toon-setup`; its `toon_setup.py` and `_bpyx.py` removed).
- `src/skills/toon_setup.rs`: emitted NPR_Toon group, key/scene lighting drivers, outline shell, Line Art and restore programme; option wiring and `smooth_outline_normals` helper are native Rust. Residual: removal of the stored record is emitted as `.pop(KEY)` (`py.rs` has no `del` node).
Also ported: `blender-video-editing` (`vse-edit`, `track-camera`; its `vse_edit.py`, `track_camera.py` and `_bpyx.py` removed).
- `src/skills/vse_edit.rs`: emitted VSE edit-scene programme (clip strips, crossfades, title, music fade, output settings, render). Option parsing and wiring are native Rust. Residual.

## Slice 6: session memory, embedder, and Knowledge route guards

Crate: `rust/mastra-memory`. Originals under `factory/dist/session/{org-seed,memory-settings-hydration}.js`, `factory/dist/memory-embedder.js`, `code-sdk/dist/knowledge-scope.js`, and `factory/dist/routes/knowledge.js` (`boundedId`, `boundedLimit`, `visibleChange`, `withDisplayLabel`, and view resolution).

Ported with replay tests against `parity/session_memory_capture.jsonl` (80 cases) and `parity/knowledge_route_capture.jsonl` (66 cases), captured by running the pinned original JS under Node (one-off, script not kept; no JS is committed to this repo):
- org seeding, org-id reading, and best-effort warning on state-write failure;
- memory-settings hydration with the same lookup count and warnings;
- knowledge scope resolution and scope-id encoding;
- factory embedder resolution, including the `vector` requirement and router-build failures;
- Knowledge query bounds (`boundedId`, `boundedLimit`), change visibility, display labels, and view-refusal shaping.

Open dependencies (narrow traits; no behavior is stubbed):
- `RouterBuilder`: the `@mastra/core` `ModelRouterEmbeddingModel` construction. Its failure text is the input to the factory's `could not build the embedder` wrapper.
- `SessionState` and `HydrationSession`: adapters over the `@mastra/core` session state object (`snapshot`, `set`, `session_id`). The JS-only guard for a state without `get`/`set` is not expressible in the typed trait. The single fixture row for it asserts no-throw and is checked explicitly.
- `OrgLookup`: `sourceControl.sessions` org lookup. Its error type is opaque to this crate; the caller decides whether it is a warning.
- Knowledge runtime, project store, and auth I/O: `resolve_view` takes `ViewFacts` and closures for project existence and runtime access, so it does not perform those lookups.
- `visible_change` takes an `at` timestamp already rendered as ISO-8601 by the caller.
- Vector store and recall behavior are not ported here; only the embedder resolution contract is.

## Mastra session environment and workspace (slice 2)

Pure library ports in [`mastra-workspace`](mastra-workspace/) and [`mastra-sandbox`](mastra-sandbox/), checked against JSON fixtures in [`mastra-workspace/parity`](mastra-workspace/parity/) captured from the installed `@mastra/factory` dist: workdir naming and containment, project environment resolution, grouped repository-access planning and its provider-call trace, session repository resolution, environment state snapshots and cache keys, the local sandbox spec and env allow-list, and sandbox-gone classification with UTF-16-exact error bounding. `cargo test` passes in both crates (23 and 6 tests) and clippy is clean. No `rust/app` route is wired to these modules yet, and no database is touched.

Not ported, and still running in the original:

- Filesystem, git and toolchain operations, and the sandbox create/destroy lifecycle.
- The session-sandbox memo, the async retirement coordinator and per-session locks, and destroy-for-recreate.
- Settings schema validation, project-environment payload and build handling, and the remote working-directory probe.
- Metrics and warning sinks, and in-flight de-duplication of grouped repository access (the Rust planner is synchronous).
- Database loaders for the rows these functions consume.
- The `index.ts` `TMPDIR` directory creation: `scarlett_session_env` returns the path and the caller must create it.
- Capture method: a throwaway Node script (kept outside the repo, not committed) imported the installed `@mastra/factory` dist, ran each function with the inputs listed in the fixture, and wrote the outputs as JSON. The repo keeps only the JSON, which the Rust tests read; re-capture needs Node and the pinned package.
- Known gap: the `String`-form `bounded_error` replaces lone surrogates with U+FFFD. The UTF-16 form `bounded_error_utf16` is exact.

Also ported: `blender-texturing` (`decal`, `smart-material`; their `.py` files and `_bpyx.py` removed).
- `src/skills/decal.rs`: emitted placement, shrinkwrap, gap-measure and refinement programme; option wiring and naming are native Rust. Residual.
- `src/skills/smart_material.rs`: emitted layer insertion, curvature attribute, bake-map and restore programme; option wiring and validation are native Rust. Residual.

## factory-github: GitHub webhook receiver (pure layers)

Crate `rust/factory-github` ports `integrations/github/webhook.js` (`handleGithubWebhook`, `dispatchGithubWebhook`, `classifyGithubWebhook`, `isAuthorizedGithubSender`, `isIgnoredFactoryAppComment`), `review-verdict.js` (`requestsChangesVerdict`), `app-identity.js` (`GithubAppIdentity`), and the collaborator permission cache and REST path from `integration.js`. The crate owns no I/O.

- `src/request.rs`: delivery headers, HMAC-SHA256 signature check (`hmac` `verify_slice`, constant-time), JSON parse, supported event set, acknowledgement bodies.
- `src/classify.rs`: payload to `Notification` (kind, priority, summary, terminal flag, metadata, target, payload).
- `src/verdict.rs`: request-changes verdict detection on comment bodies.
- `src/identity.rs`: `GithubAppIdentity` (observed author wins over configured slug), `is_factory_app_sender`.
- `src/sender.rs`: author-gated sender authorization. Collaborator permission arrives through the `CollaboratorPermissions` trait.
- `src/dispatch.rs`: per-subscription plan (`Plan::Ignored` for unauthorized or unclassified; `Plan::Dispatch` with `Action::Deliver { draft, retire, announce_merged }` or `SkipIgnoredFactoryComment`).
- `src/metadata.rs`, `src/js.rs` (JS trim and number-to-string), `src/rest.rs` (`owner/repo` split, RFC 3986 segment encoding, `/repos/{o}/{r}/collaborators/{u}/permission`), `src/permission_cache.rs` (JS `Map`-order TTL cache: 30 min, 1000 entries, expired reads removed, errors never stored).

Fixture: `tests/fixtures/github_webhook.jsonl` (74 records: handle 36, classify 20, verdict 12, app_sender 3, bots_env 2, resolve_bots 1). Capture method: a throwaway Node script in `/tmp` (not committed; the repo carries no JS) imported the installed `@mastra/factory/dist` modules (`integrations/github/webhook.js`, `app-identity.js`) and wrote one JSON line per case. For `handle`, the script's fake `getRepositoryCollaboratorPermission`, `listSubscriptions`, and `retireSubscription` record the listed, retired, signal, skipped, error, and rejected effects.

Replay tests: `tests/github_webhook_replay.rs` (6 tests, all fixture-driven) and `tests/permission_cache.rs` (TTL expiry and eviction edges). Clippy `--all-targets -D warnings` clean; test-only `unwrap`/`expect`/`panic` allowed in those files with a reason.

Decisions and findings:
- The capture harness builds the JS identity as `new GithubAppIdentity(slug)` and never calls `observeSelfAuthor`, even though the fixture records an `observed` field. The replay test therefore does not observe either. `observe_self_author` is implemented and must be wired by the adapter after Factory's own writes.
- Three `handle` cases depend on session-row resolution (skipped or errored subscriptions). The replay compares listed, rejected, and body for them, but not signals. The test pins that count at 3 so the set cannot grow silently.

Open dependencies (adapter-owned; not ported here, no stubs):
- Subscription listing: `listSubscriptions(target, { includeTerminal })` storage query, and `retireSubscription(id, status)`.
- Session resolution (live session, session row owner/tenant), signal send, and the `announceMerged` chat-thread notification.
- Pull-request head and branch-head REST lookups; GraphQL review-thread reads used by review-comment flows.
- Collaborator permission HTTP transport (`GET` path from `rest.rs`), with the 10 s upstream lookup timeout, in-flight dedupe for overlapping callers, and the cache from `permission_cache.rs`.
- The 5 s webhook race timeout (`PERMISSION_CHECK_TIMEOUT_MS`) around the permission lookup.
- Route wiring, body reading, and the `ingestFactoryEvent` hook.

## factory-metrics: Factory metrics pure logic (slice 17)

Ported from `@mastra/factory/dist/metrics/{metrics,config,intake,sandbox}.js`: metric config resolution, service labels, the series store (counter, keep-counter, observe with reservoir), tick emission with collector failures isolated, intake sweep bookkeeping, and sandbox labels.

Oracle: `factory-metrics/tests/fixtures/metrics_replay.json`, captured from the installed JS by a throwaway script (not committed). The script loads the `dist/metrics` modules, runs each aggregation case's steps (`count`, `keep`, `observe`, `clock` as cumulative advance, `tick`, and intake calls) against a fixed clock and a seeded Park-Miller reservoir, and writes the emitted records per tick. JSON `null` stands for NaN or Infinity. `cargo test -p factory-metrics` replays the file.

Open dependencies (not ported, no behavior stubbed):
- Process, Postgres and Redis collectors: other slices own their sources.
- `startFactoryMetrics` composition: requires the wiring slice to choose collectors and the tick loop.
- Sandbox start instrumentation (`_start` patch, `sandboxStartsCollector`) and session first-output recording: owned by the sandbox and session slices, which must call `record_*`.
- Process-global `factoryMetrics()` / `installFactoryMetrics`: replaced by an explicit `FactoryMetrics` handle passed by the caller.

## factory-mcp: Factory MCP endpoint decision logic (slice 18)

Ported from `@mastra/factory/dist/mcp/{routes,config}.js`: authorization-server resolution, the stable connector session id (`connectorSessionId`), the bearer-token extraction and the admission order of the `/mcp` handler (token, verified tenant, organization, oldest Factory project, then session lookup), the 401/403/404 refusal replies with `WWW-Authenticate`, the protected-resource metadata and route table, and the visible tool list (`factory_message_origin` excluded; `factory_start_session` only with a persisted connector session; `search` and `fetch` appended).

Oracle: `factory-mcp/tests/fixtures/mcp_replay.json`, captured from the installed JS by a throwaway script (not committed). The script loads the `dist/mcp` modules, feeds each gate case's authorization header, tenant map and project list through the handler with a stub verifier and stub project/session stores, and records verifier calls, project and session lookups, and the reply. The handler stops at the session lookup (sentinel) because the rest of the path is not in this slice. `cargo test -p factory-mcp` replays the file.

Open dependencies (not ported, no behavior stubbed):
- JWT signature verification and JWKS fetching (`token.js`): the crate takes the verified `Tenant` (`user_id`, optional `org_id`) as input; the verifier is an external dependency.
- WorkOS caller resolution (`caller.js`): owned by the auth slice.
- Streamable HTTP MCP server (`@mastra/mcp`): the crate provides decisions and replies, not the transport.
- `search` and `fetch` tool bodies, and the Factory tool slice whose names feed `visible_tool_names`.
- `events.js` (`factoryActivityEvent`) and the connector-session creation path (`ensureConnectorSession`, source session): owned by the sessions and events slices.
- Tool annotations table (18 names): owned by the tool-definition slice.

## factory-slack: Slack channel and session integration (slice 15)

Ported from `@mastra/factory/dist/integrations/slack/{js,event,association,channel-thread-announcements,links,tool-settings,connect-route,slack}.js`: the JS-compatible string and object helpers (`js.rs`), Slack event verification and normalization (`event.rs`), thread and session association with the trait boundary (`association.rs`), announcement text and the link and tool-setting rules (`announce.rs`, `links.rs`, `tool_settings.rs`), the OIDC connect route decisions (`connect.rs`), the pure dispatch gate from `slack.js` (`slack_dispatch.rs`: `resolveLinkedSender`, `resolveFactoryForLink`, the connect and pick-factory prompt cards, and the linked-run decision `gate_dispatch`), and the pure part of `createChannelResourceIdResolver` (`slack_channel.rs`: the resourceId and the session start for a new channel or DM thread).

Oracle: `factory-slack/tests/fixtures/slack_{events,threads,announce,connect,route,channel}.jsonl`, one JSON object per case with `input` and `expected`. Captured from the installed JS by throwaway harnesses in `/tmp/slack-capture/capture.mjs` (connect, events, threads, announce), `/tmp/slack-capture/route.mjs` (route: `resolveLinkedSender` and `resolveFactoryForLink`, both exported by `slack.js`), and `/tmp/slack-capture/channel.mjs` (channel: `createChannelResourceIdResolver` with the source-control reads mocked per the case's `sc` mode; the `input.providers` array records each provider's answers and `expected.create` and `expected.getForBranch` record the store calls). None are committed, all run under Node 20 (mise). The harnesses import the `dist/integrations/slack` modules, substitute in-memory stores and a stub `fetch` and clock (`Date.now()` pinned), feed each case's steps through the handler, and write the observable results: replies, store saves and defaults, token fetches, and directory list calls. `undefined` keys are omitted. `cargo test -p factory-slack` replays all six files (`events_replay`, `association_replay`, `announce_replay`, `connect_replay`, `slack_route_replay`, `slack_channel_replay`); each case is checked for success and refusal paths.

Connect fidelity (JS truthiness and coercion are mirrored, pinned by the 55 records in `slack_connect.jsonl`: 32 from the original capture plus 23 added in 0d0717f for JS value, truthiness and `exp` edge cases):
- Body identifiers (`platform`, `externalTeamId`, `externalUserId`) are checked by JS truthiness and passed to the store as the JSON value sent; `factoryProjectId` is checked against the directory for any non-null value, as in the JS.
- The token-response `ok` uses JS truthiness (`1` passes).
- The JWT payload decode follows Node's lenient base64 (both alphabets, trailing-sextet and padding-in-middle refusals as in the fixtures) and lossy UTF-8 (invalid bytes become U+FFFD).
- `exp` is read only as a JSON number, as in the JS; an overflowing literal such as `1e400` is `Infinity` and is accepted (crate enables serde_json `arbitrary_precision`).

Dispatch fidelity (`slack_route.jsonl`, 20 cases): the public URL is `MASTRACODE_PUBLIC_URL ?? MASTRACODE_CHANNELS_PUBLIC_URL` (nullish, as in `webPublicUrl`), then kept only when non-empty at the callers' `if (publicUrl)` check, so an empty `MASTRACODE_PUBLIC_URL` blocks the fallback and yields no URL; a linked default factory is used only when it is a non-empty id that still exists; a sole org factory is stamped onto the link; a missing org id skips the directory listing; `addressed` defaults to true; an unlinked DM card omits the mention.

Caller contracts (not checked by the oracle):
- `ReplyThread::post_ephemeral_card` must post with `fallbackToDM: true`, as the JS does; the replay double records this.
- The caller resolves the public URL with `web_public_url` before calling the gate.
- `gate_dispatch` is checked by `slack_gate.jsonl` (9 cases, `tests/gate_replay.rs`), captured from `gateDispatch`. The installed `slack.js` does not export `gateDispatch`; the capture copy in `/tmp/slack-capture/gate/` adds one line, `export { gateDispatch };`, and the function body is unchanged. The replay compares only the sender stamp (`senderStamp` in `requestContextSets`) and the `home` flag; posts and the full request-context trace are not compared.
- `memory_resource.jsonl` (6 cases, `tests/association_replay.rs`) captures `memoryResourceOf` from `session/session-threads.js` (`/tmp/slack-capture/gate/memory.mjs`). Empty `originSessionId` and empty own resource are not truthy, as in the JS.
- The empty-org stamp fix (`sender_has_org`) is pinned by the `slack_gate.jsonl` case `empty org with existing default does not stamp`.

- `slack_thread_id.jsonl` (4 cases, `tests/thread_id_replay.rs`) captures `createChannelThreadIdResolver` (`/tmp/slack-capture/thread/threadid.mjs`, installed dist). `resolve_channel_thread_id` is `started ?? default`; an empty started id still wins.
- `threadBranch` is ported as `event::thread_branch`; `rawTeamId` as `slack_dispatch::raw_team_id`.

Routing (`slack_routing.rs`, `slack_handlers.jsonl`, 22 cases (the 16 original plus 6 aside word-boundary cases: non-ASCII letter, non-BMP letter, no-break space, underscore, digit, and uppercase ASIDE before punctuation), `tests/slack_routing_replay.rs`). Captured from `createHandlers` (`/tmp/slack-capture/gate/handlers.mjs`, Node 20 via mise, against the installed `slack.js` copy in `/tmp/slack-capture/gate/dist`, which adds one export line `export { createHandlers };` and is otherwise unchanged). The replay compares the default-handler run, patches, reactions, typing acks, posts, and internal-thread lookups. Ordering encoded: subscribed handler checks `aside` (no lookup), looks up the internal thread, drops a muted plain message before the gate, then runs the gate; a mute command is applied after the gate and only on a mention. A subscribed message whose internal thread is missing is a pre-dispatch error (the JS `requireInternalThread` throw). Mention and DM dispatch with `mark_new_channel` when the thread is not subscribed (matches the second `other` write in the captured `sets`). `onMention` ignores mute and unmute commands.
- Modelling choice: for a missing internal thread the error is checked before the gate. Every captured case has a linked sender, so the blocked-sender-with-no-thread order is not captured and is untested.

Residual deviations:

- The channel resolver takes the new session id from the caller (`new_session_id`) instead of generating a uuid, and returns the started session id instead of the JS `startedSessions` WeakMap. The JS `console.error` calls for store failures are not ported.

Oracle note: the connect fixtures were captured with the same harness (`/tmp/slack-capture/capture.mjs`, Node 20 via mise). The JWT decode is pinned by the captured `jwt ...` cases (both alphabets, padding, trailing sextet, junk characters, invalid UTF-8, `exp` as `1e400`), not by an exhaustive comparison against Node's decoder over all inputs.

Open dependencies (narrow traits defined in the crate; implementations are other slices' work):
- `RequestAuth`, `TenantStateSigner`, `AccountLinkStore`, `ProjectDirectory`, `TokenEndpoint`: the caller supplies the verified tenant, the signed-state verifier, the persistence layer, the project directory and the HTTP client.
- `SessionStore`, `ThreadStore`, `RunBindings` (association): the session and thread persistence and the run binding table.
- `SourceControl` (channel resolver): the per-provider reads (`has_connections`, `has_linked_repository`, `primary_repository`) and the session store (`session_for_branch`, `create_session`). The implementations are the source-control and session slices' work.
- Thread mute (`slack_threads.rs`): `ThreadMemory::patch_metadata` and `Reactions::add_reaction` are the I/O traits. Thread memory's `store` absence branch is not modelled (the trait always exists).

Not ported (no behavior is stubbed here):
- The Chat SDK message handlers, the thread posting adapter, and logging: depend on the Chat SDK, the sessions and runs slices, and the event fan-out. The `slack.js` dispatch decision is ported as described above.
- `gateDispatch` I/O: the owner-session lookup (the caller supplies `OwnerStatus`), `prepareSessionRunContext`, and `primeTenant`. Their behavior is not reimplemented.
- `createChannelThreadIdResolver` I/O: the pure started-or-default choice is ported as `slack_channel::resolve_channel_thread_id`; the store reads and the uuid for a new thread are the caller's (see Residual deviations).
- `createChannelResourceIdResolver` I/O: the source-control reads and session store behind the `SourceControl` trait, as listed under Open dependencies.
- The session start hook and `reportPreDispatchError` I/O: owned by the session and error-reporting slices.
- The connect card (Chat SDK rendering), `channel-session-link-processor`, `memory-failure-post`, `run-error-card`, and the chat tools: other slices.
- The HTTP server layer and request timeouts: the crate returns replies; the transport is not implemented.
- `createChannelSessionStartHook`: its owner decision is ported (`channel_start.rs`), and so is the subagent pinning tail (`subagent_model.rs`: `pin_subagent_models` for the hydrated branch, `reapply_pinned_subagent_models` for the migrated branch). Not ported: the request-context org seed (`mastra-memory` `seed_session_org`, caller-wired), tenant-credential priming, `migratePersistedModelSelection` (`@mastra/core`, the migrated flag is the caller's input), `hydrateFactorySession` (the selected model is the caller's input), and the `factorySessionId` thread setting; they belong to the session and model slices.
- `createSlackChannelsConfig` wiring (the Chat SDK adapter, the handlers, and the resolvers it returns): not ported. Only its option defaults are, in `channels_config.rs` (`resolve_slack_options`).
- Voice clip transcription: the pure orchestration (size limits, timeout, outcomes, settings-factory choice, failure card) is ported in `voice_transcribe.rs`, described below. Not ported: the credential, voice-settings and policy lookups, the model choice and the provider calls behind `SpeechToText`, and the Slack file download. `acknowledgeReceipt` and `transcribeBatch`'s decision (`batch_decision`) are in `voice_clips.rs`; the Chat SDK calls (`startTyping`, `postEphemeral`) stay with the caller.
- The `sets` (request-context writes) in `slack_handlers.jsonl` are captured but not compared; they are session bookkeeping.

Voice clips (`voice_clips.rs`, `slack_voice_clips.jsonl`, 20 cases, `tests/voice_clips_replay.rs`). The failure card is captured from `voiceClipFailureCard` by a throwaway Node 20 harness in `/tmp/slack-capture/voice/` (not committed). Its `capture-voice.mjs` runs the real `voice-clips.js` against a stubbed `transcribeAudio` and records each case's `{transcribed, failures, settingsFactoryId, card}`; the fixture keeps the 20 cases with failures, each with the card captured from the JS. The card test rebuilds each report and compares the JSON card. The settings link is an `actions` child holding one `link-button` (`CardChild::Actions`, matching JS `Actions([LinkButton])`). `slack_voice_card_link.jsonl` (`tests/voice_card_link_replay.rs`) captures it with `/tmp/slack-capture/voice/capture-card.mjs` (throwaway Node 20, not committed): the harness sets `MASTRACODE_PUBLIC_URL`, records each card's origin, and the replay rebuilds the URL through `voice_settings_link`. The file holds 5 linked cards, 1 card with no origin (no link), and the run-factory rejection. The `batch_decision` table in the same test file is derived from `slack.js` `transcribeBatch` (lines 649-668), not captured, because `transcribeBatch` is not exported and reaching it through `createHandlers` needs the full gate stack.

Voice clip transcription (`voice_transcribe.rs`, `slack_voice_transcribe.jsonl`, 33 cases, `tests/voice_transcribe_replay.rs`). Captured from `transcribeVoiceClips` by `/tmp/slack-capture/voice/capture-voice.mjs` (throwaway Node 20 via mise, not committed). It runs the installed `voice-clips.js` with only `transcribeAudio` stubbed: the stub records each call and returns the case's scripted transcript or throws the scripted error. `chooseSTTModel`, `transcriptionFailureReason` and `classifyProviderError` are the real functions; `chooseSTTModel` is wrapped to record its result. Each record's `expected` holds `{transcribed, failures, settingsFactoryId, messages, stt, choice, kinds, fragments, card}`, and the replay compares every field. Ported: the declared and downloaded size limits, the per-clip timeout (`transcribe_voice_clips_within` takes it as a parameter; the replay uses 1 s, the hang case reaches it, and the production 60 s is `transcribe_voice_clips`), the per-clip failure reason, the message text and paragraph append, the settings-factory choice (`resolve_settings_factory`: the run factory, else the home factory unless its scope is `factory`; the home lookup runs only when there is no run factory), and the failure card via `voice_clips::failure_card`. Scope: `effectiveModelScope(scope, "session")` maps only `hybrid` to `user`, so excluding `factory` alone is exact. Narrow traits: `SpeechToText` (`choose` covers `listCredentials`, voice settings, `voicePolicy` and `chooseSTTModel`, with an `Err` for the JS catch path; `transcribe` covers `transcribeAudio` and reduces a provider error to the captured `kind` and `fragment`), `FactoryLookup` (`run` errors propagate; `home` errors read as none), and a caller-supplied `Fetch` for the download. Not ported: the credentials store, voice settings store, `voicePolicy`, `chooseSTTModel` and the provider calls behind those traits (the transcription slice), and the Slack file download. Worker lifetime: each clip runs on a detached `thread::Builder` worker, so a hung provider call keeps its thread until the call returns, as the JS `Promise.race` leaves the call running; Rust cannot cancel it, and a Rust-only thread leak is not captured by JS. Gaps: a worker panic before it sends and a failed worker spawn both map to an `unknown` provider error (documented in code; the spawn failure is Rust-only and has no captured case). A failed run-factory lookup rejects the batch (`LookupFailed` is returned as `Err`). The JS rejection (`run lookup down`) is captured in `slack_voice_card_link.jsonl` as `run-factory-failure`, and `voice_card_link_replay` asserts that capture exists; the rejection's message is not modelled, because `LookupFailed` carries none. The settings link is captured in `slack_voice_card_link.jsonl` as `Actions([LinkButton])`, so the card test covers the wrapping.

Owner context (`owner_context.rs`, `slack_owner_context.jsonl`, 13 cases, `tests/owner_context_replay.rs`). Captured from `prepareExistingSessionOwnerContext` by a throwaway Node 20 harness in `/tmp/slack-capture/gate/owner.mjs` (not committed) against the installed `slack.js`. The Rust port covers the branch decisions: access denied, organization mismatch and unresolved, the new-thread and session run factories, and the binding project lookup (`resolve_run_project`). The session store, thread store, run bindings, and `SessionRunPreparer` are traits the caller implements. Not ported: `prepareSessionRunContext`'s tenant-credential side effects (`SessionRunPreparer` returns only the organization verdict), the multi-provider duplicate-lookup throw, the ambiguous-binding rejection, and the work-items absence branch.

Channels config defaults (`channels_config.rs`, `slack_channels_config.jsonl`, 9 cases, `tests/channels_config_replay.rs`). Captured from `createSlackChannelsConfig` by the throwaway Node 20 harness `/tmp/slack-capture/gate/channels-config.mjs` (not committed) on a `/tmp` copy of `slack.js`, reading the returned `adapters.slack` for each `adapterOptions` shape. The port resolves `streaming` (on unless `false`; `null` and missing both mean on) and `formatError` (the caller's value, else the default card). Extra option keys are passed through by the caller and are not modelled.

Integration config (`integration_config.rs`, `slack_integration_config.jsonl`, 27 cases, `tests/integration_config_replay.rs`; the 15 original cases plus 12 `tools` edge cases added in d534e7e). Captured from the `SlackIntegration` constructor, `diagnostics()`, and `channels()` by a throwaway Node 20 harness in `/tmp/slack-capture/integration/` (not committed), which imports the installed `integrations/slack/integration.js` and records `{constructed, errorKind}` or the diagnostics object per config. The port covers the webhook signing-secret and socket app/bot token checks in JS order, the tool-settings merge over the defaults with schema validation (the `Object.entries` spread of `config.tools` is mirrored by `js_entries`: string and array values yield indexed keys the schema strips, numbers, booleans and null contribute none), the OIDC gate shared by `routes()` and `diagnostics()`, and the `repoBackedSessions` flag (`sourceControls ?? (owner ? [owner] : [])` non-empty). `repo_backed_sessions` takes the array length, not its contents. Not ported: the Chat SDK channel construction, the connect and OAuth routes, the agent tools, and the output processor, which are wired by other slices.

Channel session plan (`channel_session.rs`, `slack_channel_session.jsonl`, 7 cases, `tests/channel_session_replay.rs`). Captured from `createChannelSessionResolver` by the throwaway Node 20 harness `/tmp/slack-capture/gate/channel-session.mjs` (not committed) on a `/tmp` copy of `slack.js` with a stub single source-control provider and a stub run-binding store. The port covers the stored-thread choice (a stamped thread or a `channel:` resource is used as given; otherwise the controller's `queryThreadById` result, falling back to the thread), the `slack_thread_session_id` decision including the Unclaimed refusal text, the fallback to the thread's resource id, and the `tags.factoryProjectId` rule (set only for a non-empty project; no source-control lookup for `channel:` ids). Not ported: the multi-provider duplicate-lookup throw (`Factory session exists in multiple source-control providers`), which is a source-control slice dependency and was not captured as a fixture; the `controller.createSession` call (the caller performs it with the returned plan); and the stores, which are traits (`SessionStore`, `ThreadStore`, `RunBindings`) the caller implements.

Channel start owner (`channel_start.rs`, `slack_channel_start.jsonl`, 8 cases, `tests/channel_start_replay.rs`). Captured from `createChannelSessionStartHook` by the throwaway Node 20 harness `/tmp/slack-capture/gate/start-hook.mjs` (not committed) on a `/tmp` copy of `slack.js`. The harness stubs the projects store (returning the source org and `modelScope: "hybrid"`) and the run-binding lookup, and makes the session's first owner write (`factoryProjectId`) throw, so the capture stops before model resolution and I/O. The port covers the skip gates in JS order (no projects, `channel:` thread, no source-control row, no project on the source row) and the owner choice: the binding's project when it has one, else the source row's project, with the source row's org and user. The `model_context` is captured indirectly: the stub project is `modelScope: "hybrid"`, where `effectiveModelScope` returns `factory` only for the `run` context (`binding ? "run" : "session"`, slack.js). The hook writes that scope as `factoryModelScope`, and the replay maps `ModelContext::Run` to `factory` and `Session` to `user`. The skip reasons are not captured: the JS does not expose them.

Subagent pinning (`subagent_model.rs`, `slack_subagent_pin.jsonl`, 3 cases, `tests/subagent_pin_replay.rs`). Captured from the real `createChannelSessionStartHook` by the throwaway Node 20 harness `/tmp/slack-capture/gate/subagent-pin.mjs` (not committed), with fake session, thread and projects objects. Each case records the ordered `subagents.model.set`, `setSetting` and `getSetting` calls. The hydrated cases run with no hydrated model, so the hook uses `session.model.get()` (`m-default`); one hydrated case has a refused `plan` setter, and the migrated case (`modelPersistenceVersion: 3`) reads pins back and has a refused `execute`.
