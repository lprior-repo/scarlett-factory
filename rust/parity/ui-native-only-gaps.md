# Native-only Scarlett UI request gaps

Smoke run at source revision `4adc15b`. Browser HTTP requests observed: **199**; unanswered API requests: **21** (21 status 501); native-only mode disables all original-server proxying. 1 `GET /web/factory/projects/:id/environment/builds` response was 404 `no_builds`, the expected local-provider result, not a gap. Chromium also issued 27 implicit `GET /favicon.ico` requests returning 501; these browser-generated requests are retained in the ledger but excluded from app-route gap ranking.

The companion runner initializes a disposable PostgreSQL database, starts the shipped server only to apply its migrations, stops it, then runs the native binary with proxying disabled and drives the built Dioxus UI in headless Chromium. The whole run is network-isolated.

## Top 15

| # | Request | UI page(s) | Status | Proxied? | Original route source |
|---:|---|---|---|---|---|
| 1 | `GET /web/factory/projects/:projectId/session-rows` | attention<br>board settings<br>intake<br>knowledge<br>new board<br>overview<br>project boards<br>project create<br>sessions<br>work items | 501 ×10 | no (native-only) | node_modules/@mastra/factory/dist/routes/session-rows.js:46 |
| 2 | `GET /web/factory/projects/:projectId/run-queue` | project boards<br>project create<br>sessions<br>work item detail<br>work items | 501 ×9 | no (native-only) | node_modules/@mastra/factory/dist/routes/board-live-state.js:128 |
| 3 | `GET /auth/me` | settings account | 501 | no (native-only) | node_modules/@mastra/deployer/node_modules/@mastra/server/dist/server/handlers/auth.js:186 |
| 4 | `GET /web/config/providers` | settings models | 501 | no (native-only) | node_modules/@mastra/factory/dist/routes/config.js:831 |

## All failed requests

