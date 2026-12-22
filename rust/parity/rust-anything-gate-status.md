# Rust Anything gate status

## Receipt scope at adb9377

The four active app receipt replays pass against disposable PostgreSQL. The
regenerated fixtures use the original recorders from `236375c9b` and
`ace46d844^` with `@mastra/core@1.87.0-alpha.12`. The gateway replay passes
only against the historical implementation from `492221dd4^`; that gateway
is no longer part of the current runtime.

Run `scripts/check-factory-obligations.sh` with `rust-anything` on PATH or
set `RUST_ANYTHING_BIN` to its executable. The script inventories the original
TypeScript package from `5a4c59ae9f8980a49e510d41c91a9a924c92a4b6` in a
temporary directory with its recorded app cases. A root-level scan instead
selects unrelated Python verification scripts. A shallow clone must fetch
the pinned commit first.

Seven obligations have supported case bindings. The release gate remains
open for GitHub token authentication, distinguishing GitLab token types,
the missing-required-variable startup error, and six family reviews. A
successful startup or rejected webhook does not demonstrate these behaviors.

## December 14 source and obligations refresh

At `73579f923fbd108295c5af12cb6bdc7515960233`, `bash rust/parity/check-source-languages.sh` exited 1: 4,582 files scanned, 536 offenders and 155 nontext files skipped. The tracked tree includes 376 files with JavaScript or TypeScript extensions, including 218 under `rust/scarlett-settings/node-lib` and 139 under its vendored tree. The language gate counts additional categories. `rust-anything obligations . --check` exited 2 because 18 bindings do not match its current ledger. Logs are `/home/lewis/.cache/tmp/scarlett-source-gate-73579f.log` and `/home/lewis/.cache/tmp/scarlett-obligations-73579f.log`. These checks do not establish parity or release readiness.

An audit at `77cfa300b7e0fecfa7c9a6a6252ea8f6666ff735` found that the detector selects Python Blender assets instead of the removed Factory entry point, with no explicit obligations source manifest. The old bindings also overstate some evidence: the webhook case does not exercise GitHub access-token authentication, the GitLab fixture does not distinguish token types, and the successful startup does not test `requiredEnv` failure. The successful `cli:no-args` capture contains three GitHub intake error scenarios but not the PR-fetch or process-exit failures, and no triage output. Triage errors have separate original fixture coverage in `rust/factory-github/tests/triage_handoff_original.rs`. Correct source scope and independently supported case bindings remain open; deleting invalid bindings alone would not prove coverage.

## December 14 updated native inventory

At `b9e6ff3de0c639cd92b1f0fdb7f4296b328ea8dc`, the isolated Rust-only inventory ran all 60 manifests and exited 1: 58 passed, with 2,893 tests passed, five failed and none ignored or filtered. The four app receipt replays and the gateway receipt replay remain failing. Results are in `/home/lewis/.cache/tmp/scarlett-native-checks.uwZGWH/results.tsv` and the log is `/home/lewis/.cache/tmp/scarlett-merge.yJKUtmn4/node-retirement/b9e-native-full.log`. The runner SHA-256 was `72030263e36ec788ca858814661a7b37008a0323a70f1c20e3bf3a552176a0ce`. This is not a passing release gate.

## December 14 Node-masked lift diagnostic

In the isolated lab at `/home/lewis/.cache/tmp/scarlett-app-lift.B7d6cI`, candidate `c949c969037ab9236dea14795dcbcff139abbac5` was built and replayed with Node and npm unavailable, vendor JavaScript masked and synthetic GitHub, GitLab and MCP configuration. The current Dioxus UI was supplied from a cached bundle whose web source and build-script hashes match the candidate; rebuilding that bundle offline failed because the pinned wasm-bindgen tool was unavailable in the lab. `app lift` exited 1: the front-door replay passed 147 of 148 cases with zero fallback, while `factory-ui` differed from the recorded original Factory HTML, and the obligations check rejected 18 stale bindings. The original and Dioxus shells are different; this is a byte-level mismatch, not proof of browser equivalence. A separate 148/148 diagnostic served the captured original HTML as a static fixture and is not release evidence. Reports are `evidence/app-lift-rust-dioxus-ui.json`, `evidence/replay-report-rust-dioxus-ui.md` and their `static-capture-ui` counterparts in the lab directory. These results predate later code and do not establish cutover.

The subsequent offline retry used Dioxus CLI 0.7.12 and verified cached native wasm-bindgen, esbuild and Binaryen tools to build a fresh UI with Node, npm and vendored JavaScript unavailable. Against that bundle, `app lift` again exited 1 with 147/148 front-door cases and zero fallback; the original HTML body and the 18 invalid obligation bindings remain blockers. The candidate is still `c949c969`, not the later source. Exact tool and UI hashes, the invocation and replay report are in `evidence/ui-manifest-dx0712.txt`, `evidence/host-run-dx0712-ui.log` and `evidence/replay-report-dx0712-ui.md` under the same lab directory.

## December 14 historical source audit

An isolated audit tree at `/home/lewis/.cache/tmp/scarlett-obligations-audit.DH6DEP` combines tracked original sources from `5a4c59ae9` with the tracked `rust/` tree from `5fffebb020170820f015fc44a54d800ffbd355eb`. The native Rust Anything `obligations --check --json` exited 0 for that audit tree. Its standing records six existing attestations of partial or unknown families; its evidence lists one matched and 18 declared obligations. The check reads those bindings rather than independently proving their case coverage, and the source inventory excludes dependencies the detector cannot enumerate. This result does not pass the current repository's obligations check or establish runtime parity. The audit standing and evidence SHA-256 values are `9fc5ea2854d435698ac741e3fe046e7f9bdf0d789f55ad7a19d372e581ea8d20` and `1610c593580575162582cd98b244c0b3939495f42944eeca739f1e5072e8ac6f` respectively.

A separate QuickJS probe at `/home/lewis/.cache/tmp/scarlett-reasoning-probe` executed extracted shipped reasoning functions with the committed capability snapshot. It reproduced the 11 targeted original observations; the Rust replay matched 9,702 reconstructed model lookups and 14,087 generated edge cases. These comparisons use a reconstructed runtime adapter and are not the missing historical all-model receipt. The recovered installation's capability data differs from the committed snapshot for 63 providers, so the probe used the snapshot rather than treating the installation as equivalent. The original receipt gate remains unresolved.

## December 14 native inventory

At `b52d8cdca69980dd0320115c180020a9c2def424`, the isolated Rust-only inventory ran all 60 manifests and exited 1. It reported 58 passing manifests, 2,884 tests passed and five failed, with none ignored or filtered. The app had four failures in credential, reasoning, secret and session-context receipt replays; `scarlett-contracts` had one gateway receipt failure. The previously failing controller cases passed. Results are in `/home/lewis/.cache/tmp/scarlett-native-checks.8ugTHF/results.tsv` and the full log is `/home/lewis/.cache/tmp/scarlett-merge.yJKUtmn4/node-retirement/b52-native-full.log`. The runner SHA-256 was `72030263e36ec788ca858814661a7b37008a0323a70f1c20e3bf3a552176a0ce`. These failures and the source and obligations gates still block cutover.

## December 14, 2026 native inventory

At `c6ccc02fd`, the Rust-only inventory ran 60 manifests in an isolated PostgreSQL lab with the live local Rig provider and pgvector. It reported 58 passing and two failing manifests, with 2,873 tests passed, 10 failed and none ignored or filtered. The app had nine failures and the gateway catalog receipt test had one. The static UI smoke binary passed. Results are in `/home/lewis/.cache/tmp/scarlett-native-checks.r2pKOd/results.tsv`; the runner output and checksum are under `/home/lewis/.cache/tmp/scarlett-merge.yJKUtmn4/node-retirement/candidate2-native-full.log` and `candidate2-script.sha256`. Rust Anything obligations still fails on bindings to removed source. This run is not final release evidence.

### December 14 receipt provenance follow-up

The app's `factory_model_reasoning::tests::matches_every_installed_reasoning_lookup` failed because `run-native-checks.sh` points `SCARLETT_REASONING_RECEIPTS` at `factory-model-reasoning-oracle.json`, an object containing 11 targeted cases. The ignored test expects an array of `[model, options]` pairs. Historical `factory-model-reasoning.extract.mjs` defines that broader receipt separately: its optional all-cases output is the sorted union of every model in the provider registry and every model with reasoning capability data. No authentic output from that branch was found in the tracked repository, its history, or the available parity scratch artifacts. The 11-case oracle is not equivalent coverage, so the full installed-lookup replay remains unverified.

`scarlett-contracts::gateway_catalog::tests::matches_installed_gateway_catalog` failed while decoding its checked-in receipt (`invalid type: map, expected a string`). The recorder in `git show ace46d844^:rust/parity/factory-gateway-catalog-oracle.mjs` emits `differential[].input` fields `version`, `key`, `baseUrl`, `customFetch`, string `body`, and `status`. The checked-in three-case `factory-gateway-catalog-receipts.json` instead stores `config`, `env`, and a structured body, so it is not output from that recorder. No matching authentic receipt was found. Preserve this capture and assertion; the original request and response replay remains blocked until an authentic receipt is available.

The credential-read receipt also conflicts with its historical recorder. The recorder inserts personal credentials before shared credentials, returns personal rows before shared rows and emits `refresh_failed` for every result. The saved receipt interleaves those scopes and omits false values. A disposable database replay seeded from the recorder reaches the assertions and exposes the mismatch. The receipt remains unchanged and its provenance requires resolution.

Two further app replays lack usable original receipts. The secret-read fixture contains placeholder ciphertext and a 16-byte key; the historical oracle at `236375c9b` generated encrypted envelopes with 32-byte keys. The session model-context receipt has different input and output shapes from the historical emitter at `1beee4e5a`; it currently fails to deserialize its principal. No authentic replacement was found in the examined history and cached artifacts. Both fixtures and assertions remain unchanged.

In `/home/lewis/.cache/tmp/scarlett-native-checks.r2pKOd/results.tsv`, the app suite had 502 passes and nine failures, including the reasoning receipt failure; the `scarlett-contracts` suite had 264 passes and the gateway receipt failure. The app failures also included five controller replays, credential reads, secret reads, and session model context. The full run reported 58 of 60 manifests passing, so these results do not satisfy the join gate or cutover evidence requirement.

## December 13, 2026 native inventory

At `9487c4b8d`, the Rust-only inventory ran 60 manifests with ignored tests enabled in an isolated PostgreSQL lab. It reported 57 passing and three failing manifests, with 2,870 tests passed, 12 failed and none ignored or filtered. The failures were 11 app tests, the gateway catalog receipt test and `static-ui-smoke`, whose Cargo manifest has no test target. The Rig live-provider smoke and the pgvector embedding test passed. Results are in `/home/lewis/.cache/tmp/scarlett-native-checks.DHGBcS/results.tsv`; the runner output and checksum are under `/home/lewis/.cache/tmp/scarlett-merge.yJKUtmn4/node-retirement/candidate-native-full.log` and `candidate-run-script.sha256`. This run predates subsequent commits and is not final release evidence.

## December 13, 2026 Rust-only checks

At `6be8f9329`, the PostgreSQL adapter's 113 ignored tests passed in an isolated PostgreSQL lab after creating the required databases and configuring both socket ports. Its ordinary suite passed 62 tests with those 113 ignored. The turn and sandbox suites passed 240 and 35 tests after supplying the pinned Rust toolchain paths. The 58-crate inventory passed 49 and failed 9. Its app and reconciliation failures were fixed in later checks or commits. Other failures included missing toolchain paths, the native ONNX library, PostgreSQL lab setup, and uncached Rust dependencies. These individual reruns do not constitute a clean inventory run. Evidence is under `/home/lewis/.cache/tmp/scarlett-merge.yJKUtmn4/node-retirement/`, including `scarlett-pg-ignored3.log`, `scarlett-pg-lab.log`, `factory-turn-retest.log`, and `factory-sandbox-retest.log`. The inventory logs are under `/home/lewis/.cache/tmp/scarlett-native-checks.RCU6I5/`.

## December 13, 2026 agent and plugin checks

The workflow builder’s stateless OpenAI Responses tools matched 15 cases with 66 provider requests and two follow-up replies with four requests. The first stream attempt repeated the user prompt. The replay now checks that the next request includes the listing result. The stored task suite matched 66 cases and 60 requests. The general agent suite matched 304 cases and 192 requests. On this debug build (`6d867c582f86e862b133ea83b2a0ea105c21d86a1257ca1fa9b3909a895f59bb`), app tests passed 525 with 38 ignored and turn tests passed 240. Both crates passed strict Clippy and formatting. Logs under `/home/lewis/.cache/tmp/scarlett-merge.yJKUtmn4/media/` include `sr3-paired`, `sm3-paired`, `sa3-paired` and the matching artifact paths. Obligations passed with six existing attestations. The language scan flagged 553 of 4,595 files. These checks postdate the staged candidate below.

The agent file change at `754cdd234` matched 304 HTTP cases and 192 provider requests. The language check flagged 553 of 4,592 files and obligations passed with six existing attestations. Removing the two root recorders and their obsolete bindings invalidated all six. Both recorders and the original bindings remain.

Switching only the standalone settings package to registry `rquickjs-sys 0.14.0` lost async-local state across both `await` and `.then()` on two runs. The patched baseline passed both async hooks tests. The local QuickJS source carries promise identity through `js_await_hook_identity`. The registry release lacks this code. No vendor files changed. The baseline full suite in that copy stopped at the collation test because a required file or executable was missing. The standalone Wasm check stopped at Unix file APIs in settings core. Local evidence is under `/home/lewis/.cache/tmp/scarlett-settings-verify.xbn4PA/`.

## December 13, 2026 staged candidate `31cba9965`

The staged `scarlett-native` SHA-256 was `c7bb2c6e978b8a7a661c499d51c4d24d5a61c65d5862c05ccb437985269cff44`. The offline service, UI and workers staged in a Rust-only source tree without an executable Node or npm, installed packages or the original Factory archives. The first app test run failed to start two temporary PostgreSQL instances. Mounting the same disk-backed space at a shorter path for Unix sockets allowed the unchanged release suite to pass 523 tests with 38 ignored.

On a restored copy with 3 projects, 45 board items and 7,186 messages, the staged service started twice, rolled back to `ed13d4e593af26613006ad0f0d7e98dabcf064536c7261d74f0d0a60b287d39e` and returned to the candidate. Each boot passed health, readiness, local identity, UI, project and data checks and exited cleanly on SIGTERM. This was a rehearsal in isolation. Production remains unverified.

The eight-turn selector replay, Chromium retry and missed-update recovery, scoped hybrid dispatch and all three live local Qwen runs passed. Publish and refusal used a disposable HTTPS Git remote. Six paired worker scenarios checked startup and restart, with a two-second observation window for unexpected repeated work. Full polling intervals and production systemd operation remain open.

The language check failed on 553 of 4,590 files, including 464 in standalone `rust/scarlett-settings` and 238 under its protected vendor tree. The plugin runtime still consumes the bundled sources. The obligations check exited zero with six attestations. The separate Rust Anything app lift exited zero with 148 of 148 cases passing, zero blockers, skips, failures or fallbacks. Lift used its own debug build of this revision. The 174-invocation replay inventory on the staged binary was still running at this checkpoint. Attachment changes postdate this staging run.

Local evidence under `/home/lewis/.cache/tmp/scarlett-merge.yJKUtmn4/candidate-31cba996/` includes `native/output`, `native/retest-pinned`, `release-restore`, `selector-result`, `picker-ui/result`, `release-live-status`, `worker.log`, `lang-summary`, `language.tsv`, `obligations`, `lift.log`, `join/digest` and `join/shard-*/summary.tsv`.

## December 13, 2026 verification

After the voice recorder migration, the language scan flagged 554 of 4,583 files, including 464 in standalone `rust/scarlett-settings` and 238 in its protected vendor directory. The obligations check passed with six attestations. These results leave production cutover open.

The session catalog at `e3f072875` matched all 69 configuration requests and credential snapshots in the disposable lab. App tests passed 521 with 38 ignored. The offline UI build at `f2e29fdd6` passed the Chromium board load retry, missed update, live edit and settings scenario with no fallback. Web tests passed 23. Both crates and the browser runner passed formatting and strict Clippy. The separate voice comparison matched all 73 requests and provider and storage effects.

The provider recorder cleanup reduced the language check to 556 flags across 4,583 scanned files. The gate still fails. Both recorder scripts had been reading a database URL from a controller script that no longer contained it. The shared lab now supplies the disposable database. Restoring the comparisons exposed two 501 responses on provider listing. After the fix, all 55 provider configuration and 30 credential cases matched the original, including the stored credential snapshots. The two added cases exercise foreign and empty origins after credentials are present.

The independent offline release at `ca59e24b9` (SHA-256 prefix `ed13d4e593af2661`) passed 521 app tests with 38 ignored. This build predates the GitLab discovery UI. After the stream and permission recorder changes, the source-language check at `cea329c30` flagged 558 of 4,583 files. Of those, 464 are in `rust/scarlett-settings`. The obligations check still passed with six attestations.

The native settings checks used disposable PostgreSQL and loopback GitHub and GitLab providers. Chromium retried failed GitLab discovery and registration, selected between two projects, connected once and recovered the link after reload with registration blocked. The GitHub scenario and live board disconnect and recovery scenario also passed with no fallback.

The initial release checks use `d463a41c6` (SHA-256 prefix `58dd57710a4f52bd`). The lift snapshot differs only in the migration ledger. The full replay sweep uses the same staged release.

| Check | Observed result |
| --- | --- |
| `rust-anything obligations . --check` | Exit 0 with six attestations. The inventory still has partial and unknown categories. |
| `rust-anything app lift . --json` | Exit 0, no blockers. All 148 cases passed with zero skips and zero fallbacks. The recorded command named no original path to hide. The independent build below checks Node isolation. |
| Rust app | Locked tests passed 516, failed 0, ignored 38. The independent release tests returned the same counts. Formatting and all-target Clippy with warnings denied passed. |
| Full replay inventory | At `d463a41c6`, ten shards ran 167 scripts and 173 invocations. The first pass exited 123 with 142 passes and 31 failures. The serial retry exited 1 and brought the total to 158 passes. It reproduced the required dry-run refusal for migrated board items and passed the entire work-item route oracle. Targeted reruns with revised reference startup checks recovered the other 15 failures. All 173 invocations passed at least once on the same checksum-verified release. A clean full run of the current tree remains open. |
| `bash rust/parity/check-source-languages.sh` | Failed on 561 of 4,579 files scanned with the chat response fixture. Of these, 464 are in the standalone `rust/scarlett-settings` tree, including 238 under its protected vendor directory. The native service uses `scarlett-settings-core`. |

A separate lift at `6351ea09a` passed 148 of 148 with no blockers, skips or fallbacks. The app passed 520 tests with 38 ignored, and the turn crate passed 236. The obligations check exited 0 on `30b8fa891`.

The lift at `47ffccfec` passed 148 of 148 cases with zero skips, fallbacks or blockers. This snapshot predates the six additional chat providers. The obligations check passed again with the chat response fixture.

After the local agent sign-in changes, the app passed 521 tests with 38 ignored and the turn crate passed 236. Formatting and strict all-target Clippy passed for both. The local agent replays matched 345 HTTP cases and 223 scripted provider requests across five runs. The obligations check exited 0. The staged release through `51c8fb7ed` predates the local sign-in changes.

The later staged release (SHA-256 prefix `22e63ffc0874edb1`) includes the service changes through `51c8fb7ed`. The server, both workers and the Wasm UI built offline with Node, npm, the source app and vendored JavaScript unavailable. The empty tool cache initially lacked wasm-bindgen. Supplying the cached native wasm-bindgen 0.2.130, esbuild 0.27.3 and Binaryen 129 tools allowed staging to finish. The isolated release tests passed 517 with 38 ignored and no failures. At `51c8fb7ed`, app lift passed all 148 cases with no skips, fallbacks or blockers. It still warns that external tools including `gh` must be available on the host.

