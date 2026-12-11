# Dioxus Client Parity Gaps

Audit of the Dioxus browser client (`rust/web`) against the original Factory SPA bundle
(`node_modules/mastra/dist/factory/assets`, route table in `index-BBQOjWxj.js`).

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
| `/factories/:id/user/threads/:tid` | User session |
| `/settings/connections` | First-factory connections |
| `/factories/:id/settings/connections` | Covered by `settings/:section` (connections section) |
| `/factories/:id/review` | Redirects to the `review` board if present, else Work (search fallback not carried) |
| `/threads/:tid` | Channel thread |
| Legacy aliases (`preferences`, `personal-models`, `factory-memory`, `environment`) | Redirect to canonical |

Settings sections: account, preferences, repositories, models, connections, skills, factory-details. All implemented.

## Draft session routes (client built, UNPROVEN against native server)

Session creation POSTs `/api/agent-controller/code/sessions` with `{resourceId, sessionId, tags, threadId}`,
the original client's `create()` shape (`useFactoryAuth`). The native front door proxies that path to the
original. `resourceId` is the factory project id (assumed). Card-bound tags are not sent.

| Route | Client status | Gap |
|---|---|---|
| `/factories/:id/new` | Mints draft id, redirects to `user/new/:draft` | Unproven |
| `/factories/:id/user/new/:draft` | Creates session, opens `user/threads/:draft` | Unproven |
| `/factories/:id/cards/:workItemId/new/:draft` | Same as user draft, no card link | Card binding missing |
| `workspaces/:id` new-session | Not built | Workspace session creation shape not captured |

## Gaps not built

| Route | Notes |
|---|---|
| `/signin` | No client page; original's sign-in and OAuth flow not captured. |
| `/settings/:section` (non-factory) | Global settings without a factory context; original shows a factory picker. |

## UI component gaps

| Component | Status |
|---|---|
| Command palette | **Implemented** (`Cmd/Ctrl+K`, arrows, Enter, Esc; factory commands only inside a factory). Unproven in headless Chromium. |
| Empty states | **Not implemented**. Original has `EmptyState` component for boards, sessions, etc. |
| Error pages | **Not implemented**. Original has dedicated error handling and error page layout. |
| Onboarding variants | **Not implemented**. Original has multi-step onboarding flow. |
| Theme switching | **Implemented** via `Theme` select in preferences. |
| Session sharing popover | **Not implemented**. Original has `SessionSharingPopover`. |
| Session layout | **Partially implemented**. Basic layout exists; original has more polished layout with sidebar. |

## Implementation plan

Remaining: session-shape verification against the native front door; `workspaces/:id/new`; `/signin`;
global settings picker; card-bound drafts; empty states, error pages, onboarding variants, session sharing popover.
