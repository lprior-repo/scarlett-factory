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

[`mastra-sessions`](mastra-sessions) ports the pure rules of the original Factory session layer: session titles, the memory resource and worker-session checks, thread-session stamps, title mirroring, session threads to move and list, the factory-session create and reuse decisions (including the unique-violation outcome), and the unloader's idle ledger. The ledger stamps each tracked session with a generation, so a release, an unload or an untrack judged against an older generation is refused after a reload; `begin_unload` and `end_unload` form the exclusive unload gate, and `plan_sweep` lists the idle sessions due. `tests/js_captured.rs` compares titles, legacy work-item branches and memory resources with captured original output; the other tests cover success and refusal paths of each rule.

Not ported: the PostgreSQL reads and writes that surround these rules (session create and rename rows, branch lookups, thread listing and stamping queries, and the unloader's timers and unload I/O). The crate decides and does not touch storage. Those I/O paths remain in the Mastra runtime until a storage slice takes them. The ledger's `unwatch` is not idempotent; `factory-live-sessions::SessionUnloader` owns the once-only release through its `WatchToken`. PostgreSQL at 127.0.0.1:54347 was unreachable, so no database-backed test ran.

## mastra-agent tools (slice 3): residual

`rust/mastra-agent` ports the pure tool-boundary rules from `tools/session-tools.js`, `tools/side-sessions.js`, `session/source-control-tools.js`, `session/shell-commands.js`, `boards/phase-runner.js` and the environment-repository lookup. Each is checked against captured original output in `tests/fixtures/original_tools.json` (captured once by running the installed `@mastra/factory` dist under Node; no capture script is kept) by `tests/original_replay.rs`; refusal paths (missing review body, reviewed head mismatch, outside-environment message) are covered by `tests/refusals.rs`. Covered: shell `executable_command` and `runs_pull_request_create`; the 22 `FACTORY_TOOLS_WITHOUT_APPROVAL` names and plan grants; `phaseRunDecision` and work-item references; `lastReport` and `newestNotification` (strictly newer wins, so the first of equal timestamps is kept); review verdict line normalization, verdict/event mismatch and reviewed-head extraction (`Absent`, `Malformed` or `Sha`); environment repository lookup by trimmed, case-insensitive slug.

**Session-tool decisions (`session_tools.rs`).** Ported: `titleFrom` (first non-blank line, JS-trimmed, cut to 120 UTF-16 units); the `unrunnableModelError` wording and the credential scope label; the preflight refusals of `factory_switch_session_model` (row ownership, no-person gate, messaging) and `factory_start_session` (parent row, source control, messaging); the inherited-model choice when `factory_start_session` gets no `model`; parent and kickoff resource ids; and the zod input checks (strict keys, trim, UTF-16 length bounds). Replay: `tests/session_tools_replay.rs` against `tests/fixtures/session_tools.json` (13 titles, 5 model errors, 23 schema cases, 10 refusals). Capture: a throwaway Node 20 script in `/tmp/tools-capture/capture-session-tools.mjs` (not committed) imports `createFactorySessionTools` from the installed dist, evaluates `titleFrom` and `unrunnableModelError` from their verbatim source (both module-private), runs the real zod `safeParse` and the real `execute` refusals with stubbed sessions and messaging, and writes the JSON.

**residual: `titleFrom` surrogate split.** When the 120-unit cut falls inside a surrogate pair, the original keeps the lone high surrogate. A Rust `String` cannot hold it, so the port returns the 119 characters before it. The fixture records the dropped unit in `loneHighSurrogateTail`.

**residual: session-tool I/O partly ported.** `session_switch.rs` ports the `factory_switch_session_model` decisions (`switch` model list and set, refusals) and `sessionModel` (`resolve_session_thread`, `session_model`) against `tests/fixtures/session_switch.json` (32 cases from the original JS, captured under Node 20 by a throwaway script in `/tmp`, not kept). Session authorization runs before the messaging call and a failed model write is returned as an error, as in the JS; the fixture records the messaging calls per case. Reads and writes sit behind the narrow `SwitchPorts` trait. `newest_factory_thread` is a port point: `rust/mastra-sessions` now ports `listFactorySessionThreads` and the `updatedAt` newest pick (`memory_resource::list_factory_session_threads`, `newest_thread`), replayed by `tests/list_factory_session_threads_replay.rs` against `tests/fixtures/list_factory_session_threads.json` (4 cases, captured by calling the installed `session/session-threads.js` under Node 20 with an in-memory controller; throwaway script in `/tmp`, not kept). Not ported: the controller queries that feed it (`queryThreadById`, `queryThreads`, `hasRunBindingForSession`) and the `newest_factory_thread` implementation of `SwitchPorts`, so the wiring that feeds it is still unported. Also not ported: the success paths of `factory_start_session` (`createSession`, kickoff). The model catalog is ported separately in `model_catalog.rs`, see below.

**model catalog (`model_catalog.rs`).** Ports `buildProviderAccess`, `buildModelCatalog` and `withCodexFastModels` (`routes/config.js`; `CODEX_FAST_MODELS` and the `:fast` rule from `@mastra/code-sdk`). Controller models, the gateway model fetch, the local credential store, the gateway key, reasoning capabilities and custom provider records are read through the `CatalogPorts` trait. Replay: `tests/model_catalog_replay.rs` against `tests/fixtures/model_catalog.json` (23 cases: local and tenant access, deployment providers, custom providers and collisions, Codex fast models). Capture method: a throwaway `.mjs` script in `/tmp/r6cap/capture-catalog.mjs` run under Node 20 (`mise exec node@20`), which imported the installed `@mastra/factory/dist/routes/config.js` and stubbed `MastraCodeGateway.getMastraGatewayApiKey` and the controller models; only the JSON output is committed.

**residual: model catalog is partly verified.** Every tenant case lists a `mastra` model, so the gateway fallback in `gateway_models` (used when the controller lists no `mastra` model) is ported but not exercised by a fixture. Sorting uses ICU collation, en-US (`icu_collator` 2.4.0 in `src/locale_order.rs`), for the original's `localeCompare` order over provider, then id. `tests/model_catalog_collation_replay.rs` replays 61 strings, their pairwise signs, entry cases and a mixed-case, digit and punctuation list against `tests/fixtures/model_catalog_collation.json`, captured from Node 20 `localeCompare`; the Rust collator's agreement with that capture has not been run yet (gates pending). `provider_ids.rs` is a copy of the subset of `factory-turn`'s provider ids that the catalog reads, not a dependency on that crate.

**residual: tool registry is not ported.** Tool registration, zod input schemas, dispatch, and result/error serialization depend on Core's `createTool` and the Code SDK tool-call contract, which are not reimplemented here. No tool is invoked through a Rust registry yet.

**residual: work-item-repository resolution is not ported.** It performs provider and database I/O; only its pure reference shaping is covered by the phase-runner tests.

**residual: diff-comment zod refinement and `listSideSessions` I/O are not ported.** The side-session selection rules are ported; the store read is not.

**residual: JS string edge cases.** `trim` and `\s` follow the Unicode definitions in the JS engine. The Rust port uses the same character classes for the captured inputs, but no fuzzing against Node has been done for arbitrary Unicode whitespace.

Dispatcher lanes (slice 8) are classified by `decision_lane` in `mastra-contracts`, which matches the original `decisionFilter` predicates for all 2,460 cases in `mastra-contracts/parity/dispatch_lanes.json`. Those cases were captured by executing the original `dispatcher.js` predicates under Node v26.13.1, not Node 20. The `mastra-pg` lease layer claims by the same lanes; its twelve ignored PostgreSQL tests (eight lease, four cycle) pass against a disposable cluster. Only four captured cases are interactive, so that lane is thinly covered. Slice 7 (board workflow run lifecycle) is a dependency: running a claimed decision through the board workflow is not ported. Dispatch execution remains unverified; slot accounting and claim sequencing are covered by the captured cycle replay below.

**Dispatch cycle (slice 8).** `mastra-contracts/src/factory_dispatch_cycle.rs` (`Cycle`) ports the sequential claim arithmetic of `#claimAndStart` (pending starts, interactive with its reserve, automated, bookkeeping; each limit recomputed from slots already held) and the busy test of `#cycle`. `tests/dispatcher_cycle_replay.rs` replays six scenarios captured from the original and checks every claim limit, the held run and interactive slots, and both caps. The fixture `tests/dispatcher_original.json` was captured by a scripted in-memory store with a spied `setTimeout`, running the shipped `rules/dispatcher.js` from `dist` under Node 20 (`mise exec node@20 -- node capture_dispatcher.mjs`). The capture script lives in `/tmp/decisions-capture` and is not committed. Scenarios: idle caps; a full pending-start batch then a cycle that claims only reserve and bookkeeping; interactive reserve taking the first claims with overflow into run slots; `start()` dispatching with `POLL_MS`; an idle loop with the next claimable time far away and one already due. `factory_dispatch_wake.rs` (`DispatchLoop`) ports wake coalescing and stop. The timer is the caller's concern: `wake()` in the original clears a pending timer, so a caller must do the same on `StartCycle`.

**Dispatch cycle adapter (slice 8, PostgreSQL).** `mastra-pg/src/factory_dispatch_cycle.rs` (`claim_cycle`) runs the `Cycle` stages in contract order against the lease functions in `factory_dispatch_leases.rs`: pending starts, then interactive, automated and bookkeeping deferred decisions, each limit recomputed from the slots the previous stage just held. `cycle_delay_ms` returns the `#cycle` delay from the earliest claimable time and, when a tool-result reconcile is owed, its due time (`ReconcileClock::due_ms`, last start plus the interval), bounded by `next_cycle_delay_ms`. The owed-reconcile delay is captured in `mastra-contracts/tests/dispatcher_cycle_delay_original.json` by running the real `FactoryDecisionDispatcher` loop from `dist` under Node 20 with fake storage and spied `setTimeout`/`Date` (capture script `/tmp/owed-reconcile-capture/capture.mjs`, not committed); `tests/dispatcher_cycle_delay_replay.rs` replays it without a database. Tests `tests/factory_dispatch_leases.rs` (ignored) cover lane order and slot routing, the interactive reserve, run capacity across cycles with no double claim, and the delay choice including an owed reconcile. All twelve pass against a disposable PostgreSQL 16 cluster started with `initdb`. Run them with `SCARLETT_PG_TEST_URL=postgres://user:pass@127.0.0.1:PORT/db cargo test -- --ignored` against a disposable database. The adapter does not run the claimed rows; the timer that calls it is the caller's.

**Dispatch maintenance (slice 8).** `mastra-contracts/src/factory_dispatch_maintenance.rs` ports the decision rules of three passes in `rules/dispatcher.js`: `SweepClock` (`#maybeSweepStaleBindings` cadence: the first cycle only arms the clock, later cycles sweep once the interval elapses, with cutoff `now - ttl`), `keep_binding` with `works_open_card` (the keep predicate; a card read failure keeps the binding, a session read failure does not, and the session is read only when the card does not work), and `ReconcileClock` (`#maybeReconcileToolResults` throttle, which refuses while a reconcile is in flight without advancing the clock). The store call `revokeStaleRunBindings` and the card and session reads are the caller's; the module takes their results. `tests/dispatcher_maintenance_replay.rs` replays `tests/dispatcher_maintenance_original.json`, captured from the shipped `dist/rules/dispatcher.js` under Node 20 with a scripted store and a fake clock (`mise exec node@20 -- node capture_maintenance.mjs <out>`, script in `/tmp/decisions-capture`, not committed). The fixture records each binding's card and session facts, so the replay rebuilds every input from the JSON. The in-flight refusal is covered by a unit-style test; the captured fixture has no in-flight step.

**Stale run-binding sweep (slice 8, PostgreSQL).** `mastra-pg/src/factory_run_bindings.rs` ports `revokeStaleRunBindings`, `listActiveRunBindings` and `revokeRunBinding`. The keep predicate and the card reads are the caller's, passed in through the `RunBindingJudge` trait. The card rule (one stage, not terminal, same project; a missing card is stale; a failed card read skips the binding and is not cached) follows the original. `tests/factory_run_bindings.rs` seeds the input rows and checks the revoked IDs, the keep calls and the final rows (status, `revoked_at`) against `parity/factory-run-bindings-sweep.json`. That fixture was captured by a throwaway script at `/tmp/pgrec/capture.mjs` (not committed) that ran the shipped `PgFactoryStorage` from `@mastra/pg` and `WorkItemsStorage.revokeStaleRunBindings` under Node 20 against a disposable PostgreSQL. `get` returns `null` for every work item, because none is seeded. The test is skipped unless `SCARLETT_PG_TEST_URL` is set.
Covered by the replay: the age cutoff (a young binding is not judged), keep, a missing card (stale), an already-revoked row left unchanged, and the revoke fence on `status = 'active'`. Not covered: a live card (one stage, not terminal, same project), which keeps no binding through the card path, and a failed card read. The card branches are checked against the JS by reading, not by capture, because `PgFactoryStorage` has no card write path to seed live cards from.

Not ported: `#dispatchDecision` execution, `#withLease` renewal (the `LEASE_MS / 3` interval), `#executeDecision` (board, session and Linear effects), the body of `reconcileToolResults`, the `boards.load` and `boardForWorkItem` lookups in `boards/semantics.js`, and the Jira reconciler attach composition. The bookkeeping decrement after settle is not ported.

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

## factory-boards: board definitions and flow semantics

Crate: `rust/factory-boards`. Ported from `@mastra/factory/dist/boards/define-board.js` (`defineBoard`/`buildBoard`, in the original's validation order) and `semantics.js` (`boardFlow`, `src/flow.rs`):
- phases: kind (resting/working/terminal), name with deprecated `title` fallback (both set and different is refused), `runner.context` with deprecated `role` (both set and different is refused; a resting or terminal phase cannot declare `role`), `autoStart` boolean (`autoStartWhen` needs `autoStart`), `tools` checked against the Factory phase tool list, `outcomes`, `nextPhases` with deprecated `next` alias.
- `exitTool`: string or `{ id, autoApprove, autoApproveWhen }`; a working phase cannot exit with a move tool; `autoApprove` must be boolean.
- Deprecation and ignored-field warnings (`src/notices.rs`), returned by `Board::notices()` for accepted boards.
- Declared `transitionPolicy` must be a function; it is accepted and not evaluated.

Fixtures:
- `tests/fixtures/board_original.json`: 5 boards and 8 refusals.
- `tests/fixtures/board_gaps.json`: 24 cases (9 accepted with flow, phases and warnings; 15 refusals). Each `result` is the original's output for `defineBoard` on that input; `warnings` is the original's `console.warn` text.

Capture method (both files): a throwaway Node 20 script (mise `node@20`) in `/tmp`, not committed, imports `@mastra/factory/dist/boards/` and calls `defineBoard`, `boardFlow`, and the phase/start helpers. Functions in inputs are encoded as `{ "__function": true }`; `undefined` fields are omitted. No null flows in the committed expectations.

Replay: `tests/board_replay.rs` (3 tests). Clippy `--all-targets -D warnings` clean.

Not ported (refused, or silently not modelled, as stated):
- `autoStartWhen` and `exitTool.autoApproveWhen` rule groups. The original accepts `start_when_ok` and `exit_obj_auto_ok` and rejects `start_when_bad_field` with a zod message. The port refuses all three with `... is not ported`; the replay checks only that refusal for them, not the accepted flow or the zod text. `Board::starts_automatically` returns the boolean `autoStart` flag only; the original's `startsAutomatically(stage, facts)` (`dist/boards/phase-automation.js`, which evaluates the `autoStartWhen` rule against card facts) is not ported, and neither is `autoApprovedExitTool` evaluation.
- `compileStoredBoard` (`dist/boards/stored-board.js`), no-code path: `src/stored_board.rs` (`stored_board_config`, `compile_stored_board`) reads the stored row and compiles it through `Board::define`; the initial phase is the first phase. Replayed by `tests/stored_board_replay.rs` against `tests/fixtures/stored_board_original.json`, captured from the shipped `dist/boards/stored-board.js` under Node 20 by a throwaway script at `/tmp/sbcap/capture.mjs` (not committed). It holds 5 successes, 5 refusals (exact messages) and 5 `codeBehaviourConflicts` lists; every success and refusal is checked non-null. Not ported: the code attach `compileStoredBoard(board, code)` and `mergeCodeBehaviour` (the code's `tools`, `events` and `transitionPolicy` are not kept on `Board`), `boardDefinitionOf` and `sameBoardDefinition`, `codeBehaviourOf`, the zod input schemas (`storedBoardInputSchema`, `storedPhaseInputSchema`), board `description`, the runner `skill`/`instructions`/`goal` fields, the `autoStartWhen` rule group (only its presence is modelled), and `workSeedWithTriage`, which needs `workBoard`'s stored definition with those runner fields.
- Outcomes given as a map rather than a list, outcome keys beyond `key`/`label`/`to`, and `tools` that is not a list.
- `validateToolRules`, `validateEventRules`, `description`, runner keys other than `context` (`agentId`, `skill`, `instructions`, `goal`).
- `transitionPolicy` semantics (accepted as a function, never called).
- The original deduplicates deprecation warnings per board id for the process lifetime; the port returns the warning per call and holds no process state.
- Triage board (`workSeedWithTriage`, `dist/boards/work-seeds.js`): not ported. It needs `workBoard`'s stored definition, including runner `skill`, `instructions` and `goal`, which the port does not model. Triage behaviour is unverified; `triageTypes` is in `board_gaps.json` only as a reference list.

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

## factory-integration-core: shared provider-integration helpers

Crate `rust/factory-integration-core` ports the pure helpers that the GitHub, GitLab, Slack and Linear webhook paths share: `integrations/subscription-session.js`, `integrations/pull-request-head.js`, `integrations/channel-thread-announcements.js`, and the GitLab sender gate `isTrustedGitLabSender` from `integrations/gitlab/webhook-dispatch.js`. `integrations/base.js` compiles to `export {};` and has no runtime behavior to port. The crate owns no I/O.

- `src/subscription_session.rs`: `subscription_run_context` (subscribing user in the subscription's org, with session-row fallback) and `prepare_session_run_context` (`session-not-found`, `organization-unresolved`, `organization-mismatch`, `prepared`). `hasResolvedOrg` is reused from `mastra-memory`. Session lookup and tenant priming are the traits `SessionLookup` and `TenantCredentialPrimer`.
- `src/pull_request_contract.rs`: the `factory-contract` pull-request helpers the head recorder reads (source enumeration, provider number, reported status, working pull request). JSON-shaped, reproducing JS `??` and `typeof` checks.
- `src/pull_request_head.rs`: `record_pull_request_head` with the `WorkItemStore` trait. Writes at most three attempts; only a revision conflict is retried. Writes the rule-dispatcher user and `pullRequestHead{Sha,At,DeliveryId}` metadata.
- `src/channel_announcements.rs`: `announce_pull_request` with the 15 merged templates, the opened line, and the Slack-only `white_check_mark` reaction on merged. The reaction needs a Slack root ts in the thread id. `ChannelSink` and `ChannelRender` are the traits. A missing sink or render context posts nothing.
- `src/member_access.rs`: `is_trusted_gitlab_sender` over `GitLabMemberAccess`. Author-driven kinds (`issue-comment-created`, `review-comment-created`, `review-approved`, `review-dismissed`) need Maintainer (level 30) or above. Ungated kinds pass without a lookup. The lookup runs on a detached thread with a 5 s timeout (`PERMISSION_CHECK_TIMEOUT`), so a hung provider fails closed and the thread is abandoned.

Fixtures (JSON only, no JS committed):
- `tests/fixtures/integration_core.jsonl`: 66 records (`prepare_session_run_context` 9, `subscription_run_context` 13, `record_pull_request_head` 18, `announce_pull_request` 11, `merged_message` 15). The capture script also emits `has_resolved_org`, `read_request_context_org_id` and `seed_session_org` rows; those belong to `mastra-memory` and are not copied here.
- `tests/fixtures/gitlab_member_gate.jsonl`: 11 rows covering level 40, the level-30 boundary, level 20 and 10 refusal, not-a-member, null lookup, throwing lookup, hanging lookup (timeout), no sender, ungated merge with no lookup, and no GitLab client.

Capture method: throwaway Node 20 scripts in `/tmp/viwaf` (`capture.mjs`, `capture_gitlab.mjs`; not committed, the repo carries no JS). They `import()` the installed `@mastra/factory/dist` modules (`integrations/subscription-session.js`, `channel-thread-announcements.js`, `pull-request-head.js`, `storage/domains/work-items/base.js`, `session/org-seed.js`) and the `@mastra/core` `RequestContext`. Fake session, work-item and channel objects record each effect, and each record is one JSON line. Refusal outcomes are recorded as explicit `null` users and empty lists, which the replay compares exactly. The GitLab gate was captured by calling the dispatch's `isTrustedGitLabSender` with fake `GitLab` clients whose `resolve`/`lookup` calls are logged. The `result` field in the GitLab fixture is not compared: it is the whole-dispatch tally, which the gate test does not model.

Replay tests: `tests/integration_core_replay.rs` (5 tests, one per function) and `tests/gitlab_member_gate_replay.rs` (1 test, 11 rows, including the 5 s hang row). Every test compares exact outputs and returns `Result`; no unwrap, expect, or panic.

Not ported (honest):
- The session-controller and thread runtime that `resolveSubscriptionSession` drives (`getSession`, `createSession`, `queryThreadById`, `switchThread`). The resolver and `createSessionAsRowOwner` are ported in `factory-integration-core/src/session_resolve.rs` behind the `SessionController` and `SessionLookup` traits; the live controller is not.
- `seedSessionOrg` and `readRequestContextOrgId` are already in `mastra-memory` (`org_seed.rs`); they are not re-ported here.
- The GitLab `webhook-dispatch.js` loop (classify, list, deliver per subscription) is ported in `factory-gitlab` (see its section below). The sender gate here is its `isTrustedGitLabSender` counterpart.
- The GitHub author gate (`isAuthorizedGithubSender`) is ported in `factory-github`, not here.
- Slack, Linear and Jira consumers of `announcePullRequest` and the subscription context. Their adapters are not in this crate.
- The live `WorkItemStore`, `ChannelSink` and GitLab HTTP transport. Only the traits are defined; their implementations belong to the storage, Slack and GitLab adapters.
- Slice 3 tool decisions (`tools/session-tools.js`, `side-sessions.js`, `session/shell-commands.js`): ported in `mastra-agent`, not in this crate (see "mastra-agent tools (slice 3)").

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


## factory-board-workflow (board run state, move path)

Source: `@mastra/factory/dist/board-engine/workflow-engine.js` (`requestMove`, `#ask`, `#resume`, `#start`, `#stateAfterMove`) and `board-workflow.js`.

Ported: a card's move path, plus `runEnded`, `runPaused` and `cardDeleted`. A move is answered by the transition service, then the card's run state is derived by the reducers in `mastra-contracts::factory_board_run` (`after_move`, `after_run_end`, `after_run_pause`, `description`). A card with no run gets one started with an empty payload; a transition error leaves that payload; a state error after an answered move is swallowed, as the original's `??=` does. A run end for a card that no longer exists writes nothing. The run end's pending phase outcome comes from `factory_phase_outcomes::pending_phase_outcome` over the board's phases; the board's probe rule and role check come from `board.rs`. `describe` returns the card's public run state.

Fixture: `tests/fixtures/board_engine_journal.json`. Capture: the original JS run under node 20 (mise) from a throwaway script in /tmp; the transition service is faked to return the same results the original's fake gave, and the boards/work-item state is replayed from each captured step. All 9 captured scenarios are replayed, comparing each step's result and run payload exactly. Scenario names reflect what was captured (e.g. `run_end_probe_then_needs_attention`, `run_end_starts_missing_run`, `paused_then_deleted`, `run_end_for_deleted_card`).

Dependency traits (narrow, owned elsewhere): `WorkItems`, `Transitions` (returns the raw result object), `Boards`, `RunStore` (payload only), `AutoStart` (`startsInAutoPhase`; body not ported, asked only where the reducer can read it).

Not ported:
- Phase-outcome application (`applyPhaseOutcome`, `rules/phase-outcome-move.js`). `PhaseOutcomes` is a narrow trait; no captured scenario produces an outcome-positive run end, and the test implementation fails on any call. The engine calls it only when the reducer leaves a running card with a pending outcome.
- Run lifecycle: Mastra run status (`suspended`/ended), resume/restart, busy deadline and retry loop, run-taken errors, delete on ended.
- Interrupts, `markRunInterrupted`, run control, in-flight stop, per-card queues and the run-fence scope (engine is synchronous, single caller).
- `requestPlacement`, `submitMove` / movable checks, and the transition-service body (faked in tests).
- startsInAutoPhase body, board registry, Mastra workflow adapter and registration, discoverPullRequests, real sleep/clock.
- Input ids (UUID bookkeeping), workItemId mismatch guard (run id derives from the same card, so dead here).
- Phase runner step: already ported in `mastra-agent::phase_runner`, not repeated here.
## factory-board-workflow: transition service rules (`rules/transition-service.js`), service replayed

Source: `@mastra/factory/dist/rules/transition-service.js`, `boards/semantics.js` (`boardFlow`, `pullRequestCardRejection`), `rules/phase-runner` decisions.

Ported (`src/transition/`):
- `board.rs`: the board's phase table as the rules read it (`TransitionBoard::from_json`), keeping declaration order because `boardFlow`'s `find`/`findLast` depend on it. Phases carry kind, name, `runner.context`, granted tools, and `exitTool.id`.
- `flow.rs`: `board_flow` (`boardFlow`), replayed against the JS for the real Work board, a defined board with no build, and a synthetic review board.
- `actor.rs`: `actorId`, `auditActorOf`, `isAgentActor`, `isFactoryPrincipalId`. Read against the JS, not replayed directly.
- `request.rs`: `TransitionRequest`, `isHumanTransition`, `currentStage`, `reachedTarget`.
- `rejection.rs`: `rejection` (reason cut to 512 UTF-16 units), `staleRejection`, `isRevisionConflict`. Deviation: a character straddling unit 512 is dropped whole (a Rust `String` cannot hold a lone surrogate).
- `consent.rs` (`consentEffect`, `acceptsWork`, `stageTransitionMessage`), `decision.rs` (`startsRun`, `runAlreadyUnderway`), `phase_run.rs` (`phaseRunDecision`): reached only through the service in the JS (not exported from `dist`), so they are checked by the captured service scenarios, not by separate hand-written tests.
- `pipeline.rs` (`evaluateAndCommit` decision steps): route and board checks, cross-board crossing, busy check (`TransitionStore::card_busy`), approval gate, policy call, run and stage-message decisions.
- `evaluation.rs`: `Decision` and `Evaluation` as the store receives them.
- `policy.rs`: `TransitionPolicy`, `PolicyContext`, `PolicyVerdict`, `RuleFailure` (`Error`, `Timeout`), `reason_failure`. The wall-clock timer is the caller's; the Rust side takes a `Timeout` failure and maps it to the JS rejection.
- `store.rs`: `WorkItem`, `TransitionResult`, `CommitInput` (`to_json` matches the JS `commitTransition` argument), and the `TransitionStore` trait. Defined by this crate; the real store is another slice.
- `service.rs`: `TransitionService::transition` (ingress replay, board swap, stale reconciliation) and `evaluate_and_commit`.

Replay: `tests/transition_service_replay.rs` replays all 32 scenarios in `tests/fixtures/transition_service.json`. Each scenario's per-request results, the commits the store receives, and the final work items (`finalItems`) are compared exactly. The Rust store (`MemoryStore`) mirrors the JS fake: it answers a stale revision, stores each evaluated result under its ingress identity (so a replayed ingress returns the stored result), and does not store stale answers. Policies are installed from each scenario's `policy` (allow, reject with a reason, throw `boom`, or hang, which the fixture reports as `RuleFailure::Timeout`).

Fixture capture (`tests/fixtures/transition_service.json`): the original JS under node 20 (mise) from a throwaway `transition_capture.mjs` in /tmp, not committed. It runs `FactoryTransitionService` over the real Work board and a `defineBoard()` board with a fake store that mirrors the `commitTransition` contract (stale on revision mismatch, rejected evaluations recorded as ingress results, accepted moves restage and bump revision). The script throws if any result is null, then writes the JSON.

Rule-decision validation (`src/transition/decision_validation/`, `validateFactoryRuleDecision` and `validateFactoryRuleDecisions` from `rules/validation.js`) returns the normalized decision or the exact JS error message. `tests/decision_validation_replay.rs` compares every row of `tests/fixtures/decision_validation.json` (7,298 single-decision calls and 45 list calls, captured from the installed dist under Node 20.20.2 by a `/tmp` driver, not committed) on full output or on the exact error message, including five `__proto__` inputs. Coverage is limited to what the generator produces; the rejection messages the fixture reaches are not a proof that every branch is reached.

Not ported / not covered:
- `exitToolSucceeded` in the approval gate; `autoApprovedExitTool` and `plansAutoApproved`; the policy snapshot's `triageType`.
- `validateFactoryRuleDecisions`: a policy whose decisions fail validation is not modelled; the Rust side does not reproduce the JS rule-error path for it.
- `pullRequestCardRejection` and `routeFiling`; `untrustedPullRequestEvent`.
- `interruptedRuns`: unreachable from the service path; not ported.
- `audit`, `onAccepted`, `onTerminal`, `onContextLeft`, `onTransitionCommitted` hooks: not ported.
- The 512-unit reason cut is not reached through the service: a policy reason over 512 units is a `rule_error` before `rejection` runs, so the cut is only covered by the unit-level `rejection.rs` logic, which has no captured case.
- `is_revision_conflict` has no captured case of its own.
- The policy timeout timer, and `commitTransition` storage (another slice).
- `TransitionBoard` is separate from the engine's `Board` (a phase-kind view); they are not unified.



## factory-gitlab (slice 12): direct webhook ingress (partial)

Pinned source: `@mastra/factory/dist/integrations/gitlab/webhook.js`, `handleGitLabWebhook` (192-197) and `processGitLabWebhook` (155-191, no-controller branch). Crate: `rust/factory-gitlab`.

Ported: `webhook::handle_gitlab_webhook`. Authentication and header/body parsing delegate to `mastra-contracts::gitlab_webhook_request::parse_gitlab_webhook` (already ported and replayed there). Supported event gating: Issue, Note, Merge Request, Push hooks. Unsupported events return 202 `{ok, ignored}` without ingesting. Refusals return the pinned status and body. Ingest failures propagate. The ingester is optional (`Option<&mut I>`): with none configured, a supported delivery returns 202 `{ok}` with no ingestion, as in the original (`if (options.ingestFactoryEvent)`).

Open dependencies (narrow ports, not implemented here):
- `FactoryEventIngest` trait: stands in for `options.ingestFactoryEvent`, passed as `Option`. The original is async; this port is sync.
- Controller branch (`dispatchGitLabWebhook`, `dispatch.js`): not ported. Callers with a controller must dispatch themselves. Dispatch needs the subscription store, GitLab member-access lookup, and the subscription-session trait (out of slice).

Not yet ported in this crate: `webhook-dispatch.js` (`dispatchGitLabWebhook`, `classify`) and its `dispatch` replay. `subscriptions.js` is ported (below).

Fixtures: `rust/factory-gitlab/tests/fixtures/webhook_handle.json` (18 cases, JSON only; `ingester` flags whether an ingest hook is configured). The 3 `no-ingester-*` cases were captured by `/tmp/gl-capture/capture-webhook-noingest.mjs`, which imports the same `dist/integrations/gitlab/webhook.js` build. Capture method: a throwaway Node script in `/tmp` (not committed) imported `dist/integrations/gitlab/webhook.js` and drove `handleGitLabWebhook` with a fake Hono-style context (`req.header(name)` lowercased lookup, `req.text()`), with a recording ingest stub. The `ingested` count per case is the count for that case alone. The original harness accumulated it across cases.

## factory-gitlab (slice 12): merge-request subscriptions (`subscriptions.js`)

Pinned source: `@mastra/factory/dist/integrations/gitlab/subscriptions.js`. Crate: `rust/factory-gitlab`, module `src/subscriptions.rs`.

Ported: target keys, MR URLs, host normalization, and the subscribe, unsubscribe, list (by thread, by target, by webhook) and retire operations. All storage access goes through the narrow `SubscriptionStore` trait, which mirrors the `integrationStorage.subscriptions` calls the original makes (`listByTarget`, `listBySession`, `listByThread`, `create`, `updateStatus`, `delete`). Its error type is generic.

Open dependency: `webhook-dispatch.js` needs the subscription-session trait, which is out of slice and not defined here.

Fixture: `rust/factory-gitlab/tests/fixtures/subscriptions.json` (30 cases, JSON only), replayed by `tests/subscriptions_replay.rs`. It covers success and refusal paths for each op, and each case records the store calls in order. Capture method: `/tmp/gl-capture/capture-subscriptions.mjs` (throwaway, not committed) imports `/tmp/gl-dist/integrations/gitlab/subscriptions.js`, a copy of the `@mastra/factory` dist built for Node 26, and runs each op against a recording store stub. The stub filters rows as the original's storage does and fails a named method with `"<method> failed"` when a case asks for it.

## factory-gitlab (slice 12): GitLab REST client (`api.js`)

Pinned source: `@mastra/factory/dist/integrations/gitlab/api.js` (`GitLabApiClient`, direct and platform modes). Crate: `rust/factory-gitlab`, module `src/api/`.

Ported: constructors (direct config validation, platform `connectionId` check), URL/base-URL validation, query and path encoding, the shared request core (status handling, JSON parsing, error extraction, token redaction, 15 s timeout as a request field), 204/null-as-undefined, and every endpoint method in `endpoints.rs`. Platform mode routes through `PlatformProxy` and calls `confirm_instance` before non-GET requests, as in the original.

Deviations, recorded where the replay test reads them:
- Malformed bodies (non-JSON, non-array list responses, `null` elements, non-object candidates) map to `MalformedResponse`. The original's V8 error text is not reproduced; the replay compares only the error kind for `SyntaxError`/`TypeError` outcomes.
- The WHATWG URL parser is approximated by the `url` crate for the base-URL checks. Only the captured accept/reject cases are replayed.
- The 15 s timeout is recorded as a field on `HttpRequest`. The actual I/O timeout behaviour is a residual of the transport implementation, not tested here.
- A direct 2xx JSON `null` stays `Some(Value::Null)`; a platform `null` payload maps to `None` (`undefined`).
- Platform errors: `ProxyError { status, detail, message }`. The adapter sets `detail` only for `MastraConnectError`, and the original prefers a non-empty `detail` over `message`. A thrown plain object has no status and its string form is the message.

Open dependencies: `PlatformProxy` is the narrow port for the platform connection proxy (the original's `proxy` and `confirmInstance` hooks); the caller provides it.

Fixtures: `rust/factory-gitlab/tests/fixtures/api_replay.json` (JSON only; 4 sections: `ctor` 16, `direct` 38, `directErrors` 17, `platform` 17). Replayed by `tests/api_replay.rs`. The `directErrors` section fixes its base URL and token to `https://g.example` / `tok-123`; the replay hard-codes those, since transport-throw cases record no request. Capture method: `/tmp/gl-capture/api/capture-api-replay.mjs` (throwaway, not committed) imports the same `dist/integrations/gitlab/api.js` build under Node 26 (`/tmp/gl-dist`) and drives each client method with a scripted `fetch` (direct) or a scripted proxy and `confirmInstance` hook (platform), recording every outbound request/proxy call and its order.

## factory-gitlab (slice 12): webhook classification (`webhook-dispatch.js`, partial)

Pinned source: `@mastra/factory/dist/integrations/gitlab/webhook-dispatch.js`, `gitlabWebhookHost` (19-30) and `classifyGitLabWebhook` (38-122). Crate: `rust/factory-gitlab`, module `src/webhook_classify.rs`.

Ported: host resolution (`web_url` host with port, trailing dot stripped, declared `X-Gitlab-Instance` mismatch refuses) and classification of Merge Request Hook (approved, unapproved, merge, close, reopen, update with/without `oldrev`) and Note Hook on a MergeRequest (DiffNote vs plain comment) into a notification, or refusal. JS `getString`/`getNumber` semantics: empty strings and zero ids/iids count as absent. Numbers serialize as integers when integral.

Dispatch is ported in the next section (`webhook_dispatch.rs`). `notificationTargetUrl` and the signal payload are in `webhook_signal.rs`.

Fixtures: `rust/factory-gitlab/tests/fixtures/classify.json` (JSON only; `classify` 29 cases, `host` 5 cases), replayed by `tests/classify_replay.rs`. Capture method: `/tmp/gl-capture/capture-pure.mjs` (throwaway, not committed) imports `/tmp/gl-dist/integrations/gitlab/webhook-dispatch.js` under Node 26 and calls `gitlabWebhookHost` and `classifyGitLabWebhook` directly with each input, recording the output or `undefined` (serialized as `null`). Note: an earlier capture (`/tmp/gl-capture/capture-webhook.mjs`) wrapped each payload twice and yielded all-`null` classify results; those results were discarded and are not in the repo.

## factory-gitlab (slice 12): webhook dispatch (`dispatchGitLabWebhook`)

Pinned source: `@mastra/factory/dist/integrations/gitlab/webhook-dispatch.js`, `dispatchGitLabWebhook` and its sender gate. Crate: `rust/factory-gitlab`, modules `src/webhook_dispatch.rs` and `src/webhook_signal.rs` (`notificationTargetUrl`, the `sendNotificationSignal` payload, `kind_wire`).

Ported: the subscription loop for one merge request. Order: classify (unclassified gives `ignored`), GitLab integration required, list subscriptions by target (`reopen` includes terminal ones), then per subscription: connection mismatch skip, sender gate, `resolveSubscriptionSession` (`factory_integration_core::session_resolve`, commit 9cd5325, with its replay in `factory-integration-core/tests/session_resolve_replay.rs`), skip when none, run context (memoised), send signal, await `persisted` and `accepted`, retire on merged, closed or reopen. Refusals map to `skipped`, `failed` and the observer callbacks.

Warnings: the JS calls `console.warn(message, error)` for a failed organization lookup. Node prints the error with its stack; the port appends the error's `Display` text to the message (`... organization. Error: {error}`) and does not reproduce stack frames. The resolver replay does not compare warnings (its capture silences `console.warn`), so this text has no captured evidence yet.

Member-lookup race: the 5-second `PERMISSION_CHECK_TIMEOUT` is in `rust/factory-integration-core/src/member_access.rs` (detached worker, `recv_timeout`), gated by `tests/gitlab_member_gate_replay.rs`.

Project id: the JS passes the stored `subscription.data.projectId` string unchanged to the member lookup. The port previously took `i64` and mapped non-numeric ids to refusal; both were wrong. `GitLabSubscription.project_id` and `GitLabMemberAccess` now take `&str`. The gate fixture `gitlab_member_gate.jsonl` records the eight lookups as `"7"`, not `7`; this change is mechanical.

`DispatchError` to HTTP: the original has no mapping. `dispatchGitLabWebhook` catches per subscription: any error in the loop body (sender gate, resolver, tenant identity, signal, retire) is counted as `failed` and passed to `onTargetError`, so it never reaches the handler. Errors that do escape: GitLab not configured and subscription listing failures (both before the loop; `DispatchError::GitLabRequired` and `Listing`), and `ingestFactoryEvent` failures in `processGitLabWebhook` (no try; ingest is outside this crate). These throw out of the webhook handler (the `Hono` app has no `onError` in this package). `WebhookOutcome` has no error variant and `handle_gitlab_webhook` does not call dispatch. Mapping an escaping error to a status is a host-app decision with no pinned behavior; it is not ported and not invented.

Open dependencies: none new. `NotificationSender` and `DispatchObserver` are narrow traits in `webhook_dispatch.rs`, implemented by the replay fakes. `SessionLookup` and `TenantCredentialPrimer` are traits in `factory_integration_core::subscription_session`, implemented by the replay fakes; the real `subscription-session.js` store adapters are not wired here.

Fixture: `rust/factory-gitlab/tests/fixtures/dispatch.json` (21 cases, JSON only), replayed in full by `tests/dispatch_replay.rs`, which passes. Real code under test: classification, sender gate, listing, connection mismatch, tenant run context, signal construction, retirement, session resolution, and the error mapping. The fake store records `updateStatus` and throws `retire failed` when the case sets `retireThrows`, without logging, as the JS fake does.

Capture method: throwaway script in `/tmp/gl-capture` (not committed; the repo carries no JS). It imports the `@mastra/factory` dist copy at `/tmp/gl-dist` (built for Node 26) and drives `dispatchGitLabWebhook` with a recording store, member-access, session and primer stub. Each case records `result` and an ordered `log` of store, member, resolver and callback operations, plus the `sendNotificationSignal` signal and user.


### factory-gitlab: reconciliation interval and open modules

Ported: `reconciliation-config.js` (`gitlabReconciliationInterval`) in `factory-gitlab/src/reconciliation_config.rs`. The env lookup is injected; the replay `tests/reconciliation_config_replay.rs` checks 21 cases captured from the JS (`tests/fixtures/reconciliation_config.json`, method below). The JS blank test is `primary?.trim()`, so it uses the JS trim set (`factory_reconcile::config::js_trim`): U+FEFF and the Unicode spaces count as blank, U+0085 and U+180E do not. The primary value is passed on untrimmed, as in the JS; `optional_positive_integer` parses it with the JS `Number` rules. The 9 unicode cases were added after a review found Rust `str::trim` disagreed on U+FEFF and U+0085. It reuses `factory_reconcile::config::optional_positive_integer`.

Capture method for that fixture: throwaway `/tmp/gl-capture-rc/capture.mjs` (not committed) imports `dist/integrations/gitlab/reconciliation-config.js`, sets `process.env` per case, and prints `{name, env, result}`. The 9 unicode cases were appended to the fixture by the throwaway `/tmp/gl-recon/capture-recon.mjs` (not committed), which imports the same module, sets the env per case and writes `result` as the JS return value (`null` when undefined).

Open (not ported; JS line counts in `dist/integrations/gitlab/`): `rules.js` 796; `integration.js` 741; `routes.js` 513; `default-rules.js` 254; `merge-request-reconciler.js` 287; `issue-reconciler.js` 122; `agent-tools.js` 39 (needs the Mastra tool runtime); `reconciler.js` 30 (orchestrates the three reconcilers above, so it cannot be ported first). `discovery.js` ported (see the discovery section). The remaining `api.js` endpoints and `webhook.js` parts beyond the ported ingress are covered by the existing sections above.

### factory-gitlab: version control (`version-control.js`, narrowed)

Pinned source: `@mastra/factory/dist/integrations/gitlab/version-control.js` (664 lines; builder 3-391, `webBaseUrl` 466-478, helpers 558-663). Crate: `rust/factory-gitlab`, module `src/version_control/` (`inputs`, `validate`, `mapping`, `ops`, `mod`). Replay `tests/version_control_replay.rs`, fixture `tests/fixtures/version_control.json`, which records requests, context resolutions, storage calls and outcomes per case.

Narrowed surface, only: list and get pull requests, register installation and repositories, get repository target and access. Other operations are not ported. The one divergence from the JS is deliberate: `get_pull_request` with an empty GitLab body returns a plain error rather than a value. Unknown `state` values and pages beyond `u32::MAX` follow the JS (forwarded and sent as-is); the list replay covers both.

Page parity (`api.js` forwards `options.page ?? 1` through `String(value)`): every page-valued `GitLabApiClient` endpoint takes `Option<i64>`, the type of every JS safe integer, so zero, negatives and values past `u32::MAX` are sent as-is. Captured in `tests/fixtures/api_replay.json` (`*PageZero`, `*PageNegative`, `*PagePastU32`, `*PageMaxSafe` for listProjects, listIssues, listNotes, listMergeRequests, listMergeRequestNotes, listMergeRequestDiscussions, listProjectMembers) from the installed `api.js` under Node 26 and Node 20, identical. Not representable in `i64` and so unreachable from the port: fractional, `NaN`, `Infinity` and string pages (the JS sends `page=1.5`, `page=NaN`, `page=Infinity` verbatim). The port's callers only pass positive safe integers, so these are not reachable. A missing page is `None`, sent as `page=1`, as in JS. The version-control cursor (`page_cursor`) is `i64` too, since its value is a positive safe integer.

Capture method: throwaway Node 26 script in `/tmp/gl-capture/vc/` (not committed) imports the real `version-control.js` built in `/tmp/gl-dist`, drives each op against a fake GitLab transport and recording store/context stubs, and writes `version-control-replay.json`, which was copied to the fixture.

### factory-gitlab: rules.js (`rules.js`, 796 lines, not ported as a unit)

Already ported in `mastra-contracts`: the exported pure projections `activitySignalFor`, `boardEventFor`, `updateEventFor` (`gitlab_rules_events.rs`), and `mergeRequestSourceKey` (`gitlab_mr_reconcile_events.rs`), plus the reference codecs in `gitlab_reference.rs`.

Not ported: `GitLabRules` (lines 200-758, the ingest and rule-evaluation class), the non-exported helpers `settled`, `combined`, `timestamp`, `labelColors`, `eventName`, `hostFromPayload`, `cardInOtherGitLabProject`, `carriesAttachedMergeRequest`, `withRuleTimeout`, `gitlabMergeRequestTrusted`, `currentLists`, and `attachGitLabRules`. The class needs modules that are not ported in Rust: `rules/event-rules.js` (283), `rules/validation.js` (470), `boards/semantics.js` (339), `boards/project-boards.js` (443), `integrations/closing-references.js` (67), the work-items storage contract (`storage/domains/work-items/base.js`, 3198), and `integration.js` (741; only its reference codecs are ported). Non-exported helpers cannot be captured from `dist` directly, so they need the class as the capture surface.

## factory-gitlab (slice 12): intake lookup (`intake-lookup.js`)

Pinned source: `@mastra/factory/dist/integrations/gitlab/intake-lookup.js` (83 lines). Crate: `rust/factory-gitlab`, module `src/intake_lookup.rs` (`lookup_gitlab_intake`), replay `tests/intake_lookup_replay.rs`, fixture `tests/fixtures/intake_lookup.json` (39 cases, JSON only).

Ported: the URL match (`GITLAB_ITEM_URL`, case-insensitive, trimmed with the JS trim set), the host and path link lookup through the linked connections, the `resolveConnection` → `readWorkItem` path, the author trust check through `getProjectMemberAccessLevel` (trusted at access level 30 or more; a failed read counts as 0), and the issue and merge-request facts built from `cardRuleFacts` and `externalSourceForWorkItem`. Returns `not_linked`, `not_found`, `found`, or no result for a non-item URL.

Open dependency (narrow ports, not implemented here): `GitLabIntakePorts`. `cardRuleFacts` and `externalSourceForWorkItem` enter as `card_rule_facts` and `external_source`; the replay test echoes them as `{__cardFacts}` and `{__externalSource}`, so it checks the wiring, not the rule-facts or external-source logic. The connection list, resolver, work-item read and member-access read enter through the same trait; the replay fakes them from each case's recorded connections, item and flags.

Divergence, documented rather than copied: a connection missing `installation`, `providerMetadata` or `repositories`, or with a non-string slug, is skipped. The JS throws a `TypeError` there. A `null` assignee or reviewer element fails with the JS message.

Fixture method: throwaway `/tmp/gl-intake/capture.mjs` (not committed) imports `dist/integrations/gitlab/intake-lookup.js`, wires `deps` to each case's connections, item, member level and failure flags, echoes the two stubs as above, and writes `{name, url, scope, sourceControl, connections, item, memberLevel, result, calls, flags}`. `result` is `{kind: "value", value}` or `{kind: "error", message}`; `calls` records each port call in order.

## factory-gitlab (slice 12): session subscriptions (`session-subscriptions.js`)

Pinned source: `@mastra/factory/dist/integrations/gitlab/session-subscriptions.js` (189 lines). Crate: `rust/factory-gitlab`, module `src/session_subscriptions.rs`, replay `tests/session_subscriptions_replay.rs`, fixture `tests/fixtures/session_subscriptions.json` (90 cases, JSON only).

Ported: `parseMergeRequestUrl`, created-MR parsing (`parseCreated`), the GitLab subscribe and unsubscribe flows with their refusal messages, the subscription tool offer gate (`tools`), and the subscribe tool's input acceptance (`schema`). The replay runs the real module against narrow ports (`SubscriptionPorts`, `SourceControlStorage`, `VersionControl`, `Repository` and `Installation` lookups) implemented by replay fakes that record each call in order.

Caller identity: the port takes `user_id` already resolved. The JS resolves it as `workosId ?? id` (`auth.js` `getFactoryAuthUserId`); the replay applies that rule when loading the session, so `subscribedByUserId` matches the JS.

Known gap, not ported: the Mastra tool runtime (`createTool`, the `execute` wrapper) and its input validation error text. For a rejected `mergeRequest` the JS returns `{error: true, message: "Tool input validation failed ...", validationErrors}`; the port returns only the rejection. The replay's `normalize` strips the message and validation fields from the JS value before comparing, so accept/reject is verified and the message text is not.

Capture method: throwaway `/tmp/gl-sess/capture.mjs` (not committed; the repo carries no JS). It imports the `@mastra/factory` dist copy, drives each exported function and tool `execute` with a recording GitLab stub and session/world fixtures, and writes `{name, op, input, session, world, result, calls}` per case. The schema cases pass the base session so the org and user rung resolve as in the tool.

Verification: `cargo test --test session_subscriptions_replay` passes; `cargo clippy --all-targets -- -D warnings` is clean.

## factory-gitlab (slice 12): discovery sweep (`discovery.js`)

Pinned source: `@mastra/factory/dist/integrations/gitlab/discovery.js` with `routes.js` (`ingestListedEvents`, `routedGitLabSourceIds`). Crate: `rust/factory-gitlab`, modules `src/discovery.rs` (`attach_gitlab_discovery`, `Discovery::sweep`) and `src/routed_sources.rs` (`routed_source_ids`, intake ports `IntakeConfig`), replay `tests/discovery_replay.rs`, fixture `tests/fixtures/discovery.json` (16 cases, JSON only).

Ported: the per-project sweep over linked repositories (merge requests, five pages, `includeDrafts: false`) and GitLab sources (issues, five pages), the settled-delivery memory that skips listed events every Factory settled last sweep, openings before head updates, and per-project failure recording. Ports are narrow traits (`DiscoveryStore`, `GitLabReads`, `ListedIngest`); a missing ingest attaches nothing (`None`).

Not ported: the reconciler counters (`checked`, `updated`, `closed`, `missing`), which the reconciler merges in; the replay drops them from captured summaries before comparing.

Number normalization: the replay compares JS numbers as integers. `mastra_contracts::gitlab_polling_events::js_number` returns whole values as `f64` (`iid: 7.0`), which serializes as `7.0` where `JSON.stringify` writes `7`; recorded as a finding for the contracts crate, not changed here.

Capture method: throwaway `/tmp/gl-disc/capture.mjs` (not committed) imports the real `discovery.js` with `rules.js` stubbed; plan values `throw:<message>` make a port call throw. Writes `{name, plan, attached, runs: [{summary, calls, ingested}]}` per case.

Verification: `cargo test --test discovery_replay` passes; fmt and clippy are clean for `factory-gitlab`.

## Slice 13: factory-jira (Jira adapter), partial

Ported in `rust/factory-jira` (pure mapping plus HTTP client, no env, no clock):
- `src/adf.rs` from `integrations/jira/adf.js`: `adf_to_text`, `text_to_adf`.
- `src/jql.rs` from `integrations/jira/intake-jql.js`: `build_intake_jql`, `unfiltered_scopes`.
- `src/api.rs` from `integrations/jira/api.js`: `JiraApiClient` (config validation, bearer/Basic auth, project header, URL building, `search/jql`, issues, comments, transitions, error detail chain). Wire is the `JiraTransport` trait (`src/transport.rs`); errors in `src/error.rs`.
- Fixture method: `/tmp/jira-capture/capture.mjs` (throwaway, not committed) imports the installed `@mastra/factory` dist under Node 26 (the mise `latest` node), drives each case with a recording `fetchImpl` or in-memory stub, and writes `tests/fixtures/*.json`. Replay tests `tests/replay_adf_jql.rs`, `tests/replay_api.rs` (23 api cases: every request URL/header/body and every outcome) and `tests/replay_binding_scope.rs` (6 cases) pass; clippy `--all-targets -D warnings` clean.
- Divergences: ADF child nodes that are not objects render as "" (JS throws); numbers use Rust formatting. API: `MASTRA_PROJECT_ID` env fallback is not read (project comes from config only); non-array `errorMessages` and non-object `errors` are ignored (JS string/array indexing would pick characters or values); error-detail stringification of objects/arrays approximates JS; the 15 s timeout is a constant, not replayed; `listTransitions` returns `[]` for non-object bodies as JS does, but a non-array `transitions` is `Malformed`.

- `src/binding_scope.rs` from `integrations/jira/binding-scope.js`: `scope_jira_sources_to_project` (group bindings by source in first-appearance order, keep sources bound to this Factory and selected, slice + `takes` predicate). Open dependency: the label rules (`bindingLabelSlice`, `bindingTakesIssue`, `normalizeIntakeLabel`, `inPrecedenceOrder`) live in `storage/domains/intake/base.js` (lines 170-200), which has no Rust port. They enter through the narrow trait `IntakeBindingRules`; the replay test supplies a transcription of those lines as an oracle, so the test checks this module's wiring, not the intake domain.

- `src/intake.rs` from `integrations/platform/jira/intake.js` (with the `foundation/intake.js` credential helpers): source and issue-reference codecs, the page cursor, per-connection grouping, site URL normalization, transition resolution, issue and poll-row shaping, and background dispatch from an issue reference. Replay `tests/replay_intake.rs` covers the codecs (including refusals for a missing prefix and non-JSON payloads), dispatch, poll rows (matched to the captured `listItems` row), and transition resolution (including a refusal for an unknown state name).
- Fixture method for `tests/fixtures/intake.json`: the same throwaway `/tmp/jira-capture/capture.mjs` run under Node 26, driving the installed `integrations/platform/jira/intake.js` through a recording `fetchImpl` and in-memory connection, cloud-id and project stubs. Only `tests/fixtures/*.json` is committed.
- Divergences: `group_sources` orders bytewise, where the original uses `localeCompare` (these differ only for ids that mix letter case).
- Open dependency: the I/O loops (`listSources`, `listActiveIssues`, `getIssue`, `findIssue`, `createComment`, `updateIssue`, `activeConnections`, `connectionContext`, `cloudId`) need Factory connection storage and `JiraApiClient`. They are not ported, so the `list_sources_*`, `list_active_*`, `get_issue_*`, `create_comment_*` and `update_*` fixture cases are captured but not yet replayed.

- `src/default_rules.rs` from `integrations/jira/default-rules.js` (`jiraIssueObserved`, `jiraIssueClosed`) and `rules.js` `boardEventFor`. Replay `tests/replay_rules.rs` against `tests/fixtures/rules.json`: triage and closure decisions, every no-decision guard (existing item, non-Jira source, terminal card, missing board or intake target, open issue), and the board-event mapping. Fixture method: `/tmp/jira-capture/capture-rules.mjs` run under Node 26 against the installed `integrations/jira/default-rules.js`, `rules.js` and `reconciliation-config.js`; only the JSON is committed.
- `src/reconciliation_config.rs` from `integrations/reconciliation-config.js` (`optionalPositiveInteger`, JS `Number()` forms: decimal, exponent, `0x`/`0o`/`0b`, safe-integer bound) and `integrations/jira/reconciliation-config.js`. The env read and `console.warn` are the caller's: `jira_reconciliation_interval` returns the warning text. The replay covers 15 captured inputs, plus the exact warning for `"0"`.
- `src/issue_ingress.rs` `issueToIngress` (from `issue-reconciler.js`, not exported, so transcribed rather than captured; covered only as the input shape of the rules). `src/agent_tools.rs` `toolError` and the untrusted-content notice (from `agent-tools.js`, `toolError` not exported; tested directly for the auth and generic branches).
- Not ported by design: `resolveJiraRules` (checks plain-object overrides, unknown event keys and non-function handlers; in Rust the handlers are typed, so those states cannot be built).
- `src/rules_ingest.rs` from `integrations/jira/rules.js` `JiraRules.ingest` and `#ingestIssue`: the orchestration (project check, legacy card copy, `listShared` linking, rule evaluation with the 5 s timeout, `routeEventDecision`, `commitRuleEvaluation` with stale-revision retry capped at `MAX_STALE_RULE_ATTEMPTS`, and the `commitObservedChange` follow-up). Replay `tests/replay_rules_ingest.rs` against `tests/fixtures/rules_ingest.json` (16 captured cases: missing project, all-missing and mixed batches, observed and new-open paths, rule reject/error/timeout, stale retry that re-reads and commits, stale retry that exhausts, replayed commit, and the 2000-unit error truncation). Each case checks the result, the call sequence and the `commitRuleEvaluation` arguments. Fixture method: `/tmp/jira-capture/capture-ingest.mjs` (throwaway, not committed) imports the installed `integrations/jira/rules.js` under Node 20.20.2 with a logging fake store, board source, rules and `commitObservedChange`, and writes only the JSON; a re-run under the same Node reproduced the committed file byte for byte.
- Open dependency: the host supplies `IngestStore` (BoardStore and storage: project existence, legacy card copy, `listShared`, `get`, `commitRuleEvaluation`), `RuleSource` (composed Jira rule evaluation, decision validation, `ownedByDeployment`, `routeEventDecision`) and `ObservedChange` (`commitObservedChange`). The fake stores in the replay test stand in for them; the real BoardStore, storage and factory-contract implementations are not ported, so this module checks orchestration, not those domains. `createIssueReconciler`, `withIntakeDiscovery` and `attachJiraIssueReconciler`, plus `buildJiraAgentTools` (Mastra tool wiring), are not ported.

- `src/integration.rs` from `integrations/jira/integration.js`: pure parts (`dispatch_for_source`, deployment connection shaping, site base URL normalization, `JiraIntegration` construction with `initialize` binding the narrow `ProjectsDomain` and `AuthSeam` traits). Replay `tests/replay_integration.rs` against `tests/fixtures/integration.json` (26 captured cases, from `/tmp/jira-capture/capture-integration.mjs` under Node 26, only the JSON committed; the 26th, `get_issue_comments_without_total`, comes from `/tmp/jira-capture/capture-integration-total.mjs` under Node 20.20.2, and the other 25 were byte-identical when re-run there).
- Site host (`diagnostics().site`, which is `new URL(baseUrl).host`) for IPv6, IPv4 and hostname bases, with and without port and default-port forms: `tests/replay_site_host.rs` against `tests/fixtures/site_host.json` (7 diagnostics cases and 2 base-URL refusals). Fixture method: `/tmp/jira-capture/capture-site-host.mjs` under Node 26 (throwaway, only the JSON committed). The Rust `url` crate keeps IPv6 brackets in `host_str()` and `site_host`/`normalize_site_url` join host and port as JS does. Not replayed: the `routes.js` direct `site` (uses the same join in `routes/direct.rs`, covered only by the route fixtures) and `normalizeSiteUrl` in `platform/jira/intake.js`, which returns only the origin and is not exported.
- Gaps in integration: `resolveJiraRules` config overrides not ported; workers, routes and agent tools out of this unit; the sync surfaces are plain functions (no async); comment `created` absent is not replayed; email first character is a Unicode scalar, not a UTF-16 unit; Jira payloads with missing values yield `Malformed` where JS throws a TypeError.
- `src/routes/` (`mod.rs`, `direct.rs`, `platform.rs`) from the Jira status, projects and issue handlers in `mcp/routes.js`, for direct and platform modes. Collaborators are narrow traits (`RouteAuth`, `DirectJira`, `PlatformJira`, `IntakeService`, `IntakeDispatch`, `WorkItemLookup`); the host supplies the real implementations. Replay `tests/replay_routes.rs` against `tests/fixtures/routes.json` (67 captured cases: 37 direct, 30 platform, covering success, refusal and thrown paths). Each case checks the exact collaborator call sequence, the status and body or thrown message, and the per-source `takes` results where the original computes them.
- Fixture method for `tests/fixtures/routes.json`: a throwaway capture script in `/tmp/jira-capture` (not committed) drives the installed `mcp/routes.js` with recording fakes for auth, Jira, intake, dispatch and work items, and writes only the JSON.

- `src/routes/surface.rs` from `routes/surface.js` `disabledIntegrationStatusRoutes` (the `jira` branch): the `GET /web/jira/status` stub the SPA polls when Jira is absent or registered without a state signer. Replay `tests/replay_surface.rs` against `tests/fixtures/jira_status_stub.json` (5 captured branches over auth on/off, app database present/absent, and `configured` true/false). Fixture method: `/tmp/jira-capture/capture-surface.mjs` (throwaway, not committed) imports the installed `routes/surface.js` under Node and calls `assembleFactoryApiRoutes` with deep-stub `domains`, `audit`, `sourceControlStorage` and `auth`, then reads the `/web/jira/status` route's handler output; only the JSON is committed. A registered integration with a state signer gets the integration's own status (ported in `direct.rs`), not this stub.
- Not in the package, so not ported: `routes/oauth.js` has no Jira references (verified: zero matches). No Jira webhook handler exists: the only "webhook" mentions in `integrations/jira/agent-tools.js` and `factory-contract` are comments. Jira poll normalization is in `src/intake.rs`.
- Open: the Express/HTTP wiring of `mcp/routes.js` and `surface.js` (the host mounts the handlers). `attachJiraIssueReconciler` is ported in `rust/factory-reconcile-attach` (see its section below).

## factory-reconcile-attach: `attachJiraIssueReconciler`

Source: `@mastra/factory/dist/integrations/jira/issue-reconciler.js` (101 lines), composing `createIssueReconciler` and `withIntakeDiscovery` from `factory-reconcile` and `scopeJiraSourcesToProject` from `factory-jira`.

Ported (`src/`):
- `attach.rs` `JiraAttachDeps::attach`: returns `None` when the Jira intake cannot resolve dispatches; the no-runtime refusal is the caller's `None` (`deps.and_then(JiraAttachDeps::attach)`). Otherwise builds one base reconcile over every card (`targets` undefined), wrapped in intake discovery over Jira projects, config and per-binding active-issue sources, with the rules-ingest sink.
- `policy.rs` `JiraPolicy`: the `ReconcilePolicy` for Jira cards, with the terminal check delegated to the host.
- `sources.rs` `JiraSources`: per-binding issue sources, via `scope_jira_sources_to_project`, with `batch_input` shaping the rules input.
- `ingress.rs`: reuses `factory_jira::issue_ingress::issue_to_ingress`.

Host traits (`src/host.rs`): `BoardSource` (installed boards by project and id) with `terminal.rs` `BoardTerminal`, which applies `workItemPhaseSemantics` kind `terminal` over `factory_board_engine::board::Board`; the default work board kinds are the `work_board_kinds.json` oracle, `RuleIngest` (`JiraRules.ingest`), `ActiveIssues` (`jira.listActiveIssues` one page), `Bindings` (`storage.intake.listBindings`). `IntakeBindingRules` comes from `factory-jira`.

Oracle: `tests/fixtures/attach_capture.json`, sixteen scenarios captured from the installed JS under Node 20 by a throwaway script in `/tmp/attach-capture/capture.mjs` (not committed, zero-JS repo). The script drives the real `attachJiraIssueReconciler` with data-described fakes for storage, the Jira intake and the active list, and patches `JiraRules.prototype.ingest` to record its input and optionally throw. The recorded `output` covers the success path (update, close on non-terminal and terminal cards, missing external source, kept-card mode, ingest error recorded as a sweep error), terminal-phase cases (resting, undeclared stage, multi-stage, uninstalled board, canceled), two-page cursor continuation, the label slice, the refusals (no resolve, no runtime) and disabled discovery. Each scenario also records its full call log. Outputs are non-null and checked for each scenario.

Tests: `cargo test -p factory-reconcile-attach`. `tests/attach_replay.rs` replays every scenario and compares exactly: the attach outcome, the sweep summary, and the full ordered host call log (JS-shaped entries: `projects.listAll`, `workItems.listShared`/`syncCard`, `jira.intake.resolveIntakeDispatch`, storage intake calls, `jira.listActiveIssues` with cursor and scopes, `rules.ingest` input). The fake host serves pages by cursor key.

Not ported or not covered:
- Label slices use an oracle inside the test (copied from `factory-jira/tests/common/mod.rs`); the label-slice logic is not a production module here, so it is not ported in `src/`.
- Rules decisions: `JiraRules.ingest` is replaced at the boundary by the recorder; covered by `factory-jira`/`rules_ingest.rs`.
- Clock is fixed at 0 (the capture pins `Date` to the epoch).
- Stored-board `compileStoredBoard`/`mergeCodeBehaviour`, workSeedWithTriage, live-card stale run-binding sweep, dispatch execution and lease renewal are not ported by this crate.
- No real Jira client, no real storage, no HTTP.

## factory-linear (slice 14): Linear GraphQL client

Source: `@mastra/factory/dist/integrations/linear/graphql.js` (installed under `scarlett-VelvetIntegrate-lab/node_modules`).
Fixtures: `rust/factory-linear/tests/fixtures/linear-replay.json`, captured by running the original JS in `/tmp` under Node 20 with a stubbed `fetch` that records each request (url, headers, query, variables) and returns scripted responses. The capture script is not committed (zero-JS repo).

Ported and replay-tested (`tests/graphql_replay.rs`, `tests/linear_replay.rs`, `tests/intake_replay.rs`):
- `viewer`, `resolve_issue_id`, `create_comment`, `update_issue_state`, `list_workflow_states`, `get_issue` (found, root not-found, nested not-found, HTTP 429 with retry-after, body rate-limit, HTTP 500 with message, no-data).
- Source-set cursors, dedupe, and error model (`linear_replay.rs`).

Replay-tested in `tests/lists_replay.rs` (fixtures captured by `/tmp/linear-capture/capture_lists.mjs` against the installed JS with a scripted `fetch`): `list_projects` (first page, `after`, HTTP 500), `list_all_projects` and `list_all_teams` (paging, `maxPages` stop, repeated and missing cursors reject as invalid), `list_teams` (first page, `after`), and `collect_issue_comments` (paging, `maxPages` stop, issue gone, repeated and missing first cursor, single page).
Ported, covered only indirectly: `list_issue_comments` (exercised through `collect_issue_comments`).

Intake (`src/intake.rs`, `tests/intake_replay.rs`, fixtures `intake_list_sources` and `list_issues_*`): `list_sources`, `list_intake_issues` (cursor resume, dedupe, labels, project and team routing), and `list_items`. Ported from `integration.js` `listIntakeIssues`/`listActiveIssues` and `intake.listItems`/`intake.listSources`.
- Caller-owned: the JS returns an empty result before any request when there is no Linear connection, and fetches a fresh access token first. The crate takes an already-authorized `Client`; the host must reproduce the no-connection short-circuit and token refresh.

Deviations from the JS:
- Results are `serde_json::Value` mirroring the JS shapes. Fields the JS read as `undefined` come back as `null`.
- Replay compares query text with whitespace collapsed; indentation is not part of the contract.
- A missing `commentCreate`/`issueUpdate` payload maps to `DidNotAcceptComment`/`DidNotAcceptIssueUpdate`. The JS threw a `TypeError` there.
- Fixture `list_issues_garbage_cursor`: the recording has zero requests, matching the JS, which rejects the malformed cursor before any request (re-captured via `/tmp/linear-capture/garbage_iso.out`).
- Recordings for `get_issue_*` omit request headers, so the replay does not check the bearer header for them.

OAuth (`src/oauth.rs`, replay `tests/oauth_replay.rs`, fixture `tests/fixtures/linear-oauth.json`):
- Ported: `build_authorize_url`, `can_post_comments` (scope tokenized on commas/whitespace, grants `comments:create`/`write`/`admin`), `exchange_code`, `refresh`, and `fresh_access_token` (skew window, reauth on missing/expired/rejected connection, refresh-token rotation and clearing).
- Capture: `/tmp/linear-oauth-capture/capture.mjs` run under Node v26 with `fetch`, `Date.now` and the connection store stubbed. Each scenario records the input (connection in epoch-ms form, `nowMs`, store row), every token request (url, content-type, form fields) and the result or error. The JS `Date` is built from `expiresAtMs` at the boundary, so the recorded input matches what the JS executed.
- Replay checks each token request against the recording (URL, content type, form map) and fails on unused recorded requests.
- Host dependency: `ConnectionStore` (load and atomic update of the connection row). It is the caller's persistence, not a port of the JS store.
- Open: single-flight deduplication of concurrent refreshes is not ported; the JS coordinates via the store. The HTTP client (timeouts 10 s token, 15 s GraphQL) belongs to the caller, behind `LinearHttp`.
- Open: the scope fixture for tab-separated scopes is not captured, so that case is not covered by replay.

Not ported (open): the intake integration (`integration.js`, fixture `intake_list_sources`).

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

## factory-reconcile: integration reconciliation (slice 16)

Ported so far from `@mastra/factory/dist/integrations/`: `reconciliation-config.js` (`optionalPositiveInteger`), `startup-summary.js` (`describeIntegrations`), and `kept-cards.js` (`createKeptCards`, the per-board and per-scope caches).

Oracle: `factory-reconcile/tests/fixtures/config_capture.jsonl`, captured from the installed JS under Node 20.20.2 (`mise exec node@20`) by a throwaway script outside the repo. The script imports the two dist modules, calls `optionalPositiveInteger` on each input string (JS `undefined`/`null` for absent), and calls `describeIntegrations` on fake integrations whose `hasActiveConnections` resolves true/false or rejects, or is absent. `null` output means `undefined`. Only the JSONL fixture is committed. `cargo test -p factory-reconcile` replays it.

### kept-cards cache (`kept-cards.js`)

`KeptCards<S: KeptStorage>` in `src/kept_cards.rs`. The `KeptStorage` trait (`list_projects`, `list_shared_cards(scope)`) is the narrow storage dependency; `Scope` (`org_id`, `factory_project_id`) and `Project` (`org_id`, `id`) are the only storage shapes the cache reads. Each read is shared while in flight and cached once settled, so concurrent callers receive the same `Arc` (identity is the cache-hit signal). Failures are not cached: a rejected read is evicted and the next call retries.

Caching is gated: nothing is kept until the caller invokes `trust_announcements()`, which asserts every replica's board changes reach `changed(scope)`. `changed` drops that board's cards, bumps its change counter and the project-change counter, and forces the project list to be re-read. A read that finishes after a change it raced with is returned but not kept (generation check). A settled project list prunes cached boards for projects no longer listed. `KeptCards` has no timed re-read, matching the JS.

Oracle: `factory-reconcile/tests/fixtures/kept_cards_capture.json`, captured from the installed JS under Node 20.20.2 by a throwaway script outside the repo. Ten scenarios drive the real `createKeptCards` against a fake storage whose reads are gated, so promise settlement order is controlled. Each step is `await` (settles a named call), `identical` (same cached array), `pending`, `reads` (storage call counts) or `release`. Outputs are compared exactly. `cargo test -p factory-reconcile` replays it.

Divergences from the JS (behavior-equivalent, representation-only):
- JS keys the cache by a NUL-joined string of scope fields; Rust keys by the `Scope` struct.
- JS wraps the storage read result in a `storageCards` object; Rust returns the card list directly.

Not ported yet: issue reconciler, intake discovery, the reconcile worker, and linked-repository fanout (in progress, slice 16).



Intake single-issue operations (`src/issue_ops.rs`, replay `tests/intake_ops_replay.rs`, fixture `tests/fixtures/linear-intake-ops.json`, 17 scenarios captured from the installed `integration.js` by `/tmp/linear-capture/capture_intake_ops.mjs` with a scripted `fetch`): `get_intake_issue` (`getIssue`), `create_intake_comment` (`createComment`), and `update_intake_issue` (`updateIssue`, matching the target state by `StateMatch::Type` or case-insensitive `StateMatch::Name`, skipping the write when the issue is already in that state).
- Ported refusals: each of the three ops takes the connection type and refuses a non-OAuth connection (`NotOAuthConnection`, the JS `getLinearAccessToken` error) before any request, as the JS ops do internally. Missing issues, unmatched states, and a missing team resolve to `null`.
- Ordering: comments sort by `createdAt` using a stable sort over the ISO strings, which matches JS `Date` order for the ISO timestamps Linear returns.
- Caller-owned: the JS fetches a fresh access token first; the host supplies the authorized `Client` (see the OAuth section).

Integration notes (checked against the installed JS, not guessed):
- Webhooks: `integrations/linear` has no Linear webhook handler. `issue-reconciler.js` only polls, so there is no webhook normalization to port for slice 5. Provider webhooks stay out of this crate.
- Subscription sessions: `subscription-session.js` is consumed by the GitHub, GitLab and Slack integrations, not by Linear. Linear has no subscription-session dependency; the pure session logic (`hasResolvedOrg`, `seedSessionOrg`, `prepareSessionRunContext` outcomes `session-not-found`, `organization-unresolved`, `organization-mismatch`, `prepared`, and the `subscriptionRunContext` fallback) belongs to the slice that owns those integrations and is not ported here.

Not ported: `intake` routes that depend on the host's persistence (connection row load and update), and the single-flight refresh noted above.

## factory-feed: live-board pubsub, project feed SSE route, board and dispatch wakes (slice 17, partial)

Ported in `rust/factory-feed`: topic names, the `Event` envelope, a `Broker` trait (publish and subscribe) with an in-memory fake (`MemoryBroker`), the feed route's access gate (tenant, organization, project existence), SSE framing (text frames and a 25 s keepalive `PING`), `announce_move`, board-change publish and subscribe with origin filtering, and dispatch-wake publish and subscribe with origin filtering.

Oracle: `rust/factory-feed/tests/fixtures/{feed_route,board_changes,dispatch_wake,publish_side}.jsonl`, 15 + 7 + 4 + 2 records. Captured from the installed `@mastra/factory` `dist` (`feed-events.js`, `board-changes.js`, `dispatch-wake.js`, `routes/feed-events.js`) with the installed `@mastra/core` `EventEmitterPubSub` and the Hono `streamSSE` route, under Node v20.20.2 via mise. The throwaway harness is `/tmp/feed-capture/capture.mjs` (not committed). It replaces `setInterval` to record the keepalive delay (25000 ms) without waiting, and uses 15 ms ticks. Re-running it reproduces the four fixture files byte for byte. Each replay compares exact values: `cargo test -p factory-feed` runs `feed_route_fixtures_replay_exactly` (feed route), `publish_envelopes_replay_exactly`, `publish_failures_return_errors_for_the_caller_to_log`, `board_change_fixtures_replay_exactly` and `dispatch_wake_fixtures_replay_exactly` (publish side). Success and refusal paths are both covered: no tenant is 401, tenant without org and empty org are rejected, unknown project is 404, and a project of another org is 404 (the lookup is scoped by org, as `feed-events.js` does).

Not ported or not verified:
- The production pubsub backend. The original takes a `PubSub` object; the port defines only the trait and the in-memory fake, so delivery durability and topology across replicas are not verified.
- `Last-Event-ID` resume. The original has none (no reference in `feed-events.js` or `routes/feed-events.js`); the stream is live-only, and the port matches that.
- HTTP transport. Only SSE text framing is compared; chunking, headers on the wire and connection handling are not replayed.
- Real auth and project storage. Tenant and project lookups are the `TenantContext` and `ProjectLookup` traits; their real implementations are in other slices and are not ported here.

## factory-turn (slice 4): turn resolution logic and turn core, partial

Crate `rust/factory-turn`. Ports the non-streaming parts of one agent turn in `@mastra/factory`. The turn core sends provider requests only through the `Provider` trait; no HTTP adapter is ported.

Ported and replayed:

- `model-packs.js`: stored model selection parse, pack resolution, legacy pack set, default-model rewrite. Replay: `tests/replay_model_packs.rs` against `fixtures/model_packs.json`.
- `session/routed-model-defaults.js`: routed defaults, session model route. Replay: `tests/replay_routed_model_defaults.rs` against `fixtures/routed_model_defaults.json` (17 read cases, 5 route cases, and `memoizedReads`). The per-request memo (`RequestContext`'s `OnceCell`) is replayed: two reads on one context make one set of dependency calls, and only the performing call carries the read-failure warning. Read-failure and stamp-failure warnings are returned as `{message, error}` and match the original's warning text and order. Captured by `/tmp/s4cap/routed.mjs` under Node 20 (not committed). Divergence: the Rust read is synchronous, so the concurrent-caller capture is replayed as sequential calls.
- `session/credential-policy.js` (`resolveFactoryModelPolicy`, `routedPersonalDefaults`, tenant resolution, effective scope, tenant org id): replay `tests/replay_credential_policy.rs` against `fixtures/credential_policy.json` (34 captured cases, including refusals and the dependency reads each case makes).
- `session/reply-credential-processor.js` (`runCredential`, `processOutputStep`): reply credential stamping. Replay: `tests/replay_reply_credential.rs` against `fixtures/reply_credential.json`.
- `session/memory-settings-hydration.js` and the org-seeding half of `session/org-seed.js`: replay `tests/replay_memory_settings.rs` against `fixtures/memory_settings.json`.
- `session/default-model-hydration.js`: replay `tests/replay_default_model.rs`. `fixtures/default_model_hydration.json` (15 cases) is captured with a provider that returns no model. `fixtures/default_model_provider.json` (3 cases: provider model applied, provider returns nothing, provider throws) is captured with a fake `routes/tenant-credentials.js`.
- `default-thinking-level.js`: a one-line re-export of `DEFAULT_THINKING_LEVEL` from `@mastra/factory-contract`. It is `"medium"` in the installed package and is the constant in `model_packs.rs`. No separate module.
- `session/factory-session.js` turn core, partial:
  - `src/turn_loop.rs`: `run_turn`, `TurnFailure` (`MissingApiKey`, `ApiCall`, `Other`), `outcome_json`. Tool calls are dispatched in order. Tool-loop continuation stops at `MAX_STEPS = 5`.
  - `src/turn_wire.rs`: request body (`/v1/messages`, version and beta headers, max_tokens) and step parsing.
  - `src/turn_messages.rs`: message upsert keyed by role and tool-call id, wire and outcome shapes.
  - `src/turn_tools.rs`: tool set, wire definitions, unknown-tool message.
  - `src/provider.rs`: `Provider` trait. No HTTP adapter.
  - `src/message_store.rs`: `MessageStore` trait (`save_messages`, storage-form JSON messages) and `mark_owner_change`, the owner-change signal write from `markOwnerChange` (`routes/source-control-sessions.js`). Message shape follows `signalToDBMessage` in `@mastra/core` `dist/signals-CqR_iWkg.js`. Replay: `tests/replay_owner_change.rs` against `fixtures/owner_change_persist.json` (2 transfer cases, with and without threads, compared as the exact `saveMessages` call sequence). Captured by driving the installed route with Hono `app.request` and stub controller, source-control, work-item, and user dependencies, plus a recording memory store. Ids and timestamps are masked as `<uuid>` and `<time>` in the capture and supplied as the same markers in the replay, so those values are not checked. Refusal cases (404 unknown session, 404 not-Factory-scoped session, 409 not linked, 503 work items unavailable) are captured in the same file but not replayed. Their checks sit in the unported route handler.
  - Not ported in this crate: the thread selection `listFactorySessionThreads` (the replay passes the selected threads as input), the id generator (`crypto.randomUUID`) and clock (`new Date()`), which are injected, the `createSignal` contents-to-parts conversion beyond plain text, and the Postgres adapter behind `MessageStore`.
  - Request builder: `turn_wire.rs` builds the `/v1/messages` body, version and beta headers, `max_tokens`, and tool schema order. `tests/replay_turn_loop.rs` compares each captured wire request (path, headers, body) exactly. The HTTP adapter is not ported.
  - Replay: `tests/replay_turn_loop.rs` against `fixtures/turn_loop.json` (8 captured cases: text success, tool-loop success, provider 401, missing key, tool throws, unknown tool with one and several calls, step limit). Captured by `/tmp/s4cap/turn/turn.mjs` against a stub provider that records each request body and replays a fixed script.

Capture method: throwaway `.mjs` scripts in `/tmp/s4cap` import the installed `dist/` modules from the lab `node_modules` on Node 20 (`/home/lewis/.local/share/mise/installs/node/20.20.2/bin/node`) and write JSON fixtures into `rust/factory-turn/tests/fixtures`. For the provider-success capture, `/tmp/s4cap/prov/register.mjs` registers a Node module load hook that replaces `routes/tenant-credentials.js` with a fake module, so the original `default-model-hydration.js` runs unmodified against it. Warnings are not suppressed for that capture; the fail-soft warning is printed to stderr. Undefined values are written as `null`. Scripts are not committed. Captured outputs were checked as non-null, and `null` is recorded only where the original itself returns nothing.

Dependencies are narrow traits in `src/ports.rs` and `src/provider.rs`. `rust/mastra-models` does not exist, so provider and default-model lookups are traits (`ProviderDefaults`, `TenantPriming`, `DefaultModelSession`), not a path dependency. Fake implementations are used in replay tests.

`rust/mastra-agent` and `rust/mastra-memory` are not used. `mastra-agent` tool permissions cover only session grants, which this turn core does not consult. `mastra-memory` has no turn logic that this slice reaches.

Divergences from the JS, all disclosed in code:

- Source org `None` clears the stored org. The JS path is not captured for that case.
- A failed session write is fail-closed and pushed into the warnings list. The JS swallows the error.
- The provider-error warning text lacks the JS console prefix.
- In `turn_loop.json`, the step-limit case reuses a tool-use id, so the capture stays at three messages. Upsert by role and tool-call id therefore replaces, and the step-5 tool executions are observed, not the step-5 stop. The `max_tokens` constant is taken from the captured model default.

Not ported (slice 4 remainder):

- Provider HTTP adapter and Core `Agent`/`Mastra` LLM code. These belong to `rust/mastra-models`, which does not exist yet.
- Message persistence. `turn_messages` shapes messages in memory; no storage trait is defined and no persistence behavior was captured.
- Prompt assembly beyond instructions and the prompt string passed to the request.
- Factory model/provider routes (`routes/model-pack-routes.js`, `custom-provider-source.js`, `provider-credentials.js`, `tenant-credentials.js`) and `factory.js` provider setup.
- Streaming (slice 5). The memory embedder (slice 6) is ported in `mastra-memory`; see that section.

### issue reconciler (`issue-reconciler.js`)

Ported: `createIssueReconciler`'s sweep (`IssueReconciler::run`), the per-card decision (missing-marker recheck window, resolve, fetch, closed/open metadata, the `{...stored, ...changes}` write patch with the marker cleared), and the card helpers (`card.rs`, `time.rs`). Storage, intake, policy and clock are traits; the JS `options.cards` (kept) and `options.projects` (storage) paths map to `CardSource::kept()`.

Oracle: `factory-reconcile/tests/fixtures/issue_reconciler_capture.json`, captured from the installed JS under Node 20 by a throwaway script outside the repo. It drives the real `createIssueReconciler` with fake storage, intake, policy and clock over 36 scenarios (kept and storage modes, listing and per-card errors, resolve null/absent/throw, issue null/throw, closed handlers, targets including `throw`). Each run records its summary, its error, and the ordered calls made to storage, intake and policy. `undefined` is encoded as `{"$undefined": true}`. `tests/issue_reconciler_replay.rs` replays every input and compares all three exactly.

### intake discovery (`intake-discovery.js`)

Ported: `withIntakeDiscovery` as `IntakeDiscovery::run` in `src/intake_discovery.rs`. It runs the base sweep, then for each project lists the intake selection, and for an enabled integration pages every source (up to `INTAKE_DISCOVERY_MAX_PAGES` = 5, or `with_max_pages`), ingesting each non-empty page as `factory-rule-dispatcher`. A repeated cursor, or a failure, is recorded per project or per source and the sweep moves on. A base sweep failure or project-list failure is returned. An empty `nextCursor` ends the source, as the JS falsy check does.

Dependencies are traits: `Sweep` (the base reconcile, implemented by the worker later), `ProjectList`, `IntakeConfig` (`ensure_ready`, `get_config`), `IssueSources` (`open`) with `IssueListPage` per source, and `IntakeIngest`.

Oracle: `factory-reconcile/tests/fixtures/intake_discovery_capture.json`, captured from the installed JS under Node 20 by a throwaway script outside the repo. It drives the real `withIntakeDiscovery` with fake sweep, projects, intake, sources and ingest over 20 scenarios (success, multi-page, page limits 0/2/default 5, repeated cursor, empty cursor, disabled, missing selection, missing `sourceIds`, per-project and per-source failures, thrown non-Error values, whole-sweep failures, multi-org order). Each run records summary, error and the call log. `tests/intake_discovery_replay.rs` replays every input and compares all three exactly.

Divergences (representation-only): JS maps thrown values to messages at the boundary (`error instanceof Error ? message : String(error)`); Rust trait methods return `String` errors, and the fixture's `{raw}` marks a thrown non-Error value.

### issue reconcile worker (`issue-reconcile-worker.js`)

Ported in `src/issue_reconcile_worker.rs`: the interval and lease rules (`DEFAULT_ISSUE_RECONCILE_INTERVAL_MS` 300000, `MIN_LEASE_TTL_MS` 30000, TTL = max(30000, 3 × interval), the positive-finite interval check and its message), the lease key `<id>:issue-reconcile`, the worker name `<id>-issue-reconcile`, the timer state machine (`LoopState`: start schedules now, a finished sweep schedules one interval later or immediately when `request_run` arrived mid-sweep, stop cancels the pending timer and returns whether a sweep is in flight), and one lease-gated tick (`tick`: acquire, renew every max(1000, floor(TTL / 3)) while the sweep runs, release afterwards; acquire errors count as not acquired; sweep and renewal errors are reported in the outcome and do not stop the loop).

Oracle: none captured. This unit is tested with a virtual clock and fake lease provider and reconcile in `tests/issue_reconcile_worker.rs` (17 tests). The JS is timer-based with real `setTimeout`/`setInterval`, so no byte-level replay was attempted; expected schedules were derived from reading `dist/integrations/issue-reconcile-worker.js`.

Divergences and gaps:
- The owner id is injected (`owner` argument). The JS generates `randomUUID()`.
- The JS unwraps the lease provider from pubsub (`getLeaseProvider`, `isLeaseProvider`, `lease`); here the caller supplies a `LeaseProvider`. No pubsub wiring is ported.
- The JS logs debug, warn and completion lines. None are emitted; `tick` returns a `TickOutcome` instead.
- `stop()` is synchronous: it returns whether a sweep is in flight, and the caller awaits the `run` future. The JS `stop()` also clears the timer at once. Here a `stop()` called outside `run` takes effect at the next wake-up, because `run` only observes its stop future. Callers must pair `stop()` with resolving the stop future. Not fixed.
- No `init()` step: the JS throws `IssueReconcileWorker: call init() before start()`; that check is not ported.

### linked repositories changed (`linked-repositories-changed.js`)

Ported in `src/linked_repositories_changed.rs`: `LinkedRepositoryChanges::{start, announce_local, stop}` over the `LinkPubsub` trait (`publish`, `subscribe_latest`, `unsubscribe`) and the `LinkedRepositorySet` trait (`linked_repositories_changed`, `set_linked_repository_changes_shared`). The topic `factory.linked-repositories` and event type `factory.linked-repositories.changed` are the JS constants. `remote_change` is the pure filter: events whose `runId` equals this replica's origin are dropped, and a payload without a string `integrationId` (absent, null, non-object, or non-string) is dropped.

Tests: `tests/linked_repositories_changed.rs` (8 tests) use a fake broker and a fake set, with no clock involved.

Divergences and gaps:
- The origin is injected (`new(origin, ...)`). The JS generates `randomUUID()`.
- The JS announces through an event listener and logs publish failures with `console.warn`. Here the caller wires the listener to `announce_local`, which returns the publish error to the caller. No logging.
- `withAck` is not modelled. The handler returns nothing and cannot fail.
- `announce_local` awaits the publish. The JS does not await it, so a slow broker is held by the caller here. The caller must spawn it if it must not block the write.
- Subscribe failure logs a warning in the JS, and the message reads the database on each poll. Here it returns `Start::PublishOnly { error }`. The poll behavior belongs to the GitHub event poll and is not ported in this crate.
- A second `stop` after the first does nothing. The JS would call unsubscribe again. Accepted because the subscription is consumed once.
- No fixture capture: the behavior is pubsub-level, so it is tested with fakes and was checked by reading the JS.

Not ported: none of the seven slice-16 files remains unported. The open gaps are listed under the issue reconcile worker and linked repositories changed subsections above.

## factory-decisions: decision applicability, retry, consent, automation runs (slice 9)

Ported: decision applicability (`decisionRetryable`, `decisionOvertaken`, `overtakenDecisionIds`, `skillDecisionRole`, `workStageCarries`) in `src/applicability.rs`; decision actions (`retryFactoryDecision`, `resolveFactoryProposal`) in `src/decision.rs`; consent resolution in `src/consent.rs`; automation-run body and handler (`replayMatchesRequest`, `boardSeatsRole`, the decision-query schema) in `src/automation_run.rs` and `src/query.rs`.

Oracle fixtures in `factory-decisions/tests/fixtures/`, captured under Node 20 by throwaway scripts in `/tmp` (outside the repo; no JS committed):
- `decisions_original.json`: `capture_frozen.mjs` imports the real `rules/decision-applicability.js`, `boards/legacy-plan-role.js`, and `work-items/decision-actions.js`, with `Date` frozen at 2026-12-07T12:00:00Z. Cases cover success and refusal paths (retry refused for non-retryable code, not failed, overtaken; resolve results).
- `automation_handler.json`: `probe3.mjs` imports the real `routes/automation-runs.js` (`buildAutomationRunRoutes`) and drives its handler with fake deps. Rows include `committed` (202) and refusal outcomes with audit trails.
- `automation_original.json`: `replayMatchesRequest` and `boardSeatsRole` are re-captured by `/tmp/decisions-capture/export_automation_capture.mjs` under Node 20.20.2. That script copies the shipped `dist` to `/tmp/decisions-capture/dist-export` and appends one export line to `routes/automation-runs.js` (the helpers are not exported upstream). Every `facts` value is derived from real boards: the shipped `workBoard`, plus two custom boards built with the shipped `defineBoard` (one with a working phase, one without). `replayMatchesRequest` inputs are the 24 cases in `/tmp/decisions-capture/replay_inputs.json`, including non-string stored `arguments` (number, zero, false, empty string, object, array) and stored null, against absent and string requests; the expected results are the JS's own `(prior.arguments ?? undefined) === (request.arguments ?? undefined)` outcome. `decisionQuery` comes from `cap_decision_query.mjs`, which runs the real `decisionQuerySchema.safeParse`. Every capture asserts non-null outputs before writing.
- The handler test (`tests/automation_replay.rs`) resolves seats from the recorded `boardSeatsRole` cases, because `automation_handler.json` was captured against the real `work` board.

Not ported:
- Postgres-backed decision and automation-run stores.
- Board definitions and `createBoardRegistry`; the board is a fixture input.
- HTTP routing, auth scope resolution, and request parsing beyond the handler's body contract.
- Pubsub and any event emission.

Tests: `tests/decision_replay.rs`, `tests/consent_replay.rs`, `tests/automation_replay.rs` (11 tests). Shared board builder in `tests/common/`.

## factory-live-sessions: live-session registry, org seed, session sandbox (partial)

Crate [`factory-live-sessions`](factory-live-sessions/) ports three pure pieces of `@mastra/factory` dist, with `mastra-workspace` and `mastra-contracts` by path dependency for the naming and marker logic:
- `org_seed`: the request-context org id read, the resolved-org check and the seed plan (`session/org-seed.js`).
- `live_sessions`: the `LiveSessions` registry of materialized sessions: parked-suspension state, running flag, thread and project lookups, and the event rules that decide when run listeners are notified (`session/live-sessions.js`).
- `session_sandbox` and `session_setup`: the memoized session sandbox (`SessionSandboxes`, keyed by session with its workdir resolution and failed-setup memo) and the repository and environment setup gates with their shell command strings (`sandbox/session-sandbox.js`).
- `session_attach`: the thread attach decisions of `AgentController.createSession`: the fresh-session branch (bind the scoped most-recent thread, create one, or stay unbound), the resume-only guard, the existing-session branch (keep, switch or create the thread) and the resource-mismatch refusals. Pure over thread rows; the caller reads threads from storage and performs the bind and create.
- `session_teardown`: the `deleteSession` teardown ordering over the live-session registry: the teardown runs while the session is still tracked, then the session is untracked and the deleted notification fires, even when teardown fails (`delete_session`). Lookup by id is `LiveSessions::session`. The re-entrant-delete guard does not apply in Rust.

Oracle for `session_attach`: `factory-live-sessions/parity/session_attach.json` (seed rows plus 18 `createSession` scenarios with exact per-step results). Captured from the real `@mastra/core` `AgentController` over an in-memory store under Node 20 by a throwaway script in `/tmp/attach-capture/capture.mjs` (not committed); every expected value is non-null. Replayed by `tests/session_attach_parity.rs`, which compares each call's bound thread or refusal exactly.

Oracle for `session_teardown`: `factory-live-sessions/parity/session_teardown.json` (8 scenarios over create, get and delete, including an id reused after delete). Captured from the real `@mastra/core` `AgentController` with a fake thread lock, by the same throwaway-script method (`/tmp/teardown-capture/capture.mjs`, not committed). Thread ids are normalized to `<thread>`. The replay (`tests/session_teardown_parity.rs`) compares each result and the teardown log (`lock.release`, then `deleted-listener`) exactly; create-side `lock.acquire` entries are removed from the expected logs because thread acquire is not ported here.

Oracle for `session_state`: `factory-live-sessions/parity/session_state.json` (9 scenarios of `get`, `set`, `setIf` and `update` on a created session, with the `state_changed` events the session emits). Captured from the real `@mastra/core` `AgentController` under Node 20 by a throwaway script in `/tmp/state-capture/capture.mjs` (not committed); every expected value is non-null. The replay (`tests/session_state_parity.rs`) compares each step's result and events and the final state exactly.

- `sandbox_lifecycle`: the `MastraSandbox` lifecycle state machine (`workspace` dist): `start` (running is a no-op reporting `connected`; destroyed is refused; otherwise `starting`, provider start, `running`, then `onStart` observing `running`, and a hook failure sets `error` with `Sandbox '<id>' onStart hook failed: <msg>`), `stop` (`stopping`, `onStop`, provider stop, `stopped`), `destroy` (`destroying`, `onDestroy`, provider destroy, `destroyed`; `pending` skips both), and `reset` (provider destroy with no hook, leaves `stopped`). The provider and hooks are traits (`Provider`, `Hooks`); the JS in-flight promise coalescing is not modeled.

Oracle for `sandbox_lifecycle`: `factory-live-sessions/parity/sandbox_lifecycle.json` (11 scenarios of start, stop, destroy and reset with each step's outcome or error, status, every hook call with the status it observed, and whether the working directory exists). Captured from the real `@mastra/core` `LocalSandbox` under Node 20 by a throwaway script in `/tmp/lifecycle-capture/capture.mjs` (not committed); every expected value is non-null. The replay (`tests/sandbox_lifecycle_parity.rs`) runs the port against a fake provider whose working directory exists once created, and compares each step exactly.

`session_unloader`: the orchestration of `session/session-unloader.js` in `SessionUnloader` over `mastra_sessions::unloader::UnloadLedger` (generation-stamped idle state, watch counts, the unloading gate). `on_session_created`, `on_session_deleted`, `on_event`, `touch`, `is_loaded`, `watch`, `unwatch`, `unload_released` (`NotLoaded`, `Unloaded` or `Deferred`) and `sweep` (unloads idle sessions in id order). `SessionUnloader` takes `&self` and is shared across concurrent callers; its state sits behind a mutex that is never held across an await. Effects go through the async `UnloadHost` (`has_work`, `runs_process`, `settle`, `invalidate`, `delete_session`, `warn`). Each unload is settle, invalidate, then delete, and the session's identity, generation and idle stamp are re-checked after every await: a touch, event, watch or reload that lands during an await refuses the unload or the delete, as in the original. `watch` returns a `WatchToken` whose `unwatch` is idempotent, so a duplicate release cannot decrement another live stream's count. `holds_running_process` is the `hasRunningProcess` rule: only a running sandbox with a process manager is listed, and a failed listing counts as running. Not ported here: the sweep interval timer, the sweep promise coalescing and the HTTP activity middleware (host-owned).

Oracle for `session_unloader`: `factory-live-sessions/parity/session_unloader.json` (27 scenarios with idle timeout 1000 ms and sweep interval 60 ms). Each step records its op, clock, result, the settle, invalidate, delete and warn calls, and the pause count. Scenarios that interleave with a host await record the ops applied at each pause (`during`), so touch, watch, event, set and external delete are replayed at every settle, invalidate, delete and process-listing await. `on_session_created` returns the load's generation and `on_session_deleted(id, generation)` untracks only that load, as the original `#untrack` checks session identity; the `delete_callback` op replays a late deletion callback for a replaced session (`stale_delete_after_reload_keeps_new_session`). Captured from the original `session-unloader.js` under Node 20.20.2 (mise) with a fake controller and fake sessions by a throwaway script in `/tmp/unloader-capture/capture.mjs` (not committed); every expected value is non-null. The replay (`tests/session_unloader_parity.rs`) runs the port against an async fake host whose awaits are pending once and resumed by the driver, and compares each step exactly.

`session_retirement`: the decisions of `sandbox/session-retirement.js` (`SessionRetirementCoordinator`) in `Retirement`, over the async `RetirementHost` (row and project and work-item lookups, the workspace cache invalidate and the controller unload, env and project teardown, the held memo, provider identity calls, warnings and metrics) and `HeldSandbox` (pending check, teardown command, `_stop`, `_destroy` settling `Done` or `TimedOut`, plain `destroy`, `_reset`, and `mark_destroyed`). `retire_session` (teardown, release or detached destroy, then invalidate and unload, with an optional work-item reference clear and row delete when deleted), `retire_work_item_sessions`, `retire_project_repository_sessions`, `stop_session_sandbox`, `recreate_session_sandbox` (`recreated` or `not-found`) and `reset_session_sandbox` (`reset`, `not-here` or `not-found`). Errors cross the host as `String`; a `Fault` keeps the provider status and code so the gone rule (`is_gone`) matches the JS. Warnings are bounded to 2000 characters. Sessions in a fan-out run concurrently under `join_all_first_error`, which polls them all and returns the first error to surface, as `Promise.all` rejects with the first rejection in time while the siblings still complete.

Oracle for `session_retirement`: `factory-live-sessions/parity/session_retirement.json` (40 scenarios: retire, work-item and project fan-out, stop, recreate and reset, each with its result, memo presence, held sandbox statuses, rows, and every host and sandbox call in order; fan-out scenarios record the events as a sorted multiset, because JS runs the sessions under `Promise.all`). Captured from `sandbox/session-retirement.js` under Node 20 with fake sandboxes, providers and stores by a throwaway script in `/tmp/retire-capture/capture.mjs` (not committed); an error result is recorded as `{"error": ...}` and a success as `null`. A `clearRefsFailures` entry stalls that session's clear-references call for `delayMs` and then fails, so the fixture covers a slow failure racing a fast one (`retire_project_fan_out_slow_first_failure_fast_second_wins`, where the caller sees `fast refs`). The replay (`tests/session_retirement_parity.rs`) runs the port against a fake host that records events in the fixture's format and a fake sandbox that reproduces the capture's status transitions, including a reset that nulls the stored workdir and a persist step that re-attaches a memo entry.
Divergence: the caller sees a failing sibling's error only after every session has settled, where JS `Promise.all` rejects as soon as the first rejection occurs. Outcome, side effects and the reported error match the JS; only the time at which the caller receives the error differs.

Divergence from the JS (representation only): the coordinator is async over the host's store and provider calls, and the lock and timer are host-owned; the held memo is keyed by row id and the environment, unload and invalidate maps by session id, as in the JS.

`session_sandbox_start`: the sandbox start route `POST /web/user-sessions/:sessionId/sandbox/start` (`routes/source-control-sessions.js`) with its `startUserSessionConversation`. The controller session is looked up first. When it is absent, the session is created on its thread: the memory resource is looked up, the session is created with the tenant user, the org seed runs (a seed failure only warns), and one project state write of the project id and repository id runs when the session has a project. The workspace sandbox then starts when it has a `start` method. `start_sandbox` returns `StartOutcome` (`Started`, `NoSandbox` as 409, or `Failed` as 500 with the host message), and `response()` gives the status and body. Host calls go through the `StartController` and `StartLive` traits, with `HostError` as the error type. The route's auth, permission and controller-availability checks are outside this module.

Oracle for `session_sandbox_start`: `factory-live-sessions/parity/session_sandbox_start.json` (13 scenarios: existing sessions with each workspace kind and get or start failures, and created sessions with and without a project, an org seed failure, a project write failure, a create failure, and no sandbox). Captured from the route handler in `routes/source-control-sessions.js` under Node 20 with fake controller sessions by a throwaway script in `/tmp/start-capture/capture.mjs` (not committed); every response is non-null. The spy records each `console.warn` (message and error text) and each `console.error` (message, session id and error text). Every 500 logs exactly one `console.error`; success and 409 responses log none. The replay (`tests/session_sandbox_start_parity.rs`) compares each status, body, warning, logged error and call order exactly.

`session_manage_permission`: the owner-or-admin gate `sessionManagePermission` (`routes/source-control-sessions.js`), which the sandbox start and recreate routes run before acting. The owner transfer route uses its own ownership refusal (`ownershipRefusal`) and does not run this gate. It returns `Allowed`, `Forbidden` or `NotFound`: a session in another organization, and a private session viewed by a non-owner, are `NotFound`; the owner is `Allowed`; any other org member is `Allowed` only when the organization admin check passes, else `Forbidden`. The admin check runs only for a non-owner on an org-visible session in the session's organization, and a throw from it propagates. Host calls go through the `OrgAdminCheck` trait with `HostError`.

Oracle for `session_manage_permission`: `factory-live-sessions/parity/session_manage_permission.json` (9 scenarios: owner and org-visible, owner private, owner without controller, admin true and false, admin throw, non-owner private, and session in another org). Captured by driving the real start route under Node 20 with fake tenants, sessions and an admin check, by a throwaway script in `/tmp/permission-capture/capture.mjs` (not committed). The outcome is read from the route response: 403 is `forbidden`, 404 is `not-found`, a thrown error is `throws`, anything else is `allowed`. The replay (`tests/session_manage_permission_parity.rs`) compares each outcome, thrown message and admin-call list exactly.

`session_access`: the access guard `createSessionAccessGuard` and the pure helpers `canViewSourceControlSession`, `canReadSessionResource` and `canSwitchSessionModel` of `routes/session-access.js`. `guard` returns `Gate::Next` (with the memory resource to bind the request to, and whether active runs are filtered) or `Gate::Reject` (404 `Session not found`, 400 mismatch, 403 switch error). Route classification (`session_access_paths`) mirrors the JS regular expressions by hand, so the crate needs no regex dependency. `filter_active_runs` runs the two-phase check of `Promise.allSettled`: every resource's session row first, then project lookups for rows not found; a failed check hides that resource's runs and is reported in `check_failures`. The host implements `AccessHost` (auth state, tenant, org admin, session row, project in org, controller availability and resource lookups). Oracle: `factory-live-sessions/parity/session_access.json` (67 scenarios: 39 guard, 24 pure, 4 switch) captured from `routes/session-access.js` under Node 20 by a throwaway script in `/tmp/access-capture/capture.mjs` (not committed). The replay (`tests/session_access_parity.rs`) compares each outcome, the host call sequence, the memory request context and the pure results exactly. The guard's own host calls run sequentially, as the JS `await`s do; only the active-runs check is concurrent in the JS, and its order is reproduced by the two phases.
`session_route_tenant`: the auth gate `resolveOrgTenant` of `routes/source-control-sessions.js`, which every source-control session route runs first. It answers 401 `auth_required` when there is no viewer and 403 `Source-control sessions require an organization.` when the viewer has no organization. An empty organization id counts as absent, as the JS `!tenant.orgId` test does. Host calls go through the `TenantHost` trait with `HostError`.

`session_sandbox_recreate`: the recreate route `POST /web/user-sessions/:sessionId/sandbox/recreate` (`routes/source-control-sessions.js`) with its inline `abortActiveRun`. Gates run in JS order: tenant (401/403, `session_route_tenant`), session lookup (404 `Session not found`), the owner-or-admin gate (`session_manage_permission`: 404 hidden, 403), then sandbox-recreate availability (503 when the retirement coordinator or the recreate capability is absent). Only then does the route abort the session's active run, wait for it to settle (`WallClock` polls within the settle timeout and warns when it does not settle or the abort fails), and recreate the sandbox. A `not-found` from the host is 404; a host error is logged once as `[Factory Sessions] Failed to recreate session sandbox` and answers 500 with the message. Success answers `{recreated: true, aborted}`. Oracle: `factory-live-sessions/parity/session_sandbox_recreate.json` (19 scenarios), captured from the handler under Node 20 by `/tmp/recreate-capture/capture.mjs` (not committed) with fake controller and retirement hosts; the replay is `tests/session_sandbox_recreate_parity.rs`. Conversation open is not a route of its own: it is the `startUserSessionConversation` step of `session_sandbox_start`, ported as `session_conversation`.

`project_routes`: the project create and delete routes of `routes/projects.js` (`ProjectRoutes`) over the async `ProjectHost`. Create parses the body with the JS field limits (400 `invalid_project` otherwise), and when the organization already has a project it logs the additional-project warning once per process and still creates the project (201). The board seed is best-effort: a failure logs the boards warning and the route still returns 201. Delete walks each source-control integration's connections, retires repository sessions, removes connections, then releases intake and drops the build schedule (a `NotFound` schedule is ignored; any other error logs the schedule warning). Oracle: `factory-live-sessions/parity/project_routes.json` (24 scenarios) captured from the installed `routes/projects.js` under Node 20 by a throwaway script in `/tmp/project-capture/capture.mjs` (not committed). The replay (`tests/project_routes_parity.rs`) compares status, body or thrown message, host call order and warnings exactly. Found in the dist: `projects.js` has no `UniqueViolation` fallback (that lives in `source-control-sessions.js`), and its only owner gate is in `projectUpdate`, not in create or delete. Route wiring in `rust/app` is not done.
Public API: the modules above, all re-exported from `lib.rs`. Host code plugs in through three traits: `LiveSession` (the materialized session view), `SessionOrgStore` (org state read and write) and `SandboxHandle` (run a command, get its output, with `SandboxError` for sandbox-gone). `SessionSandboxes::get_or_construct` takes a sandbox factory and `resolve_session_workdir` takes a `SandboxHandle`; the caller owns the provider.

Oracle: `factory-live-sessions/parity/` holds three JSON fixtures (`org_seed.json`, `live_sessions.json`, `session_sandbox.json`) with the scenarios of the JS module. All three were re-captured from the installed `@mastra/factory` dist under Node 20 by throwaway scripts in `/tmp` (not committed): `org_seed` and `live_sessions` call `session/org-seed.js` and `session/live-sessions.js` directly, with the registry's `Date.now` faked to the step clock; `session_sandbox` drives `sandbox/session-sandbox.js` with fake sandboxes. The re-capture reproduced `org_seed` and the 13 `session_sandbox` scenarios exactly. `live_sessions` now records the full registry snapshot per step, superseding the earlier projection. `session_sandbox.json` keeps a top-level `failedSetup: []` that the capture script does not emit; the replay never reads it. `tests/parity.rs` replays each scenario and compares the full output exactly: sandbox commands, hook commands, layout and error text for the sandbox scenarios; each step's snapshot, notify flag and parked state for the registry; every seed write for the org seed. `cargo test -p factory-live-sessions` runs them.

Divergences from the JS (representation only): `LiveSessions` is generic over the session type and reads the view through `LiveSession`, not a class; the parity snapshot is assembled in the test from the registry's public getters.

Not ported, and still running in the original:
- `AgentController` `getSession` and `deleteSession` teardown: ported over the registry as `session_teardown::delete_session` and `LiveSessions::session`.
- The per-session lock and the destroy timeout clock of session retirement (host-owned; `Retirement` takes the timeout as a value and the host settles `destroy_lifecycle`), the late-destroy warning a timed-out lifecycle destroy keeps emitting, and `countRunningSessionSandboxes` (`session-sandbox.js`, used by the metrics sink). The unloader's sweep timer, coalescing and HTTP activity middleware are host-owned.
- `AgentController` session `state` get and set: ported as `session_state::SessionState` (`get`, `set`, `set_if`, `update`); `state_changed` is reported as a `StateChanged` (full state plus the written keys) to the caller's `emit`. Still in the original: the stateSchema defaults and validation, the per-thread preference sources with rebind, and the persistence of thread-derived keys. Only the schema-free path is ported.
- FGA check and thread lock around create: not in the installed `@mastra/factory` dist, so there is nothing to port. The only authorization check is the owner-or-admin gate above. The project create route falls back on `UniqueViolationError` and takes no lock, and `startUserSessionConversation` is get-or-create.
- The failed-setup memo as read by host start; the Rust memo stores it per session but no `rust/app` route reads it yet.
- Route wiring in `rust/app` (`routes/source-control-sessions.js` recreate and delete teardown). The sandbox start route is ported as `session_sandbox_start`, the recreate route as `session_sandbox_recreate` (over `session_route_tenant` and `session_manage_permission`), its owner-or-admin gate as `session_manage_permission`, and the controller-wide access guard as `session_access`. The HTTP framing of each (context, response, `next()`) is the host's; no route is wired to this crate in this change.

Status: `cargo fmt --check`, `cargo clippy -q --all-targets -- -D warnings` and `cargo test` pass in the crate. Nothing is pushed.


## factory-board-engine: board-engine phase semantics (slice 10)

Ported: `boards/phase-automation.js` (`phase_automation.rs`, see its replay test), `boards/transition-policy.js` (`transition_policy.rs`), `boards/phase-outcomes.js` via the shared `mastra-contracts::factory_phase_outcomes::pending_phase_outcome` (reused, not duplicated; the replay pins it to the original), and the pure helpers of `@mastra/factory` factory-contract:
- event helpers (`board_events.rs`): `authorTrusted`, `trustedPullRequestSource`, `closeReason`, `eventMovesCard`, `arrivalKinds`, `combineChanges`, `listChange`, `updateEventFacts`, `combineUpdates`, `eventRuleFacts`, `routeEventsProblem`;
- intake routes (`intake_routes.rs`): `placesArrivals`, `kindsTakenWhole`, `endsInCatchAll`;
- pull requests (`pull_requests.rs`): `pullRequestSources` (as indices), `pullRequestSourceNumber`, `isOpenPullRequestSource`, `workingPullRequest`, `pointedPullRequest`. `closedUnmerged` is private to the original, so it is ported as a private helper and covered through `workingPullRequest` and `pointedPullRequest` rows.
- card relocation (`relocate.rs`, `rules/relocate.js` `moveCardToBoard`): target board and stage resolution, the legacy planner rule, the optimistic `update` with its expected revision and board, and the decision supersede call. Replay: `fixtures/relocate.json` (21 rows: success, refusal and store-failure paths, each with the exact writes).
- phase outcome move (`phase_outcome_move.rs`, `rules/phase-outcome-move.js` `applyPhaseOutcome`): the pending-outcome lookup (through the shared `pending_phase_outcome`), stale retry up to three attempts, the refusal error (`code: message`, `settled` false only for stale), and the discovery call on review entry. Replay: `fixtures/phase_outcome_move.json` (12 rows, every `requestMove` payload compared exactly).
  Linked-PR rows: `fixtures/phase_outcome_move_linked.json` (5 rows: linked clear, discovery then clear, discovery then move, no-discovery move, clear conflict then ok). Captured from the original with a throwaway node 20 script (`rules/phase-outcome-move.js`, recording fakes, phases from `boards/work.js`); the replay's `PrLinks` fake answers `reviewedOnLinkedCard` for linked cards (parent id, github/gitlab pull-request source). Not ported: `boardPhaseOutcomes` canceled check (no canceled row), `hasPullRequest` (caller input, false in all rows), and the clear patch shape (fixed in the replay, `metadata.phaseOutcome: null`).
- store errors (`store.rs`): `DependencyError` (`Conflict`, `Failed`) shared by the traits below.

Oracles (JSON only, committed under `rust/factory-board-engine/tests/fixtures/`): `phase_automation.json`, `phase_outcomes.json` (13 rows), `transition_policy.json` (35 rows), `board_events.json` (75 rows across the 11 event helpers), `board_events_gaps.json` (27 rows, see below), `contract_helpers.json` (74 rows: placesArrivals 17, kindsTakenWhole 17, endsInCatchAll 8, pullRequestSourceNumber 11, isOpenPullRequestSource 11, pullRequestSources 4, workingPullRequest 12, pointedPullRequest 6 (`closedUnmerged` covered through the working and pointer rows)).

Capture method: throwaway scripts in `/tmp/bdcap/` (`capture.mjs`, `helpers.mjs`, not committed) run under node 20.20.2 (mise). Each imports the installed `@mastra/factory/dist` modules (`factory-contract/dist/index.js` for the helpers, the board modules for the others) and records each function's output for success and refusal inputs. Each row's input is stored as its own JSON copy. Values the original returns as `undefined` are recorded as `null`. Non-null outputs were checked (row counts above are the non-null and refusal rows together). Replay: `cargo test -p factory-board-engine` compares each row exactly.

Decisions:
- Reason length (`transition-policy.js`): zod 4.6.7 counts code points for string `min`/`max`, not UTF-16 units. The captured rows settle it (256 emoji accepted; 512 BMP plus one emoji refused). The Rust port counts `chars()`.
- `routeEventsProblem` takes the `when` as a typed condition tree; a `null` `when` is absent, as in JS.
- External ids: a pull request source's `externalId` is any JSON value, rendered as the JS template literal renders it (`null`, numbers as `f64` JS text, arrays joined by `,`, objects `[object Object]`, missing as `undefined`). Replay: `fixtures/board_events_gaps.json`, 21 rows from the original.
- `UpdateEvent.pullRequest`: an explicit JSON `null` is present, as the original's `!== void 0` treats it; absence is `None`. Replay: `fixtures/board_events_gaps.json` (6 combine rows).
- Source fields (`provider`, `externalId`, `state`, `metadata`, `sourceType`) are read as any JSON value. A `null` counts as absent where the original uses `??`; an omitted field is `None`.
- Intake route fields are typed by schema: `on` is a list of strings, `operator` a string, `when` a condition group or leaf. A `when` or leaf the helpers cannot read as a field condition is `Other` and tests nothing, matching the original's `"field" in only` check. A missing `when` and an explicit `null` are both `None`.
- Relocation and outcome traits, each implemented by the caller's store/adapter: `WorkItemStore`, `BoardRegistry` (relocate); `OutcomeStore`, `BoardSource`, `BoardEngine`, `ReviewLinks`, `PullRequestDiscovery` (outcome move). The traits are the only deps; the tests use recorder fakes that log every call, and the captured JS fakes did the same.
- Capture for the two new fixtures: the same `/tmp/bdcap/` method. `capture_relocate.mjs` and `capture_outcome.mjs` drive the installed `boards/relocate.js` and `rules/phase-outcome-move.js` with recording fakes under node 20.20.2. Each row records its output (returned value or thrown error name, code, settled, message) and the ordered calls. Only JSON is committed.
- `reportedStatus` is ported only for settlement (merged or closed, through the state, the `merged` flag, or `metadata.state`). The draft and open statuses are not used by these helpers and stay with the source-state slice.

Not ported (owned by other slices or not covered by the oracle, no behavior stubbed):
- `board-engine/engine.js` orchestration (the run loop and side effects): only the relocation and outcome-move decisions above are ported. The rest of `engine.js` is not ported, and no `WorkflowRunner` trait exists because `engine.js` has no such seam.
- `ReviewLinks` is a trait only. `hasPullRequest` and `reviewedOnLinkedCard` (linked-card lookup) are not ported. The replay fake answers no linked cards, so the review-linked branch is not exercised by a captured row.
- `relocate.js` supersede: the decision `Date` (wall clock) is omitted from the supersede args, so the captured writes never pin a timestamp. The real adapter must supply it.
- Update outcomes (`WorkItemStore::update_board`): `Ok(false)` (refused) and `Err(Conflict)` both return `skipped`; `Err(Failed)` throws. Replay rows `update refused`, `update conflicts`, `update throws unexpected error`.
- A board without an initial phase fails with `Failed` in relocation (the original throws); the JS `phases[stage]` prototype-key quirk is unprobed.
- factory-contract helpers beyond those above: `isPullRequestCard`, `externallyAuthored`, `reviewedPullRequest` (a one-line wrapper over `workingPullRequest`, not captured), `deriveIntakeOrder`, `reconcileIntakeOrder`, `closedWorkItemIds`, and the route-facts builders. Not captured, so not ported.
- `reportedStatus` draft and open statuses, and `fromSource` (status normalization): owned by the source-state slice.



- `createChannelSessionStartHook`: only its owner decision is ported (`channel_start.rs`). Its state writes, tenant-credential priming, model hydration, setting migration, and subagent pinning are not ported; they belong to the session and model slices.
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

## factory-stream: session event stream, transcript, tenant-scoped live delivery (slice 5, partial)

Ported in `rust/factory-stream`:
- SSE framing (`sse.rs`: `SseDecoder` over byte chunks and `encode_frame`).
- The controller event decoder (`event.rs`: the event types Factory reads, unknown types kept as `Other`).
- The per-run transcript reducer (`transcript.rs`: assistant messages persisted on `message_end` with partial text kept, per-field usage sums, step count, error and terminal reason, a `suspended` end left open).
- The run-end usage record (`run_audit.rs`, from `session/run-audit.js`: `usageCounts` over the eight `USAGE_FIELDS`, `runUsage` totals, the leading steps kept within the 2400-byte JSON budget with `stepsTruncated`, `unreported` when no step reported usage, and the `suspended` end that records nothing).
- Synchronous fan-out (`fanout.rs`, mirroring `EventEmitterPubSub`): `publish` calls each subscriber in the caller's thread in subscription order. There is no queue, so a slow subscriber blocks the publisher and nothing is buffered per subscriber. A subscriber that returns an error is counted and logged, and stays subscribed until `unsubscribe`, as the original does for a throwing listener.
- Live-only tenant-scoped delivery (`hub.rs`: `SessionHub` over `Fanout`, a `SessionOwners` trait, `NotFound` for foreign or unknown sessions, no backlog, `unsubscribe` by subscription id).
- The reconnect status rule (`reconnect.rs`: fixed 1000 ms delay, terminal 4xx and 501 except 408 and 429).
- The feed touch on run-changing events (`feed_touch.rs`, via `factory-feed`'s `touch_feed`).

Oracles (all under `rust/factory-stream/tests/fixtures/`):
- `stream.jsonl`: 97 records over seven sessions in six scenarios (`completed`, `provider_error`, `midstream_error`, `cancel`, `disconnect`, `two_sessions`). Each record is `{scenario, sessionId, seq, event, displayState?}`. Captured by running the installed `@mastra/factory` and `@mastra/core` `dist` under Node v20.20.2 via mise, from a throwaway script at `/tmp/stream-capture/capture.mjs` (not committed). Message ids are scrubbed to `<uuid>`. The transcript expectations in `tests/replay.rs` are derived from these events, not from an original run-audit capture.
- `pubsub.jsonl`: six records from the installed `@mastra/core` `EventEmitterPubSub`, driven by `/tmp/stream-capture/pubsub.mjs` (node 20 via mise, not committed). Covers fan-out order, unsubscribe, a throwing subscriber that is logged and retained, a failing subscriber retained until unsubscribe, topic isolation, and a repeated callback subscribed twice.
- `run-ledger.jsonl`: fifteen scenarios of the `session/run-audit.js` call sequence against a fake open-run ledger, audit sink, thread settings and clock (`tests/run_ledger_replay/ledger_double.rs`). Each record is `{scenario, calls, results, warnings}`; `calls` are the exact `ledger.*`, `audit.record` and `settings.get` calls in order, with args, results or errors; `warnings` counts `console.warn`. Captured by `/tmp/stream-capture/ledger.mjs` driving the installed `session/run-audit.js` under Node (not committed). Covers completed, shared-turn, refused-audit retry, suspended, ended-elsewhere, observed-end start, no-thread, takeover (success, refused, throwing, conflicting), legacy import, fractional legacy heartbeats, invalid legacy setting, and heartbeat store error. `tests/run_ledger_replay.rs` replays all of them and compares calls, results and warnings exactly.
- `run-audit.jsonl`: eight records captured by driving the installed `factory` `session/run-audit.js` observer through it (script `/tmp/stream-capture/audit.mjs`, Node 26, not committed). They include fractional, negative and exponent counts, string and null fields (dropped), and a step list cut at the JSON budget. Counts are `f64`, as the original's `typeof value === "number"` keeps any JSON number. The replay compares numerically: factory-feed enables serde_json `arbitrary_precision` in this build, which makes `Value` equality compare number text.s exported functions with `/tmp/stream-capture/audit.mjs` (node 20 via mise, not committed). Covers a completed two-step run, a suspended end (no record), an error with no usage (`unreported`), an error with usage, and a 12-step run that truncates at the budget (11 kept, `stepsTruncated` 1). The expected `usage` values in `tests/fanout_audit.rs` come from these captured `ended` entries.

Tests: `cargo test -p factory-stream`. `tests/replay.rs` replays `stream.jsonl`: every captured event round-trips through SSE framing and decodes; each scenario's transcript matches the derived values; the disconnect capture records zero late events on resubscribe; delivery is isolated per session and tenant; a late subscriber gets no backlog; an unsubscribed stream receives nothing more; the reconnect policy and the feed touch are checked. `tests/fanout_audit.rs` replays `pubsub.jsonl` and `run-audit.jsonl`. `tests/run_ledger_replay.rs` replays `run-ledger.jsonl`.

Not ported or not verified:
- Provider chunk to controller event mapping. That lives in `@mastra/core` and is not ported; the stream takes controller events as input.
- The server SSE writer for the session `/stream` route. The installed packages were searched and the writer was not located; only the client-side parse is verified (`@mastra/client-js` framing). Whether the server writer buffers per connection, and when it unsubscribes on client disconnect, is therefore unverified; `SessionHub` does not buffer, and disconnect removal is the caller's `unsubscribe`.
- Factory run-audit storage. The ported `run_audit_session.rs` (`RunAudit`) runs the bookkeeping of `session/run-audit.js` (run start and end audit rows, `recordRunEnds`, the per-thread open-run ledger and the legacy `factoryOpenRuns` import, `held` and `claimed` turn accounting, `sharedWithKickoffIds`, takeover, heartbeat, session end observation) over narrow traits (`OpenRunLedger`, `AuditSink`, `ThreadPort`, `Clock` in `run_ledger.rs`). The real Postgres/`storage` implementations of those traits are in another slice and are not ported; no SQL is verified here.
  Deviations: the original queues each session's operations and reads a turn's usage when the queued end runs; `RunAudit` is synchronous, so the turn is read at the `agent_end` call (recorded in `run_audit_session.rs` module doc). `heartbeatAt` is read as `f64`, as the original's `typeof` number keeps fractional values (captured in `legacy_fractional_heartbeat_is_kept`). Warnings are recorded in `warnings()` instead of `console.warn`.
- Session loading and unloading. Only live delivery is ported.
- A cross-process broker. `SessionHub` is in-process and synchronous; the production pubsub across processes is not verified.
- Auth and session ownership storage. `SessionOwners` is a trait; its real implementation is in another slice.

## Scarlett entry `src/mastra/index.ts`: inventory against Rust (read-only source)

Source: `/home/lewis/src/Scarlett/src/mastra/index.ts` (read only), against the installed `@mastra/factory` `dist/factory.js` `prepare()`. Each row says which Rust crate covers the setting and what is missing.

Covered:

- `LocalFactoryAuth` and loopback: `rust/app/src/main.rs` rejects non-loopback hosts and origins. Parity with `dist/auth.js` is evidenced by the `factory-mastra-api-auth` parity lane, not by a replay in this crate.
- `server.host` `127.0.0.1`: `rust/app/src/main.rs` binds loopback.
- `DATABASE_URL`, `FACTORY_CREDENTIAL_ENCRYPTION_KEY` (32 base64 bytes): `rust/app/src/main.rs` reads both; the key feeds `units::SandboxEnvKey`.
- `GITHUB_ACCESS_TOKEN`, then `gh auth token`, then disabled with the same warning text: `rust/app/src/environment.rs` (`gh_auth_token` closure, token mode only).
- GitHub App keys, `GITHUB_APP_WEBHOOK_SECRET`, GitLab `GITLAB_ACCESS_TOKEN`, `GITLAB_ACCESS_TOKEN_TYPE`, `GITLAB_BASE_URL`, `GITLAB_WEBHOOK_SECRET`: `SourceControlConfig` in `rust/app/src/environment.rs`; token type in `rust/mastra-contracts/src/gitlab_token_type.rs`. The GitHub App and webhook-secret fields have no consumer in Rust yet.
- Sandbox env allow-list (`SANDBOX_ENV_KEYS`) and per-session `TMPDIR`: `rust/mastra-sandbox/src/local_sandbox.rs` (`scarlett_session_env`). No caller in `rust/app` yet, so it is not wired.
- `PgFactoryStorage`, `PgVector`: `rust/mastra-pg` (covered there, not re-derived here).
- `contextModels.review` `openai/gpt-6-luna`: passed through by `dist/factory.js` L1513; the id is in `rust/mastra-agent/src/model_catalog.rs` (replay, round 6).
- `dispatcher.maxInFlight` `8` (`src/mastra/index.ts` L146): ported as configuration. `mastra-contracts/src/factory_dispatch_policy.rs` `max_in_flight(Option<f64>)` gives the JS normalization (`dist/rules/dispatcher.js` L480-481: absent, non-finite or non-positive falls back to the default, otherwise floored), and `plan_claims(in_use, max_in_flight)` takes the cap. Default `DEFAULT_MAX_IN_FLIGHT` = 10 is pinned to `FACTORY_DISPATCH_CONSTANTS.maxInFlight` (`parity/dispatch_constants.json`, captured by importing `dist/rules/dispatcher.js` under Node 20; `tests/dispatch_constants_replay.rs`). The normalization itself is read from source, not replayed: the `#maxInFlight` field is private, so no observation of it from outside. Not wired: no Rust dispatcher loop in `rust/app` calls `plan_claims` yet, so the `8` from index.ts has no caller to pass it.

Gaps (no Rust counterpart found by grep):

- `coAuthor: false`: `dist/factory.js` L1135 (`this.#config.coAuthor ?? { name: "mastra-platform[bot]" }`) passes the value to `prepareAgentControllerMount`. `??` keeps `false`. Downstream (`@mastra/code-sdk/dist/agents/instructions.js` L39-41, `@mastra/core/dist/coding-agent/index.js` L9-11, L66) `false` sets `omitCoAuthor`, which drops the sentence "Include `Co-Authored-By: <name> <<email>>` in the message body." from the Commits section of the base prompt. Default name `mastra-platform[bot]`, email `284800079+mastra-platform[bot]@users.noreply.github.com`. The prompt text is built by the Mastra agent, not by any Rust crate; grep finds no Rust PR or commit trailer builder. The only Rust-side trailer text is the skill-markdown rule in `parity/factory-skill-originals-assets/factory-review*` and `factory-rereview`, which is not code. Not ported.
- `stateSecret` (`FACTORY_STATE_SECRET`): `dist/factory.js` L618 builds a state signer. Rust reads it only in parity scripts.
- `GithubIntegration` and `GitLabIntegration` objects: not ported here (other slices).
- `SANDBOX_ROOT` = `~/src/isoloated/scarlett`: the Rust app does not build this path. Root comes from `MASTRACODE_LOCAL_SANDBOX_ROOT` or the local default (`rust/mastra-sandbox/src/local_sandbox.rs`), so an unset variable does not reproduce Scarlett's root.
- `publicUrl` (`MASTRACODE_PUBLIC_URL`): read in slack and parity code; the default `http://localhost:4111` from `dist/factory.js` L455 has no app-level Rust unit.
- `finalize()` (dispatcher start, session unloader, metrics): worker topology is outside this crate.

Health and readiness (round 6):

- The stock Mastra route is `GET /health` returning `{"success":true}` (`@mastra/deployer` `dist/server/index.js`, `healthHandler`). The original has no readiness route; a readiness probe would be an addition, not a port.
- `rust/scarlett-health-rs/src/port.rs` ports the GET and OPTIONS responses. `tests/health_cors_replay.rs` replays `tests/fixtures/health_cors.json` (5 cases: GET and OPTIONS, with and without `Origin`, and OPTIONS with requested headers).
- Capture: throwaway Node 20 script in `/tmp/health-capture/capture2.mjs` (not kept). It builds a `Mastra` with `logger: false` and `server: { auth: new LocalFactoryAuth(), host: "127.0.0.1", cors: mcpCors }` (the auth-enabled branch of factory `buildServerConfig`, `dist/factory.js` L1647-1652, with `mcpCors` from L1611-1623 and no `allowedOrigins`), mounts it with `createHonoServer` from the installed `@mastra/deployer/server`, and calls `/health` via `app.request`.
- Observed: with auth enabled, `getCorsConfig` (`@mastra/deployer` `dist/server/index.js` L4995) sets `origin` to a reflect-request-origin function and `credentials` false, so ACAO is echoed only when the request has an `Origin`. Vary is `Origin` on GET and `Origin, Access-Control-Request-Headers` on OPTIONS. The Rust port matches all five cases.
- An earlier capture without `auth` gave `Access-Control-Allow-Origin: *` on every response. That configuration is not what Scarlett runs, so it is not the oracle.
- `rust/app-cases/http/factory-health.toml` and `native-health-*.toml` agree with this capture. No mismatch to report to agent 2819578.

MCP routes (round 6): nothing new. `factory-mcp` covers `/mcp` decisions (slice 18, `tests/fixtures/mcp_replay.json`); `factory-jira` covers Jira routes from `mcp/routes.js` (`tests/fixtures/routes.json`).


