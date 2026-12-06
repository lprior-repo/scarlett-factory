# Native-only Scarlett UI request gaps

Smoke run at source revision `12bdf33`. Browser HTTP requests observed: **173**; unanswered API requests: **2** (2 status 501); native-only mode disables all original-server proxying. 1 `GET /web/factory/projects/:id/environment/builds` response was 404 `no_builds`, the expected local-provider result, not a gap. Chromium also issued 1 implicit `GET /favicon.ico` requests returning 501; these browser-generated requests are retained in the ledger but excluded from app-route gap ranking.

The companion runner initializes a disposable PostgreSQL database, starts the shipped server only to apply its migrations, stops it, then runs the native binary with proxying disabled and drives the built Dioxus UI in headless Chromium. The whole run is network-isolated.

## Top 15

| # | Request | UI page(s) | Status | Proxied? | Original route source |
|---:|---|---|---|---|---|
| 1 | `GET /auth/me` | settings account | 501 | no (native-only) | node_modules/@mastra/deployer/node_modules/@mastra/server/dist/server/handlers/auth.js:186 |
| 2 | `GET /web/config/providers` | settings models | 501 | no (native-only) | node_modules/@mastra/factory/dist/routes/config.js:831 |

## All failed requests

| # | Request | UI page(s) | Status | Proxied? | Original route source |
|---:|---|---|---|---|---|
| 1 | `GET /auth/me` | settings account | 501 | no (native-only) | node_modules/@mastra/deployer/node_modules/@mastra/server/dist/server/handlers/auth.js:186 |
| 2 | `GET /web/config/providers` | settings models | 501 | no (native-only) | node_modules/@mastra/factory/dist/routes/config.js:831 |

## Expected non-gap response

| Request | UI page(s) | Status | Original route source |
|---|---|---:|---|
| `GET /web/factory/projects/:projectId/environment/builds` | settings repositories | 404 `no_builds` (expected) | node_modules/@mastra/factory/dist/routes/projects.js:223 |


## Complete observed same-origin HTTP request ledger

One row per browser request to the Scarlett origin, including successful API responses and static resources. The native-only profile cannot proxy to the original server; `501` identifies a request refused because no native handler exists.