On a disposable copy of Factory data, the new binary, the previous binary and the new binary again served the expected project IDs, health, readiness and UI. All three shut down cleanly with the same counts of projects, board items and messages. A separate transient systemd test preserved a project across restart and removed its process and runtime directory on stop. The Chromium runner at `c2fd618cc` recovered a card written while disconnected before another write, showed a second live update and completed the full browser scenario without fallback. These checks did not activate the production units.

At `1729f8a83`, a fresh `rust-anything app lift . --json` passed all 148 cases with zero skipped cases, fallbacks or blockers. The Rust app passed 517 tests with 38 ignored. The PostgreSQL and observation crates passed 60 and 118 tests respectively, with 113 ignored in the PostgreSQL crate. All three passed formatting and strict Clippy. Across the three agent replays, the shipped service and Rust matched 255 HTTP responses and 154 scripted provider calls. These include OpenAI and Anthropic text observations across service and database restarts. The follow-up capture cleanup also matched all 42 controller cases and reproduced the three stored fixtures byte for byte.

At `931da61fe`, 167 invocations passed on the first attempt and the aggregate runner exited 123. The six retried replays covered attention receipts, board reset, build history, intake rule reordering, legacy starters and null session activity references. The original server missed its startup deadline under parallel load. Attention receipts required two retries. The reruns preserved the assertions and the candidate checksum.

