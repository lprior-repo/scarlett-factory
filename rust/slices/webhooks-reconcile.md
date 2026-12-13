# Slices 11/12/16: GitHub + GitLab webhooks and integration reconciliation

- Implementation commit: `2df14921` (reconcile restart fixture); this document records the inventory and gates.
- Worktree: `/home/lewis/src/isoloated/gap-webhooks-reconcile`, branch `gap/webhooks-reconcile` (off local `main` `463a87fb`).
- Owner: rust-3090 (GapWebhooksReconcile).
- Gap: slice 11 (GitHub webhook/API adapter + normalization), slice 12 (GitLab), slice 16 (integration reconciliation, kept-card caches, startup summary, worker recovery). This branch lands the reconciliation worker-recovery fixture (slice 16) and inventories the webhook surface (slices 11/12).

## Change

- `rust/factory-reconcile/tests/reconcile_restart.rs` (new, 3 fixtures): proves the always-on reconciliation worker's recovery contract against the pure `factory-reconcile` port.
  - `two_workers_converge_without_duplicate_mutations`: two `IssueReconcileWorker` instances over one shared lease set and one store, with seeded intake/subscriptions, each open work item is synced exactly once; the second sweep is a no-op (no duplicate `sync_card` writes).
  - `restart_after_shutdown_converges_without_duplicate_mutations`: after a clean `stop()` + drain, a restarted worker re-converges without re-writing already-synced cards.
  - `shutdown_drains_the_sweep_in_flight`: `stop()` during an in-flight sweep keeps `is_running()` true until the sweep finishes, then the drain completes.
  - The fixtures use an `InMemoryStore` that records every `sync_card` write, real `SharedLeases`, seeded intake/policy, a `TestClock`, and a `ReconcilerSweep` wrapping `IssueReconciler::run`.
- No webhook-handler or app-wiring change in this commit; the webhook surface is inventoried below.

## Inventory: webhook surface (slices 11/12)

`rust/parity/factory-webhooks.rs` (included into the app through `factory-router.rs`):

- **GitHub** (`github`): native 10 MB body limit, UTF-8 BOM strip, HMAC-SHA256 signature accept/reject (`parse_github_webhook`), unsupported-event ACK, metadata normalization (`normalize_github_webhook_metadata` / `normalize`), classification, author/sender gate, subscription dispatch, and linked-project ingress recording (`factory_rule_ingress` / `factory_rule_evaluations`). `push` events and deliveries the original owns (non-ingested kinds, board/provenance/mention branches, subscriptions bound to a live thread) are routed to the original.
- **GitLab** (`gitlab`): native token accept/reject (`parse_gitlab_webhook`), metadata normalization, unsupported-event ACK, 401/400 error mapping. Supported events (Issue/Note/Merge Request/Push Hook) are verified natively; their ingress effects are routed to the original (`route_to_ingress`).
- Harnesses: `run-factory-webhooks-http-oracle.sh` (12 accept/reject boundary inputs), `run-factory-webhook-ingress-comparison.sh` over `webhook-ingress-cases.txt` (17 accepted-event cases), `record-webhook-ingress-original.sh`.
- App replay cases: `luna-github-webhook-secret-rejects-invalid-signature` and `luna-gitlab-webhook-secret-rejects-invalid-token` (both 401, part of the 134-case recording).

## Verified evidence

- `cargo +1.97.1 test --offline --locked --manifest-path rust/factory-reconcile/Cargo.toml` — every `factory-reconcile` replay test plus the 3 new restart fixtures pass.
- `cargo +1.97.1 clippy --offline --locked --manifest-path rust/factory-reconcile/Cargo.toml --all-targets -- -D warnings` — clean.
- App replay (134 cases) and the unit gate are recorded in `rust/parity/rust-anything-gate-status.md`.

## Review

- Independent code and test review is a separate step; this role implements only.

## Known boundaries

- GitLab supported-event ingress effects and GitHub `push` / complex-branch effects remain with the original via `route_to_ingress`; only verification, normalization, and the linked-ingest rows are native.
- `factory-reconcile` is a complete pure port but is not yet wired into the app as an always-on worker; this branch proves its recovery contract in isolation.
- Duplicate delivery is prevented by the reconciler's metadata comparison (a synced card is not re-written), which the restart fixtures assert directly.