| # | Request | UI page(s) | Status | Proxied? | Original route source |
|---:|---|---|---|---|---|
| 1 | `GET /web/factory/projects/:projectId/session-rows` | attention<br>board settings<br>intake<br>knowledge<br>new board<br>overview<br>project boards<br>project create<br>sessions<br>work items | 501 ×10 | no (native-only) | node_modules/@mastra/factory/dist/routes/session-rows.js:46 |
| 2 | `GET /web/factory/projects/:projectId/run-queue` | project boards<br>project create<br>sessions<br>work item detail<br>work items | 501 ×9 | no (native-only) | node_modules/@mastra/factory/dist/routes/board-live-state.js:128 |
| 3 | `GET /auth/me` | settings account | 501 | no (native-only) | node_modules/@mastra/deployer/node_modules/@mastra/server/dist/server/handlers/auth.js:186 |
| 4 | `GET /web/config/providers` | settings models | 501 | no (native-only) | node_modules/@mastra/factory/dist/routes/config.js:831 |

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
| 4 | GET | `/favicon.ico` | projects list | 501 | 501; no proxy |
| 5 | GET | `/web/config/features` | projects list | 200 | no |
| 6 | GET | `/web/factory/projects` | projects list | 200 | no |
| 7 | GET | `/assets/factory-dxhcb09d9e88ebb35f.css` | projects list | 200 | no |
| 8 | GET | `/favicon.ico` | projects list | 501 | 501; no proxy |
| 9 | POST | `/web/factory/projects` | project create | 201 | no |
| 10 | GET | `/web/factory/projects/:projectId/boards` | project create | 200 | no |
| 11 | GET | `/web/factory/projects/:projectId` | project create | 200 | no |
| 12 | GET | `/web/factory/projects/:projectId/boards` | project create | 200 | no |
| 13 | GET | `/favicon.ico` | project create | 501 | 501; no proxy |
| 14 | GET | `/web/factory/projects/:projectId/boards/:boardId` | project create | 200 | no |
| 15 | GET | `/web/factory/projects/:projectId/boards/:boardId/phases` | project create | 200 | no |
| 16 | GET | `/web/factory/projects/:projectId/run-queue` | project create | 501 | 501; no proxy |
| 17 | GET | `/web/factory/projects/:projectId/session-rows` | project create | 501 | 501; no proxy |
| 18 | GET | `/favicon.ico` | project create | 501 | 501; no proxy |
| 19 | GET | `/web/factory/projects/:projectId/feed-events` | project create | 200 | no |
| 20 | GET | `/web/factory/projects/:projectId/boards/:boardId/phases` | project create | 200 | no |
| 21 | GET | `/web/factory/projects/:projectId/run-queue` | project create | 501 | 501; no proxy |
| 22 | POST | `/web/factory/projects/:projectId/work-items` | work item detail | 200 | no |
| 23 | GET | `/web/factory/projects/:projectId/boards/:boardId/phases` | work item detail | 200 | no |
| 24 | GET | `/web/factory/projects/:projectId/run-queue` | work item detail | 501 | 501; no proxy |
| 25 | GET | `/web/factory/projects/:projectId/boards/:boardId/phases` | work item detail | 200 | no |
| 26 | GET | `/web/factory/projects/:projectId/boards/:boardId/phases` | work item detail | 200 | no |
| 27 | GET | `/web/factory/projects/:projectId/work-items` | work item detail | 200 | no |
| 28 | GET | `/favicon.ico` | work item detail | 501 | 501; no proxy |
| 29 | GET | `/factories/:projectId/boards/:boardId` | project boards | 200 | no |
| 30 | GET | `/assets/scarlett-web-dxh9179308620a6ccb3.js` | project boards | 200 | no |
| 31 | GET | `/assets/scarlett-web_bg-dxha989162b9195c856.wasm` | project boards | 200 | no |
| 32 | GET | `/web/config/features` | project boards | 200 | no |
| 33 | GET | `/web/factory/projects/:projectId` | project boards | 200 | no |
| 34 | GET | `/web/factory/projects/:projectId/boards` | project boards | 200 | no |
| 35 | GET | `/assets/factory-dxhcb09d9e88ebb35f.css` | project boards | 200 | no |
| 36 | GET | `/favicon.ico` | project boards | 501 | 501; no proxy |
| 37 | GET | `/web/factory/projects/:projectId/boards/:boardId` | project boards | 200 | no |
| 38 | GET | `/web/factory/projects/:projectId/boards/:boardId/phases` | project boards | 200 | no |
| 39 | GET | `/web/factory/projects/:projectId/run-queue` | project boards | 501 | 501; no proxy |
| 40 | GET | `/web/factory/projects/:projectId/session-rows` | project boards | 501 | 501; no proxy |
| 41 | GET | `/web/factory/projects/:projectId/feed-events` | project boards | 200 | no |
| 42 | GET | `/web/factory/projects/:projectId/boards/:boardId/phases` | project boards | 200 | no |
| 43 | GET | `/web/factory/projects/:projectId/run-queue` | project boards | 501 | 501; no proxy |
| 44 | GET | `/favicon.ico` | project boards | 501 | 501; no proxy |
| 45 | GET | `/factories/:projectId/work` | work items | 200 | no |
| 46 | GET | `/assets/scarlett-web-dxh9179308620a6ccb3.js` | work items | 200 | no |
| 47 | GET | `/assets/scarlett-web_bg-dxha989162b9195c856.wasm` | work items | 200 | no |
| 48 | GET | `/web/config/features` | work items | 200 | no |
| 49 | GET | `/web/factory/projects/:projectId` | work items | 200 | no |
| 50 | GET | `/web/factory/projects/:projectId/boards` | work items | 200 | no |
| 51 | GET | `/assets/factory-dxhcb09d9e88ebb35f.css` | work items | 200 | no |
| 52 | GET | `/favicon.ico` | work items | 501 | 501; no proxy |
| 53 | GET | `/web/factory/projects/:projectId/boards/:boardId` | work items | 200 | no |
| 54 | GET | `/web/factory/projects/:projectId/boards/:boardId/phases` | work items | 200 | no |
| 55 | GET | `/web/factory/projects/:projectId/run-queue` | work items | 501 | 501; no proxy |
| 56 | GET | `/web/factory/projects/:projectId/session-rows` | work items | 501 | 501; no proxy |
| 57 | GET | `/web/factory/projects/:projectId/feed-events` | work items | 200 | no |
| 58 | GET | `/web/factory/projects/:projectId/boards/:boardId/phases` | work items | 200 | no |
| 59 | GET | `/web/factory/projects/:projectId/run-queue` | work items | 501 | 501; no proxy |
| 60 | GET | `/favicon.ico` | work items | 501 | 501; no proxy |
| 61 | GET | `/factories/:projectId/work/intake` | intake | 200 | no |
| 62 | GET | `/assets/scarlett-web-dxh9179308620a6ccb3.js` | intake | 200 | no |
| 63 | GET | `/assets/scarlett-web_bg-dxha989162b9195c856.wasm` | intake | 200 | no |
| 64 | GET | `/web/config/features` | intake | 200 | no |
| 65 | GET | `/web/factory/projects/:projectId` | intake | 200 | no |
| 66 | GET | `/web/factory/projects/:projectId/boards` | intake | 200 | no |
| 67 | GET | `/assets/factory-dxhcb09d9e88ebb35f.css` | intake | 200 | no |
| 68 | GET | `/favicon.ico` | intake | 501 | 501; no proxy |
| 69 | GET | `/web/factory/projects/:projectId/intake-order` | intake | 200 | no |
| 70 | GET | `/web/factory/projects/:projectId/intake-routes` | intake | 200 | no |
| 71 | GET | `/web/factory/projects/:projectId/session-rows` | intake | 501 | 501; no proxy |
| 72 | GET | `/web/factory/projects/:projectId/intake/skipped` | intake | 200 | no |
| 73 | GET | `/web/factory/projects/:projectId/intake/not-routed` | intake | 200 | no |
| 74 | GET | `/favicon.ico` | intake | 501 | 501; no proxy |
| 75 | GET | `/factories/:projectId/new-board` | new board | 200 | no |
| 76 | GET | `/assets/scarlett-web-dxh9179308620a6ccb3.js` | new board | 200 | no |
| 77 | GET | `/assets/scarlett-web_bg-dxha989162b9195c856.wasm` | new board | 200 | no |
| 78 | GET | `/web/config/features` | new board | 200 | no |
| 79 | GET | `/web/factory/projects/:projectId` | new board | 200 | no |
| 80 | GET | `/web/factory/projects/:projectId/boards` | new board | 200 | no |
| 81 | GET | `/assets/factory-dxhcb09d9e88ebb35f.css` | new board | 200 | no |
| 82 | GET | `/favicon.ico` | new board | 501 | 501; no proxy |
| 83 | GET | `/web/factory/projects/:projectId/boards/:boardId` | new board | 200 | no |
| 84 | GET | `/web/factory/projects/:projectId/session-rows` | new board | 501 | 501; no proxy |
| 85 | GET | `/factories/:projectId/boards/:boardId/settings` | board settings | 200 | no |
| 86 | GET | `/assets/scarlett-web-dxh9179308620a6ccb3.js` | board settings | 200 | no |
| 87 | GET | `/assets/scarlett-web_bg-dxha989162b9195c856.wasm` | board settings | 200 | no |
| 88 | GET | `/web/config/features` | board settings | 200 | no |
| 89 | GET | `/web/factory/projects/:projectId` | board settings | 200 | no |
| 90 | GET | `/web/factory/projects/:projectId/boards` | board settings | 200 | no |
| 91 | GET | `/assets/factory-dxhcb09d9e88ebb35f.css` | board settings | 200 | no |
| 92 | GET | `/favicon.ico` | board settings | 501 | 501; no proxy |
| 93 | GET | `/web/factory/projects/:projectId/boards/:boardId` | board settings | 200 | no |
| 94 | GET | `/web/factory/projects/:projectId/session-rows` | board settings | 501 | 501; no proxy |
| 95 | GET | `/favicon.ico` | board settings | 501 | 501; no proxy |
| 96 | GET | `/factories/:projectId/work` | sessions | 200 | no |
| 97 | GET | `/assets/scarlett-web-dxh9179308620a6ccb3.js` | sessions | 200 | no |
| 98 | GET | `/assets/scarlett-web_bg-dxha989162b9195c856.wasm` | sessions | 200 | no |
| 99 | GET | `/web/config/features` | sessions | 200 | no |
| 100 | GET | `/web/factory/projects/:projectId` | sessions | 200 | no |
| 101 | GET | `/web/factory/projects/:projectId/boards` | sessions | 200 | no |
| 102 | GET | `/assets/factory-dxhcb09d9e88ebb35f.css` | sessions | 200 | no |
| 103 | GET | `/favicon.ico` | sessions | 501 | 501; no proxy |
| 104 | GET | `/web/factory/projects/:projectId/boards/:boardId` | sessions | 200 | no |
| 105 | GET | `/web/factory/projects/:projectId/boards/:boardId/phases` | sessions | 200 | no |
| 106 | GET | `/web/factory/projects/:projectId/run-queue` | sessions | 501 | 501; no proxy |
| 107 | GET | `/web/factory/projects/:projectId/session-rows` | sessions | 501 | 501; no proxy |
| 108 | GET | `/web/factory/projects/:projectId/feed-events` | sessions | 200 | no |
| 109 | GET | `/web/factory/projects/:projectId/boards/:boardId/phases` | sessions | 200 | no |
| 110 | GET | `/web/factory/projects/:projectId/run-queue` | sessions | 501 | 501; no proxy |
| 111 | GET | `/favicon.ico` | sessions | 501 | 501; no proxy |
| 112 | GET | `/factories/:projectId/overview` | overview | 200 | no |
| 113 | GET | `/assets/scarlett-web-dxh9179308620a6ccb3.js` | overview | 200 | no |
| 114 | GET | `/assets/scarlett-web_bg-dxha989162b9195c856.wasm` | overview | 200 | no |
| 115 | GET | `/web/config/features` | overview | 200 | no |
| 116 | GET | `/web/factory/projects/:projectId` | overview | 200 | no |
| 117 | GET | `/web/factory/projects/:projectId/boards` | overview | 200 | no |
| 118 | GET | `/assets/factory-dxhcb09d9e88ebb35f.css` | overview | 200 | no |
| 119 | GET | `/favicon.ico` | overview | 501 | 501; no proxy |
| 120 | GET | `/web/factory/projects/:projectId/metrics` | overview | 200 | no |
| 121 | GET | `/web/factory/projects/:projectId/health/thresholds` | overview | 200 | no |
| 122 | GET | `/web/factory/projects/:projectId/session-rows` | overview | 501 | 501; no proxy |
| 123 | GET | `/factories/:projectId/attention` | attention | 200 | no |
| 124 | GET | `/assets/scarlett-web-dxh9179308620a6ccb3.js` | attention | 200 | no |
| 125 | GET | `/assets/scarlett-web_bg-dxha989162b9195c856.wasm` | attention | 200 | no |
| 126 | GET | `/web/config/features` | attention | 200 | no |
| 127 | GET | `/web/factory/projects/:projectId` | attention | 200 | no |
| 128 | GET | `/web/factory/projects/:projectId/boards` | attention | 200 | no |
| 129 | GET | `/assets/factory-dxhcb09d9e88ebb35f.css` | attention | 200 | no |
| 130 | GET | `/favicon.ico` | attention | 501 | 501; no proxy |
| 131 | GET | `/web/factory/projects/:projectId/session-rows` | attention | 501 | 501; no proxy |
| 132 | GET | `/web/factory/projects/:projectId/attention` | attention | 200 | no |
| 133 | GET | `/web/factory/projects/:projectId/feed-events` | attention | 200 | no |
| 134 | GET | `/web/factory/projects/:projectId/attention` | attention | 200 | no |
| 135 | GET | `/factories/:projectId/knowledge` | knowledge | 200 | no |
| 136 | GET | `/assets/scarlett-web-dxh9179308620a6ccb3.js` | knowledge | 200 | no |
| 137 | GET | `/assets/scarlett-web_bg-dxha989162b9195c856.wasm` | knowledge | 200 | no |
| 138 | GET | `/web/config/features` | knowledge | 200 | no |
| 139 | GET | `/web/factory/projects/:projectId` | knowledge | 200 | no |
| 140 | GET | `/web/factory/projects/:projectId/boards` | knowledge | 200 | no |
| 141 | GET | `/assets/factory-dxhcb09d9e88ebb35f.css` | knowledge | 200 | no |
| 142 | GET | `/favicon.ico` | knowledge | 501 | 501; no proxy |
| 143 | GET | `/web/factory/projects/:projectId/session-rows` | knowledge | 501 | 501; no proxy |
| 144 | GET | `/factories/:projectId/settings/preferences` | settings preferences | 200 | no |
| 145 | GET | `/assets/scarlett-web-dxh9179308620a6ccb3.js` | settings preferences | 200 | no |
| 146 | GET | `/assets/scarlett-web_bg-dxha989162b9195c856.wasm` | settings preferences | 200 | no |
| 147 | GET | `/web/config/features` | settings preferences | 200 | no |
| 148 | GET | `/assets/factory-dxhcb09d9e88ebb35f.css` | settings preferences | 200 | no |
| 149 | GET | `/favicon.ico` | settings preferences | 501 | 501; no proxy |
| 150 | GET | `/factories/:projectId/settings/models` | settings models | 200 | no |
| 151 | GET | `/assets/scarlett-web-dxh9179308620a6ccb3.js` | settings models | 200 | no |
| 152 | GET | `/assets/scarlett-web_bg-dxha989162b9195c856.wasm` | settings models | 200 | no |
| 153 | GET | `/web/config/features` | settings models | 200 | no |
| 154 | GET | `/web/factory/projects/:projectId` | settings models | 200 | no |
| 155 | GET | `/web/config/models` | settings models | 200 | no |
| 156 | GET | `/web/config/providers` | settings models | 501 | 501; no proxy |
| 157 | GET | `/assets/factory-dxhcb09d9e88ebb35f.css` | settings models | 200 | no |
| 158 | GET | `/favicon.ico` | settings models | 501 | 501; no proxy |
| 159 | GET | `/factories/:projectId/settings/providers` | settings providers | 200 | no |
| 160 | GET | `/assets/scarlett-web-dxh9179308620a6ccb3.js` | settings providers | 200 | no |
| 161 | GET | `/assets/scarlett-web_bg-dxha989162b9195c856.wasm` | settings providers | 200 | no |
| 162 | GET | `/web/config/features` | settings providers | 200 | no |
| 163 | GET | `/assets/factory-dxhcb09d9e88ebb35f.css` | settings providers | 200 | no |
| 164 | GET | `/favicon.ico` | settings providers | 501 | 501; no proxy |
| 165 | GET | `/factories/:projectId/settings/repositories` | settings repositories | 200 | no |
| 166 | GET | `/assets/scarlett-web-dxh9179308620a6ccb3.js` | settings repositories | 200 | no |
| 167 | GET | `/assets/scarlett-web_bg-dxha989162b9195c856.wasm` | settings repositories | 200 | no |
| 168 | GET | `/web/config/features` | settings repositories | 200 | no |
| 169 | GET | `/web/factory/projects/:projectId/environment` | settings repositories | 200 | no |
| 170 | GET | `/assets/factory-dxhcb09d9e88ebb35f.css` | settings repositories | 200 | no |
| 171 | GET | `/favicon.ico` | settings repositories | 501 | 501; no proxy |
| 172 | GET | `/web/factory/projects/:projectId/sandbox-envs` | settings repositories | 200 | no |
| 173 | GET | `/web/factory/projects/:projectId/environment/builds` | settings repositories | 404 | no |
| 174 | GET | `/factories/:projectId/settings/factory-details` | settings factory details | 200 | no |
| 175 | GET | `/assets/scarlett-web-dxh9179308620a6ccb3.js` | settings factory details | 200 | no |
| 176 | GET | `/assets/scarlett-web_bg-dxha989162b9195c856.wasm` | settings factory details | 200 | no |
| 177 | GET | `/web/config/features` | settings factory details | 200 | no |
| 178 | GET | `/web/factory/projects/:projectId` | settings factory details | 200 | no |
| 179 | GET | `/assets/factory-dxhcb09d9e88ebb35f.css` | settings factory details | 200 | no |
| 180 | GET | `/favicon.ico` | settings factory details | 501 | 501; no proxy |
| 181 | GET | `/factories/:projectId/settings/account` | settings account | 200 | no |
| 182 | GET | `/assets/scarlett-web-dxh9179308620a6ccb3.js` | settings account | 200 | no |
| 183 | GET | `/assets/scarlett-web_bg-dxha989162b9195c856.wasm` | settings account | 200 | no |
| 184 | GET | `/web/config/features` | settings account | 200 | no |
| 185 | GET | `/auth/me` | settings account | 501 | 501; no proxy |
| 186 | GET | `/assets/factory-dxhcb09d9e88ebb35f.css` | settings account | 200 | no |
| 187 | GET | `/favicon.ico` | settings account | 501 | 501; no proxy |
| 188 | GET | `/factories/:projectId/skills` | skills route | 200 | no |
| 189 | GET | `/assets/scarlett-web-dxh9179308620a6ccb3.js` | skills route | 200 | no |
| 190 | GET | `/assets/scarlett-web_bg-dxha989162b9195c856.wasm` | skills route | 200 | no |
| 191 | GET | `/web/config/features` | skills route | 200 | no |
| 192 | GET | `/assets/factory-dxhcb09d9e88ebb35f.css` | skills route | 200 | no |
| 193 | GET | `/favicon.ico` | skills route | 501 | 501; no proxy |
| 194 | GET | `/factories/:projectId/audit` | audit route | 200 | no |
| 195 | GET | `/assets/scarlett-web-dxh9179308620a6ccb3.js` | audit route | 200 | no |
| 196 | GET | `/assets/scarlett-web_bg-dxha989162b9195c856.wasm` | audit route | 200 | no |
| 197 | GET | `/web/config/features` | audit route | 200 | no |
| 198 | GET | `/assets/factory-dxhcb09d9e88ebb35f.css` | audit route | 200 | no |
| 199 | GET | `/favicon.ico` | audit route | 501 | 501; no proxy |

Pages attempted: projects list and create, work board/card creation, project boards, intake, new board and board settings, sessions, overview, attention, knowledge, settings preferences/models/providers/repositories/factory details/account, skills, and audit. The Dioxus UI exposes providers through Models, not a standalone providers section. Its router has no skills or audit page; those routes rendered its not-found page and triggered no route-specific API requests.
