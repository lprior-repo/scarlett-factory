# Scarlett Factory route/proxy audit

Audited Scarlett's installed `@mastra/factory` and deployer packages and the Rust HTTP router at upstream `main` `54a5977942557c93a243717f523bbbaf1cbd42ac`.

## Route registration

The first inventory's zero-route conclusion was incorrect: `src/mastra/index.ts` constructs `MastraFactory` and calls `factory.prepare()` (`src/mastra/index.ts:130-154`), which assembles `server.apiRoutes`. The route assembly is in `node_modules/@mastra/factory/dist/routes/surface.js:461-704`, and `factory.js:1432-1610` installs the custom routes alongside integration routes.

The installed package has 66 method/path contracts in `node_modules/@mastra/factory/dist/routes/contracts.js:1114-1706`; it also assembles route families from `routes/config.js`, `oauth.js`, `telemetry.js`, `fs.js`, `skills.js`, `projects.js`, `boards.js`, `work-items.js`, `intake-routes.js`, `knowledge.js`, `voice.js`, `sandbox-envs.js`, `feed-events.js`, and integration `routes.js`. The router contains native registrations for the contracted paths in `rust/parity/factory-router.rs:680-1161`, plus the board subrouter in `rust/parity/factory-board-routes.rs:15-22`. A route registration alone is not a native parity result: the handler may proxy by method, host/origin, storage state, feature flag, malformed input, or a legacy/live-service branch.

Deployer-owned routes are separate from Factory `apiRoutes`: `/health` is registered at `node_modules/@mastra/deployer/node_modules/@mastra/server/dist/index.js:5152-5156`; the deployer also mounts custom routes and Studio/SPA fallback in `dist/server/index.js`. The Factory integrations can register webhooks and OAuth/callback routes from the integration route modules; their route sets depend on configured integrations. These are not Scarlett-authored `src` handlers.

## Proxy branch audit status

`rust/parity/factory-router.rs:1161` has an original-service fallback. Across tracked `rust/parity/factory-*.rs`, there are 264 textual `original::proxy` / `Original::Disabled` references in 45 files; each call site must be classified by its surrounding branch before calling it a parity gap. This includes many explicitly peer-owned route families and branches whose operation requires external provider/controller state. The proxy count is not a unique route count.

| Family / route source | Native registration | Remaining proxy behavior |
|---|---|---|
| `/web/factory/projects/:id/boards` and `/boards/:boardKey` (GET/POST/PATCH/DELETE), `/reset` (POST), `/phases` (GET), `contracts.js:1230-1358` | `factory_board_routes::router`, `factory-board-routes.rs:15-22` | `factory-board-routes.rs` delegates unsupported method/host, non-native board states, invalid/fallback mutations, and read delegate/errors; `factory-board-create.rs`, `factory-board-replace.rs`, and `factory-board-delete.rs` contain body/storage/live-state fallback branches. |
| `/web/factory/projects/:id/attention/...` list, read-all, read/archive/restore actions, `contracts.js:1625-1672` | `factory-router.rs:901-912` | List/bulk/action handlers proxy for unsupported method/host/runtime state and selected path/storage misses; see `factory-attention-list.rs`, `factory-attention-bulk.rs`, and `factory-attention-receipts.rs`. |
| `/web/config/*` and status/voice | `factory-router.rs:776-794` | Native handling is route/method-specific; models, provider/catalog, model preference, and status handlers contain additional delegation branches in `factory-models-route.rs`, `factory-model-preferences.rs`, `factory-catalog-routes.rs`, and `factory-status-voice.rs`. Config versions calls `auth.ensureUser` before package reporting (`node_modules/@mastra/factory/dist/routes/config.js:818-829`); GitHub status authenticates and lists installations (`node_modules/@mastra/factory/dist/integrations/github/routes.js:220-261`); voice settings resolves auth/context before persistence (`node_modules/@mastra/factory/dist/routes/voice.js:136-148`, `node_modules/@mastra/factory/dist/routes/provider-credentials.js:104-120`). `LocalFactoryAuth` requires loopback host and origin (`node_modules/@mastra/factory/dist/local-auth.js:19-46`), so auth-bearing requests with an external Origin are rejected; `factory-status-voice.rs:136-197` now returns those native 401 outcomes in `Original::Disabled`, while `Original::Enabled` still proxies to preserve configured auth-provider behavior. Three differential cases were added for these rejections.
| Health | `/health`, `factory-router.rs:734` | GET/OPTIONS handled natively; other methods delegate in `factory-router.rs:18-23`. |

## Exclusions

Do not count or implement peer-owned source-control connection/repository/settings POST, parked approval, session lifecycle/sandbox, telemetry, knowledge graph/events, skills prepare/invoke, GitHub/GitLab webhooks, GitHub PR projection, Jira JQL/ADF, or Linear assignee routes. Integration/OAuth success paths requiring a real external provider are outside the deterministic no-provider setup.

This audit is not complete: the remaining custom route declarations and every proxy call-site condition have not yet been enumerated, and no family batch/oracle has been completed from this audit. Do not treat a generic native route registration as proof that its proxy branches are covered.
