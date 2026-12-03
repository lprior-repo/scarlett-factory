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
