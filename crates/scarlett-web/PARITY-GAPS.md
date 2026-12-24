# Dioxus Client Parity Gaps

Audit of the Dioxus browser client (`crates/scarlett-web`) against the original Factory SPA bundle
(`node_modules/scarlett/dist/factory/assets`, route table in `index-BBQOjWxj.js`).

## Implemented (no gap)

| Route | Status |
|---|---|
| `/` | Home redirect to first factory |
| `/onboarding` | Create factory |
| `/factories/:id` | Factory home, redirects to first board |
| `/factories/:id/work` | Work board |
| `/factories/:id/boards/:board` | Custom board |
| `/factories/:id/work/intake` | Work intake |
| `/factories/:id/boards/:board/intake` | Board intake |
| `/factories/:id/work/config` | Work board config |
| `/factories/:id/work/config/:phase` | Work phase config |
| `/factories/:id/boards/:board/config` | Board config |
| `/factories/:id/boards/:board/config/:phase` | Board phase config |
| `/factories/:id/new-board` | Create board |
| `/factories/:id/rules` | Decision rules |
| `/factories/:id/activity` | Activity (home, per original) |
| `/factories/:id/metrics` | Metrics (home, per original) |
| `/factories/:id/audit` | Audit (home, per original) |
| `/factories/:id/cards/:workItemId` | Card detail with title, ID, and a metadata editor; browser/API parity not verified by this audit. |
| `/factories/:id/overview` | Overview |
| `/factories/:id/attention` | Attention |
| `/factories/:id/knowledge` | Knowledge |
| `/factories/:id/settings` | Settings index |
| `/factories/:id/settings/:section` | Settings section |
| `/factories/:id/settings/board` | Board settings |
| `/factories/:id/settings/connections/slack` | Slack connection |
| `/factories/:id/settings/skills/:name` | Skill settings |
| `/factories/:id/work/skills` | Work skills |
| `/factories/:id/boards/:board/skills` | Board skills |
| `/factories/:id/work/new-skill` | Work new skill |
| `/factories/:id/boards/:board/new-skill` | Board new skill |
| `/factories/:id/workspaces/:ws/threads/:tid` | Workspace session |
| `/factories/:id/user/threads/:tid` | User session. Chromium verified title lookup retries, editing, cancel, generation, failed generation recovery, reload and owner visibility against seeded local sessions. |
| `/settings/connections` | First-factory connections |
| `/factories/:id/settings/connections` | Covered by `settings/:section` (connections section) |
| `/factories/:id/review` | Redirects to the `review` board if present, else Work (search fallback not carried) |
| `/threads/:tid` | Channel thread |
| `/signin` | Sign-in page; `return_to_route` accepts only safe internal paths (rejects off-origin/absolute) |
| `/settings/:section` (non-factory) | Global settings with factory picker (`GlobalSettings`); redirects to first factory's settings when no picker choice |
| Legacy aliases (`preferences`, `personal-models`, `factory-memory`, `environment`) | Redirect to canonical |

Settings sections: account, preferences, repositories, models, connections, skills, factory-details. All implemented.

## Draft session routes (PROVEN against native server)

Session creation POSTs `/api/agent-controller/code/sessions` with `{resourceId, sessionId, tags, threadId}`,
the original client's `create()` shape (`useFactoryAuth`). This shape is proven against the native front
door by the controller-lifecycle replay (`factory-scarlett-api-agent-controller-lifecycle.rs`): 23 captured
requests — cold_state, create_explicit, idempotent_host, explicit_state, explicit_resource,
switch_exact_thread, resume_by_thread, reuse_resource, mismatched_resource, unauthorized_explicit_resource,
malformed_fields, body/query scope removal, missing_ids, collision_foreign_thread, session_only_new_resource,
existing_own_thread_keeps_tags, empty ids, non_object_tags, unknown_fields, both_scopes, bad_body_and_foreign_resource —
replay the native implementation and match the captured original output. Fixture:
`verification/legacy-rust/parity/factory-controller-lifecycle-original.json`. `resourceId` is the factory project id.

| Route | Client status | Gap |
|---|---|---|
| `/factories/:id/new` | Mints draft id, redirects to `user/new/:draft` | None — proven |
| `/factories/:id/user/new/:draft` | Creates session, opens `user/threads/:draft` | None — proven |
| `/factories/:id/cards/:workItemId/new/:draft` | Creates session; no card tag sent | Card binding not carried (original prefetches the work item via its route loader; association beyond the route is unconfirmed in the minified bundle) |
| `/factories/:id/workspaces/:ws/new/:draft` | Creates session, opens `workspaces/:ws/threads/:draft` | None — proven |

## Gaps not built

None remaining from the original audit list. The previously unbuilt `/signin`, global settings picker
(`/settings/:section`), and card detail (`/factories/:id/cards/:workItemId`) are now implemented (above).

## UI component gaps

| Component | Status |
|---|---|
| Command palette | **Implemented** (`Cmd/Ctrl+K`, arrows, Enter, Esc; factory commands only inside a factory). Unproven in headless Chromium. |
| Empty states | **Implemented** (`ui::EmptyState` for boards, sessions, etc.). |
| Error pages | **Implemented** (`ui::ErrorPage` / `ErrorNotice`). |
| Onboarding variants | **Implemented** (two-step onboarding flow). |
| Theme switching | **Implemented** via `Theme` select in preferences. |
| Session sharing popover | **Implemented** (`ui::SessionSharingPopover` with share URL, wired in `sessions.rs`). |
| Session model picker | Chromium on a registered workspace session verified the effective Deep pack, factory default, explicit gateway model, saved Fast pack, reload, failed save with an unchanged catalog, and retry. The selector checks the controller overview against the current route. A different or missing address requires a reload or retry. |
| Session layout | **Implemented** (session-page-header layout). |

## Implementation plan

Remaining: card-bound draft association (confirm against the original's exact behavior); headless
Chromium acceptance for the command palette and the newly built pages. The web crate is wasm-only
(js-sys/web-sys/wasm-bindgen), so it is gated by `cargo check`/`clippy --target wasm32-unknown-unknown`
plus `fmt --check`; the route-parsing `#[test]`s compile under wasm32 but require a browser to execute.