The restored [one-shot worker runners](README.md#merge-worker) passed 20 merge cases and 15 feeder cases against the reference from Git. All six bounded service modes passed after sharing reference staging between both runners.

The independent release build and tests ran without Node, npm, installed Node packages or vendored JavaScript. On a disposable restore of existing Factory data, the installed binary, previous binary (`a89f5b88c532`) and new binary again passed readiness, health, UI and project identity checks. Counts stayed at 3, 45 and 7,186. Each process exited 0 on SIGTERM. All six isolated Velvet service modes matched the original on startup, restart, duplicate suppression and SIGTERM cleanup. The merge tests also checked that stopping active work left refs and state unchanged. The two-second feeder observation does not establish full production cadence.

A separate transient systemd user service started the staged server on loopback with a synthetic key, a private home and a disposable PostgreSQL database. The readiness hook completed on both starts. After restart, a different server PID returned the same project ID. Health and UI requests passed before and after restart. Stopping the service removed its runtime directory and process. The production unit was neither installed nor enabled.

The live Qwen run fetched Scarlett from GitHub pinned at `d463a41c6`, completed the sandboxed Cargo check and moved the card to its terminal stage. Restart and duplicate transitions passed. The separately approved GitHub documentation publish created `codex/native-service-setup-880d61f2` at `efee411d5`, now an ancestor of main.

Chromium captured 70 HTTP 200 responses and one non-failing favicon 404 with zero fallback. All three screenshots matched the corresponding captures from the preceding build byte for byte. GitHub discovery, pagination, search, linking, reload and deduplication passed. With an isolated TLS Git remote, Chrome blocked the first decision request, checked that consent was still pending, refreshed and completed approval and denial at 320 px. Both runs checked the branch and restarted the service. Earlier checks covered revocation, branch races, a conflicting branch and an unverified tree. The [feed recovery check](README.md#dioxus-browser-acceptance) in `8cf6c5990` reset the active loopback connections. The board reconnected, showed an independently created card without a reload and completed the remaining Chromium scenario with zero fallback.

Focused replays passed 13 session-model cases, 25 source-control cases, nine GitLab issue reads and six GitLab merge-request reads, plus both storage-error oracles. The intake dry-run and test replays also passed on the debug build.

The [webhook and intake comparison](run-factory-webhook-ingress-comparison.sh) matched on 96 HTTP cases. Linked GitLab issues, work items and merge requests returned fetched items with the original routing decisions. Missing issues returned 404 and unlinked repositories returned 422. Rust uses the existing provider parsers in place of a separate URL classifier and its three unit tests. The GitLab lookup replay still covers 42 captured cases. Chromium submitted those five intake cases, checked recovery after each error, reloaded the merge request at 320 px and closed the test. The lab recorded no cards and no fallback.

A trusted member’s merge on a branch with a single active work session kept the card in its build phase and prompted that session to assess completion. The replay checks the exact decision, delivered message text and card revision in both context signals. A repeated delivery added no decision, notification or message. Forked updates and closes from a different source project left the card untouched. Duplicate closes of an attached request refreshed the source and board change cursor without incrementing the card revision again.

One earlier run timed out on the original service. The restored test database contained two idle summaries ten seconds apart for the same notification. The release comparison and the stricter signal replay each required one summary.

For trusted comments on attached and unattached merge requests, both services persisted identical decisions, notifications, phase and work-item signals, cache keys and missing-credential responses. A repeated delivery left the data unchanged. Without a controller, both retried after 1, 2, 4 and 8 seconds and failed on attempt five with `session_unavailable`. Earlier checks at `30a99969a` recovered on attempt three after a restart and superseded the retry without messages when the card revision changed. A scoped loopback Responses provider received one request across two deliveries. At `746922f05`, eight concurrent copies of another delivery produced one additional notification and assistant response without repeating unchanged context signals.

With a trusted branch merge and no controller, the delivery retried after 1, 2, 4 and 8 seconds and failed on attempt five with `session_unavailable`. Starting a controller after the first attempt let the second succeed. A changed card revision superseded the retry without writing messages.

For a trusted, owned merge request attached to one eligible build card, Rust and Node matched both after a prior close and directly from open. Eight simultaneous copies of one delivery returned 202 with one ingress, one terminal transition, a binding revocation and one follow-up message decision. The board advanced from revision 2 to 4 and the source from 1 to 9. An ownership mismatch, an untrusted actor and an unsupported custom route each returned 501 in Rust and left the checked state unchanged.

Remaining gaps include ambiguous or unsupported routes, untrusted reviewers, controller handoff, offline branch merges without a metadata change, complete provider tool context and recovery between receipt commit and provider response. The live dispatcher lacks full observer integration. The native notification path has not been checked against every session thinking-level override. Production has not been activated.

## Historical scope and result

Measured on local `main` `a4083ef8` — `463a87fb` (the locked-build-sandbox stack merge, the slice/02 full-path replay controller turn `aa925295`, and the slice/03 approved-tool fixture matching) plus the `gap/integrations` merge landing 37 commits of native integration routes: Jira platform status and direct routes, Platform connect-tools listings and setup responses, integration readiness with boot decrypt-all and a fail-closed 503 guard, GitHub PAT status/clear with `LocalFactoryAuth` request auth, the Slack inbound webhook, and incident.io/Vanta/audit-portal replay. Rust Anything 5.2.0, toolchain 1.97.1. The checked Rust Anything unit is `rust/review-approval-rs` (`scripts/review-approval/`); the native HTTP executable is `rust/app` (`dev`). No gate configuration was changed and the shipped app was not modified beyond the merged integration routes. Two environment facts govern the gate: (1) the `held-out` check loads the original `eligibility.ts` through Node's ESM loader, and Node 20.20.2 (the mise-provided `rust-anything` runtime) has no type-stripping, so it fails with `ERR_UNKNOWN_FILE_EXTENSION` — the 20/20 result requires Node 26 on `PATH` for the gate's children, invoked through the bundled native binary (see Exact commands); (2) the app replay must point `--ui-dist` at `node_modules/scarlett/dist/factory` (the 6853-byte Studio `index.html`), because the 525-byte `scarlett-port-lab/web-public` stub fails the `factory-ui` case. `cargo clippy --offline --locked --manifest-path rust/app/Cargo.toml --all-targets -- -D warnings` is clean and `cargo test` for the same manifest reports 324 passed, 0 failed, 19 ignored, plus 9 passed in the second test binary, with 0 warnings.

**Native app replay: PASS, 134/134 cases, fallback rate 0.0.** The factory UI shell, welcome page, native 404s, preflight, health/models/projects, missing-resource JSON, and all four Luna cases match their recorded TOMLs.

**Unit gate: PASS, 20/20 checks; 289/289 recorded behavior cases and 50 fresh + 50 perturbed held-out inputs matched.** The wire shim `index.cjs` and original `eligibility.ts`, removed by `049d691d` when the Velvet workers cut over to Rust, were restored by the config-providers slice (`202f05b0`), so `behavior` and `rust-anything report` resolve the unit's JS bridge and the original-vs-port comparison runs again.

## Acceptance boundary

These are scoped replay results for the recorded revisions and cases, not the current migration acceptance ledger. A passing unit gate or a native-only replay with zero fallback does not establish whole-app parity or measure how much of the shipped Factory has been ported.

For cutover, use the [migration map](../MAP.md) and [shipped Scarlett inventory](../SCARLETT-INVENTORY.md) together. Match the shipped Factory package’s mounted routes and runtime surfaces to original recordings and native evidence. On the same candidate commit, require `rust-anything obligations . --check` and `rust-anything app lift . --json` to pass without waivers, plus the Node-free release checks in the map. The later isolated lift results below do not establish production cutover.

## Integration slices merge (gap/integrations, 2026-12-10)

Merged `gap/integrations` (tip `548b761a`, merge-base `5b69bd52`, 37 commits) into local `main` at `a4083ef8`. The branch ports the integration surface natively — Jira platform status and direct routes, Platform connect-tools listings and setup responses, integration readiness with boot decrypt-all and a fail-closed 503 guard, GitHub PAT status/clear routes with `LocalFactoryAuth` request auth, the Slack inbound webhook, and incident.io/Vanta/audit-portal route replay — each with an origin-recorded replay (`rust/parity/record-*.sh`, `replay-*.sh`) wired into `run-all-replays.sh`. The merge was clean: `factory-router.rs` auto-merged with both sides' route registrations preserved. The merged tree re-verified at `a4083ef8` — `cargo check --workspace` clean, `cargo test` 324 passed / 0 failed / 19 ignored (main binary, +7 from the integrations) plus 9 in the second binary, `cargo clippy --all-targets -D warnings` clean, app replay 134/134 with 0.0 fallback rate, and the `review-approval-rs` unit gate 289/289 behavior cases plus 50 fresh and 50 perturbed held-out inputs (seed `20261205`).

## Dynamic web paths slice (gap/web-paths, 2026-12-10)

Measured on branch `gap/web-paths` (slice: dynamic web paths) off `origin/main` `a42778ba`, with Rust Anything 5.2.0 and the toolchain pinned by `rust-toolchain.toml` (1.97.1). The native HTTP executable is `rust/app` (`dev`); the checked Rust Anything unit is `rust/review-approval-rs` (`scripts/review-approval/`).

**Native app replay: PASS — 134/134 cases; 0 failures; 0% original-server fallback.**

**Unit gate: PASS, 20/20 checks; 289/289 recorded behavior cases and 50 fresh + 50 perturbed held-out inputs matched** (measured at `4adc15bb`; `review-approval-rs` sources are unchanged since — `049d691d` only removed the deleted Velvet TypeScript/CJS entry points).

This slice verifies the dynamic web-path families natively: `/web/{slug}/projects[/uuid[/boards/work]]`, `/web/{slug}/models`, `/web/factory/{slug}[/uuid[/boards/work]]`, `/web/config/{slug}`, and the `/web/factory/projects/{id}` detail/board/work trap shapes. Known slugs serve their recorded 200s; unknown slugs serve their recorded 404 trap contracts with no 501 fallback. At the last recorded gate (`4adc15bb`, Rust Anything 5.1.1) 107 of 128 cases failed with `501 native_route_unavailable`; those native contracts landed through the merged project/config/intake slices, and this slice records the verified state, the canonical before/after, and the replay-namespace fix that makes the canonical harness runnable on a clean environment.

### Slice before/after

| Stage | Revision | Replay | Result |
|---|---|---|---|
| Before | `a42778ba` (origin/main) + harness fix | canonical full replay | 134/134 pass, 0 fail, 0% fallback |
| After | `gap/web-paths` (harness fix + this doc) | canonical full replay | 134/134 pass, 0 fail, 0% fallback |

Both runs used the same harness, disposable cluster, build, case set, and UI distribution; the only code differences are the replay-namespace Node fix and this document. Evidence: `~/src/scarlett-port-lab/gap-web-paths-canonical-baseline.json` and `~/src/scarlett-port-lab/gap-web-paths-canonical-after.json` (`rust-anything app replay --json`).

### Dynamic web-path family (124 cases, all at expected statuses, all native)

Every trap returns 404 with `vary: Origin` and `access-control-expose-headers: Content-Length,X-Requested-With,WWW-Authenticate`. `content-type` is `text/plain; charset=UTF-8` for the non-projects families, for empty path segments, and for work-item subpaths; `application/json` for `/web/factory/projects/{id}` paths with a non-empty project id.

| Route shape | Cases | Expected | Before | After |
|---|---|---|---|---|
| `GET /web/factory/projects` | factory-projects | 200 JSON | 200 | 200 |
| `GET /web/config/models` | factory-models | 200 JSON | 200 | 200 |
| `GET /web/factory/projects/{uuid}` | missing-factory-project | 404 JSON | 404 | 404 |
| `GET /web/factory/projects/{uuid}/boards/work` | missing-factory-board | 404 JSON | 404 | 404 |
| `/web/{slug}/projects[/uuid[/boards/work]]`, unknown slug | trap-002, 004-005, 010, 016, 018, 025-026, 028, 034, 040, 042, 045, 050, 052, 058, 064-066, 074, 076, 083-084, 090, 093, 096, 102, 107, 112, 117 (30) | 404 text/plain | 404 | 404 |
| `/web/{slug}/models`, unknown slug | trap-003, 011, 019, 027, 035, 043, 051, 059, 067, 075 (10) | 404 text/plain | 404 | 404 |
| `/web/factory/{slug}[/uuid[/boards/work]]`, unknown slug | trap-006, 008-009, 014, 020, 022, 029-030, 032, 038, 044, 046, 049, 054, 056, 062, 068-070, 078, 080, 085-086, 092, 095, 098, 103, 108, 113, 118 (30) | 404 text/plain | 404 | 404 |
| `/web/config/{slug}`, unknown slug | trap-007, 015, 023, 031, 039, 047, 055, 063, 071, 079 (10) | 404 text/plain | 404 | 404 |
| `/web/factory/projects/{id}` with `/boards/{slug}` or `/{slug}/work` subpaths, unknown id/slug | trap-012, 013, 017, 021, 024, 033, 036, 037, 041, 048, 053, 057, 060, 061, 072, 073, 077, 081, 082, 087, 088, 089, 094, 097, 099, 100, 104, 105, 106, 109, 110, 111, 114, 115, 116, 119, 120, 121 (38) | 404 JSON (non-empty project id) / 404 text/plain (empty segments, work subpaths) | 404 | 404 |

Traps span percent-encoded Unicode slugs (héllo wörld, 日本語, İstanbul, straße, ïlïk ïrmak, ZWJ family, NBSP), combining-mark slugs, empty segments, and the zero UUID. Each ID has its exact request in `rust/app-cases/http/<case>.toml`.

### Remaining families (10 cases, all native, all at expected statuses)

| Case | Contract | Result |
|---|---|---|
| factory-health, native-health-bare-options, native-health-preflight | `GET /health` 200/204, OPTIONS 204 | pass |
| luna-github-webhook-secret-rejects-invalid-signature | `POST /web/github/webhook` 401 with generated RSA app key | pass |
| luna-gitlab-access-token-base-url-token-type | `GET /web/gitlab/status` 200 against the local GitLab status fixture | pass |
| luna-gitlab-webhook-secret-rejects-invalid-token | `POST /web/gitlab/webhook` 401 | pass |
| luna-mcp-public-url | `GET /.well-known/oauth-protected-resource/mcp` 200 with public URL and MCP authorization server set | pass |
| factory-ui | `GET /` 200, recorded Studio `index.html` bytes | pass (requires `--ui-dist`) |
| unknown-route | `GET /parity-not-a-real-route` 200 SPA fallthrough | pass |
| trap-001-get-rust-anything-missin | `GET /rust-anything-missing` 200 SPA fallthrough | pass |

**Native app replay: FAIL, 21/128 cases passed; 107/128 failed.** Native-only mode deliberately disables the Node comparison fallback, so unmatched requests reach the native 501 fallback. This app replay result is distinct from the passing per-unit Rust Anything gate. Superseded for HTTP replay by the `gap/projects` slice measurement below.

## Factory projects slice (gap/projects, 2026-12-10)

Measured on the `gap/projects` worktree: `origin/main` `a42778ba` plus one lab commit that repoints the recorded `db_reset` effect at the slice's disposable PostgreSQL port (54347 → 55451). Rust Anything 5.2.0, PostgreSQL 18. The native app creates the pinned 90-table schema on first boot, so the replay runs against the recorded empty-database state. The cluster was initialized with `initdb -U factory --auth-local=trust --auth-host=scram-sha-256` and started on `127.0.0.1:55451` with a private socket directory.

```sh
export CARGO_HOME=/cache/cargo-shared
export CARGO_TARGET_DIR=/home/lewis/src/scarlett-port-lab/gap-projects-target
export PGHOST=127.0.0.1 PGPORT=55451 PGUSER=factory PGPASSWORD=factory
export DATABASE_URL=postgres://factory:factory@127.0.0.1:55451/scarlett_rust_parity
export FACTORY_CREDENTIAL_ENCRYPTION_KEY=AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=
export FACTORY_STATE_SECRET=scarlett-isolated-recording
export SCARLETT_PARITY_DISPOSABLE_DB=yes
export SCARLETT_PARITY_NATIVE_ONLY=yes
export SCARLETT_TELEMETRY_DISABLED=1

cargo build --offline --locked --manifest-path rust/app/Cargo.toml
mise exec node@20.20.2 -- rust-anything app replay . --build "$CARGO_TARGET_DIR/debug/dev" --port 4541 --json
```

**Full replay: 129/134 cases passed; 0 cases answered by the original (fallback rate 0.0%).**

### Slice cases: before and after

| Case | Request | Recorded contract | At `4adc15bb` | At `a42778ba` + slice lab commit |
|---|---|---|---|---|
| `factory-projects` | `GET /web/factory/projects` | 200 `{"projects":[]}` | 501 `native_route_unavailable` | 200 native |
| `missing-factory-project` | `GET /web/factory/projects/00000000-0000-4000-8000-000000000001` | 404 `{"error":"Project not found"}` | 501 | 404 native |
| `missing-factory-board` | `GET /web/factory/projects/00000000-0000-4000-8000-000000000001/boards/work` | 404 `{"error":"Project not found"}` | 501 | 404 native |
| 60 generated traps over project and board subpaths (`trap-005`, `009`, `012`, `013`, `017`, `021`, `024`, `025`, `029`, `033`, `036`, `037`, `041`, `045`, `048`, `049`, `053`, `057`, `060`, `061`, `065`, `069`, `072`, `073`, `077`, `081`–`083`, `085`, `087`–`089`, `091`, `093`–`095`, `097`, `099`, `100`–`121`) | `GET` | 404: JSON `{"error":"Project not found"}` for decoded project/board segments, plain `404 Not Found` for empty segments and misplaced slugs | 501 | 404 native |

All 63 project and board cases match their recorded statuses and bodies with no Node fallback. Serving paths: `projects_or_original` and `project_or_original` in `rust/parity/factory-router.rs` (loopback and Origin gate, `factory_projects::list`/`get` storage reads); `boards_or_original` in `rust/parity/factory-board-routes.rs` (`factory_board_reads::get`; `read_board` refuses invalid and missing project identifiers before any Work-seeding delegation); and `rust/parity/factory-route-registry.rs` (plain `404 Not Found` for unregistered paths).

### Remaining replay failures (outside this slice)

| Case | Expected | Got | Cause and owner |
|---|---|---|---|
| `factory-ui` | 200 Scarlett Studio bytes, `cache-control: no-cache`, `text/html; charset=utf-8` | native welcome HTML (`Scarlett Server`), no `cache-control` | Studio SPA slice: the original Studio distribution is not wired into the native server |
| `luna-mcp-public-url` | 200 discovery JSON | 404 | Luna slice: replay needs the recording lab's `SCARLETT_FACTORY_MCP_AUTHORIZATION_SERVER` and public URL settings |
| `luna-gitlab-access-token-base-url-token-type` | 200 JSON status | HTML fallback | Luna slice: recording used the loopback GitLab fixture on `127.0.0.1:43933` |
| `luna-gitlab-webhook-secret-rejects-invalid-token` | 401 `{"error":"unauthorized","message":"Invalid GitLab webhook token"}` | 404 plain | Luna slice: webhook secret not configured in the replay environment |
| `luna-github-webhook-secret-rejects-invalid-signature` | 401 `{"error":"unauthorized","message":"Invalid GitHub webhook signature"}` | 401 `{"error":"unauthorized","message":"GitHub webhook secret is not configured"}` | Luna slice: webhook secret not configured in the replay environment |

## Exact commands

Run from the worktree root:

```sh
export CARGO_HOME=/cache/cargo-shared
export CARGO_TARGET_DIR="$HOME/src/isoloated/gap-web-paths-target"
export TMPDIR="$HOME/src/isoloated/gap-web-paths-lab"

cargo build --offline --locked --manifest-path rust/app/Cargo.toml
mise exec node@20.20.2 -- rust-anything gate rust/review-approval-rs --json --held-out-cases 50 --held-out-seed 20261205
mise exec node@20.20.2 -- rust-anything log . --json
mise exec node@20.20.2 -- rust-anything report rust/review-approval-rs --json --out /tmp/scarlett-rust-anything-gate-report

env -i \
  PATH="$HOME/.cargo/bin:$HOME/.local/bin:$HOME/.local/share/mise/shims:/usr/bin:/bin" \
  HOME="$HOME" XDG_RUNTIME_DIR=/run/user/1000 TMPDIR="$TMPDIR" \
  MISE_TRUSTED_CONFIG_PATHS="$HOME/.config/mise/config.toml" \
  CARGO_HOME=/cache/cargo-shared CARGO_TARGET_DIR="$CARGO_TARGET_DIR" \
  TARGET_REAPER_RUN_ROOT="$HOME/src/isoloated/gap-web-paths-lab/reaper-root" \
  SCARLETT_REPLAY_PORT=4542 \
  rust/parity/run-rust-anything-app-replay.sh \
    --ui-dist "$PWD/node_modules/scarlett/dist/factory" --port 4542
```

The `held-out` check loads the original `eligibility.ts` through Node's ESM loader. Node 20.20.2 — the runtime the mise shim gives `rust-anything` — has no type-stripping and fails it with `ERR_UNKNOWN_FILE_EXTENSION`, so the recorded 20/20 result requires Node 26 on `PATH` for the gate's child processes. Invoke the bundled native binary directly: the outer runtime stays the Node 20 shim while the held-out children resolve Node 26.

```sh
PATH="$HOME/.local/share/mise/installs/node/26.15.0/bin:$PATH" \
  "$HOME/.local/share/mise/installs/node/20.20.2/lib/node_modules/rust-anything/node_modules/rust-anything-linux-x64/rust-anything" \
  gate rust/review-approval-rs --json --held-out-cases 50 --held-out-seed 20261205
```

The app replay runs inside `bwrap --unshare-net` with a fresh disposable PostgreSQL cluster; `SCARLETT_REPLAY_PG_PORT` selects its port (default `54347`) and the runner rewrites the recorded `db_reset` guard port to match. Replay environment: `SCARLETT_PARITY_DISPOSABLE_DB=yes`, `DATABASE_URL=postgres://factory:factory@127.0.0.1:<port>/scarlett_rust_parity`, `PGHOST`/`PGPORT`/`PGUSER`/`PGPASSWORD`, `FACTORY_CREDENTIAL_ENCRYPTION_KEY`, `FACTORY_STATE_SECRET`, `SCARLETT_PARITY_NATIVE_ONLY=yes`, `SCARLETT_TELEMETRY_DISABLED=1`, plus the Luna cases' `GITHUB_APP_*`, `GITLAB_*`, `SCARLETT_PARITY_LOCAL_GITLAB_STATUS=yes`, `SCARLETTCODE_PUBLIC_URL=https://factory.example.test/base`, `SCARLETT_FACTORY_MCP_AUTHORIZATION_SERVER=https://auth.example.test`, a synthetic GitHub App key, and a parity-lab GitLab status fixture on `127.0.0.1:43933`. The replay command:

```sh
SCARLETT_REPLAY_PG_PORT=55453 bash rust/parity/run-rust-anything-app-replay.sh \
  --build "$CARGO_TARGET_DIR/debug/dev" --port 4543 \
  --ui-dist "$REPO/node_modules/scarlett/dist/factory" --timeout 120
```

`--ui-dist` points the app at the bundled Factory UI (`node_modules/scarlett/dist/factory`); the recorded `factory-ui` body is that directory's `index.html`. A direct `rust-anything app replay <cases-repo> --build ... --port 4543 --timeout 120 --json` variant, run against a host PostgreSQL cluster with the same environment, produced the identical 134/134 result.

`TARGET_REAPER_RUN_ROOT` bypasses `target-reaper-scratch`, whose own scratch environment does not start under `env -i`; `MISE_TRUSTED_CONFIG_PATHS` keeps the outer `mise exec node@20.20.2` resolver working without a login shell. `--ui-dist` points at the installed `@scarlett/factory` Studio distribution (`node_modules/scarlett/dist/factory`), whose `index.html` is byte-identical to the recorded `factory-ui` body.

## Replay namespace fix (gap/web-paths, 2026-12-10)

`rust/parity/run-rust-anything-app-replay.sh` resolves the recorder (`rust-anything`) through `mise exec node@20.20.2`. The recorder's `#!/usr/bin/env node` shebang then resolves `node` inside `bwrap --clearenv` to the mise node shim, whose `mise` rejects the untrusted global config and kills the replay before the first case. The fix resolves the real Node directory outside the namespace (`mise exec node@20.20.2 -- which node`, or the ambient `node` when `RUST_ANYTHING_BIN` is set), validates it, and prepends it to the namespace `PATH`. Commit `1f1902f3`.

## Config providers slice (gap/config-providers, 2026-12-10)

Measured on the worktree `gap/config-providers` (base `a42778ba`) with Rust Anything 5.1.1. The checked Rust Anything unit is `rust/review-approval-rs` (`scripts/review-approval/`); the native HTTP executable is `rust/app` (`dev`). This slice ports the web config-provider catalog and Scarlett Gateway routes natively; no gate configuration was changed.

**Native app replay: PASS, 134/134 cases passed; 0 failed; 0 fallback.** Native-only mode disables the Node comparison fallback, so unmatched requests reach the native 501 fallback; none do. This app replay result is distinct from the passing per-unit Rust Anything gate.

### Slice routes

This slice ports the web config-provider catalog and Scarlett Gateway routes from `node_modules/@scarlett/factory/dist/routes/config.js` (810-1160) and `provider-credentials.js`:

- `GET /web/config/providers` — provider inventory that lists the scarlett gateway credential and includes `orgKeyAdmin` only on a local request.
- `GET|PUT|DELETE /web/config/providers/{provider}/key` — credential key endpoints.
- `/web/config/custom-providers` and `/web/config/custom-providers/{id}` — custom provider family.
- `POST /web/config/providers/scarlett/connect` and `GET /web/config/providers/scarlett/credits` — Scarlett Gateway connect and credits.

Before this slice these routes were 501 gaps (`rust/parity/ui-native-only-gaps.md`, `rust/parity/web-route-native-gaps.md`). A fresh original-vs-native capture of 53 requests (`rust/parity/capture-web-config-providers.sh`, pin `rust/parity/web-config-providers-original.json`) reports `Matched 53`: every native response matches the recorded TypeScript original on status, headers, and body. The full app replay stays at 134/134.

The UI native-only smoke (`rust/parity/run-ui-native-only-smoke.sh`) drives the built scarlett-web UI in headless Chromium against the native binary inside `bwrap --unshare-net` with a disposable PostgreSQL cluster: the factory onboarding renders, the driver records 65 requests with 0 failures, the Rust Anything fallback log stays empty, and the reporter emits `All routes succeeded`.

### Slice measurements

The native app replay runs inside `bwrap --unshare-net` with a fresh disposable PostgreSQL cluster; `rust/parity/run-rust-anything-app-replay.sh` provisions it at `SCARLETT_REPLAY_PG_PORT` and resets only the synthetic `scarlett_rust_parity` database. Replay environment: `SCARLETT_REPLAY_PORT=4544`, `SCARLETT_REPLAY_PG_PORT=55454`, `SCARLETT_NATIVE_BINARY="$CARGO_TARGET_DIR/debug/dev"`, `CARGO_TARGET_DIR`. The runner invokes:

```sh
SCARLETT_REPLAY_PORT=4544 SCARLETT_REPLAY_PG_PORT=55454 SCARLETT_NATIVE_BINARY="$CARGO_TARGET_DIR/debug/dev" \
  rust/parity/run-rust-anything-app-replay.sh --ui-dist "$UI_DIST" --timeout 120
```

The runner initializes the cluster with `initdb -D "$case_dir/pgdata" --auth=trust --username=factory`, starts `pg_ctl` with `-o "-h 127.0.0.1 -p $SCARLETT_REPLAY_PG_PORT -c unix_socket_directories=''"` (port `55454` for this slice), then stops it after replay. An initial replay attempt without the required disposable-DB opt-in was refused by the recorded `db_reset` guard and is not counted as a replay result.

Run from the worktree root (`/home/lewis/src/isoloated/gap-config-providers`):

```sh
export CARGO_HOME=/cache/cargo-shared
export CARGO_TARGET_DIR=/home/lewis/src/scarlett-port-lab/gap-config-providers-target
export TMPDIR=/home/lewis/src/scarlett-port-lab/gap-config-providers-tmp
export RUSTC_WRAPPER=
cd /home/lewis/src/isoloated/gap-config-providers
```

## Intake, voice, and status slice (gap/intake-voice, 2026-12-10)

Measured on the `gap/intake-voice` worktree: `origin/main` `a42778ba` plus one lab commit that repoints the recorded `db_reset` effect at the slice's disposable PostgreSQL port (54347 → 55456). Rust Anything 5.2.0, PostgreSQL 18. The native app creates the pinned schema on first boot, so the replay runs against the recorded empty-database state. The cluster was initialized with `initdb -U factory --auth-local=trust --auth-host=scram-sha-256` and started on `127.0.0.1:55456` with a private socket directory.

```sh
export CARGO_HOME=/cache/cargo-shared
export CARGO_TARGET_DIR=/home/lewis/src/scarlett-port-lab/gap-intake-voice-target
export PGHOST=127.0.0.1 PGPORT=55456 PGUSER=factory PGPASSWORD=factory
export DATABASE_URL=postgres://factory:factory@127.0.0.1:55456/scarlett_rust_parity
export FACTORY_CREDENTIAL_ENCRYPTION_KEY=AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=
export FACTORY_STATE_SECRET=scarlett-isolated-recording
export SCARLETT_PARITY_DISPOSABLE_DB=yes
export SCARLETT_PARITY_NATIVE_ONLY=yes
export SCARLETT_TELEMETRY_DISABLED=1

cargo build --offline --locked --manifest-path rust/app/Cargo.toml
mise exec node@20.20.2 -- rust-anything app replay . --build "$CARGO_TARGET_DIR/debug/dev" --port 4547 --json
```

**Full replay: 129/134 cases passed; 0 cases answered by the original (fallback rate 0.0%).** No recorded case targets the intake, voice, or status routes, so this slice is verified by the embedded parity suites rather than replay cases.

### Slice routes: native status at `a42778ba`

| Route | Method | Native response | Serving path |
|---|---|---|---|
| `/web/intake/label-routes` | GET, PUT | 410 `{"error":"label_routes_removed", ...}` | `factory_intake_catalog.rs::removed_label_routes` |
| `/web/intake/sources` | GET | native source list, or `{"sources":[],"failures":[]}` when none configured | `factory_intake_catalog.rs::handle`, delegating to `factory_intake_reads::handle` when integrations are configured |
| `/web/intake/items` | GET | native item page, or `{"items":[],"nextCursor":null,"failures":[]}` | `factory_intake_catalog.rs::handle`, delegating to `factory_intake_reads::handle` when integrations are configured |
| `/web/voice/transcribe` | POST | native transcription result | `factory_web_voice.rs::transcribe` |
| `/web/voice/live-session` | POST | native live-session mint | `factory_web_voice.rs::live_session` |
| `/web/status` | GET | 200 `{"problems":[]}` | `factory_status_voice.rs` |

The intake cursor decode in `factory_intake_reads.rs` reproduces the original `decodeCursor` (lenient base64url, object-of-strings shape, empty and absent cursor accepted). The voice and intake-reads parity suites pin these responses to the recorded originals: `cargo test` passes 317 tests, and `cargo clippy --all-targets -- -D warnings` is clean.

### Remaining replay failures (outside this slice)

| Case | Expected | Got | Cause and owner |
|---|---|---|---|
| `factory-ui` | 200 Scarlett Studio bytes, `cache-control: no-cache`, `text/html; charset=utf-8` | native welcome HTML, no `cache-control` | Studio SPA slice: the original Studio distribution is not wired into the native server |
| `luna-mcp-public-url` | 200 discovery JSON | 404 | Luna slice: replay needs the recording lab's MCP authorization-server and public URL settings |
| `luna-gitlab-access-token-base-url-token-type` | 200 JSON status | HTML fallback | Luna slice: recording used the loopback GitLab fixture |
| `luna-gitlab-webhook-secret-rejects-invalid-token` | 401 `{"error":"unauthorized","message":"Invalid GitLab webhook token"}` | 404 plain | Luna slice: webhook secret not configured in the replay environment |
| `luna-github-webhook-secret-rejects-invalid-signature` | 401 `{"error":"unauthorized","message":"Invalid GitHub webhook signature"}` | 401 `{"error":"unauthorized","message":"GitHub webhook secret is not configured"}` | Luna slice: webhook secret not configured in the replay environment |

## Agent controller slice (gap/agent-controller, 2026-12-10)

Measured on the `gap/agent-controller` worktree (branch `gap/agent-controller`) off local `main` `15cb9a29`. The slice native-ifies the Scarlett-API agent-controller family: sessions lifecycle, mode and model-select routes, approval, permissions, goal-view, OM read/resource/overview, thread CRUD/clone/owner/rename/switch, tool-suspension, and agent-generate. Rust Anything 5.2.0, toolchain 1.97.1. Implementation commits `5377e1c5` (native agent-generate routes, refreshed goldens), `674b8dbd` (cold-session resume before the overview resource lookup), `76ae6e93` (thread-rename capture node unpin, om-read borrow repair).

**Native app replay: PASS, 134/134 cases, fallback rate 0.0.** The controller family is not recorded in `rust/app-cases/http/*.toml`; its evidence track is the capture baseline below.

**Unit gate: PASS, 20/20 checks; 289/289 recorded behavior cases and 50 fresh + 50 perturbed held-out inputs matched (seed `20261205`).** `cargo test`: 333 passed, 0 failed. `cargo clippy --all-targets -- -D warnings`: clean.

### Capture baseline: 20 of 20 families MATCH

Each family captures the original server and the native binary over the same request fixtures and diffs internally; the baseline run resolves node through the caller's PATH.

| Family | Cases | Verdict |
|---|---|---|
| abort | 13 | MATCH |
| active-run | 18 | MATCH |
| approval | 2 | MATCH |
| goal-view | 9 | MATCH |
| lifecycle | FLAT | MATCH (golden-vs-native FLAT clean) |
| mode | 13 | MATCH |
| model-select | 32 | MATCH |
| om-overview | 30 | MATCH |
| om-read | 14 | MATCH |
| perm-view | FLAT | MATCH (golden-vs-native FLAT clean) |
| permissions-write | FLAT | MATCH (golden-vs-native FLAT clean) |
| resource-view | 7 | MATCH |
| state-write | 17 | MATCH |
| thread-clone | 32 | MATCH |
| thread-create | 49 | MATCH |
| thread-delete | 18 | MATCH |
| thread-owner | 19 | MATCH |
| thread-rename | 29 | MATCH |
| thread-switch | 9 | MATCH |
| tool-suspension | 34 | MATCH |

### Before/after

The pre-slice matrix was 13 MATCH, 3 DIFF (`om-overview`, `thread-rename`, `tool-suspension`), and 4 FLAT-style OTHER. The three diffs closed: `om-overview`/`om-read` diverged because a cold session's latest thread was not materialized before the overview resource lookup (`674b8dbd` added the resume); `thread-rename` diverged because the capture script pinned `node/20.20.2`, whose V8 11.3 omits `(line N column M)` from JSON parse diagnostics while the native `json_parse_error` and the node 26.15.0 goldens carry them (`76ae6e93` removed the pin); `tool-suspension` diverged on golden port `4137` vs script port `4127` (`5377e1c5` refreshed the goldens). The four FLAT-style families (lifecycle, perm-view, permissions-write, thread-owner) verify golden-vs-native FLAT clean.

Node parity is environment-sensitive: the capture originals resolve node through the caller's PATH, so a rerun with a node-20-prefixed PATH flips the JSON-parse-message families. The `state-write` capture script keeps its `node/20.20.2` pin; it carries no JSON parse case, so the pin is invisible in its output. `capture-controller-steer.sh` is an original-only harness (golden derivation, no internal diff); steer's native parity is pinned by `factory-scarlett-api-agent-controller-steer-tests.rs` (V8 wording match, green in the 333-test run).
## Agent generate family slice (land/agent-generate, 2026-12-10)

Merged the agent-generate family into `land/agent-generate` off `origin/main` `bae3ba85`: `port/agent-generate-variants` (`378eea52`) is the final superset — it carries `port/agent-generate-on-harness` and `snap/agent-generate-vnext` (both `d694a35a`) and `port/agent-generate-native` (`348b5771`) by ancestry. `port/agent-generate-land2` (`df039009`) and `port/agent-generate-land3` (`e72060b5`) are parallel slices whose content the variants tree subsumes (land3's turn-wire redaction kept), merged on top. The superseded native-only parity leftovers were dropped. `port/agent-generate-l7` (`c1b82c16`) diverged and stayed out. Post-merge integration restored the `ProviderReply.raw` wiring, the captured retry outcome shape (`isRetryable`, `responseBody`), and the rig-based turn tool registry API in the replay tests.

**Unit gate: PASS, 20/20 checks; 289/289 recorded behavior cases and 50 fresh + 50 perturbed held-out inputs matched** (seed `20261205`, at `89dabde8`, Rust Anything 5.2.0, toolchain 1.97.1).

Verify on the landed tree: `rust/app` clippy `--all-targets -D warnings` clean, 359 tests passing (19 ignored). `factory-turn` 150 tests passing — `sandbox_runner_cancel` needs the `SCARLETT_SANDBOX_WORKTREE`, `SCARLETT_SANDBOX_TEMP`, `SCARLETT_CARGO`, and `SCARLETT_RUSTC` environment `run-slice-03-approved-tool.sh` exports. `scarlett-pg` and `scarlett-harness` suites pass.

## Work-item routes slice (land/work-items, 2026-12-10)

Landed six `origin/port/work-item-*` slices — native and legacy work-item create, read, activity, run-start, and starters routes — onto branch `land/work-items`, then merged `origin/main` on top: `b2cf93ee`, the three PR merges through `83330254`, and the sessions/rig-core landing `ef36c2ce`. The slices stack, so `git merge-base --is-ancestor` confirms each stack's latest carries its ancestors; three sequential merge commits land all six:

| Merge commit | Lands | Carries (stacked ancestors) |
|---|---|---|
| `0d7725c0` | `port/work-item-reads-legacy` (`0ecea5aa`) | `reads-native` + `reads-activity` (`242f9e51`) |
| `0d4535ef` | `port/work-item-run-start-cards` (`6189483b`) | `create-native` (`61702889`) |
| `3a9c7900` | `port/work-item-starters` (`de92d1a7`) | — (independent) |

### Merge with `origin/main` (`b2cf93ee` → `83330254` → `ef36c2ce`)

Resolutions, all toward main's newer integrations:

- `replay-resting-transitions.sh`: kept main's layout — the terminal fixture on ids7 before the triage-lab cases, with main's newer `ghost-stage` body. The slice's ids8 permutation of the same cases is superseded.
- `run-all-replays.sh`: kept main's sandbox/Postgres harness (cargo overlay, per-run template server) and added the slice's two legacy replays, `replay-work-item-starters-legacy.sh` and `replay-automation-runs-legacy.sh`, to the empty-database branch.
- `factory-work-item-split-migration.rs`, `factory-manual-run-start.rs`: `copy_legacy_card_on` gained the `project` argument in this slice while main added `copy_legacy_card_owned` and the run-start parent copy. The owned copy passes `None`, matching the unscoped `CARD` read its caller performs; the run-start parent copy passes `Some(request.project)`, matching the `validateParentRelation` project gate that follows it.
- `83330254` (dotenv whitespace, native JSON not-found, stored-board phase scope) touches files this slice does not, so it merges without conflicts.
- `e5415c82` rustfmt-normalizes the tree: `origin/main` carries 17 unformatted files from the recent agent-generate, Scarlett-task, and stored-board merges (`app/src/main.rs`, `factory-units.rs`, `stored_board_replay.rs` among them), and `cargo fmt --check` cannot be green until they are formatted. Formatting only; no behavior change.
- `ef36c2ce` (sessions, PR merges, rig-core): `factory-session-rows.rs` takes main's session-rows landing wholesale (this slice carried only a rustfmt touch there); `sql/work-item-starters-legacy-fixtures.sh` keeps the slice's legacy dry-run starter fixtures on top of main's custom-board metadata row.
- `59982922` rustfmt-normalizes main's two new session-title parity files, and `d7ca061c` reconciles `rust/scarlett-harness/Cargo.lock`, which `ef36c2ce` leaves stale after the rig-core path-dependency changes (cargo rewrites it on the first test run).

### Work-item routes

The shipped-app route registry declares the work-item family; this slice lands the native and legacy handlers and parity suites that serve it:

| Route | Method | Serving path |
|---|---|---|
| `/web/factory/projects/:id/work-items` | GET | `work_items_or_original` → `factory_work_item_reads::get` |
| `/web/factory/projects/:id/work-items` | POST | `factory_work_item_create_route::handle` |
| `/web/factory/projects/:id/work-items/activity` | GET | `work_items_or_original` → `factory_work_item_reads::get_activity` |
| `/web/factory/projects/:id/work-items/filter-options` | GET | `work_items_or_original` → `factory_work_item_reads::get_filter_options` |
| `/web/factory/projects/:id/work-items/starters` | GET | `work_item_starters_or_original` → `factory_work_item_starters::read` |
| `/web/factory/projects/:id/work-items/:workItemId/session-repository` | GET | `factory_session_repository::handle` |
| `/web/factory/projects/:id/work-items/:workItemId/transition` | POST | `factory_work_item_transition::handle` |
| `/web/factory/projects/:id/work-items/:workItemId/working-pull-request` | PUT | `factory_work_item_working_pr::handle` |
| `/web/factory/projects/:id/work-items/:workItemId/automation-runs` | POST | `factory_automation_runs::handle` |
| `/web/factory/work-items/:id` | PATCH | `factory_work_item_patch_route::handle` |
| `/web/factory/work-items/:id` | DELETE | `factory_work_item_delete::handle` |

New parity suites from this slice: the legacy work-item read shape (`factory-legacy-work-items.rs` with recorded cases and seed), the shared card stamp/merge used by create, patch, and run-start prep (`factory-work-item-card-update.rs`), and lifecycle transitions (`factory-work-item-lifecycle.rs`, `factory-work-item-lifecycle-cli.rs`). Each route family carries an origin-recorded replay (`replay-factory-work-item-*.sh`, `replay-work-item-*.sh`, and the `*-legacy.sh` variants) and SQL fixtures (`sql/work-item-*.sh`, `sql/work-item-*.sql`) wired into `run-all-replays.sh`.

### Verification (merged tree `d7ca061c`)

- `cargo fmt --check` (`rust/app`, `rust/factory-boards`): clean, after `e5415c82` and `59982922` format the files `origin/main` leaves unformatted.
- `cargo clippy --all-targets -- -D warnings` (`rust/app`): clean, zero warnings. The two lints that `origin/main` used to trip (dead `items_without_provider_reads`, 8-argument `run_target`) are gone in `ef36c2ce`.
- `cargo test --no-fail-fast` (`rust/app`): 380 passed (lib 15, main 365), 0 failed, 35 ignored (ignored tests require `DATABASE_URL` and `SCARLETT_PARITY_DISPOSABLE_DB`); the counts include `units::factory_work_item_split_migration` and the route-registry cases.
- `cargo test --no-fail-fast`: `rust/factory-live-sessions` 11 passed, `rust/scarlett-harness` 1 passed, `rust/scarlett-agent` 6 passed, `rust/factory-board-engine` 2 passed, `rust/factory-turn` 150 passed — its `sandbox_runner_cancel` needs the `SCARLETT_CARGO`/`SCARLETT_RUSTC` environment and passes with them (1 passed); `rust/factory-boards` 33 passed. `rust/scarlett-contracts` does not build its test target on `origin/main` either: `src/gateway_catalog.rs` includes `../../../parity/*` (one level above the repo), byte-identical to main and outside this slice.
- `rust-anything gate rust/review-approval-rs --json --held-out-cases 50 --held-out-seed 20261205`: 289/289 recorded behavior cases, 50 fresh plus 50 perturbed held-out inputs, 20/20 checks, `passed=true` (Rust Anything 5.2.0; audit line records `d7ca061c`).

The work-item routes are verified by the embedded parity suites (`factory-work-item-*.rs`, `factory-legacy-work-items.rs`, `factory-card-activity-read.rs`) and the shared gate. The 134-case recorded replay has no dedicated work-item case, as with the intake, voice, and status routes; the work-item replays run through `run-all-replays.sh`.
## Rig streaming slice (land/rig-streaming, 2026-12-10)

Merged `origin/main` `b2cf93ee` into `land/rig-streaming` (`0058c1f7`) and finished the slice on main's newer `factory-turn` and task-tool APIs (`08fdd915`, `f95bc45b`). Conflicts resolved toward main wherever main carried the newer integration: the rig-backed turn loop with per-step `step_records` and summed `usage`, the `WireKind` rig boundary (`Turn.parts`, `Marks`/`split_user_items`, `UserTurns`), the `responses_*` modules, `generate.rs` and the agent-generate family, the clone-free fake-provider `Cow` lookups, and the regenerate oracle fixtures (including the `tool-execute-list-agents-no-body` line). The slice's own additions stay on top of that: `responses_continuation` (the OpenAI Responses follow-up conversion with its 10 recorded vectors), `responses_task_frames` (task tool-call frames read from the stream), `tool_call`/`turn_task_tools` (the four task tools as async turn tools behind `TaskListHandle`), the observer-fed `StreamReducer` whose `finish(observer)` reports `stream.ended` and keeps the text already emitted instead of failing the reply, and the `scarlett-harness` crate, which drives one harness turn through `factory-turn`'s `drive_turn_with` and records its events. `turn_tools::ToolHandler` keeps the slice's boxed-future signature (`ToolFuture`), so the merge adapted the factory-turn replay tests to it.

Task-tool input validation now runs through main's `factory_scarlett_tool_input::validation_error` (`TaskTool::validation_error`); the voice routes are served by `factory-scarlett-api-agent-voice` alone, so the superseded `get_agent_speakers`/`get_agent_listener` handlers and the unused indented `JSON.stringify` helpers were deleted. `cargo fmt` normalized the app and parity files main left unformatted; those edits are whitespace only.

### Second main merge (origin/main `ef36c2ce`)

`ef36c2ce` (sessions landing, PR merges, rig-core) merged as `9dbfc07e`. The `factory-turn` module list is the union of both sides: main's modules plus the slice's `responses_continuation`, `responses_task_frames`, `tool_call` and `turn_task_tools`; main's `complete_text`/`models_dev`/`om_model`/`om_observer` files stay unregistered exactly as main leaves them. `reply_source` keeps the observer-fed `StreamReducer::finish(observer)` and `responses_stream` keeps the slice's error-frame handling (`error`, `response.failed`, `stream.ended`, request tracking), a superset of main's recorder. `scarlett-harness`'s `run.rs`/`stream.rs` stay on the slice's side: main's copies call the `post_with_retry` helper and argument-less `finish()` that the merged `provider.rs`/`responses_stream` no longer have, so the slice's `retry_delay_ms` adapter is the version that compiles; the crate still deletes `sse.rs`. Main's rewritten `factory-session-rows`, the rig-boundary and rig-http replay tests, and both `Cargo.lock` conflict sets were taken from main (locks re-resolved with `cargo metadata`). `factory-units` keeps every module either side registers — main's `factory_scarlett_api_agent_subscribe`, `factory_session_thread_move`, `factory_session_title_generate` plus the slice's `factory_scarlett_api_agent_voice`, `factory_scarlett_task_state`, `factory_scarlett_task_turn` — and `factory-scarlett-api-agents-inputs.jsonl` is the union (185 lines, nothing dropped). App clippy is now fully clean: main's rig-core merge fixed both items reported at the first landing.

Gates on `9dbfc07e` (toolchain 1.97.1, `CARGO_HOME=/cache/cargo-shared`, `CARGO_TARGET_DIR=~/.cache/cargo-target-rig-streaming`):

- `cargo fmt --check` clean for `rust/factory-turn`, `rust/scarlett-harness`, and `rust/app`.
- `cargo clippy --all-targets -- -D warnings` clean for all three crates, `rust/app` included.
- `cargo test`: `rust/factory-turn` 157 passed across 27 test binaries (the sandbox cancel test needs the `SCARLETT_SANDBOX_WORKTREE`, `SCARLETT_SANDBOX_TEMP`, `SCARLETT_CARGO`, and `SCARLETT_RUSTC` values `run-slice-03-approved-tool.sh` exports), `rust/scarlett-harness` 1 passed (`recorded_sessions_replay_exactly`), `rust/app` 390 passed and 35 ignored (the DB-gated store tests).
- Parity gate: `rust-anything gate rust/review-approval-rs --json --held-out-cases 50 --held-out-seed 20261205` → `passed: true`, `failed: []`, behavior `289/289`, 20/20 checks, port `4207c54c0184a376`, 50 fresh + 50 perturbed held-out inputs (seed `20261205`).

The first landing (`0058c1f7`, `08fdd915`, `f95bc45b`, evidence recorded then at 289/289 too) resolved the `b2cf93ee` merge toward main's rig-backed turn loop and task-tool APIs, deleted the superseded voice handlers and indented `JSON.stringify` helpers, and ran `cargo fmt` over the app and parity files main left unformatted.

```sh
export RUSTUP_TOOLCHAIN=1.97.1
export CARGO_HOME=/cache/cargo-shared
export CARGO_TARGET_DIR="$HOME/.cache/cargo-target-rig-streaming"

cargo fmt --manifest-path rust/factory-turn/Cargo.toml --check
cargo fmt --manifest-path rust/scarlett-harness/Cargo.toml --check
cargo fmt --manifest-path rust/app/Cargo.toml --check
cargo clippy --manifest-path rust/factory-turn/Cargo.toml --all-targets -- -D warnings
cargo clippy --manifest-path rust/scarlett-harness/Cargo.toml --all-targets -- -D warnings
cargo clippy --manifest-path rust/app/Cargo.toml --all-targets -- -D warnings
cargo test --manifest-path rust/factory-turn/Cargo.toml
cargo test --manifest-path rust/scarlett-harness/Cargo.toml
cargo test --manifest-path rust/app/Cargo.toml

PATH="$HOME/.local/share/mise/installs/node/26.15.0/bin:$PATH" \
  "$HOME/.local/share/mise/installs/node/20.20.2/lib/node_modules/rust-anything/node_modules/rust-anything-linux-x64/rust-anything" \
  gate rust/review-approval-rs --json --held-out-cases 50 --held-out-seed 20261205
```
## Workflows, OAuth, split migration, and run-start slice (land/workflows-misc, 2026-12-10)

Merged `origin/main` (`b2cf93ee`) then `port/auth-oauth` (`5c4a562d`), `port/intake-split-migration` (`82b1e75a`, merge `5f1d9f3b`), and `port/legacy-card-start-route` (`4fa3a037`, merge `bd65bca3`) into `land/workflows-misc`. The intake-split branch's 14 commits are content-equivalent to main's split-window integration (boot-time split pass, provider-gated intake reads, per-endpoint readiness, the GitLab item pattern on any host, including `github.com` URLs), so every conflicted file keeps this branch's newer version; the merge changes no file. `port/legacy-card-start-route` supplies the newer run-start flow — live `SessionRegistry` controller in place of the journal, tenant credential prime at manual start, build-mode default-model hydration, and native refusal of dangling or unresolved legacy cards — with its `run_target` calls adapted to main's split-window eight-argument signature. Main's newer `scarlett-settings` tree (oxc/rquickjs initial-state slice) is kept, the app dependency list is the union (adding `scarlett-harness` for the session runtime), and the replay harness keeps `start_template_server`. Merged-tree fixes: `ProjectReads.sessions` added to the eleven parity test storages, and `factory-turn/tests/replay_rig_boundary.rs` return types aliased to clear clippy `type_complexity`.

**Unit gate: PASS, 20/20 checks; 289/289 recorded behavior cases and 50 fresh + 50 perturbed held-out inputs matched** (seed `20261205`, at `bd65bca3`, Rust Anything 5.2.0, toolchain 1.97.1).

Verify on the landed tree: `rust/app` 374 bin tests + 28 lib tests + 20 integration tests passing, 35 ignored; `factory-live-sessions` 25 tests; `factory-turn` 96 tests; `scarlett-settings` 16 tests; `scarlett-harness` 1 test. `rust/app` clippy `--all-targets -D warnings` reports only the pre-existing eight-argument `run_target` in `rust/parity/factory-session-repository.rs` carried from main, which this branch neither introduced nor suppresses; the dead `items_without_provider_reads` warning main carried is already fixed here. `factory-credential-writer`'s test needs the isolated `scarlett_credential_writer` database on the parity PostgreSQL at `127.0.0.1:54339`.

## Origin/main ef36c2ce and ebccccfd merges (land/workflows-misc, 2026-12-10)

Merged `origin/main` `ef36c2ce` (sessions landing, PR merges, rig-core slice) and then `ebccccfd` (fleet-landing comment cleanup) into `land/workflows-misc`. The workflows/run-start slice is kept — live `SessionRegistry` manual start, split-window intake, session runtime and its replays — while main's newer shapes win where they meet: `CardSeed`'s six-argument `run_target` (manual-run-preflight adapted, `Orphan` proxies, `MissingWorkItem` retired), main's registry-output API vendored as `scarlett-contracts/src/provider_registry/registry_output.rs` beside the modular provider registry, main's `Turns` alias and rig-boundary gates, and main's app, settings, and harness files. The comment cleanup removes 442 fleet comment lines from the shared trees; the modular provider registry (absent on main) and the branch's one-line session title refusal keep their code. Cross-slice fixes after the merge: `factory-work-item-create-route` converts the newer board-engine `card_rule_facts` error to its string form, the `gateway_catalog` fixture `include_str!` paths move to `../../parity`, and the vendored registry-output goldens resolve at `../provider_registry_golden`. `context_notes.txt` stays tracked as main carries it.

**Unit gate: PASS, 20/20 checks; 289/289 recorded behavior cases and 50 fresh + 50 perturbed held-out inputs matched** (seed `20261205`, at `c504c460`, Rust Anything 5.2.0, toolchain 1.97.1).

Verify on the merged tree: `cargo fmt --check` clean on app, factory-turn, scarlett-harness, scarlett-contracts, factory-board-engine, factory-live-sessions, and scarlett-settings; `clippy --all-targets -- -D warnings` clean on all seven, including `rust/app` — main's `CardSeed` removed the pre-existing eight-argument failure. Tests: `rust/app` 375 bin + 28 lib + 20 integration passing (35 ignored); `factory-turn` 106 (its `sandbox_runner_cancel` needs `SCARLETT_CARGO` and `SCARLETT_RUSTC` set to the 1.97.1 binaries); `factory-board-engine` 37; `factory-live-sessions` 28; `scarlett-contracts` 268; `scarlett-settings` 17; `scarlett-harness` 1.
## Studio SPA and dynamic tools slice (land/studio-dyntools, 2026-12-10)

Merged `port/studio-spa` (`56ee978c`) and `port/dyn-tools-l7` (`ac776440`) into `land/studio-dyntools` off `origin/main` `b2cf93ee`, then merged `origin/main` `83330254` on top. The SPA port carries the pinned Studio assets, the HTTP/1 front, the loopback host gate, the SPA asset server and route registry, and the native source-control sessions surface; the dynamic tools port assembles the turn's tools over the registry (`dyn_tools`, `turn_model`, `anthropic_stream`), parks a turn at the call awaiting approval (`resume`, `suspend_tools`), and adds the tool-approval routes, the suspended-run reader in `scarlett-pg` (`thread_session_store`) and the `scarlett-sessions` recovery modules.

Resolution against main favoured main's newer factory-turn turn loop, module lists, oracle scripts and locks, and kept the ports' additions: `anthropic_stream`, `dyn_tools` and `turn_model` in `factory-turn`'s module list, `thread_session_store` in `scarlett-pg` (with its `scarlett-sessions` dependency), the tool-approval and source-control-sessions routes beside main's GitHub auth routes, and the SPA's fixture/scenario sets. Session rows keep main's bounded `SESSIONS` query with the port's null-session, idle-activity and uppercase handling. The harness replays the recorded failed Responses streams through `StreamReducer::push_observed`, which reports `response.failed` and `error` events to the recorder without aborting the attempt, matching the port's recorded retry and error events; production `push` keeps main's fail-fast reading.

Verification on the merged tree (`f92e6bf7`), toolchain 1.97.1:

| Gate | Result | Evidence |
|---|---|---|
| `rust/app` tests | PASS | 368 passed, 35 ignored, 0 failed (`factory_work_item_split_migration` included) |
| `rust/factory-turn` tests | PASS | 155 passed, 0 failed (`dyn_tools`, `replay_rig_boundary`, `agent_run_driver`) |
| `rust/scarlett-harness` tests | PASS | 19 passed, 0 failed (`recorded_sessions_replay_exactly`, `..._through_kickoff`, `..._over_rig_kickoff`) |
| `rust/scarlett-pg` tests | PASS | green with `SCARLETT_PG_WORKFLOW_DISPOSABLE_DB=yes` and `SCARLETT_PG_WORKFLOW_TEST_URL=postgres://factory@127.0.0.1:54339/scarlett_pg_workflow_test` (`om_lifecycle` 12, `om_record` 5) |
| `rust/scarlett-sessions` / `rust/scarlett-memory` / `rust/scarlett-agent` tests | PASS | 55 / 74 / 33 passed |
| clippy `--all-targets -D warnings` | PASS for factory-turn, scarlett-harness, scarlett-pg, scarlett-sessions, scarlett-memory, scarlett-agent | clean |
| clippy `rust/app` | 2 pre-existing items only | `items_without_provider_reads` is never used (`rust/parity/factory-intake-catalog.rs:204`) and `run_target` takes 8 arguments (`rust/parity/factory-session-repository.rs:355`), both on old main and not reintroduced here |
| fmt | no new diffs | `cargo fmt --check` flags the same 17 files as pristine `origin/main` and nothing else |

**Unit gate: PASS, 20/20 checks; 289/289 recorded behavior cases and 50 fresh + 50 perturbed held-out inputs matched** (seed `20261205`, at `f92e6bf7`, Rust Anything 5.2.0: `port=4207c54c0184a376`, `passed=true`, `failed=[]`).
## Harness session slice (land/harness, 2026-12-10)

Merged the parked harness session port into `land/harness` off `origin/main` `b2cf93ee`: merge `87b5fd92` takes main's newer agent-generate turn loop (`step_records`, `responses_*` modules), the `WireKind` rig boundary, clone-free fake-provider `Cow` lookups, task-tool parsing in `factory-scarlett-api-agents.rs`, and the `tool-execute-list-agents-no-body` oracle fixture, then resolves the port conflicts here — `factory-turn` `turn_loop.rs` regains the `drive_turn_seeded`/`drive_turn_with` delegates `run.rs` calls, `scarlett-harness` `run.rs` carries `ProviderReply.raw` for HTTP and Ok replies, `reply_source.rs` finishes the observer and keeps the raw body, one `WireKind` definition survives, `scarlett-memory/Cargo.toml` drops the duplicate `regex` dependency, and `factory-router.rs` is reconstructed from the `cf9cd907` base and both sides (shutdown parameter, agent-controller `Registry`/`TunRuntime`, route-registry guard, settings write). The native source-control sessions read stays registered and the superseded connection port is retired in favour of `factory-project-source-control-routes`. Replay scripts keep per-run isolation plus main's legacy intake/transition/working-pr/legacy-reroute cases, and the duplicate split-migration test is removed.

The branch was re-merged once main advanced (`83330254`, six commits: dotenv whitespace, the native JSON not-found regression, and the stored-board phase scope), auto-merging `rust/parity/factory-route-registry.rs` and the stored-board replay without conflicts, and every gate below was re-measured on merge `2f9d20f0`.

**Native app replay: PASS — 138/138 cases; 0 failures; 0% original-server fallback** (`rust/parity/run-rust-anything-app-replay.sh`, disposable cluster on port `54357`, UI distribution supplied).

Re-merged `origin/main` `ef36c2ce` (the sessions landing, PR merges, and the rig-core slice) at merge `92395520`. That main is newer than this branch's parked harness fork, so the merge adopts it: `rust/scarlett-harness` and `rust/factory-turn` match main exactly (main's `drive_turn_with` turn loop replaces the fork's `drive_turn_seeded`, main's rig/sse transport replaces the fork's `ProviderReply.raw` hosts), the unreferenced app `session_runtime`/`launch_root` wiring and Hono-path rewrite helpers are dropped, `factory-source-control-settings-write-route` returns to main's proxy fallback, and `harness-recorder` follows main's recorder and fixture while this slice's `record-session-create.mjs` recording stays for `run-harness-session-create-oracle.sh`. This branch keeps its unique surfaces: the tool-approval routes, the native source-control sessions read, the web-not-found module, and the parameterised PostgreSQL replay scripts.

Measured on `92395520`: **Native app replay PASS — 138/138 cases, 0 failures, 0% fallback** (`run-rust-anything-app-replay.sh`, disposable cluster, UI distribution supplied). **Unit gate PASS — 20/20 checks, 289/289 behavior, held-out seed `20261205` 50 fresh + 50 perturbed pass.** `cargo fmt --check` green for `factory-turn`, `scarlett-harness`, and `app`; `clippy --all-targets -- -D warnings` green for all three (`rust/app` now carries main's `CardSeed`/`Turns` clippy fixes); `rust/app` 365 tests pass (35 database-gated ignores), `scarlett-harness` replay passes, every `factory-turn` test binary passes.

**Unit gate: PASS, 20/20 checks; 289/289 recorded behavior cases and 50 fresh + 50 perturbed held-out inputs matched** (seed `20261205`, at `2f9d20f0`, Rust Anything 5.2.0, toolchain 1.97.1, port `4207c54c0184a376`).

Verify on the landed tree (toolchain 1.97.1, `CARGO_HOME=/cache/cargo-shared`, target dir `~/.cache/cargo-target-land-harness*`): `cargo fmt --check` passes for `factory-turn`, `scarlett-harness`, and `app`; `clippy --all-targets -- -D warnings` passes for `factory-turn` and `scarlett-harness`. `rust/app` clippy still reports only the two pre-existing old-main items (dead `items_without_provider_reads` in `rust/parity/factory-intake-catalog.rs`, 8-argument `run_target` in `rust/parity/factory-session-repository.rs`) and no warning from this slice. `cargo test`: every `factory-turn` test binary passes (`sandbox_runner_cancel` needs `SCARLETT_CARGO`/`SCARLETT_RUSTC`), `scarlett-harness` passes 10+5+4 tests, and `rust/app` passes 363 tests with 0 failures and 35 database-gated ignores; `factory_work_item_split_migration` passes both of its cases.

## Unit gate checks

20/20 checks pass on merged main (Rust Anything 5.2.0); the config-providers slice restored the `index.cjs` wire shim and original `eligibility.ts` (`202f05b0`), so `behavior` and `held-out` run again. The `4adc15b` column keeps the 5.1.1 record for comparison; `size` and `api` are no longer 5.2.0 checks, and `held-out` is evaluated through `behavior`:

| Check | `4adc15b` (5.1.1) | `ff067386` (5.2.0) | Evidence |
|---|---|---|---|
| fmt | PASS | PASS | formatted |
| clippy | PASS | PASS | no warnings |
| cargo test | PASS | PASS | unit crate tests passed |
| unsafe | PASS | PASS | 5 unsafe uses, each with a `// SAFETY:` comment |
| lockfile | PASS | PASS | Cargo.lock matches Cargo.toml |
| advisories | PASS | PASS | cargo-deny reports yanked-version warnings only (`serde_core`), no errors |
| ported | PASS | PASS | no `unimplemented!`, `todo!` or panic-only port body |
| size | PASS (66 Rust / 18 TS lines, 3.7x) | not a 5.2.0 check | — |
| literals | PASS | PASS | `"canceled"` recorded literal at `src/port.rs:23`, original never spells it |
| runtime | PASS | PASS | no program started, library loaded, or external file included |
| spawns | PASS | PASS | port starts no other program |
| tests | PASS | PASS | 2 tests, 2 assertions |
| error cases | PASS | PASS | original fails on purpose nowhere |
| panics | PASS | PASS | no unwrap/expect/panic where the original returns an error |
| build | PASS | PASS | built `rust/review-approval-rs/review_approval_rs.node` |
| recording | PASS (289/289) | PASS | 289 recorded, unchanged; 289 generated, 0 dropped |
| coverage | PASS | PASS | every export has a recorded case |
| api | PASS (`approvesCurrentHead`) | not a 5.2.0 check | — |
| behavior | PASS (289/289) | PASS (289/289) | `index.cjs` wire shim restored at `202f05b0`; 289/289 cases match |
| held-out | PASS (50 fresh + 50 perturbed, seed `20261205`) | PASS (50 fresh + 50 perturbed, seed `20261205`) | evaluated through `behavior` |

Gate JSON: `port=4207c54c0184a376`, `passed=true`, `failed=[]`, 20/20 checks. The port source is unchanged since `4adc15bb`; the wire shim `index.cjs` and original `eligibility.ts` (both removed by `049d691d`) were restored by the config-providers slice (`202f05b0`) so the original-vs-port comparison runs. The audit log records Rust Anything 5.2.0 at source commit `ff067386b896650b2eac4022b4caad2ef24edc25`.

## Native app replay results

The 134-case recording is 121 `trap-*` path traps plus 13 named contracts. At `4adc15b` (128 cases, Rust Anything 5.1.1): 21 passed, 107 failed with `501 native_route_unavailable` from the disabled-original fallback, and the four named 200-expected cases failed. The UI shell, catch-all, and Luna cases were ported natively between `4adc15b` and `a42778ba` (`52a27b0f`, `d0d254a0`, `6739cefb`, `8a5d6e29`, `62702c59`, `ce76e2c0`, `3680fbba`, `3e512e51`; Luna recordings `6129943a`, `8f5acf38`). Every case now matches:

| Case | Request | Recorded result | `4adc15b` | `ff067386` |
|---|---|---|---|---|
| `factory-ui` | `GET /` | 200 Factory SPA shell (6853 B, `text/html; charset=utf-8`, `cache-control: no-cache`) | 501 | 200 |
| `unknown-route` | `GET /parity-not-a-real-route` | 200 deployer welcome page (13804 B, `text/html`) | 501 | 200 |
| `trap-001-get-rust-anything-missin` | `GET /rust-anything-missing` | 200 deployer welcome page | 501 | 200 |
| `trap-002…trap-121-get-web` (120 cases) | `GET /web/...` (accept: json) | 404 `404 Not Found`, `text/plain; charset=UTF-8` | 501 | 404 |
| `missing-factory-board` / `missing-factory-project` | `GET /web/factory/projects/<id>[/boards/work]` | 404 `{"error":"Project not found"}` | pass | 404 |
| `native-health-preflight` | `OPTIONS /health` | 204 | pass | 204 |
| `factory-health` / `factory-models` / `factory-projects` | `GET /web/...` | 200 JSON | pass | 200 |
| `luna-github-webhook-secret-rejects-invalid-signature` / `luna-gitlab-webhook-secret-rejects-invalid-token` | webhook credentials | 401 `{"error":"unauthorized",...}` | recorded later | 401 |
| `luna-gitlab-access-token-base-url-token-type` / `luna-mcp-public-url` | config + MCP metadata | 200 | recorded later | 200 |

Catch-all policy, all native: the `serve_ui` layer in `rust/app/src/main.rs` serves `GET /` and SPA assets from `SCARLETTCODE_UI_DIST` through `rust/parity/factory-spa.rs::UiDist::serve` (file or `index.html` shell, `text/html; charset=utf-8`, `Cache-Control: no-cache`, loopback-only host/origin gate, CORS). `rust/parity/factory-route-registry.rs` routes unmatched GET/HEAD outside the server-owned prefixes (`/api`, `/mcp`, `/docs`, dot-suffixed paths, `/web+json`) to the deployer welcome page; registered `/web/*` and `/api/*` JSON routes answer Hono `404 Not Found` (`text/plain; charset=UTF-8`) when the resource is absent; `OPTIONS` gets preflight. All 134 contracts match with zero fallback cases.

## Native app replay failures

None at 134/134. History: the `4adc15bb` gate recorded 21/128 with 107 `501 native_route_unavailable` failures; the intermediate ad-hoc baseline at `a42778ba` (host network, no Luna launch environment, no UI distribution) recorded 129/134 with the same five causes — `factory-ui` without `--ui-dist` and the four Luna cases without their generated key, fixture, and public-URL environment. The canonical harness supplies all five, and the dynamic web-path families never regressed: they pass natively in every run since the project/config/intake slices landed.

## Route-event and misc routes landing (land/route-event-misc, 2026-12-11)

Merged `origin/main` (two rounds, `b2cf93ee` then `83330254`) into `land/route-event-misc`, keeping the route-event actor port, the session-runtime modules, and the replay/tool ports (`port/route-event`, `port/resume-parked`, `port/run-start-prepare`, `port/replay-pg-isolation`) on top of main's newer agent-generate turn loop, scarlett-harness, clone-free fake-provider, and unioned replay dispatch. Resolution highlights: `factory-turn` resume support was re-based onto main's step-record turn loop; the app module list and dependency set were unioned; `run-all-replays.sh` keeps the session-active-run and source-control cases; the fake-provider keeps main's Cow lookups and its hold step; `rust/parity/factory-web-not-found.rs` and board-engine's `provider_adapters.rs` remain deleted in favour of the route registry.

Gates at `67f56525`, Rust Anything 5.2.0, toolchain 1.97.1, `CARGO_HOME=/cache/cargo-shared` (later commits are compile/lock/harness fixes with unchanged app sources):

- `cargo fmt --check`: clean for `rust/app`, `rust/factory-turn`, `rust/scarlett-harness`, `rust/factory-board-engine`, `rust/factory-boards`, `rust/factory-feed`, `rust/factory-gitlab`, `rust/factory-live-sessions`, `rust/factory-reconcile-attach`, `rust/scarlett-pg`, `rust/parity/fake-provider`.
- `cargo clippy --all-targets -- -D warnings`: clean for every crate above except `rust/app`, which reports exactly the two pre-existing old-main items (`items_without_provider_reads` in `rust/parity/factory-intake-catalog.rs:204`, eight-argument `run_target` in `rust/parity/factory-session-repository.rs:355`); both are byte-identical to `origin/main` and are reported rather than suppressed. `clippy 1.97.1` additionally flagged a `type_complexity` test signature in main's `factory-turn` rig-boundary fixture and seventeen redundant borrows in main's fake-provider; those were factored into a `Turns` alias and standard borrows.
- `cargo test`: `rust/app` 402 tests pass (32 + 370; 35 PG-gated ignored), including `factory_work_item_split_migration`; `factory-turn` every suite passes (the sandbox cancellation test needs the `SCARLETT_CARGO`/`SCARLETT_RUSTC` exports from `rust/parity/run-slice-03-approved-tool.sh`); `scarlett-harness`, `factory-board-engine`, `factory-boards`, `factory-feed`, `factory-gitlab`, `factory-live-sessions`, `factory-reconcile-attach`, and `scarlett-pg` pass, with `scarlett-pg`'s `om_lifecycle` run against a disposable lab (`SCARLETT_PARITY_PG_PORT=55991`, `SCARLETT_PG_WORKFLOW_DISPOSABLE_DB=yes`, `SCARLETT_PG_WORKFLOW_TEST_URL=postgres://factory@127.0.0.1:55991/scarlett_pg_workflow_test`).
- `rust-anything gate rust/review-approval-rs --json --held-out-cases 50 --held-out-seed 20261205`: passed, 289/289 recorded cases, 50 fresh + 50 perturbed held-out inputs (seed 20261205), 20/20 checks; gate JSON `port=4207c54c0184a376`, `failed=[]`; audit entry appended at `67f56525`.
- Agents HTTP oracle (`rust/parity/run-factory-scarlett-api-agents-http-oracle.sh`, shipped app `/home/lewis/.cache/scarlett-session-pinned.d7jxqg`, native `dev`): 118/119 match. The single divergence is `GET /api/agents/providers`: the shipped app's `buildProvidersList` merges `scarlett.listGateways()` provider sets on top of the providers registry, while the native route derives the 313-entry `@scarlett/core/dist/provider-registry.json`; the native handler, vendored registry, and input list are identical to `origin/main`, so this case is also red on main. The harness replayed HEAD with `-X HEAD`, which makes curl wait for a body HEAD never carries and hangs every HEAD case; that was corrected to `-I`. Run with `TMPDIR=/tmp TARGET_REAPER_RUN_ROOT=<tag>`, because the scratch run root's deep `TMPDIR` exceeds PostgreSQL's 107-byte Unix-socket path limit for the listing drift check.

## Report subcommand

At `4adc15b`, `rust-anything report rust/review-approval-rs --json --out <dir>` reported 289 cases / 289 matched, exact comparison, 0 fallback cases, `enabled=false`, and a measured benchmark speedup of `0.01346x`. On the config-providers slice's measurement the report again resolves the unit's `index.cjs` (restored at `202f05b0`): 289 cases / 289 matched, exact comparison, 0 fallback cases, `enabled=false`, with a measured benchmark 17x slower (geometric mean; Rust ~412 ns vs original ~25 ns per call) — a performance result that does not change the passing behavior gate. `rust-anything log . --json` carries one gate entry per run.

## Provider config H slice (land/provider-h, 2026-12-10)

Merged `origin/main` `b2cf93ee` into `land/provider-h`: kept main's newer `factory_web_provider_key` and `factory_model_catalog::provider_inventory` routes in place of the slice's duplicate `factory-provider-key`/`factory-provider-listing` files, and unioned the slice's `environment`, `live_run_lifecycle`, `provider_registry_sync`, `session_runtime` and `workflow` modules plus the `scarlett-harness`, `tower`, `url`, `factory-decisions` and `factory-run-start` app dependencies. Port leftovers whose wiring main replaced were dropped (`factory-turn` `complete_text`, `scarlett-harness` `kickoff`/`rig`/`RigResponses` with its test, the credential-writer parity module whose consumer route is gone); two broken `include_str!` paths in the `scarlett-contracts` gateway-catalog tests and its test import list were corrected, and `replay-provider-keys.sh` adapted to the harness `PGPORT`/`TARGET_REAPER` prologue with a `run-all-replays` dispatch entry.

**Unit gate: PASS, 20/20 checks; 289/289 recorded behavior cases and 50 fresh + 50 perturbed held-out inputs matched** (seed `20261205`, at `43deeec3`, Rust Anything 5.2.0, toolchain 1.97.1).

Verify on the landed tree: `rust/app` fmt clean; `cargo test --manifest-path rust/app/Cargo.toml` exit 0 (367 unit tests passed, 35 ignored, `provider_registry_sync` 20/20); clippy `--all-targets -D warnings` reports exactly the two items that also fail on `origin/main` (`items_without_provider_reads` in `rust/parity/factory-intake-catalog.rs`, the 8-argument `run_target` in `rust/parity/factory-session-repository.rs`) and nothing else. `scarlett-contracts` (224 lib tests), `factory-live-sessions` and `factory-boards` are fmt- and clippy-clean with green suites; `factory-turn` and `scarlett-harness` are byte-identical to `origin/main` after the leftover removal (the `factory-turn` rustfmt drift in `src/lib.rs` and `src/rig_boundary.rs` is main's, reproduced there). Native HTTP smoke against the provider routes with a disposable database matched the recorded contract: `PUT /web/config/providers/openai/key` 200 `{"ok":true}`, `GET /web/config/providers` 200 JSON, missing/blank/non-string key and invalid JSON 400, `amazon-bedrock` 400 `provider_configured_by_deployment`, foreign `Host` 401, `DELETE …/key` 200, `GET …/key` 404 plain. The agents HTTP oracle was not run: its inputs are `/api/agents` rather than provider routes, and its Postgres boot inside the scratch sandbox fails (`pg_ctl: could not start server`) independently of this slice.
## OM observability + workspace slices (land/om-workspace, 2026-12-11)

Merged the OM observability/tenant stack (`port/om-record-h`, `port/om-buffer`, `port/om-orchestrate`, `port/om-reflect`, `port/om-observe`, `port/om-observe-call`, `port/om-tenant-session`) and the workspace slices (`port/workspace-runtime`, `port/workspace-sandbox-start`) into `land/om-workspace`. The workspace merge touched 97 files; the resolution restored `factory_session_reads::{Read, get, parse_query, digits}` and `PAGE_SQL` that the main-era auto-merge had dropped (main's `project_source_control::Read` supplies them instead), deleted the superseded `factory_source_control_connection_create` module, opened `session_runtime::test_registry` to the bin-side parity test initializers, and added the `sessions` registry and `version_control_configured` fields those initializers now require.

**Unit gate: PASS, 20/20 checks; 289/289 recorded behavior cases and 50 fresh + 50 perturbed held-out inputs matched** (seed 20261205), at `3e7b442f3ba7511f9d1d90d582a69057cb1df1ef`, Rust Anything 5.2.0, toolchain 1.97.1. `cargo +1.97.1 clippy --all-targets -- -D warnings` is clean for the workspace and the fake-provider oracle; `cargo +1.97.1 test --no-fail-fast` exits 0 (units suite: 342 passed, 0 failed, 20 ignored).
## Session/patch/live-thread routes slice (land/sessions, 2026-12-10)

Landed six `origin/port/*` slices onto `land/sessions` (base `bae3ba85`, a subset of `origin/main`) covering the session, patch, and live-thread route surfaces. Each slice merged as its true latest iteration:

| Slice | Port tip | Merge commit |
| --- | --- | --- |
| `session-sandbox-native` | `c2ce0261` | `fb26df7f` |
| `session-rows-sites-l6` (session-rows-sites → `-l6`) | `3ebe553e` | `dc51999b` |
| `session-thread-move` | `2910ca0a` | `e18a0386` |
| `session-run` (adapter → rebased → restacked) | `5a50b568` | `d0621946` |
| `patch-sessions-v2` (patch-sessions → `-v2`) | `4f045281` | `fe4e40ec` |
| `live-thread-subscription` | `59e8f1d6` | `f4fb9e7f` |

Two landing-time resolutions beyond conflict handling:

- **`card_facts` signature consistency** (`3665227a`). `patch-sessions-v2` carried an infallible `card_facts` rewrite (`rust/factory-backend-engine/src/card_facts.rs`, 574 lines, `&Map → Map`, `Ok(card_rule_facts(&card))`) while `l6` and `thread-move` still called the fallible `card_rule_facts(&Value::Object(..)).map_err(..)` and kept orphan `card_facts/{provider,pull_requests,provider/keys}.rs` modules. Unified `create_facts` on the infallible `card_rule_facts(&card)`, removed the orphan modules (superseded by the 574-line `card_facts.rs`, whose `mod tests` loops 1563 port cases), and caught `Cargo.lock` (regex, rig deps) to the landed source.
- **Session-run chain: `restacked` is the true latest.** `session-run-adapter` (`a6e42b67`), `session-run-rebased` (`b9cd1612`), and `session-run-restacked` (`5a50b568`) are parallel from base `468ad557` (no ancestry either way). `restacked` is latest by date and a superset of `rebased` for the session surface: `git diff session-run-restacked session-run-rebased -- rust/factory-live-sessions/` is empty, so `rebased`'s "make `LiveSession` `thread_id`/`project_id` optional" (`b9cd1612`) is already in `restacked` and `land/sessions` (`live_session_controller.rs`'s `thread_id() -> Option<String>`). `restacked`'s 44 files carry the live-run lifecycle (`rust/app/src/live_run_lifecycle.rs`, wired via `rust/app/src/lib.rs`), `factory-live-sessions`, the `factory-turn` turn loop, `scarlett-harness` (`drive_turn_with`), and session-mutation/user-session-detail parity. `adapter`'s `factory-run-start` crate landed on `origin/main` independently (after base `bae3ba85`) and is not referenced by the session-run surface, so `restacked` alone captures the slice.

Verification at `3665227a` (default toolchain for crates without rig; `+1.97.1` for `rust/app`, `scarlett-harness`, and `factory-turn`, which depend on rig 0.47.1):

| Check | Result |
| --- | --- |
| `rust/app` clippy `+1.97.1 --all-targets -D warnings` | 0 warnings |
| `rust/app` test `+1.97.1` | 344 passed (lib 12, main 332), 0 failed, 20 ignored |
| `factory-backend-engine` clippy + test | 0 warnings, 24 passed (`card_facts_replay` loops 1563) |
| `scarlett-harness` check `+1.97.1` | 0 warnings |
| `factory-turn` test `+1.97.1` | 158 passed, 0 failed |

Gate at `3665227a`: `rust-anything gate rust/review-approval-rs --json --held-out-cases 50 --held-out-seed 20261205` → **289/289** passed, **20/20** checks, held-out 50 fresh + 50 perturbed (seed `20261205`), Rust Anything 5.2.0, zero fallback cases, `notes: []`.

## Session runtime + workspace main merge (land/om-workspace, 2026-12-11)

The workspace/OM slice (`ce6a38a7`, nine port merges over `origin/main` `83330254`) then merged the session landing (`origin/land/sessions`, `dc23502c`) at `dc23502c` and main at `df75403c`. Resolutions kept main's newer agent-generate `factory-turn` turn loop (`step_records`, `responses_*`, `WireKind` rig boundary), the session branch's `factory-live-sessions` null-session/`thread_state` additions and `factory-session-rows` native branch, parity unions for the session, patch, live-thread and scarlett-api routes, and the app `Cargo.toml`/`lib.rs` union; sessions-only `factory-turn` modules (`complete_text`, `models_dev`, `om_model`, `om_observer`, `om_observer_parse.json`) had no callers left and were deleted.

Port fixes needed on the merged tree:

- **`/api` HEAD framing.** After the gate rewrites HEAD to GET and empties the body, the response carried neither `content-length` nor a chunk terminator, so a HEAD client waited on the connection; the shipped Node server answers HEAD with a bodyless, keep-alive response. `factory_scarlett_api_gate::handle` now sets `content-length` from the GET body's exact size hint (or `connection: close` for a streamed body) before emptying it, and the agents oracle replays HEAD cases with `--head` and a cleared body on both sides.
- **Parity clippy debt.** Removed the dead `items_without_provider_reads` helper from `factory-intake-catalog` and bundled `run_target`'s eight parameters (`SeedCard` struct) in `factory-session-repository`.
- **Test lint/lab hygiene.** `scarlett-om`'s redundant `ttl as f64`, `factory-turn`'s complex turn signature (type alias) and `factory-live-sessions`' four test `expect`s (asserted helper) are gone; `factory-turn`'s cancel test runs with the `SCARLETT_CARGO`/`SCARLETT_RUSTC` exports, and `scarlett-om`/`scarlett-pg`'s lab-gated suites ran inside a disposable PostgreSQL 18 cluster.

Verification at `f9ef1885` (toolchain 1.97.1; rig crates `rust/app`, `factory-turn`, `scarlett-harness` on `+1.97.1`):

| Check | Result |
| --- | --- |
| `rust/app` fmt / clippy `--all-targets -D warnings` | clean / 0 warnings |
| `rust/app` test `+1.97.1` | 38 + 371 passed, 0 failed, 35 ignored |
| `factory-turn`, `scarlett-harness`, `scarlett-om`, `scarlett-memory`, `scarlett-pg`, `scarlett-settings`, `scarlett-agent`, `factory-live-sessions`, `factory-board-engine`, `scarlett-sessions`, `scarlett-sandbox`, `factory-feed`, `scarlett-embed` fmt + clippy | clean, 0 warnings each |
| `factory-turn` test (`SCARLETT_CARGO`/`SCARLETT_RUSTC` set) | 0 failed |
| `scarlett-om` test (disposable PostgreSQL lab) | 0 failed, including `observe_commit` and `persist` |
| `scarlett-pg` test (two lab passes: constant marker and `lab_url` marker) | 0 failed; only the other pass's guard rejects |
| `scarlett-harness`, `scarlett-memory`, `scarlett-settings`, `scarlett-agent`, `factory-live-sessions`, `factory-board-engine`, `scarlett-sessions`, `scarlett-sandbox`, `factory-feed`, `scarlett-embed` test | 0 failed each |
| `rust/parity/run-factory-scarlett-api-agents-http-oracle.sh` (agents/tools HTTP, 119 cases) | exit 0, original and native responses identical |
| `node rust/parity/generate-scarlett-listing.mjs --lab <clean app copy> --check` | exit 0 |

Gate at `f9ef1885`: `rust-anything gate rust/review-approval-rs --json --held-out-cases 50 --held-out-seed 20261205` → **289/289** behavior cases, **20/20** checks, held-out 50 fresh + 50 perturbed inputs matching (seed `20261205`), Rust Anything 5.2.0, zero fallback cases, `notes: []`.
## Rig core slice (land/rig-core, 2026-12-11)

Measured on branch `land/rig-core` (final `8101f6c8`, the gate-fixed `f95c8300` tree with `origin/main` `83330254` merged), Rust Anything 5.2.0, toolchain 1.97.1. The branch lands the Rig adoption chain — `port/rig-native-cutover`, `port/rig-incremental-sse`, `port/rig-adoption`, `port/rig-model-dispatch`, `port/rig-native-main`, `port/rig-terminal-ua`, `port/rig-default-provider-bases` (adoption 7/7) — and then merges `origin/main`.

**Unit gate: PASS, 20/20 checks; 289/289 recorded behavior cases and 50 fresh + 50 perturbed held-out inputs matched (seed 20261205).** `rust-anything gate rust/review-approval-rs --json --held-out-cases 50 --held-out-seed 20261205` exits 0 on both the pre-merge `f95c8300` and the merged `8101f6c8` tree, appending one entry each to `rust/audit.jsonl` (the merged run reports no notes: the tests baseline is present).

**`rust/factory-turn`: clippy `--all-targets -D warnings` clean; 152 tests across 27 test binaries, 0 failed.** `sandbox_runner_cancel` needs `SCARLETT_CARGO` and `SCARLETT_RUSTC` (the 1.97.1 `rustup which` paths `run-slice-03-approved-tool.sh` exports).

**`rust/app`: clippy `--all-targets -D warnings` clean; `cargo test` 364 passed, 0 failed, 35 ignored** (the ignored cases require `DATABASE_URL` and `SCARLETT_PARITY_DISPOSABLE_DB=yes`). **`rust/scarlett-harness`: clippy clean; 1 test passed.**

Merge decisions: main's newer agent-generate integration wins (`WireKind` provider roots and `configured_base`/`unsafe_gateway_override`, `step_records` turn loop, `responses_*` modules, scoped Scarlett memory and memory observer, stream events, task-tool parsing, `tool-execute-list-agents-no-body` oracle line). The rig slice keeps its fetch transport in `rig_http` (20-hop redirects, undici default headers, gzip/deflate) with `factory-turn` pinned to `reqwest =0.13.5` — the same version `rig-reqwest` 0.47.1 resolves, so `gzip`/`deflate` unify — and `replay_rig_http` keeps its redirect cases. Branch-only additions retained: the provider-dispatch datasets redirect inputs and the datasets oracle's provider-request header comparison.

Gate fixes on the merged tree: dropped the dead `items_without_provider_reads` from `parity/factory-intake-catalog.rs`; bundled `run_target`'s card id, metadata and `copy_attempted` into `CardSeed` (8 → 6 arguments, caller in `parity/factory-manual-run-preflight.rs` updated); named the `replay_rig_boundary` captured-turn vectors; restored main's `launch_environment.rs`, `stored_board_replay.rs` and `factory-route-registry.rs`, which the port merges had picked in their older form.

Strip merge (`ac4fb835`): conflicts were comment deletions over branch-owned code. `board.rs`, `factory-scarlett-task-store.rs`, `factory-platform-connect.rs` took main's stripped form outright (branch deltas there were comment/format only); `live_sessions.rs` took main's stripped form plus the branch's generation/untrack code, `factory_run_bindings.rs` kept the branch's `binding_from_row`/`pub(crate) BINDING_COLUMNS`, the webhook comparison script kept the branch's issues-event body, level-3 intake fixtures and `TMPDIR` binding, and the branch's `rule_group` port and replay kept their code with the stripped comments gone. The strip also removed the five `// SAFETY:` notes the gate requires in `rust/review-approval-rs/src/lib.rs`; `ac4fb835` is red for the `unsafe` check (19/20) and `c222f0cf` restores those five comments, so the recorded 20/20 belongs to this branch's tip. The strip turned one `if`/`if let` pair in `parity/factory-board-reads.rs` into a clippy `collapsible_if`, collapsed to a let chain.

Formatting boundary: `origin/main` itself fails `cargo fmt --check` for `rust/app` (460 diff lines) and `rust/factory-turn` (53), so this branch does not reformat main's files; every file the branch edits or adds is `rustfmt`-clean.

Re-merge of `origin/main` `ef36c2ce` (sessions landing, rig-core transport slice, dotenv/native-not-found PRs) at `db66da17`: main's owner-gated `factory-turn`/`scarlett-harness` and parity session files win as-is, along with its `provider_registry` writer, `provider_merge` and `registry_refresh`; the branch's ported registry transform keeps its own `provider_registry_port` module with its goldens, `factory-live-sessions` keeps the branch's run-registry superset (`reserve`, `blocking_run_on`, `mark_suspended`, registration tokens) with main's controller, and the app keeps its module/dependency union. **Unit gate on the re-merged tree: PASS, 20/20 checks; 289/289 recorded behavior cases and 50 fresh + 50 perturbed held-out inputs matched** (seed `20261205`). Verify: `rust/app` fmt clean and clippy `--all-targets -D warnings` clean (the two items main's rig-core fixed are gone), 420 tests passing; `scarlett-contracts` 239 lib tests and `factory-live-sessions` suites green and clippy-clean; native smoke on `/web/config/providers` (200/400/401/404 as recorded) and `/web/config/models` (200 JSON).
## Route-event and misc routes slice (land/route-event-misc, 2026-12-11)

Measured on branch `land/route-event-misc`, final `c222f0cf` (the post-merge tree after `origin/main` `ef36c2ce`, `ebccccfd` — sessions landing, rig core, comment cleanup — and `ac4fb835` — repository-wide comment strip — were merged in), Rust Anything 5.2.0, toolchain 1.97.1. The branch carries the route-event dispatcher oracle (`rust/parity/dispatcher-oracle/`), the intake route-again live-rules replay, run-start-prepare recording, webhook ingress replay, web-not-found replay, session-active-run replay, hold-run/wait-ready libs and the board-engine rule/decision/transition port modules with their replay fixtures.

**Unit gate: PASS, 20/20 checks; 289/289 recorded behavior cases and 50 fresh + 50 perturbed held-out inputs matched (seed 20261205).** `rust-anything gate rust/review-approval-rs --json --held-out-cases 50 --held-out-seed 20261205` exits 0 and appends one entry to `rust/audit.jsonl` (`run-dispatcher-oracle.sh` scenarios pass separately below).

| Check | Result |
| --- | --- |
| `rust/app` clippy `1.97.1 --all-targets -D warnings` | 0 warnings |
| `rust/app` test `1.97.1` | 365 passed, 0 failed, 35 ignored (need `DATABASE_URL`) |
| `factory-turn` clippy + test `1.97.1` | 0 warnings, 154 passed over 28 binaries (`sandbox_runner_cancel` needs `SCARLETT_CARGO`/`SCARLETT_RUSTC`) |
| `scarlett-harness` clippy + test `1.97.1` | 0 warnings, 1 passed |
| `factory-board-engine` clippy + test | 0 warnings, 69 passed (`card_facts_replay` loops the 1563-row main fixture) |
| `factory-boards`, `factory-feed`, `factory-gitlab`, `factory-live-sessions` clippy + test | 0 warnings, 90 passed, 0 failed |
| `factory-reconcile-attach` clippy + test | 0 warnings, `resume_routed_replay` passes |
| `scarlett-pg` clippy + test | 0 warnings; `memory_messages` fails without the disposable PostgreSQL lab, byte-identical to `origin/main`; the branch's `thread_transfer` cases are `#[ignore]`d without `SCARLETT_PG_TEST_URL` |
| `parity/fake-provider` clippy | 0 warnings (branch's structured-output schema fallback collapsed to `and_then`) |

Agents HTTP oracle (`run-factory-scarlett-api-agents-http-oracle.sh` against the pinned shipped app): **128/129 cases match**; the one divergence is `agents-providers` (`GET /api/agents/providers`), the known main-red provider-registry ordering case. Run on port 54340 with a byte-identical copy of the script because a peer checkout's PostgreSQL holds 54339. `dispatcher-oracle/run-dispatcher-oracle.sh` passes `lanes-one-each`, `expired-lease` and `stale-binding` (port 54341 for the same reason).

Merge decisions: main's newer integrations won wherever a port overlapped — session ports (`factory_session_rows`, `factory_session_mutations` with live-session extension, main's `factory-router.rs`, `factory-units.rs`, `factory-web-not-found.rs`), `factory-turn` turn loop (resume_turn/drive_from kept) and main's `launch_environment.rs`/`original.rs`. Branch-only session scaffolding that main's sessions landing superseded was dropped: `rust/app/src/session_runtime/`, the source-control session routes and their fixtures/scripts, the session transcript route (and the extra `factory_session_reads` helpers serving it), the 10 `factory-controller-*.rs` files were restored to main, and the branch `launch_root.rs` was replaced by main's `launch_environment.rs`. `factory-turn/src/{complete_text,models_dev,om_model,om_observer}.rs` stay deleted: `ebccccfd` still leaves them undeclared in `factory-turn/src/lib.rs`.

Board engine: `card_facts` is unified on main's infallible `&Map -> Map` version (574 lines, orphan `card_facts/{provider,pull_requests,keys}.rs` removed, `provider_adapters.rs` restored), `rust/factory-gitlab/src/intake_lookup.rs` and `rust/parity/factory-work-item-create-route.rs` restored to main, `rust/factory-reconcile-attach/src/resume.rs` takes the card facts infallibly (`as_object().map_or_else(Map::new, card_rule_facts)`), and the branch's extra rule/decision/transition modules are declared alongside main's in `factory-board-engine/src/lib.rs`.

Strip merge (`ac4fb835`): conflicts were comment deletions over branch-owned code. `board.rs`, `factory-scarlett-task-store.rs`, `factory-platform-connect.rs` took main's stripped form outright (branch deltas there were comment/format only); `live_sessions.rs` took main's stripped form plus the branch's generation/untrack code, `factory_run_bindings.rs` kept the branch's `binding_from_row`/`pub(crate) BINDING_COLUMNS`, the webhook comparison script kept the branch's issues-event body, level-3 intake fixtures and `TMPDIR` binding, and the branch's `rule_group` port and replay kept their code with the stripped comments gone. The strip also removed the five `// SAFETY:` notes the gate requires in `rust/review-approval-rs/src/lib.rs`; `ac4fb835` is red for the `unsafe` check (19/20) and `c222f0cf` restores those five comments, so the recorded 20/20 belongs to this branch's tip. The strip turned one `if`/`if let` pair in `parity/factory-board-reads.rs` into a clippy `collapsible_if`, collapsed to a let chain.

Formatting boundary: `origin/main` itself fails `cargo fmt --check` for `rust/app` and `rust/factory-turn`, so this branch does not reformat main's files; every file the branch adds or hand-edits is `rustfmt`-clean.
Main moved to `ef36c2ce` (rig-core slice: provider transport, `run_turn_as`, `retry`, newer `scarlett-harness` turn loop) while the branch was landing, so the branch merged it at `dbe17733`. The resolution takes `scarlett-harness` wholesale from main (the branch's unreferenced `kickoff`/`rig` additions and their tests are dropped), main's `CardSeed` `run_target` signature and `subscribe-*` oracle inputs, and the `PG_PORT` datasets oracle with the branch's `SCARLETT_PARITY_DB` override layered back on; `rust/app/Cargo.toml` keeps one copy of each harness dependency and `session_runtime` stays.

Re-verified at `dbe17733`: `rust/app` fmt clean, clippy `--all-targets -D warnings` 0 warnings, `cargo test` 38 + 371 passed (35 ignored); `factory-turn`, `scarlett-harness`, `scarlett-om`, `scarlett-memory`, `scarlett-pg` fmt + clippy clean, tests 0 failed (`scarlett-om` and both `scarlett-pg` lab passes), the agents HTTP oracle at 129 cases now including the `subscribe-*` contracts exits 0 with original and native identical, and the listing check exits 0. Gate: `rust-anything gate rust/review-approval-rs --json --held-out-cases 50 --held-out-seed 20261205` → **289/289** cases, **20/20** checks, held-out seed `20261205`, zero fallback cases.

Main then landed `ebccccfd` (fleet-landing comment cleanup, with the session slice), merged at `df2a1d7d`. The comment pass is taken wholesale with rustfmt touching up its stray blank/one-line forms; the branch's `factory-live-sessions` run-reservation API (`BlockingRun`, `Reservation`, `reserve`, `blocking_run_on`) is newer than main's copy and stays. Re-verified at `df2a1d7d`: `rust/app` fmt clean, clippy 0 warnings, tests 38 + 371 passed (35 ignored); `factory-turn`, `factory-live-sessions`, `scarlett-harness`, `scarlett-om`, `scarlett-memory`, `scarlett-pg` fmt + clippy clean with 0 test failures (`scarlett-om` and both `scarlett-pg` lab passes); agents HTTP oracle 129/129 cases identical; listing check exit 0; gate **289/289** cases, **20/20** checks (seed `20261205`).
## Studio SPA and dynamic tools slice merge with main (land/studio-dyntools, 2026-12-11)

Merged `origin/main` `ef36c2ce` (the sessions landing, PR merges and `land/rig-core`) into `land/studio-dyntools` at `6375822c`, then `origin/main` `ebccccfd` (fleet-landing comment removal) at `1efba08f`, then `origin/main` `ac4fb835` (repository-wide Rust comment strip) at `e64b96a8`, and `origin/main` `7d595c5e` (stale `Cargo.lock` refresh) at `1bd1cc34`; the lock merge is clean and every touched crate still builds with `--locked`. The slice keeps its unique surface — Studio assets/SPA server, `factory-turn` `anthropic_stream`/`dyn_tools`/`turn_model`, tool-approval routes, source-control sessions, `scarlett-pg` `thread_session_store` and the app session runtime — on top of main's newer integrations; shared files take main. Toolchain 1.97.1.

Cross-slice resolutions beyond the 19 textual conflicts:

- **Harness follows main's runtime.** `scarlett-harness` (`run.rs`, `stream.rs`, `lib.rs`, fixtures and recorder) is main's, including `recorded_sessions_replay_exactly` over the three recorded responses-wire cases. The port's own park/resume reducer (`resume`, `suspend_tools`, kickoff/rig fixtures) is superseded by main's live-sessions park semantics and was dropped; `factory-turn`'s dynamic-tool assembly and Anthropic wire stay because the app session runtime and parity routes use them.
- **`factory-live-sessions::live_runs` keeps the slice's admission registry.** Main's rewrite dropped `reserve`/`blocking_run_on`/`mark_suspended`/`BlockingRun`/`Reservation`; the app's `send_message` admission needs them, so the slice's superset (which still carries every main method) is restored. Main's `live_session_controller.rs` and `live_runs` callers compile unchanged against it.
- **Module and dependency unions**: `rust/app/src/lib.rs` keeps `live_run_lifecycle` (main) and `session_runtime` (slice); `rust/app/Cargo.toml` keeps both `scarlett-harness` (main) and `scarlett-contracts` (slice); `factory-turn` and `scarlett-agent` keep main's module additions next to the slice's.
- **Oracles, locks, session files**: main's newer `run-factory-session-{reads,datasets}-http-oracle.sh` port hygiene, `factory-session-rows.rs`, `factory-work-item-split-migration.rs`, `factory-session-repository.rs` and the live session controllers. `rust/app/src/session_runtime/send_message.rs` drops the harness `Turn.parked` field main removed and reads the parked state from main's live registry.
- **Comment removal (`ebccccfd`, `ac4fb835`)**: `rig_http` takes main's comment-free file (the slice's unused `base_url` accessors go with it), the restored `live_runs` superset keeps main's comment-free style, and every Rust file the slice adds is stripped of comments too, so the branch matches main's zero-comment convention. Two adaptations followed from the strip: the separating comment in `parity/factory-board-reads.rs` had been suppressing clippy's `collapsible_if`, so the nested review-board read is now a let chain; and `review-approval-rs` keeps its five `// SAFETY:` notes, which the unit gate's unsafe check requires.

Verification on the merged tree:

| Gate | Result |
|---|---|
| `cargo fmt --check` | no new diffs over pristine `origin/main` `ebccccfd`: `rust/app` flags 20 of its 21 baseline files, `scarlett-harness` and `factory-live-sessions` match baseline, and `factory-turn`, `app/src/lib.rs` and `app/src/live_run_lifecycle.rs` are cleaner than main |
| clippy `--all-targets -D warnings` | clean for `app`, `factory-turn`, `scarlett-harness`, `scarlett-pg`, `scarlett-sessions`, `scarlett-memory`, `scarlett-agent`, `factory-live-sessions` (the two old main items stay gone) |
| `rust/app` tests | 30 lib + 369 app passed, 0 failed, 35 ignored (`factory_work_item_split_migration` included) |
| `rust/factory-turn` tests | 172 passed, 0 failed (`dyn_tools`, `replay_rig_boundary`, `agent_run_driver`); `sandbox_runner_cancel` needs `SCARLETT_CARGO`/`SCARLETT_RUSTC` from `rustup which` |
| `rust/scarlett-harness` tests | 1 passed (`recorded_sessions_replay_exactly`) |
| locked builds | `cargo check --locked --all-targets` clean for all eight touched crates |
| `scarlett-pg` / `scarlett-sessions` / `scarlett-memory` / `scarlett-agent` / `factory-live-sessions` tests | all green with the disposable PostgreSQL environment (`factory-live-sessions` 29) |
| unit gate | PASS, 20/20 checks, 289/289 recorded cases, 50 fresh + 50 perturbed held-out (seed `20261205`), `notes: []`; entry at `1bd1cc34` appended to `rust/audit.jsonl` |

## Front-door native-only lift (FrontDoorLift, 2026-12-11)

`rust/app` (binary `dev`) is now a pure native-only front door with no Node dependency. `rust/app/src/main.rs` lost the comparison-original wiring: the `generated_original` module, the `Original::Comparison(generated_original::Original::start())` construction, the runtime comparison branch in startup and shutdown, and the dead `is_parity_database_name` helper. `rust/app/Cargo.toml` drops the `native-only` feature — nothing passed it and native-only is now unconditional in source (`cargo check --features native-only` errors with "the package 'dev' does not contain this feature"). The `Original` enum and the 501 `native_route_unavailable` proxy moved out of `main.rs` into `rust/parity/factory-units.rs` as `pub(crate) mod original`; the crate root re-exports it (`pub(crate) use units::original;`), so every route file's `use crate::original::{self, Original}` is unchanged. Dead files deleted: `rust/app/src/original.rs` and the `rust/app/src/units/` tree (`mod.rs`, `scarlett_health.rs`). In `factory-units.rs`, the cfg'd-out `restore_raw_uri` is gone; `RawTarget`, `raw_uri`, and `route_on_hono_path` stay (live callers in `factory-router.rs` and `main.rs`).

Lift evidence: lab PostgreSQL on `127.0.0.1:55451` (`factory`/`scarlett_rust_parity`, `SCARLETT_PARITY_DISPOSABLE_DB=yes`, `DATABASE_URL=postgres://factory:factory@127.0.0.1:55451/scarlett_rust_parity`), Node 26.15.0 on `PATH`, `SCARLETTCODE_UI_DIST` at `node_modules/scarlett/dist/factory`, the Luna replay environment (`SCARLETTCODE_PUBLIC_URL=https://factory.example.test/base`, `SCARLETT_FACTORY_MCP_AUTHORIZATION_SERVER=https://auth.example.test`, `SCARLETT_PARITY_LOCAL_GITLAB_STATUS=yes`, synthetic `GITHUB_APP_*`/`GITLAB_*` secrets and key), and the `gitlab-status-fixture` on `127.0.0.1:43933`. `rust-anything app lift . --json` replays **138/138 cases, 0.0% fallback** (`rust/app-cases/replay-report.md`); the former blockers — the comparison wiring in `main.rs` and the 5 lab-environment replay failures (`factory-ui`, the three Luna webhook/status cases, `luna-mcp-public-url`) — are cleared. Remaining lift blockers are the ObligationsLedger's: 8 error-path obligations with no recorded case and 6 families the ledger cannot prove complete.

Tree gates at the lift commit: `cargo check --all-targets`, `cargo clippy --locked --all-targets -- -D warnings`, `cargo fmt --check`, and `cargo test --locked` are all clean for `rust/app`. The slice also fixes the three pre-existing `rustfmt` violations `origin/main` carried in `factory-decision-list.rs`, `factory-models-route.rs`, and `factory-work-item-transition.rs`; `rust/factory-turn` still carries main's baseline `fmt` diffs.

## Native cleanup verification (2026-12-12)

The release app replay passed 148 of 148 cases with zero skips and zero fallback. The candidate ran without Node or npm on its search path. The UI case used the shipped static Factory assets. The two controller scripts separately exercised a loopback provider, approval or refusal, persisted messages and restart. The approved tool ran a real Cargo test in the sandbox.

`rust-anything obligations . --check` passed with the existing six attestations. An isolated `app lift` run during cleanup returned `lifted: false` before replay. Findings include repository paths in `launch_root.rs`, subprocesses in the sandbox and test database helpers, and the QuickJS dependency in settings. That scratch copy also lacked tracked fixture files, so its build errors are inconclusive. The standalone app replay does not establish cutover.

## Queued local provider verification (2026-12-12)

The native release passed all 148 recorded app cases without fallback. The controller HTTP oracle matched all 62 cases against the shipped Node application. The app tests passed 481 checks with 36 ignored. Both 15-step direct controller replays passed.

The [queued turn lab](README.md#queued-factory-turn) passed with the recorded tool fixture and with local `qwen4-35b-a3b` inference. The SSE client disconnected at the approval prompt and recovered the same outstanding call on reconnect. The run ended after one approved sandboxed test and a persisted assistant response. An unavailable provider produced five closed failed attempts and a failed decision. This verifies local delivery through a final model response. Automatic phase reporting and source checkout provisioning remain outside this run.

## Pinned checkouts and working phases (2026-12-12)

The release replay passed all 148 cases with zero skips and zero fallback. The request gate matched 72 shipped responses both with and without the UI configured. The controller matched 62 cases. The resting-transition replay matched 10 recorded HTTP cases and its storage, feed, restart and shutdown comparisons. Five additional transition-store tests passed against disposable PostgreSQL.

The app passed 484 tests with 36 ignored in the default suite. The turn crate passed 229 tests. The contracts crate passed 374 with one ignored. All three passed locked Clippy with warnings denied and formatting checks.

The [working phase lab](README.md#working-phases-and-repository-checkouts) passed on the release binary with a scripted model and live local `qwen4-35b-a3b`. Both ran Cargo against the pinned mirror, reported Done and preserved the transcript and transition receipt across restart. The scripted handoff and failed-attempt isolation checks passed. The separate build workflow passed with both providers, including five failed follow-up attempts. These labs use fresh synthetic data. The installer copied the release binary and unit into a temporary home without changing an installed service.

The source-language check still exits 1 with 693 findings. Removing the one-off root driver `test_trusted.cjs` invalidates all six existing obligation attestations, so it was retained. The obligations check passes with those existing attestations. No exceptions were added.

## Approved Git publication and native package (2026-12-12)

The release binary passed all 148 recorded HTTP cases with zero skips and zero fallback. The controller discovery comparison matched 62 requests and the request gate matched 72 against the shipped server. The queued dispatch, progression, handoff and failed-outcome labs passed. The progression lab requires the card to reach Done only after an approved report and successful completion.

The [Git lab](README.md#approved-remote-publishing) passed on the release binary with a scripted provider and with live local `qwen4-35b-a3b`. The model requested the exact approved patch, the isolated Cargo test passed and one new branch reached the authenticated disposable HTTP remote. The parent and tree matched the pin and approved diff, and the transcript survived restart. Denied, unverified and conflicting publications each produced zero push requests. Hosted Git credentials and external publication were outside this lab.

The installer was run under a temporary home. The installed service configuration passed systemd verification. With an empty working environment except for explicit settings and no usable PATH, the installed binary served readiness, the Dioxus index and matching asset bytes from its release directory. A separate startup check read a seeded project from a populated test schema. A copy of live Factory data was unavailable.

`rust-anything obligations . --check` passed. The source-language gate still fails with 681 findings, down from 693. Of these, 473 are under `scarlett-settings`, including the patched QuickJS dependency and embedded modules used by plugin execution. No exceptions or waivers were added.

The locked default suites passed 487 app tests with 36 ignored, 229 turn tests, 34 stream tests and 33 sandbox tests. All four crates passed all-target Clippy with warnings denied and formatting checks. Both direct controller slices passed. The six bounded Velvet service scenarios matched the reference for merge, merge-default, merge-active, merge-group-active, feeder and feeder-default. Those scenarios exercise the loops against fixtures. They do not establish unattended live production compatibility.

The [native-only browser smoke](ui-native-only-gaps.md) passed on the installed package. Full Chromium acceptance also passed with zero fallback calls, including live card updates, persisted stage history, board deletion, session filters, transcript pagination, Preferences theme persistence, models and factory details. All 16 web tests passed. The browser harness compiled its binary targets and has no unit tests. Both crates passed locked all-target Clippy with warnings denied and formatting checks.

## Native runtime isolation and controller fixtures (2026-12-13)

The release matched all 148 recorded requests with zero skips and zero fallback. The shipped server comparisons matched all 62 controller discovery cases and all 72 request-gate cases. The production dependency tree uses one reqwest version (0.13.5) via Rig and contains neither QuickJS nor the plugin compiler. The native settings core passed 18 tests. All 28 remaining plugin and compatibility tests passed in the standalone settings package. The workspace and sandbox checks include the moved sandbox specification and all six standalone repository checks.

The native release passed the queued dispatch lab and the live local Qwen progression scenario from Intake to Done, including an approved sandboxed Cargo check, report, restart and duplicate transition. It also passed the authenticated disposable Git publish scenario with Qwen and the scripted provider. The scripted denial, conflicting branch and unverified publication checks passed. These runs used a loopback Git HTTP server with synthetic credentials.

In the in-app browser, a fresh Rust server with Dioxus assets and an unavailable executable search path completed onboarding and created a new Work card. Editing the description advanced revision 1 to 2. Moving Intake to Done advanced it to 3. Reloading showed the edited description, revision 3 and both stage history entries.

The obligations check passed with six existing attestations. The source-language check still found 681 offenders. No exemptions were added. The first isolated lift after the packaging fix had 16 blockers including a removed outbound HTTP dependency, plugin interpreter and vendor checks, process launch checks and missing disposable test settings. Running the workflow tests separately requires their own PostgreSQL database and guards. The HTTP reset checks the recorded port 55451 exactly.

## Isolated lift and populated startup on 2026-12-13

The isolated index snapshot of `182401e17` plus the replay database command cleanup returned `lifted: true` with an empty blocker list. All 148 cases passed with zero skips and zero fallback. The cleanup passes the output future to the timeout helper and keeps subprocess construction at each launch site. No waiver was added. This measurement precedes the later browser and board fixes.

A subsequent startup check used a private populated database copy containing three projects and 193 threads. The native release booted twice and served health, readiness, the HTML entry point and WASM. It shut down on SIGTERM. The original service and its database were left in place.

## Release checks on 2026-12-13

The release with the work-item and board changes passed 148 of 148 recorded HTTP cases with zero skips and zero fallback calls. Those HTTP cases use the shipped UI distribution for the shell comparison. A separate release Dioxus build passed the Chromium scenario with zero fallback calls. The Rust app passed 482 default tests with 38 ignored. Fifteen opt-in work-item tests passed separately against disposable PostgreSQL. Clippy with warnings denied and the formatting check passed.

The release repeated the live Qwen workflow through Done and authenticated Git publication, including restart, against the disposable loopback services. This does not verify a hosted Git provider. The [interactive checks](ui-native-only-gaps.md) cover draft conflicts, board changes and narrow screens.

After removing two unused MCP capture drivers, the language check reported 679 offenders in 4,584 files. The obligations check passed with the six existing attestations. Removing both remaining root capture programs in an isolated experiment invalidated all six. The repository retains those programs and the existing attestations.

All five focused comparisons passed on the release. Work-item creation included eight rejection cases, ordinary Work filing and custom-board filing. PATCH covered first board assignment, source metadata, cursor behavior and a transaction rollback. Board replacement matched 12 recorded cases and the additional Work metadata comparison. The session replay matched 42 cases without fallback, plus snapshot bytes, ETags and both source-control configurations. Resting transitions included the custom terminal stage. This was a focused selection from the 167 scripts in the replay harness.

Some runs initially hit the recorder's 30-second wait for the original to start. The harness now allows 120 seconds for the affected recorders and uses the shared readiness helper for board and PATCH server startup. All request and persistence assertions remain in place.

The final isolated `rust-anything app lift . --json` exited 0 with `lifted: true`, no blockers, 148 of 148 matches, no skips and no fallback. Its index tree `941251882327588ce33805686b04fbebab926000` differed from `991f532ea` only in README, MAP and this report. The executable sources, fixtures, scripts and build configuration matched. The obligations check also passed on main. These checks do not certify the unrecorded routes or the production service loops.

## Populated worker checks on 2026-12-13

A private copy of the three-project Factory database ran in a loopback-only namespace. Both configured merge projects returned HTTP 200 for work items. The Rust merger completed `merge --once` with exit 0. The test had no external remote and did not merge a real change.

The model catalog returned HTTP 503 with copied credentials and an unrelated synthetic encryption key, even though readiness returned 200. Replacing only the two credential payloads in the copy with fixture data and migrating under the synthetic key restored HTTP 200. The feeder reached Beads and correctly failed when an existing card referenced a missing ticket.

A separate scratch repository with no Git remote used the real `bd` executable and a private Dolt store. It held 24 synthetic in-progress tickets matching card references. The ready queue was empty. Two consecutive `feed --once` passes exited 0. This covers reconciliation with existing cards. Fresh-ticket dispatch, external synchronization and continuous service operation remain unverified here.

## Native release checks on 2026-12-13

On `main` through `236993344`, locked tests, formatting checks and all-target Clippy with warnings denied passed for the Rust app, both worker crates, the Dioxus UI and the Chromium runner. The app passed 483 tests with 38 ignored. The workers passed 30 tests and the UI passed 17. The release also passed all 148 HTTP cases with no skips or fallback. The [Chromium report](ui-native-only-gaps.md) covers the separately built Rust UI, including recovery from a broken board. The Dioxus CLI reported a 0.7.12 versus 0.7.10 version mismatch during the successful release build.

The [board read replay](replay-board-reads.sh) matched 31 original responses. [Board phases](replay-board-phases.sh) matched 118 cases. Work-item creation, legacy transitions and resting transitions also passed their focused comparisons. The resting and phase recorders needed longer for the original to start under load. These results cover selected scripts in the 167-script harness.

In a network-isolated lab with a private database copy and a scratch Beads repository, the feeder claimed a synthetic ticket. Two passes left one Planning card. A separate 306-second run used the rebuilt worker binaries from `89a414aa9` and a native server built before the missing-target repair. Separate loopback proxies recorded 50 successful feeder requests across three passes and four successful merger requests across two passes. The card remained unique. Both workers stopped on TERM with nonzero waits. The server exited 0. This exercise covered the polling loops. It did not synchronize a live Beads repository or perform a hosted merge.

A temporary read-only test fetched `octocat/Hello-World` over HTTPS at `7fd1a60b01f91b314f59955a4e4d4e80d8edf11d`. The test checked README contents, denied the Cargo tool and confirmed removal of the checkout. The fixture returned 404 on the post-denial model turn. No repository code ran. Live local Qwen separately completed the Beads lifecycle and authenticated publication to a disposable Git HTTP server. Revocation during remote lookup, explicit denial, an unverified tree and a branch conflict all prevented publication. Hosted Git publication remains unverified.

The source-language check failed with 666 findings in 4,574 scanned files, including 473 paths under `rust/scarlett-settings`. Thirteen one-time JavaScript drivers were removed while retaining the recorded cases. The obligations check passed with all six existing attestations. The production service still uses Node. An isolated lift and the comparisons above do not cover every production branch.

The final isolated `rust-anything app lift . --json` exited 0 on tree `863c657f6b75cc2283e6f80b0366a69125c4b647`. It reported `lifted: true`, no blockers, 148 matches, no skips and no fallback. The only changes from the measured tree to `84cf4068a` were evidence notes and a simpler fixture in the board replay. That replay passed again with all 31 cases and the exact missing-target messages. The installer ran twice with a temporary HOME, preserving the environment file and serving the release UI with no executable search path.

## GitLab, repository membership and release verification on 2026-12-13

The isolated `rust-anything app lift . --json` on tree `2f38cf95defbf091ccab2f9712198585b0cda32f` exited 0 with no blockers. All 148 recorded HTTP cases matched with zero skips and fallback. This tree includes the UI and 18 board and memory driver deletions. Subsequent changes affect documentation and the subscription replay's startup allowance. The locked app suite passed 484 tests with 38 ignored. All 17 web tests passed. Formatting and all-target Clippy with warnings denied passed for the app, web and browser runner.

The installed release booted twice from the same private restore of a read-only local database dump, with dispatch disabled, no executable search path and isolated networking. It served health, readiness and the projects API, preserved all three project and 45 work-item IDs, and shut down cleanly on SIGTERM both times. The unit probe also retried connection refusal and a temporary database 503. Unit verification and temporary installs did not switch the running service.

Chromium exercised the full card and board scenario, stale repository membership rejection and retry, persistence across reload, narrow layout, theme, personal and Factory model packs and custom provider settings. One provider run timed out waiting for the Wasm resource. Two subsequent runs passed with eight fixture requests each. The successful runs logged no fallback. A live local Qwen turn fetched, patched, tested and published to an authenticated disposable Git HTTP remote and survived restart. The separate scripted branch race preserved a competing commit with no receive-pack POST.

All eight GitLab profiles passed with the native Rust Anything executable. They covered unregistered routes, warm and cold identities, 12 status cases, seven project scenarios, nine issue reads, six merge-request reads and three subscription recordings. The latter three suites also compared database-error responses. Project pagination returned 101 distinct projects after two authenticated requests, with a first page larger than 64 KiB. The Node-based recorder launcher failed on the intentionally restricted PATH. The subscription database-error probe also timed out during startup with its original 15-second allowance. It passed on a fresh recording with the same 60-second allowance as the issue probe and unchanged status and byte comparisons. This was a selected replay run, not the entire 167-script suite.

The source-language check still rejects 646 of 4,554 scanned files, including 473 under `rust/scarlett-settings`. The original service, active verification drivers and vendored sources remain. The obligations check passed with six existing attestations. No waivers were added. Supported GitLab events that require webhook ingestion can still return 501. The live deployment and hosted Git publishing remain unverified.

## Browser approvals, session ownership and pull requests on 2026-12-13

The isolated `rust-anything app lift . --json` exited 0 on tree `ee87b007d37fd1f83b1af0b50dde1a120671eb6c`. It reported `lifted: true`, no blockers and 148/148 HTTP cases with zero skips and zero fallback. The separate release replay matched the same 148 cases. The checked code matches `8c5eace4d` with only ledger text changed. The app suite passed 490 tests with 38 ignored, and the web suite passed 17. Locked Clippy and formatting passed for the touched crates.

Three targeted session profiles passed independently. They covered 53 creation requests, 44 row requests, and mutations including transfers and thread moves. The row replay retained exact response comparisons after correcting seven field-order mismatches. The 167-script join was not run in full. See [the migration and restore notes](../MAP.md#session-migration-and-restart-on-2026-12-13) for the separate database checks.

Chromium drove the release client through creation, conflicting edits, navigation, live updates, filters, history, and settings. Separate runs covered 320, 390 and 768 pixel widths, linked repository changes, custom providers and model packs. With a live loopback Qwen provider, Chromium reviewed read, patch, test and publish arguments. Approval published the tested tree to an isolated authenticated Git remote. Denial left the remote unchanged. Both paths passed the restart checks. Two attempts across repeated runs timed out before the first tool request and passed on retry. The separate Beads scenario passed through terminal movement, restart and duplicate transition handling. Hosted publishing and production rollout remain unverified.

The obligations check passed with six existing attestations. The source-language gate still fails on 623 of 4,532 files, including 473 under `rust/scarlett-settings`. Twenty-three capture scripts were removed since `90f518af4` with their original fixtures retained. No waivers were added. Node remains the installed service.

## Native settings, provider transport and remote Git on 2026-12-13

The isolated `rust-anything app lift . --json` passed on tree `80329aec101f32543425976d98178b9cc6c49fe3` with no blockers and 148 of 148 requests matched. The only subsequent changes were documentation. `rust-anything obligations . --check` passed with the existing six attestations. No waivers were added.

The release at `a7b63de59` passed the 148-case HTTP replay with zero skips and zero fallback. Locked Cargo tests passed for the app (491 passed, 38 ignored), factory-turn (229 passed) and web (18 passed). The browser harness has no unit tests. All four crates passed locked all-target Clippy with warnings denied and formatting checks.

Chromium drove the release UI on desktop and at 320, 390 and 768 pixels wide. It covered onboarding, live board changes, concurrent edits, history, routing, sessions and settings. Repository edits were checked against persisted values before reloading, including a confirmed command clear. The original and Rust servers matched 43 GitHub token requests. A separate native run completed 32 pairs of concurrent writes and 32 pairs of concurrent deletes without losing either credential or storing plaintext. The tests used synthetic tokens in private PostgreSQL.

The agent generation and streaming suite matched 181 cases per profile on loopback, default HTTPS endpoints and overridden HTTPS endpoints. Both HTTPS profiles recorded 88 provider requests each. They used a local TLS relay with the current fake provider. An older cached fixture omitted user-agent evidence and produced different stream lengths. Rebuilding it from the current source resolved those failures. The dataset suite matched 115 HTTP cases and 22 provider requests. All three stored-resource comparisons passed.

Local Qwen completed intake through Done with a pinned checkout, locked Cargo check, restart and duplicate transition check. Chromium approved reading, patching, testing and publication to a disposable authenticated HTTPS Git remote. A separate denial sent no push. Branch conflicts, concurrent branch creation, missing verification and revoked approval also prevented publication. These tests do not establish publication to a hosted repository. The planning handoff browser test used the scripted provider.

### Open gates

The 1,231-case method comparison failed with 45 differences and one known UI difference. Of the 45, 13 differed in HTTP status, 19 more differed in the body with matching status, and 13 differed only in headers. Remaining areas include unsupported methods, agents, editor, MCP, tools, project sessions and intake. The comparison started with 82 differences. No dataset cases remained in that list.

The language check still reported 623 offenders among 4,530 files. Of those, 473 are under `rust/scarlett-settings`. The original app remains necessary for comparison runs. Active GitLab deliveries needing downstream actions still require implementation. The production service was left unchanged.

## 2026-12-13 local release and packaging through `2175af345`

The Rust sources and Dioxus client in this release passed `rust-anything app lift . --json` in a disposable checkout. The report had no blockers, 148 of 148 replayed cases, zero skips and zero fallback. The final packaging changes were exercised separately. `rust-anything obligations . --check` exited 0 with six attestations and incomplete enumeration. No waivers were added.

Locked Cargo tests passed for the app (494 passed, 38 ignored), factory-turn (230), web (18) and scarlett-settings (28). The browser driver has no unit tests. All five packages passed formatting and Clippy with warnings denied. Web also passed Wasm checks and Clippy for all targets.

The method comparison matched 1,230 of 1,231 requests. The root document remains different because the native application serves Dioxus. Both servers received the same synthetic GitHub credential. A second Rust run with an empty PATH matched the first after accounting for the expected binary inventory in the agent prompt. The long-lived task stream had to return HTTP 200 and an event-stream content type. The earlier 45 unexpected differences were resolved.

The session title replay matched 16 manual updates and 10 generated-title requests across two personal credential profiles. Chromium exercised lookup retry, cancellation, a blank title, a failed generation followed by manual recovery, successful generation, navigation and ownership. The provider capture includes the actual two-message order. While the model was held, concurrent generators shared one request and a queued rename won. In a separate run an external rename caused a 409 and the generated result was discarded.

The release passed Chromium on desktop and at 320, 390 and 768 pixels wide. The standalone package passed first install, upgrade, rejection of a wrong-mode binary and browser startup without a UI override. An isolated user-service installation ran with the checkout's node_modules hidden and an empty executable search path. After a browser workflow, SIGTERM, PostgreSQL dump and restore and restart, it returned the same project response and retained one project and three board items. Health and readiness passed. The model catalog returned an empty array in this unconfigured profile using the static registry. Both worker binaries passed the bounded service replay. Full worker cadence and production traffic remain unverified.

A live local Qwen run reached Done after intake, planning, pinned checkout and a locked Cargo check. Separate browser runs approved and denied publishing through an authenticated disposable HTTPS Git server and verified the result after restart. These tests did not publish to a hosted customer repository or activate host services.

### Task stream verification on 2026-12-13

The native release matched all 34 HTTP cases and all 40 provider calls in each stream-memory replay, covering loopback, default HTTPS and overridden HTTPS. All three used synthetic providers and fresh databases. The 13 previously different cases now match. The OpenAI Responses cases cover actual task execution and subsequent memory reads. The Anthropic fixtures only exercise the request and JSON reply path. They do not establish streamed Anthropic tool execution.

The locked app suite passed 501 tests with 38 ignored. Clippy and formatting passed. The release matched all 148 application replays without fallback. A separate live Qwen and Chromium run approved the read, patch, locked test and publish steps against a disposable authenticated HTTPS Git remote and verified the published state after restart.

### Native verification through `357a12a0a` on 2026-12-13

The isolated lift of the server at `7e320b5e8` passed all 148 cases with zero skips, blockers or fallback. Later changes removed two observation generators, strengthened an ID comparison and fixed the browser's conflict reload. The browser fix was verified separately. Obligations exited 0 with the six existing attestations and incomplete enumeration. No waivers were added. Only selected scripts in the larger replay suite ran.

The regular agent comparison matched 181 HTTP cases and 88 provider calls on loopback. Stream-memory matched 41 cases and 44 calls per configuration on loopback, default HTTPS and custom HTTPS. These comparisons used synthetic providers. They cover streamed Anthropic task writes and continuation, 102 unobserved messages beyond a timestamp boundary, cached token estimates and literal provider ID retention on readback.

Locked suites passed for app (502 passed, 38 ignored), web (18), factory-turn (230), scarlett-memory (81), scarlett-embed (20 passed, 1 ignored), scarlett-pg (58 passed, 104 ignored) and scarlett-om (115). Formatting and Clippy with warnings denied passed, including Wasm Clippy for web. Chromium exercised the browser driver on desktop and at 320×640, 390×844 and 768×1024 with zero fallback. Tests included a blocked save, a stale revision, a failed reload followed by a successful retry, and reordering while editing.

The installed release served the browser with Node unavailable and passed readiness, model catalog, SIGTERM and restart after a PostgreSQL dump and restore of one disposable project with three cards. Both Velvet workers passed bounded checks, including interruption and restart scenarios. Full service cadence was not tested. A separate temporary home verified switching files and unit definitions back to a prior release. No host services were activated.

Live local Qwen completed a pinned checkout and progressed a card to Done. Browser runs exercised both approval and denial of publication against an authenticated disposable HTTPS Git remote, including verification after restart. Hosted repository publication and existing production data remain unverified.

### Native streams, browser decisions and Cargo through `b56f086f9` on 2026-12-13

The isolated lift ran the runtime code from `124343bd9` and passed all 148 cases with no skips, blockers or fallback. Later changes added a sandbox regression fixture, stopped replay waits on terminal events and validated the configured Cargo path. These were checked separately. Obligations exited 0 with six existing attestations and incomplete enumeration. No waivers were added.

The regular agent replay matched 181 HTTP cases and 88 provider requests on loopback. The release stream-memory replay matched 59 HTTP cases and 55 provider requests per configuration on loopback, default HTTPS and custom HTTPS. Synthetic providers exercised temporal reminders, legacy metadata, mixed Anthropic text and task calls in both orders, and reuse of the latest user or assistant ID. PostgreSQL readback preserved the prior text. A separate database test verified rollback on conflicting or stale writes.

Locked tests passed for the app (504 passed, 38 ignored), web (18), sandbox (34), scarlett-om (115) and scarlett-settings (28). The scarlett-pg suite passed 58 with 105 ignored. The new ignored PostgreSQL test also passed when selected explicitly. Formatting and Clippy with warnings denied passed on these crates. The browser driver and web Wasm checks passed.

Chromium reproduced a stale approval receipt before the fix. A new pending approval now clears it. The dependency-bearing publication lab also exposed host rustdoc 1.100.1 trying to read Rust 1.97.1 artifacts. Using the staged rustdoc fixed the failed documentation test. With a vendored registry crate, live local Qwen completed intake through Done. Separate browser runs fetched the pinned commit, applied a patch, ran locked tests and checked both publication outcomes after restart. The authenticated disposable HTTPS remote received exactly one push on approval and none on denial. Scripted tests also covered an existing branch, branch creation during publication, revocation, missing verification and failed-outcome isolation.

### Repository setup, remote publication and restart through `ce82a50d7` on 2026-12-13

The isolated lift of the runtime from `68f5b6dc1` passed all 148 cases with zero skips, blockers or fallback. Removing two offline generators after reproducing their fixtures left the six existing attestations unchanged. The obligations check passed.

GitHub token mode matched eight original HTTP responses and the normalized database changes over isolated HTTPS. Both implementations rejected a mismatched repository ID and a read-only repository and returned the same 500 response on an upstream failure. A separate GitHub App fixture exercised token exchange, installation identity, 403 retention and 404 removal. These tests used synthetic accounts. All 61 existing project source-control comparisons passed. Chromium exercised account and repository selection, network failure and retry, stale rows, read-only rejection, successful linking, reload and a 320px layout. The full onboarding and board scenario recorded zero fallback calls.

Qwen read pinned GitHub revision `e3e2ecdef`, checked a nested Cargo package, and moved a card to Done. Chromium and live Qwen exercised publication and denial on authenticated disposable HTTPS Git. The hosted publication used a scripted model and the approved account. The Rust release fetched `880d61f2a`, applied a README change, ran locked tests in `rust/scarlett-health-rs`, and pushed new branch `codex/native-service-setup-880d61f2`. The exact parent, approved tree, changed path and restart transcript were checked before fast-forwarding main to `efee411d5`.

Locked suites passed for app (505 passed, 38 ignored), web (20), turn (231), sandbox (35), browser-parity and scarlett-harness. Formatting and all-target Clippy with warnings denied passed for each. Both Velvet worker service comparisons passed bounded startup, restart and shutdown checks in isolation.

A read-only snapshot of the existing local Factory public schema was restored into temporary PostgreSQL with external networking disabled. Two native boots passed readiness, health, UI and exact project ID checks. Both SIGTERM exits returned zero. Counts stayed at three projects, 45 board items and 7,186 messages. The source database was never used as the native server’s target.

### Installed release checks on 2026-12-13

With cached Cargo dependencies and Dioxus tools, the installer built offline without Node, npm, the root package manifest, installed Scarlett or root vendor packages. The first test hid the package manifest behind an unreadable file. Dioxus silently substituted an unbundled loader and Chromium showed a blank page. Repeating that installation now fails before switching releases. With the manifest absent, a fresh build succeeded. Only 3.2 MB of current assets shipped from a 107 MB output directory. Two standalone packages matched the service UI byte for byte.

All three unit definitions passed systemd verification. The temporary install passed the restored-data restart checks and bounded comparisons for both workers. Chromium passed onboarding, live board changes, credentials, settings and repository linking with zero recorded fallback calls in the broad UI run. Separate live Qwen runs exercised approval and denial of publication to disposable authenticated HTTPS Git, including a restart after each decision. No host units were activated.

### GitLab and installed release through `655f94a1f` on 2026-12-13

The isolated lift passed 148 of 148 with zero skips, blockers or calls to the original. The app passed 507 tests with 38 ignored, factory-gitlab passed 38 and web passed 21. Formatting, locked all-target Clippy with warnings denied, WebAssembly checks and WebAssembly Clippy passed. Obligations passed with the six existing attestations. The lift covers only its recorded cases.

Nine GitLab repository link attempts matched the original HTTP responses, provider request paths and stored repository rows. Repeating a successful link returned the same link and repository IDs. A separate foreign-host intake case reproduced an unwanted request on the old Rust implementation. The corrected release returned the captured error with zero upstream requests. The 61 project source-control cases and eight GitHub discovery and linking requests also matched during the linking change.

The 43 intake-read comparisons passed before and after replacing the Python stand-in and JavaScript driver. The regenerated original fixture retained SHA-256 `ff74cf14850eb665fd82afd95d179223ac9595e2fe990eb5920b61a7566885f6`. The comparison also checked the exact provider reads and unchanged database snapshots.

The offline install booted with an isolated copy of existing Factory data. Switching to the previous Rust release and back preserved project IDs and the three row counts on the same restored database. All three shutdowns exited successfully. The installed binary fetched GitHub revision `655f94a1f`, completed the live Qwen planning and Cargo check workflow and retained the terminal move after restart and duplicate delivery. Chromium passed the broad UI scenario with zero fallback calls and separately verified both publication decisions with Qwen on disposable authenticated HTTPS Git.

### Webhooks, memory and provider recovery through `efe5f6d2d` on 2026-12-13

The isolated lift of tree `a5d3e3f7be18489bd4e16fcd9a9c8a573cffb1f3` passed all 148 recorded cases with no skips, blockers or fallbacks. Subsequent changes through `efe5f6d2d` affected the test harness, test inputs and documentation only. Obligations passed with the six existing attestations. The lift still uses the original UI fixture for comparison.

With the network disabled, Node and npm masked, original source and packages absent and cached Rust dependencies available, the installer built the service, Dioxus bundle and both workers. The locked release app tests passed 510 with 38 ignored in that environment. The installed service (`61e467e2c697` SHA-256 prefix), previous service (`0e3f1d3c6806`) and installed service again each passed readiness, health, UI, project ID and graceful shutdown checks on one isolated restore. All three preserved 3 projects, 45 board items and 7,186 messages. Both installed worker loops passed bounded startup, restart and termination comparisons. The two-second observation window does not establish the full polling cadence.

The release matched 52 webhook requests and their settled database effects, including selected GitLab issues and merge requests, duplicate deliveries and trusted manual review proposals. The credentialed comparison used a matching host. In a separate mixed-host probe, the original applied membership from a different host. Rust deliberately leaves that actor untrusted. Processor fixtures cover closure and reopening, but delivery of the resulting session signals is still incomplete.

Locked tests passed for the app (510 passed, 38 ignored), factory-gitlab (42), factory-turn (231) and scarlett-pg (58 passed, 105 ignored). Seven separately selected PostgreSQL tests passed, including overlapping transactions and duplicate-ID rejection without a thread timestamp change. The touched packages passed formatting and strict all-target Clippy. The filtered join run passed seven intake and transition invocations. It did not run the full replay inventory.

The paired release comparisons passed all 73 auth and channel cases, including preflight from local and foreign origins, and 20 generated-title cases with and without personal OpenAI and Anthropic API keys. A direct Anthropic title POST made one request on each side. The recorder issued two identical original requests. The comparison checked request bodies, synthetic credentials, Anthropic version, user agents and the persisted thread and sidebar titles. A wrong key or wrong version returned 400 in separate fixture checks.

The Rust OAuth device service reproduced both 38-line poll transcripts and both 23-request normalized provider logs byte for byte. The release also passed the OAuth start, completion and deletion checks and the 39 raw HTTP cases. Chromium on the current release bundle completed 71 requests with no failures or fallbacks. A separate ten-request custom provider scenario recovered a saved failure, rechecked with the retained credential and survived reload. It passed on desktop and at narrow widths without fallbacks.

### Remaining failures

- The source-language check exited 1 with 589 flagged files among 4,517 scanned. Of these, 464 are in `rust/scarlett-settings`, including 238 vendored files. The original installation remains in use for comparison.
- In a disposable copy, deleting both root capture scripts and their eight bindings invalidated all six existing attestations. The scripts and bindings remain in place.
- GitLab session signal delivery, existing-card updates, attached or authored merge requests, custom routing and automatic review starts remain incomplete. The title replay covers personal OpenAI and Anthropic API keys only. GitHub App OAuth setup, automatic backlog ingestion and full production cutover remain open. The host deployment is unchanged.

### GitLab session delivery and interrupted streams on 2026-12-13

The isolated lift of tree `4937d4ded15440a95a3a85f73c060d9297fdfc6d` passed 148/148 recorded cases, with no skips, blockers or fallbacks. The release includes the notification worker in `6fee1916b`. Changes through `6b743b9fa` after that tree affect only a controller test, replay harness, archived patch and documentation. The obligations check still passes with six pre-existing attestations. No new exceptions were added.

- The app passed 511 tests with 38 ignored. The turn crate passed 233, stream 34, GitLab 44 and PostgreSQL 72 including the selected disposable database cases. Formatting and locked all-target clippy with warnings denied passed for these crates.
- The 57 paired webhook comparisons include close, duplicate suppression, reopen and merge. Two low-priority edits coalesced into a single pending receipt and a quiet summary. Both implementations removed the internal schedule after the summary. A separate release probe restored a stale owner and observed one signal. A seeded fourth failure reached five with no signal or response.
- A scripted loopback OpenAI provider reproduced the close signal and stored reply with 41 pending tokens. The native wake is limited to text using personal OpenAI API keys. The original's complete tool context, other wake providers, mixed-source batches, active-turn handoff and durable recovery after a provider-response write failure remain open.
- Generated titles matched all 20 OpenAI and Anthropic cases and session model requests matched all 13 cases. The memory comparison matched 59 HTTP exchanges and 55 provider requests. In the disconnect check Rust closed the provider and held the seed at two messages and 34 pending tokens. The original continued the abandoned turn. The completed control left four messages in Rust and six in the original.
- Chromium failed to start an old December 8 cached Wasm bundle. A fresh release from `scripts/build-web.sh` passed all 71 browser requests with zero fallbacks. The separate custom endpoint browser flow passed ten provider requests, including failure recovery and secret preservation.
- The source-language check still fails on 588 of 4,521 files. The standalone settings package accounts for 464 including 238 vendor files. Deleting all three root capture drivers and their obsolete bindings in a disposable copy invalidated the six attestations. The original installation is still required for comparisons. Remaining intake and production gaps from the preceding report still apply. The host native service is inactive and the installer environment file is absent.
