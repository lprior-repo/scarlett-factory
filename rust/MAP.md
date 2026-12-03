# Scarlett Rust migration

The target is a standalone Rust Scarlett: the Factory HTTP service, Dioxus/Wasm browser client, both Velvet workers, and their runtime dependencies. Until the lift passes, the existing Node entry points remain authoritative. The temporary N-API bridge is a test adapter, not a dependency of the target binary.

| Surface | Status | Evidence or next gate |
| --- | --- | --- |
| Merge approval eligibility | Rust implementation gated; not enabled in Node | [`review-approval-rs`](review-approval-rs/) matched all 289 recorded cases and 100 generated/perturbed inputs. |
| Merge worker | Rust candidate; TypeScript still live | [`velvet-merge-rs`](velvet-merge-rs/) matched all 20 isolated CLI cases, including a moved head, one merge per pass, durable refusal on conflict or green main, and deferral and retry on red main. Live cutover and fault-path parity are not verified. |
| Factory feeder worker | Rust candidate; TypeScript still live | [`velvet-feeder-rs`](velvet-feeder-rs/) matched 15/15 isolated CLI cases, including policy reconciliation, model assignment, failed-create claim compensation, retry and parking, and durable state. Real dependencies and the service loop have not been exercised. |
| Factory HTTP process | Selected native routes and Dioxus static assets in the lab | Broad replay matched 128/128 with 116 Node fallbacks. The candidate matched 43 populated read cases, 16 intake and UI ingress cases, 10 build-history cases, and 22 project settings writes with no fallback on those cases. See [the HTTP experiment](parity/README.md#native-http-experiment). |
| Factory storage, boards, and agent runtime | Project settings writes and selected reads are native; most writes and runtime still in Mastra | The [lifecycle scenario](parity/README.md#stateful-factory-lifecycle) covers project creation, the seeded Work board, card cancellation, and rejected stale and illegal moves through Node. Authentication modes, long-lived backend feed handling, real provider calls, sandbox lifecycle, and external webhooks remain unported or unverified. |
| Factory browser client | Dioxus/Wasm candidate, not the default bundle | [Isolated Chromium acceptance](parity/README.md#dioxus-browser-acceptance) covers onboarding, switching factories, live board and card workflows, board deletion and stale revisions, intake, Overview, sessions, repositories, attention, knowledge-disabled behavior, theme, model pack and scope changes, and factory details. Full visual, route, and interaction parity is unproven. |

Rust Anything's source analyzer calls Scarlett a library and does not enumerate the routes mounted by the vendored Factory package. Use the HTTP recorder for this server, and check the installed package's `dist/routes/contracts` and route implementations against the obligation ledger. Do not treat its incomplete inventory or the 128-case baseline as the app's contract.

Work from the bottom up: characterize each worker or service boundary before porting it, gate the unit, wire it into the test front door, and replay the original cases. The full migration requires `rust-anything obligations . --check` and `rust-anything app lift .` to pass with zero fallback. No coverage waivers, family attestations, or live cutover were applied.

See [isolated recording and replay](parity/README.md) for commands and observed results.

## Scope inventory

Track two targets separately. **Scarlett** includes the vendored, patched Factory, Core, and Code SDK behavior and the services it uses. **Mastra** includes the full upstream workspace, also where Scarlett does not use it. The installed packages do not contain the full authored source. The public `@mastra/factory@0.32.0-alpha.12` [npm provenance](https://registry.npmjs.org/-/npm/v1/attestations/@mastra%2ffactory@0.32.0-alpha.12) identifies [upstream commit `f342fd8`](https://github.com/mastra-ai/mastra/tree/f342fd8c07f68339b254d15efa4ce91028efb116). That commit is the public baseline, not proof of the fork revision that produced `vendor/*.tgz`; the patched artifacts remain Scarlett's oracle. The Scarlett lockfile lists 33 distinct Mastra package names, 29 with at least one non-dev lock entry. Installation does not establish runtime reachability.

### Rust Anything discovery

Measured with Rust Anything 5.1.1. These are discovery counts, not validation or port progress.

| Analyzer input | Observations |
| --- | --- |
| Scarlett checkout | `analyze --whole-app` lists 5 units and classifies the checkout as a library. `obligations --check` exits 1: 68 uncovered obligations and 6 incomplete inventory families. |
| Patched Factory distribution | The installed package root exposes no units to the analyzer. Copying its `dist` into `src` in a disposable probe gives 393 inventoried files, 75,576 generated-source lines, and 81 units. The obligation detector finds 3,063 entries but recognizes only 1 route. |
| Pinned public Mastra workspace | `analyze --whole-app` reports 294 package roots, 9,426 source files, 1,798,394 source lines, and 2,743 units: 921 ready, 1,276 caution, 17 blocked, and 529 keep. `obligations` detects 67,464 entries and 17,785 unresolved sites; all six inventory families are partial. A `keep` label is analyzer advice, not a decision to omit the unit. |

Run `rust-anything analyze <root> --lang ts --whole-app --json` and `rust-anything obligations <root> --lang ts --json` against the public snapshot and the disposable package probes. Run `rust-anything obligations . --check --json` in Scarlett. The workspace line count is the analyzer's measurement, not a conversion ratio or a Rust LOC estimate.

### Native Mastra contracts

[`mastra-contracts`](mastra-contracts) ports the CLI EU-region classifier, Factory feed topics and branch parsers, session status precedence and audit page validation, workspace setup markers, Core reasoning cache keys, and the MCP task key. The library has no JavaScript runtime or generated bindings. These are leaf contracts, not a replacement for the package runtimes that call them.

`cargo test --locked --manifest-path rust/mastra-contracts/Cargo.toml --test original_replay` compares the crate with unchanged Rust Anything recordings of the original. It matched all 2,965 cases representable in the native API; 15 malformed dynamic inputs were explicitly checked as outside the Rust input types. The native test binary also passed in a network namespace with no Node executable.

### Scarlett's central Factory HTTP contracts

Cross-check `FACTORY_ROUTE_CONTRACTS` in the patched Factory `dist/routes/contracts.js` against `parity/factory-router.rs`. A key is a unique method and path. A native branch can still delegate based on request, auth mode, or storage state.

| Family | Contract keys | At least one native branch | No native branch |
| --- | ---: | ---: | ---: |
| Projects | 5 | 3 | 2 |
| Environment and builds | 5 | 3 | 2 |
| Sandbox environment variables | 4 | 0 | 4 |
| Metrics and thresholds | 2 | 2 | 0 |
| Boards | 7 | 3 | 4 |
| Intake | 15 | 1 | 14 |
| Work items and sessions | 12 | 4 | 8 |
| Runs and automations | 2 | 0 | 2 |
| Decisions and run queue | 5 | 0 | 5 |
| Attention | 5 | 0 | 5 |
| Skills | 4 | 0 | 4 |
| **Total** | **66** | **16** | **50** |

The 66-key total excludes separately registered routes, including auth, OAuth, provider webhooks, MCP, feed and agent-controller transport, audit, and organization intake. It also excludes the browser's routes and background behavior. The latest focused work-item replay matched 103 of 103 cases with 1 fallback. For activity and filter options, direct checks also compared exact JSON and conditional responses. The existing broad replay at 128 cases is neither a fresh fallback measurement nor the full route contract.

### Independent inventory and replay lanes

| Lane | Source boundary | Remaining evidence |
| --- | --- | --- |
| Factory HTTP | Patched `@mastra/factory/dist/routes` and `dist/integrations` registrations | Enumerate separate and generated routes, then record missing methods and variants with Rust Anything. Begin with project and board writes, intake mutations, and decision reads. |
| Factory runtime | `dist/rules`, `dist/session`, `dist/sandbox`, `dist/board-engine`, `dist/environment` | Dispatcher, approvals, feed delivery, idle and parked sessions, sandbox lifecycle, and build jobs need repeatable stateful evidence. |
| Core | `packages/core` upstream and patched `@mastra/core`; 89 manifest export keys including `.` and `./package.json` | Trace `factory.prepare()` registration, then record the agent, workflow, tool, model routing, and streaming contracts. |
| CLI, SDK, workers | `packages/cli`, `mastracode/sdk`, `mastracode/tui`, and Scarlett's two Velvet workers | Inventory SDK subpaths and command trees. Velvet one-shot replay does not cover service loops or cutover. |
| Storage and providers | Patched Factory's 17 storage-domain directories, `@mastra/pg`, and each provider adapter | Cover schema reconciliation, writes, memory/vector behavior, and GitHub/GitLab side effects against disposable fixtures. Other installed and upstream adapters are tracked separately from Scarlett's configured providers. |
| Ingress and identity | `dist/auth.js`, `dist/mcp/routes.js`, integration registration and server adapters | Built-in local, bearer, and organization-scoped requests, webhook validation, and stream/connection lifecycle need independent evidence. |
| Browser | Shipped Factory SPA routes and `rust/web` | Compare routes and flows, not just route counts. Record browser and HTTP evidence separately; a Dioxus flow that works through Node is not native backend evidence. |
| Wider workspace | Public `pnpm-workspace.yaml` at the pinned revision | Track authoring surfaces outside Scarlett, including server adapters, stores, deployers, client SDKs, channels, workflows, browser integrations, Studio, and TUI. No parity or lift result yet. |
