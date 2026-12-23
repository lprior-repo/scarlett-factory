# Fallback-free dispatch readiness

## Scope

This f54-based dispatch slice starts the native dispatcher when native features are enabled, including when no environment provider fallback is configured. Approval polling admits `invokeSkill` decisions only when the project has a persisted default model ID, default model pack, or nonempty model-pack list. Existing consent admission and explicit approval remain required. After activation, the dispatcher validates the active binding and its session, thread, resource, model selection and scoped credentials before opening a run.

An unresolved model selection or missing credential releases only the worker's owned pending-start lease, resets the attempt count, and schedules a five-second retry. Missing, denied, or mismatched sessions settle through the existing retryable `session_unavailable` failure path instead of being deferred forever. Storage failures remain failures. Model and credential recovery can resume the same pending start. A PostgreSQL regression covers a concurrent wrong-owner defer, correct-owner defer, attempt restoration, due-time backoff and reclaim; native replays exercise missing, denied, and mismatched session state with no provider request or open run.

## Native synthetic loopback evidence

These runs use the native app, a disposable PostgreSQL lab in a private network namespace, and a synthetic loopback provider. `SCARLETT_DISPATCH_MODEL_ROUTING=yes` removes `SCARLETT_TURN_PROVIDER_URL`, `SCARLETT_TURN_PROVIDER_KEY`, and `SCARLETT_TURN_MODEL` from the app environment. The selected pack requests `openai/gpt-5-mini`; successful recovery asserts three `/v1/responses` requests with model `gpt-5-mini`.

| Case | Evidence | Result |
| --- | --- | --- |
| Scoped project pack handoff, no env fallback | `/home/lewis/.cache/tmp/port-dispatch-clean-handoff.log` | Passed planning handoff; three exact-model provider requests |
| No selection and no project default | `/home/lewis/.cache/tmp/port-dispatch-clean-no-selection.log` | Pending start remained `pending:0`; no open run/provider request; restored selection recovered |
| Missing organization credential | `/home/lewis/.cache/tmp/port-dispatch-clean-no-credentials.log` | Pending start remained `pending:0`; no open run/provider request; restored credential recovered |
| Missing persisted session and thread | `/home/lewis/.cache/tmp/port-stale-missing-session-final3.log` | After restart cleared the prior in-memory session, pending start settled as `retry:1`; active binding remained, no open run/provider request |
| Private session owned by another user | `/home/lewis/.cache/tmp/port-stale-denied-session.log` | Pending start settled as `retry:1`; private foreign-owner row remained, no open run/provider request |
| Binding thread disagrees with resumed session | `/home/lewis/.cache/tmp/port-stale-mismatched-session.log` | Pending start settled as `retry:1`; no open run/provider request |
| Wrong-owner concurrent defer | `/home/lewis/.cache/tmp/port-dispatch-lease-test.log` | `pending_start_defer_releases_lease_without_consuming_attempt` passed |

Replay labs were `dispatch-turn.pn04rY`, `dispatch-turn.YoaSwk`, and `dispatch-turn.zGiP4Z`. Each used a separately initialized disposable PostgreSQL instance behind `netns-run-target-reaper.sh`. These native synthetic cases establish the intended state transitions and provider routing; no retained original capture demonstrates this fallback-free project-scoped handoff, so original behavioral parity is unproven.

## Verification

On this dispatch-only worktree candidate, the locked app tests passed (32 library, 495 binary, 20 provider-registry tests; 40 binary tests ignored as marked). Strict app Clippy, app formatting, replay script syntax and `git diff --check` passed. The locked `factory-dispatcher` tests, strict Clippy and formatting passed. The locked `scarlett-pg` suite passed against a freshly initialized private PostgreSQL cluster with separate test/workflow databases; strict Clippy and formatting passed. The ignored lease regression was also executed against private PostgreSQL and passed.

The native app binary used for the three loopback runs had SHA-256 `f633577256d0aac93c1052b52df52d176cac5cc9bc363b55ef41c1689a002d25`. Its source included the f54 base and this dispatch-only diff, with no selection-origin marker changes.

## Limitations

- No retained original capture covers project-scoped dispatch with all environment fallback variables absent. These tests are native-only synthetic evidence, not a claim of original parity.
- Legacy interactive controller rows without `factoryModelSelection` retain f54 behavior: the native turn does not infer an explicit selection from `currentModelId`; it uses the environment fallback when configured and otherwise reports model unavailable. The ambiguity for old rows whose stored `currentModelId` equals the old build default remains unresolved. The separate 65eb selection-marker candidate is intentionally not part of this dispatch commit.
- Hosted custom-provider dispatch remains fail-closed. The inherited URL policy checks host strings but does not pin/recheck DNS answers or redirects; this slice does not claim complete SSRF protection.
- Full intake-to-completion release acceptance, worker production operation, and Node-free cutover remain open.