| # | Method | Path template | UI page | Status | 501 / proxied |
|---:|---|---|---|---:|---|
| 1 | GET | `/` | projects list | 200 | no |
| 2 | GET | `/assets/scarlett-web-dxh9179308620a6ccb3.js` | projects list | 200 | no |
| 3 | GET | `/assets/scarlett-web_bg-dxha989162b9195c856.wasm` | projects list | 200 | no |
| 4 | GET | `/favicon.ico` | projects list | 404 | no |
| 5 | GET | `/web/config/features` | projects list | 200 | no |
| 6 | GET | `/web/factory/projects` | projects list | 200 | no |
| 7 | GET | `/assets/factory-dxhcb09d9e88ebb35f.css` | projects list | 200 | no |
| 8 | POST | `/web/factory/projects` | project create | 201 | no |
| 9 | GET | `/web/factory/projects/:projectId/boards` | project create | 200 | no |
| 10 | GET | `/web/factory/projects/:projectId` | project create | 200 | no |
| 11 | GET | `/web/factory/projects/:projectId/boards` | project create | 200 | no |
| 12 | GET | `/web/factory/projects/:projectId/boards/:boardId` | project create | 200 | no |
| 13 | GET | `/web/factory/projects/:projectId/boards/:boardId/phases` | project create | 200 | no |
| 14 | GET | `/web/factory/projects/:projectId/run-queue` | project create | 200 | no |
| 15 | GET | `/web/factory/projects/:projectId/session-rows` | project create | 200 | no |
| 16 | GET | `/web/factory/projects/:projectId/feed-events` | project create | 200 | no |
| 17 | GET | `/web/factory/projects/:projectId/boards/:boardId/phases` | project create | 200 | no |
| 18 | GET | `/web/factory/projects/:projectId/run-queue` | project create | 200 | no |
| 19 | POST | `/web/factory/projects/:projectId/work-items` | work item detail | 200 | no |
| 20 | GET | `/web/factory/projects/:projectId/boards/:boardId/phases` | work item detail | 200 | no |
| 21 | GET | `/web/factory/projects/:projectId/run-queue` | work item detail | 200 | no |
| 22 | GET | `/web/factory/projects/:projectId/boards/:boardId/phases` | work item detail | 200 | no |
| 23 | GET | `/web/factory/projects/:projectId/boards/:boardId/phases` | work item detail | 200 | no |
| 24 | GET | `/web/factory/projects/:projectId/work-items` | work item detail | 200 | no |
| 25 | GET | `/factories/:projectId/boards/:boardId` | project boards | 200 | no |
| 26 | GET | `/assets/scarlett-web-dxh9179308620a6ccb3.js` | project boards | 200 | no |
| 27 | GET | `/assets/scarlett-web_bg-dxha989162b9195c856.wasm` | project boards | 200 | no |
| 28 | GET | `/web/config/features` | project boards | 200 | no |
| 29 | GET | `/web/factory/projects/:projectId` | project boards | 200 | no |
| 30 | GET | `/web/factory/projects/:projectId/boards` | project boards | 200 | no |
| 31 | GET | `/assets/factory-dxhcb09d9e88ebb35f.css` | project boards | 200 | no |
| 32 | GET | `/web/factory/projects/:projectId/boards/:boardId` | project boards | 200 | no |
| 33 | GET | `/web/factory/projects/:projectId/boards/:boardId/phases` | project boards | 200 | no |
| 34 | GET | `/web/factory/projects/:projectId/run-queue` | project boards | 200 | no |
| 35 | GET | `/web/factory/projects/:projectId/session-rows` | project boards | 200 | no |
| 36 | GET | `/web/factory/projects/:projectId/feed-events` | project boards | 200 | no |
| 37 | GET | `/web/factory/projects/:projectId/boards/:boardId/phases` | project boards | 200 | no |
| 38 | GET | `/web/factory/projects/:projectId/run-queue` | project boards | 200 | no |
| 39 | GET | `/factories/:projectId/work` | work items | 200 | no |
| 40 | GET | `/assets/scarlett-web-dxh9179308620a6ccb3.js` | work items | 200 | no |
| 41 | GET | `/assets/scarlett-web_bg-dxha989162b9195c856.wasm` | work items | 200 | no |
| 42 | GET | `/web/config/features` | work items | 200 | no |
| 43 | GET | `/web/factory/projects/:projectId` | work items | 200 | no |
| 44 | GET | `/web/factory/projects/:projectId/boards` | work items | 200 | no |
| 45 | GET | `/assets/factory-dxhcb09d9e88ebb35f.css` | work items | 200 | no |
| 46 | GET | `/web/factory/projects/:projectId/boards/:boardId` | work items | 200 | no |
| 47 | GET | `/web/factory/projects/:projectId/boards/:boardId/phases` | work items | 200 | no |
| 48 | GET | `/web/factory/projects/:projectId/run-queue` | work items | 200 | no |
| 49 | GET | `/web/factory/projects/:projectId/session-rows` | work items | 200 | no |
| 50 | GET | `/web/factory/projects/:projectId/feed-events` | work items | 200 | no |
| 51 | GET | `/web/factory/projects/:projectId/boards/:boardId/phases` | work items | 200 | no |
| 52 | GET | `/web/factory/projects/:projectId/run-queue` | work items | 200 | no |
| 53 | GET | `/factories/:projectId/work/intake` | intake | 200 | no |
| 54 | GET | `/assets/scarlett-web-dxh9179308620a6ccb3.js` | intake | 200 | no |
| 55 | GET | `/assets/scarlett-web_bg-dxha989162b9195c856.wasm` | intake | 200 | no |
| 56 | GET | `/web/config/features` | intake | 200 | no |
| 57 | GET | `/web/factory/projects/:projectId` | intake | 200 | no |
| 58 | GET | `/web/factory/projects/:projectId/boards` | intake | 200 | no |
| 59 | GET | `/assets/factory-dxhcb09d9e88ebb35f.css` | intake | 200 | no |
| 60 | GET | `/web/factory/projects/:projectId/intake-order` | intake | 200 | no |
| 61 | GET | `/web/factory/projects/:projectId/intake-routes` | intake | 200 | no |
| 62 | GET | `/web/factory/projects/:projectId/session-rows` | intake | 200 | no |
| 63 | GET | `/web/factory/projects/:projectId/intake/skipped` | intake | 200 | no |
| 64 | GET | `/web/factory/projects/:projectId/intake/not-routed` | intake | 200 | no |
| 65 | GET | `/factories/:projectId/new-board` | new board | 200 | no |
| 66 | GET | `/assets/scarlett-web-dxh9179308620a6ccb3.js` | new board | 200 | no |
| 67 | GET | `/assets/scarlett-web_bg-dxha989162b9195c856.wasm` | new board | 200 | no |
| 68 | GET | `/web/config/features` | new board | 200 | no |
| 69 | GET | `/web/factory/projects/:projectId` | new board | 200 | no |
| 70 | GET | `/web/factory/projects/:projectId/boards` | new board | 200 | no |
| 71 | GET | `/assets/factory-dxhcb09d9e88ebb35f.css` | new board | 200 | no |
| 72 | GET | `/web/factory/projects/:projectId/boards/:boardId` | new board | 200 | no |
| 73 | GET | `/web/factory/projects/:projectId/session-rows` | new board | 200 | no |
| 74 | GET | `/factories/:projectId/boards/:boardId/settings` | board settings | 200 | no |
| 75 | GET | `/assets/scarlett-web-dxh9179308620a6ccb3.js` | board settings | 200 | no |
| 76 | GET | `/assets/scarlett-web_bg-dxha989162b9195c856.wasm` | board settings | 200 | no |
| 77 | GET | `/web/config/features` | board settings | 200 | no |
| 78 | GET | `/web/factory/projects/:projectId` | board settings | 200 | no |
| 79 | GET | `/web/factory/projects/:projectId/boards` | board settings | 200 | no |
| 80 | GET | `/assets/factory-dxhcb09d9e88ebb35f.css` | board settings | 200 | no |
| 81 | GET | `/web/factory/projects/:projectId/boards/:boardId` | board settings | 200 | no |
| 82 | GET | `/web/factory/projects/:projectId/session-rows` | board settings | 200 | no |
| 83 | GET | `/factories/:projectId/work` | sessions | 200 | no |
| 84 | GET | `/assets/scarlett-web-dxh9179308620a6ccb3.js` | sessions | 200 | no |
| 85 | GET | `/assets/scarlett-web_bg-dxha989162b9195c856.wasm` | sessions | 200 | no |
| 86 | GET | `/web/config/features` | sessions | 200 | no |
| 87 | GET | `/web/factory/projects/:projectId` | sessions | 200 | no |
| 88 | GET | `/web/factory/projects/:projectId/boards` | sessions | 200 | no |
| 89 | GET | `/assets/factory-dxhcb09d9e88ebb35f.css` | sessions | 200 | no |
| 90 | GET | `/web/factory/projects/:projectId/boards/:boardId` | sessions | 200 | no |
| 91 | GET | `/web/factory/projects/:projectId/boards/:boardId/phases` | sessions | 200 | no |
| 92 | GET | `/web/factory/projects/:projectId/run-queue` | sessions | 200 | no |
| 93 | GET | `/web/factory/projects/:projectId/session-rows` | sessions | 200 | no |
| 94 | GET | `/web/factory/projects/:projectId/feed-events` | sessions | 200 | no |
| 95 | GET | `/web/factory/projects/:projectId/boards/:boardId/phases` | sessions | 200 | no |
| 96 | GET | `/web/factory/projects/:projectId/run-queue` | sessions | 200 | no |
| 97 | GET | `/factories/:projectId/overview` | overview | 200 | no |
| 98 | GET | `/assets/scarlett-web-dxh9179308620a6ccb3.js` | overview | 200 | no |
| 99 | GET | `/assets/scarlett-web_bg-dxha989162b9195c856.wasm` | overview | 200 | no |
| 100 | GET | `/web/config/features` | overview | 200 | no |
| 101 | GET | `/web/factory/projects/:projectId` | overview | 200 | no |
| 102 | GET | `/web/factory/projects/:projectId/boards` | overview | 200 | no |
| 103 | GET | `/assets/factory-dxhcb09d9e88ebb35f.css` | overview | 200 | no |
| 104 | GET | `/web/factory/projects/:projectId/metrics` | overview | 200 | no |
| 105 | GET | `/web/factory/projects/:projectId/health/thresholds` | overview | 200 | no |
| 106 | GET | `/web/factory/projects/:projectId/session-rows` | overview | 200 | no |
| 107 | GET | `/factories/:projectId/attention` | attention | 200 | no |
| 108 | GET | `/assets/scarlett-web-dxh9179308620a6ccb3.js` | attention | 200 | no |
| 109 | GET | `/assets/scarlett-web_bg-dxha989162b9195c856.wasm` | attention | 200 | no |
| 110 | GET | `/web/config/features` | attention | 200 | no |
| 111 | GET | `/web/factory/projects/:projectId` | attention | 200 | no |
| 112 | GET | `/web/factory/projects/:projectId/boards` | attention | 200 | no |
| 113 | GET | `/assets/factory-dxhcb09d9e88ebb35f.css` | attention | 200 | no |
| 114 | GET | `/web/factory/projects/:projectId/session-rows` | attention | 200 | no |
| 115 | GET | `/web/factory/projects/:projectId/attention` | attention | 200 | no |
| 116 | GET | `/web/factory/projects/:projectId/feed-events` | attention | 200 | no |
| 117 | GET | `/web/factory/projects/:projectId/attention` | attention | 200 | no |
| 118 | GET | `/factories/:projectId/knowledge` | knowledge | 200 | no |
| 119 | GET | `/assets/scarlett-web-dxh9179308620a6ccb3.js` | knowledge | 200 | no |
| 120 | GET | `/assets/scarlett-web_bg-dxha989162b9195c856.wasm` | knowledge | 200 | no |
| 121 | GET | `/web/config/features` | knowledge | 200 | no |
| 122 | GET | `/web/factory/projects/:projectId` | knowledge | 200 | no |
| 123 | GET | `/web/factory/projects/:projectId/boards` | knowledge | 200 | no |
| 124 | GET | `/assets/factory-dxhcb09d9e88ebb35f.css` | knowledge | 200 | no |
| 125 | GET | `/web/factory/projects/:projectId/session-rows` | knowledge | 200 | no |
| 126 | GET | `/factories/:projectId/settings/preferences` | settings preferences | 200 | no |
| 127 | GET | `/assets/scarlett-web-dxh9179308620a6ccb3.js` | settings preferences | 200 | no |
| 128 | GET | `/assets/scarlett-web_bg-dxha989162b9195c856.wasm` | settings preferences | 200 | no |
| 129 | GET | `/web/config/features` | settings preferences | 200 | no |
| 130 | GET | `/assets/factory-dxhcb09d9e88ebb35f.css` | settings preferences | 200 | no |
| 131 | GET | `/factories/:projectId/settings/models` | settings models | 200 | no |
| 132 | GET | `/assets/scarlett-web-dxh9179308620a6ccb3.js` | settings models | 200 | no |
| 133 | GET | `/assets/scarlett-web_bg-dxha989162b9195c856.wasm` | settings models | 200 | no |
| 134 | GET | `/web/config/features` | settings models | 200 | no |
| 135 | GET | `/web/factory/projects/:projectId` | settings models | 200 | no |
| 136 | GET | `/web/config/models` | settings models | 200 | no |
| 137 | GET | `/web/config/providers` | settings models | 501 | 501; no proxy |
| 138 | GET | `/assets/factory-dxhcb09d9e88ebb35f.css` | settings models | 200 | no |
| 139 | GET | `/factories/:projectId/settings/providers` | settings providers | 200 | no |
| 140 | GET | `/assets/scarlett-web-dxh9179308620a6ccb3.js` | settings providers | 200 | no |
| 141 | GET | `/assets/scarlett-web_bg-dxha989162b9195c856.wasm` | settings providers | 200 | no |
| 142 | GET | `/web/config/features` | settings providers | 200 | no |
| 143 | GET | `/assets/factory-dxhcb09d9e88ebb35f.css` | settings providers | 200 | no |
| 144 | GET | `/factories/:projectId/settings/repositories` | settings repositories | 200 | no |
| 145 | GET | `/assets/scarlett-web-dxh9179308620a6ccb3.js` | settings repositories | 200 | no |
| 146 | GET | `/assets/scarlett-web_bg-dxha989162b9195c856.wasm` | settings repositories | 200 | no |
| 147 | GET | `/web/config/features` | settings repositories | 200 | no |
| 148 | GET | `/web/factory/projects/:projectId/environment` | settings repositories | 200 | no |
| 149 | GET | `/assets/factory-dxhcb09d9e88ebb35f.css` | settings repositories | 200 | no |
| 150 | GET | `/web/factory/projects/:projectId/sandbox-envs` | settings repositories | 200 | no |
| 151 | GET | `/web/factory/projects/:projectId/environment/builds` | settings repositories | 404 | no |
| 152 | GET | `/factories/:projectId/settings/factory-details` | settings factory details | 200 | no |
| 153 | GET | `/assets/scarlett-web-dxh9179308620a6ccb3.js` | settings factory details | 200 | no |
| 154 | GET | `/assets/scarlett-web_bg-dxha989162b9195c856.wasm` | settings factory details | 200 | no |
| 155 | GET | `/web/config/features` | settings factory details | 200 | no |
| 156 | GET | `/web/factory/projects/:projectId` | settings factory details | 200 | no |
| 157 | GET | `/assets/factory-dxhcb09d9e88ebb35f.css` | settings factory details | 200 | no |
| 158 | GET | `/factories/:projectId/settings/account` | settings account | 200 | no |
| 159 | GET | `/assets/scarlett-web-dxh9179308620a6ccb3.js` | settings account | 200 | no |
| 160 | GET | `/assets/scarlett-web_bg-dxha989162b9195c856.wasm` | settings account | 200 | no |
| 161 | GET | `/web/config/features` | settings account | 200 | no |
| 162 | GET | `/auth/me` | settings account | 501 | 501; no proxy |
| 163 | GET | `/assets/factory-dxhcb09d9e88ebb35f.css` | settings account | 200 | no |
| 164 | GET | `/factories/:projectId/skills` | skills route | 200 | no |
| 165 | GET | `/assets/scarlett-web-dxh9179308620a6ccb3.js` | skills route | 200 | no |
| 166 | GET | `/assets/scarlett-web_bg-dxha989162b9195c856.wasm` | skills route | 200 | no |
| 167 | GET | `/web/config/features` | skills route | 200 | no |
| 168 | GET | `/assets/factory-dxhcb09d9e88ebb35f.css` | skills route | 200 | no |
| 169 | GET | `/factories/:projectId/audit` | audit route | 200 | no |
| 170 | GET | `/assets/scarlett-web-dxh9179308620a6ccb3.js` | audit route | 200 | no |
| 171 | GET | `/assets/scarlett-web_bg-dxha989162b9195c856.wasm` | audit route | 200 | no |
| 172 | GET | `/web/config/features` | audit route | 200 | no |
| 173 | GET | `/assets/factory-dxhcb09d9e88ebb35f.css` | audit route | 200 | no |

Pages attempted: projects list and create, work board/card creation, project boards, intake, new board and board settings, sessions, overview, attention, knowledge, settings preferences/models/providers/repositories/factory details/account, skills, and audit. The Dioxus UI exposes providers through Models, not a standalone providers section. Its router has no skills or audit page; those routes rendered its not-found page and triggered no route-specific API requests.
