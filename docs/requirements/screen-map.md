# UI ledger rows to screens

Ledger rows are route declarations. Screens follow the counting rule of the UI design: one distinct page component at a non-redirect route; layouts, redirects and drawers do not count. Every difference below is named. Counts describe the screen inventory, not shipping or verification status.

## Run operations (57 ledger rows, 56 screen targets)

| Rows | Count | Reason |
|---|---|---|
| Install rows (`install#index`, `install:*`) | 2 | Both render `InstallApp`; the wizard has 9 steps counted as 9 screens (welcome, llm, server, object-store, sandbox, github, github/done, review, finishing), so +7 |
| Normal rows | 55 | Basis for 47 screens |
| `#index` | -1 | Redirect (`RedirectHome`) |
| `chats`, `insights`, `profile`, `settings`, `runs/:id` | -5 | Parent shells with children; the page is the index or child route |
| `automation/:id` | -1 | Alias of `automations/:id`, same `AutomationDetail` |
| `runs/:id/stages/:stageId` | -1 | Same `RunStages` component as `runs/:id/stages` |
| Normal screens | 47 | 55 - 8 |
| Install screens | 9 | 2 rows, +7 steps |
| Total | 56 | 47 + 9 |

`insights#index`, `profile#index`, `runs/:id#index` and `settings#index` are index routes with their own page components and count as screens.

## Run operations alternate entry points (10 rows, 10 screen targets)

| Difference | Reason |
|---|---|
| `#/start/:id` hash route | -1: same start page as `page:start` |
| Sign-in page | +1: Sign-in is a separate screen with no route row |

## Agent workspace (101 rows, 69 screen targets)

| Rows | Count | Reason |
|---|---|---|
| `/agent-builder` root, `agents` (x2), `skills` (x2), `infrastructure`, `favorite`, `library` | -8 | Layout routes without a page of their own |
| `/cms/agents/create`, `/cms/agents/:agentId/edit` | -2 | Layout wrappers; their pages are the shared `agentCmsChildRoutes` |
| `/agents/:agentId`, `/workflows/:workflowId` | -2 | Layout routes with children |
| Agent-builder `index` (root), `agents/:id`, `skills/:id` | -3 | Redirects |
| `/traces/:traceId`, `/observability`, `/workspaces/:id/skills/:name` | -3 | Redirect loaders |
| Agent `index`, `chat`, `chat/:threadId`, `threads`, `overview`, `settings`, `channels` | -7 | Redirect loaders |
| Workflow `index` | -1 | Redirect to `graph` |
| Studio root `index` | -1 | `StudioIndexRedirect` |
| Dataset `items/:itemId`, experiment `items/:itemId` | -2 | Drawers; the route only carries params |
| `/agents/:agentId/session/:threadId` | -1 | Same `AgentSession` as `/agents/:agentId/session` |
| `/workspaces/:workspaceId` | -1 | Same `Workspace` as `/workspaces` |
| Workflow `graph/:runId` | -1 | Same `Workflow` as `graph` |
| Total removed | -32 | 101 - 32 = 69 |

The nine shared rows (`index`, `instruction-blocks`, `tools`, `agents`, `scorers`, `workflows`, `skills`, `memory`, `variables`) are mounted under both the create and edit wrappers; each is one screen.
