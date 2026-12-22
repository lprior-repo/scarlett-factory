# Scarlett `/api/*` route census

Source of truth: installed `@scarlett/server` under `node_modules/@scarlett/deployer/node_modules/@scarlett/server/dist`. `routes-BZIBhu2P.js:1293-1333` composes `ALL_SERVER_ROUTES` and filters the opt-in routes into `SERVER_ROUTES`; deployer mounts the registry in `node_modules/@scarlett/deployer/dist/server/index.js:5177`. Scarlett configuration is `src/scarlett/index.ts:131-171` (LocalFactoryAuth, Pg storage, no `knowledge` option). The runtime curl statuses are from the shipped app started in the disposable bwrap lab (`--unshare-net`, disposable PostgreSQL). The route list probe substituted `probe` for path parameters, sent invalid JSON `{` to body-method routes to stop before handler mutation, and used GET for `ALL` routes; status codes are the observed results. `Y` means handler source directly invokes a model/provider/tool/speech call; it does not mean the probe executed that operation. `N` means no such call is made in the handler. Mounted routes may return errors when Scarlett does not configure the associated feature.

Default registry routes: 444; opt-in routes: 9; deployer-owned browser routes: 3; total entries: 456.

## A2A

| Method | Path | Handler chunk:line | Effect | Live LLM/provider | Curl status | Reachable in Scarlett? |
|---|---|---|---|---|---:|---|
| GET | `/api/.well-known/:agentId/agent-card.json` | `@scarlett/server/dist/a2a-DYsJO-go.js:2080` | Read | N | 404 | Mounted |
## A2A

| Method | Path | Handler chunk:line | Effect | Live LLM/provider | Curl status | Reachable in Scarlett? |
|---|---|---|---|---|---:|---|
| POST | `/api/a2a/:agentId` | `@scarlett/server/dist/a2a-DYsJO-go.js:2119` | Mutating | N | 400 | Mounted |
## Agent builder

| Method | Path | Handler chunk:line | Effect | Live LLM/provider | Curl status | Reachable in Scarlett? |
|---|---|---|---|---|---:|---|
| GET | `/api/agent-builder` | `@scarlett/server/dist/agent-builder-BzgkZkc7.js:45` | Read | N | 200 | Mounted |
| GET | `/api/agent-builder/:actionId` | `@scarlett/server/dist/agent-builder-BzgkZkc7.js:69` | Read | N | 400 | Mounted |
| GET | `/api/agent-builder/:actionId/runs` | `@scarlett/server/dist/agent-builder-BzgkZkc7.js:101` | Read | N | 400 | Mounted |
| GET | `/api/agent-builder/:actionId/runs/:runId` | `@scarlett/server/dist/agent-builder-BzgkZkc7.js:134` | Read | N | 400 | Mounted |
| POST | `/api/agent-builder/:actionId/create-run` | `@scarlett/server/dist/agent-builder-BzgkZkc7.js:171` | Mutating | N | 400 | Mounted |
| POST | `/api/agent-builder/:actionId/stream` | `@scarlett/server/dist/agent-builder-BzgkZkc7.js:207` | Mutating | N | 400 | Mounted |
| POST | `/api/agent-builder/:actionId/stream-legacy` | `@scarlett/server/dist/agent-builder-BzgkZkc7.js:555` | Mutating | N | 400 | Mounted |
| POST | `/api/agent-builder/:actionId/start-async` | `@scarlett/server/dist/agent-builder-BzgkZkc7.js:245` | Mutating | N | 400 | Mounted |
| POST | `/api/agent-builder/:actionId/start` | `@scarlett/server/dist/agent-builder-BzgkZkc7.js:283` | Mutating | N | 400 | Mounted |
| POST | `/api/agent-builder/:actionId/observe` | `@scarlett/server/dist/agent-builder-BzgkZkc7.js:321` | Mutating | N | 400 | Mounted |
| POST | `/api/agent-builder/:actionId/observe-stream-legacy` | `@scarlett/server/dist/agent-builder-BzgkZkc7.js:593` | Mutating | N | 400 | Mounted |
| POST | `/api/agent-builder/:actionId/resume-async` | `@scarlett/server/dist/agent-builder-BzgkZkc7.js:357` | Mutating | N | 400 | Mounted |
| POST | `/api/agent-builder/:actionId/resume-no-wait` | `@scarlett/server/dist/agent-builder-BzgkZkc7.js:403` | Mutating | N | 400 | Mounted |
| POST | `/api/agent-builder/:actionId/resume` | `@scarlett/server/dist/agent-builder-BzgkZkc7.js:442` | Mutating | N | 400 | Mounted |
| POST | `/api/agent-builder/:actionId/resume-stream` | `@scarlett/server/dist/agent-builder-BzgkZkc7.js:481` | Mutating | N | 400 | Mounted |
| POST | `/api/agent-builder/:actionId/runs/:runId/cancel` | `@scarlett/server/dist/agent-builder-BzgkZkc7.js:520` | Mutating | N | 400 | Mounted |
## Agent controller

| Method | Path | Handler chunk:line | Effect | Live LLM/provider | Curl status | Reachable in Scarlett? |
|---|---|---|---|---|---:|---|
| GET | `/api/agent-controller` | `@scarlett/server/dist/agent-controller-iTmSe1qY.js:582` | Read | N | 200 | Mounted |
| GET | `/api/agent-controller/:controllerId/modes` | `@scarlett/server/dist/agent-controller-iTmSe1qY.js:1292` | Read | N | 404 | Mounted |
| GET | `/api/agent-controller/:controllerId/models` | `@scarlett/server/dist/agent-controller-iTmSe1qY.js:1648` | Read | N | 404 | Mounted |
| GET | `/api/agent-controller/:controllerId/active-runs` | `@scarlett/server/dist/agent-controller-iTmSe1qY.js:1319` | Read | N | 404 | Mounted |
| POST | `/api/agent-controller/:controllerId/sessions` | `@scarlett/server/dist/agent-controller-iTmSe1qY.js:602` | Mutating | N | 400 | Mounted |
| GET | `/api/agent-controller/:controllerId/sessions/:sessionId` | `@scarlett/server/dist/agent-controller-iTmSe1qY.js:1210` | Read | N | 404 | Mounted |
| GET | `/api/agent-controller/:controllerId/sessions/:sessionId/threads` | `@scarlett/server/dist/agent-controller-iTmSe1qY.js:1338` | Read | N | 404 | Mounted |
| POST | `/api/agent-controller/:controllerId/sessions/:sessionId/threads` | `@scarlett/server/dist/agent-controller-iTmSe1qY.js:1338` | Mutating | N | 400 | Mounted |
| DELETE | `/api/agent-controller/:controllerId/sessions/:sessionId/threads/:threadId` | `@scarlett/server/dist/agent-controller-iTmSe1qY.js:1470` | Mutating | N | 400 | Mounted |
| PUT | `/api/agent-controller/:controllerId/sessions/:sessionId/threads/:threadId` | `@scarlett/server/dist/agent-controller-iTmSe1qY.js:1470` | Mutating | N | 400 | Mounted |
| POST | `/api/agent-controller/:controllerId/sessions/:sessionId/threads/clone` | `@scarlett/server/dist/agent-controller-iTmSe1qY.js:1521` | Mutating | N | 400 | Mounted |
| GET | `/api/agent-controller/:controllerId/sessions/:sessionId/threads/:threadId/messages` | `@scarlett/server/dist/agent-controller-iTmSe1qY.js:1553` | Read | N | 404 | Mounted |
| GET | `/api/agent-controller/:controllerId/sessions/:sessionId/stream` | `@scarlett/server/dist/agent-controller-iTmSe1qY.js:768` | Read | N | 404 | Mounted |
| POST | `/api/agent-controller/:controllerId/sessions/:sessionId/messages` | `@scarlett/server/dist/agent-controller-iTmSe1qY.js:918` | Mutating | N | 400 | Mounted |
| POST | `/api/agent-controller/:controllerId/sessions/:sessionId/steer` | `@scarlett/server/dist/agent-controller-iTmSe1qY.js:1064` | Mutating | N | 400 | Mounted |
| POST | `/api/agent-controller/:controllerId/sessions/:sessionId/follow-up` | `@scarlett/server/dist/agent-controller-iTmSe1qY.js:1616` | Mutating | N | 400 | Mounted |
| POST | `/api/agent-controller/:controllerId/sessions/:sessionId/abort` | `@scarlett/server/dist/agent-controller-iTmSe1qY.js:952` | Mutating | N | 400 | Mounted |
| POST | `/api/agent-controller/:controllerId/sessions/:sessionId/tool-approval` | `@scarlett/server/dist/agent-controller-iTmSe1qY.js:973` | Mutating | N | 400 | Mounted |
| POST | `/api/agent-controller/:controllerId/sessions/:sessionId/tool-suspension` | `@scarlett/server/dist/agent-controller-iTmSe1qY.js:1026` | Mutating | N | 400 | Mounted |
| POST | `/api/agent-controller/:controllerId/sessions/:sessionId/mode` | `@scarlett/server/dist/agent-controller-iTmSe1qY.js:1098` | Mutating | N | 400 | Mounted |
| POST | `/api/agent-controller/:controllerId/sessions/:sessionId/model` | `@scarlett/server/dist/agent-controller-iTmSe1qY.js:1120` | Mutating | N | 400 | Mounted |
| POST | `/api/agent-controller/:controllerId/sessions/:sessionId/thread` | `@scarlett/server/dist/agent-controller-iTmSe1qY.js:1142` | Mutating | N | 400 | Mounted |
| POST | `/api/agent-controller/:controllerId/sessions/:sessionId/threads/:threadId/owner` | `@scarlett/server/dist/agent-controller-iTmSe1qY.js:1168` | Mutating | N | 400 | Mounted |
| POST | `/api/agent-controller/:controllerId/sessions/:sessionId/notifications` | `@scarlett/server/dist/agent-controller-iTmSe1qY.js:1396` | Mutating | N | 400 | Mounted |
| GET | `/api/agent-controller/:controllerId/workspace` | `@scarlett/server/dist/agent-controller-iTmSe1qY.js:1676` | Read | N | 404 | Mounted |
| GET | `/api/agent-controller/:controllerId/sessions/:sessionId/om` | `@scarlett/server/dist/agent-controller-iTmSe1qY.js:1700` | Read | N | 404 | Mounted |
| POST | `/api/agent-controller/:controllerId/sessions/:sessionId/resource` | `@scarlett/server/dist/agent-controller-iTmSe1qY.js:1722` | Mutating | N | 400 | Mounted |
| GET | `/api/agent-controller/:controllerId/sessions/:sessionId/resources` | `@scarlett/server/dist/agent-controller-iTmSe1qY.js:1746` | Read | N | 404 | Mounted |
| GET | `/api/agent-controller/:controllerId/sessions/:sessionId/goal` | `@scarlett/server/dist/agent-controller-iTmSe1qY.js:1774` | Read | N | 404 | Mounted |
| POST | `/api/agent-controller/:controllerId/sessions/:sessionId/goal` | `@scarlett/server/dist/agent-controller-iTmSe1qY.js:1774` | Mutating | N | 400 | Mounted |
| PUT | `/api/agent-controller/:controllerId/sessions/:sessionId/goal` | `@scarlett/server/dist/agent-controller-iTmSe1qY.js:1774` | Mutating | N | 400 | Mounted |
| DELETE | `/api/agent-controller/:controllerId/sessions/:sessionId/goal` | `@scarlett/server/dist/agent-controller-iTmSe1qY.js:1774` | Mutating | N | 400 | Mounted |
| GET | `/api/agent-controller/:controllerId/sessions/:sessionId/permissions` | `@scarlett/server/dist/agent-controller-iTmSe1qY.js:1883` | Read | N | 404 | Mounted |
| PUT | `/api/agent-controller/:controllerId/sessions/:sessionId/permissions/category` | `@scarlett/server/dist/agent-controller-iTmSe1qY.js:1907` | Mutating | N | 400 | Mounted |
| PUT | `/api/agent-controller/:controllerId/sessions/:sessionId/permissions/tool` | `@scarlett/server/dist/agent-controller-iTmSe1qY.js:1932` | Mutating | N | 400 | Mounted |
| PUT | `/api/agent-controller/:controllerId/sessions/:sessionId/state` | `@scarlett/server/dist/agent-controller-iTmSe1qY.js:1958` | Mutating | N | 400 | Mounted |
## Agents

| Method | Path | Handler chunk:line | Effect | Live LLM/provider | Curl status | Reachable in Scarlett? |
|---|---|---|---|---|---:|---|
| GET | `/api/agents` | `@scarlett/server/dist/agents-BahA1CGQ.js:1073` | Read | N | 200 | Mounted |
| GET | `/api/agents/providers` | `@scarlett/server/dist/agents-BahA1CGQ.js:1525` | Read | N | 200 | Mounted |
| GET | `/api/agents/:agentId` | `@scarlett/server/dist/agents-BahA1CGQ.js:1183` | Read | N | 404 | Mounted |
| POST | `/api/agents/:agentId/clone` | `@scarlett/server/dist/agents-BahA1CGQ.js:1222` | Mutating | N | 400 | Mounted |
| GET | `/api/agents/:agentId/voice/speakers` | `@scarlett/server/dist/agents-F3VR5Dkn.js:289` | Read | N | 404 | Mounted |
| GET | `/api/agents/:agentId/speakers` | `@scarlett/server/dist/agents-F3VR5Dkn.js:316` | Read | N | 404 | Mounted |
| POST | `/api/agents/:agentId/generate` | `@scarlett/server/dist/agents-BahA1CGQ.js:1267` | Mutating | Y | 400 | Mounted |
| POST | `/api/agents/:agentId/generate/vnext` | `@scarlett/server/dist/agents-BahA1CGQ.js:1543` | Mutating | Y | 400 | Mounted |
| POST | `/api/agents/:agentId/stream` | `@scarlett/server/dist/agents-BahA1CGQ.js:1556` | Mutating | Y | 400 | Mounted |
| POST | `/api/agents/:agentId/stream-until-idle` | `@scarlett/server/dist/agents-BahA1CGQ.js:2425` | Mutating | N | 400 | Mounted |
| POST | `/api/agents/:agentId/stream/vnext` | `@scarlett/server/dist/agents-BahA1CGQ.js:2494` | Mutating | Y | 400 | Mounted |
| POST | `/api/agents/:agentId/observe` | `@scarlett/server/dist/agents-BahA1CGQ.js:2508` | Mutating | N | 400 | Mounted |
| POST | `/api/agents/:agentId/send-message` | `@scarlett/server/dist/agents-BahA1CGQ.js:1826` | Mutating | N | 400 | Mounted |
| POST | `/api/agents/:agentId/queue-message` | `@scarlett/server/dist/agents-BahA1CGQ.js:1854` | Mutating | N | 400 | Mounted |
| POST | `/api/agents/:agentId/queue-signal` | `@scarlett/server/dist/agents-BahA1CGQ.js:1882` | Mutating | N | 400 | Mounted |
| POST | `/api/agents/:agentId/signals` | `@scarlett/server/dist/agents-BahA1CGQ.js:1674` | Mutating | N | 400 | Mounted |
| POST | `/api/agents/:agentId/runs/:runId/abort` | `@scarlett/server/dist/agents-BahA1CGQ.js:2016` | Mutating | N | 400 | Mounted |
| POST | `/api/agents/:agentId/threads/abort` | `@scarlett/server/dist/agents-BahA1CGQ.js:2061` | Mutating | N | 400 | Mounted |
| GET | `/api/agents/:agentId/threads/:threadId/objective` | `@scarlett/server/dist/agents-BahA1CGQ.js:2184` | Read | N | 404 | Mounted |
| PUT | `/api/agents/:agentId/threads/:threadId/objective` | `@scarlett/server/dist/agents-BahA1CGQ.js:2184` | Mutating | N | 400 | Mounted |
| PATCH | `/api/agents/:agentId/threads/:threadId/objective` | `@scarlett/server/dist/agents-BahA1CGQ.js:2184` | Mutating | N | 400 | Mounted |
| DELETE | `/api/agents/:agentId/threads/:threadId/objective` | `@scarlett/server/dist/agents-BahA1CGQ.js:2184` | Mutating | N | 400 | Mounted |
| POST | `/api/agents/:agentId/threads/signals/cancel` | `@scarlett/server/dist/agents-BahA1CGQ.js:2106` | Mutating | N | 400 | Mounted |
| POST | `/api/agents/:agentId/threads/subscribe` | `@scarlett/server/dist/agents-BahA1CGQ.js:2312` | Mutating | N | 400 | Mounted |
| POST | `/api/agents/:agentId/tools/:toolId/execute` | `@scarlett/server/dist/tools-B7fo5-OU.js:259` | Mutating | Y | 400 | Mounted |
| POST | `/api/agents/:agentId/approve-tool-call` | `@scarlett/server/dist/agents-BahA1CGQ.js:2646` | Mutating | N | 400 | Mounted |
| POST | `/api/agents/:agentId/send-tool-approval` | `@scarlett/server/dist/agents-BahA1CGQ.js:2710` | Mutating | N | 400 | Mounted |
| GET | `/api/agents/:agentId/suspended-runs` | `@scarlett/server/dist/agents-BahA1CGQ.js:2760` | Read | N | 404 | Mounted |
| POST | `/api/agents/:agentId/decline-tool-call` | `@scarlett/server/dist/agents-BahA1CGQ.js:2808` | Mutating | N | 400 | Mounted |
| POST | `/api/agents/:agentId/resume-stream` | `@scarlett/server/dist/agents-BahA1CGQ.js:2856` | Mutating | N | 400 | Mounted |
| POST | `/api/agents/:agentId/recover` | `@scarlett/server/dist/agents-BahA1CGQ.js:2949` | Mutating | N | 400 | Mounted |
| POST | `/api/agents/:agentId/approve-tool-call-generate` | `@scarlett/server/dist/agents-BahA1CGQ.js:3082` | Mutating | N | 400 | Mounted |
| POST | `/api/agents/:agentId/decline-tool-call-generate` | `@scarlett/server/dist/agents-BahA1CGQ.js:3128` | Mutating | N | 400 | Mounted |
| POST | `/api/agents/:agentId/approve-network-tool-call` | `@scarlett/server/dist/agents-BahA1CGQ.js:3221` | Mutating | N | 400 | Mounted |
| POST | `/api/agents/:agentId/decline-network-tool-call` | `@scarlett/server/dist/agents-BahA1CGQ.js:3255` | Mutating | N | 400 | Mounted |
| POST | `/api/agents/:agentId/resume-stream-until-idle` | `@scarlett/server/dist/agents-BahA1CGQ.js:2989` | Mutating | N | 400 | Mounted |
| POST | `/api/agents/:agentId/network` | `@scarlett/server/dist/agents-BahA1CGQ.js:3174` | Mutating | N | 400 | Mounted |
| POST | `/api/agents/:agentId/model` | `@scarlett/server/dist/agents-BahA1CGQ.js:3289` | Mutating | N | 400 | Mounted |
| POST | `/api/agents/:agentId/model/reset` | `@scarlett/server/dist/agents-BahA1CGQ.js:3316` | Mutating | N | 400 | Mounted |
| POST | `/api/agents/:agentId/models/reorder` | `@scarlett/server/dist/agents-BahA1CGQ.js:3341` | Mutating | N | 400 | Mounted |
| POST | `/api/agents/:agentId/models/:modelConfigId` | `@scarlett/server/dist/agents-BahA1CGQ.js:3376` | Mutating | N | 400 | Mounted |
| POST | `/api/agents/:agentId/instructions/enhance` | `@scarlett/server/dist/agents-BahA1CGQ.js:3482` | Mutating | Y | 400 | Mounted |
| GET | `/api/agents/:agentId/tools/:toolId` | `@scarlett/server/dist/tools-B7fo5-OU.js:232` | Read | N | 404 | Mounted |
| GET | `/api/agents/:agentId/plans/file` | `@scarlett/server/dist/plans-Bd8sjRNg.js:20` | Read | N | 400 | Mounted |
| GET | `/api/agents/:agentId/skills/:skillName` | `@scarlett/server/dist/agents-BahA1CGQ.js:3569` | Read | N | 404 | Mounted |
| POST | `/api/agents/:agentId/voice/speak` | `@scarlett/server/dist/agents-F3VR5Dkn.js:329` | Mutating | N | 400 | Mounted |
| POST | `/api/agents/:agentId/speak` | `@scarlett/server/dist/agents-F3VR5Dkn.js:365` | Mutating | N | 400 | Mounted |
| POST | `/api/agents/:agentId/voice/listen` | `@scarlett/server/dist/agents-F3VR5Dkn.js:379` | Mutating | N | 400 | Mounted |
| POST | `/api/agents/:agentId/listen` | `@scarlett/server/dist/agents-F3VR5Dkn.js:409` | Mutating | N | 400 | Mounted |
| GET | `/api/agents/:agentId/voice/listener` | `@scarlett/server/dist/agents-F3VR5Dkn.js:423` | Read | N | 404 | Mounted |
| POST | `/api/agents/:agentId/streamVNext` | `@scarlett/server/dist/agents-BahA1CGQ.js:3514` | Mutating | N | 400 | Mounted |
| POST | `/api/agents/:agentId/stream/vnext/ui` | `@scarlett/server/dist/agents-BahA1CGQ.js:3530` | Mutating | N | 400 | Mounted |
| POST | `/api/agents/:agentId/stream/ui` | `@scarlett/server/dist/agents-BahA1CGQ.js:3555` | Mutating | N | 400 | Mounted |
| POST | `/api/agents/:agentId/generate-legacy` | `@scarlett/server/dist/agents-BahA1CGQ.js:1349` | Mutating | N | 400 | Mounted |
| POST | `/api/agents/:agentId/stream-legacy` | `@scarlett/server/dist/agents-BahA1CGQ.js:1406` | Mutating | N | 400 | Mounted |
| GET | `/api/agents/:agentId/browser/session` | `@scarlett/deployer/dist/server/index.js:5137-5140` | Read | N | 200 | Mounted |
| POST | `/api/agents/:agentId/browser/stream-ticket` | `@scarlett/deployer/dist/server/index.js:3509-3526` | Mutating | N | 200 | Mounted |
| POST | `/api/agents/:agentId/browser/close` | `@scarlett/deployer/dist/server/index.js:3542-3571` | Mutating | N | 404 | Handler path returned 404 |
## Auth

| Method | Path | Handler chunk:line | Effect | Live LLM/provider | Curl status | Reachable in Scarlett? |
|---|---|---|---|---|---:|---|
| GET | `/api/auth/capabilities` | `@scarlett/server/dist/server/handlers/auth.js:119` | Read | N | 200 | Mounted |
| GET | `/api/auth/me` | `@scarlett/server/dist/server/handlers/auth.js:186` | Read | N | 200 | Mounted |
| GET | `/api/auth/sso/login` | `@scarlett/server/dist/server/handlers/auth.js:227` | Read | N | 404 | Mounted |
| GET | `/api/auth/sso/callback` | `@scarlett/server/dist/server/handlers/auth.js:272` | Read | N | 400 | Mounted |
| POST | `/api/auth/logout` | `@scarlett/server/dist/server/handlers/auth.js:343` | Mutating | N | 400 | Mounted |
| POST | `/api/auth/refresh` | `@scarlett/server/dist/server/handlers/auth.js:383` | Mutating | N | 400 | Mounted |
| POST | `/api/auth/credentials/sign-in` | `@scarlett/server/dist/server/handlers/auth.js:417` | Mutating | N | 400 | Mounted |
| POST | `/api/auth/credentials/sign-up` | `@scarlett/server/dist/server/handlers/auth.js:454` | Mutating | N | 400 | Mounted |
| GET | `/api/auth/roles/:roleId/permissions` | `@scarlett/server/dist/server/handlers/auth.js:500` | Read | N | 403 | Mounted |
| GET | `/api/auth/permission-patterns` | `@scarlett/server/dist/server/handlers/auth.js:526` | Read | N | 200 | Mounted |
## Background tasks

| Method | Path | Handler chunk:line | Effect | Live LLM/provider | Curl status | Reachable in Scarlett? |
|---|---|---|---|---|---:|---|
| GET | `/api/background-tasks/stream` | `@scarlett/server/dist/background-tasks-B9YLamYP.js:103` | Read | Y | 200 | Mounted |
| GET | `/api/background-tasks` | `@scarlett/server/dist/background-tasks-B9YLamYP.js:139` | Read | N | 200 | Mounted |
| GET | `/api/background-tasks/:backgroundTaskId` | `@scarlett/server/dist/background-tasks-B9YLamYP.js:162` | Read | N | 404 | Mounted |
| POST | `/api/background-tasks/:backgroundTaskId/resume` | `@scarlett/server/dist/background-tasks-B9YLamYP.js:181` | Mutating | N | 400 | Mounted |
## Channels

| Method | Path | Handler chunk:line | Effect | Live LLM/provider | Curl status | Reachable in Scarlett? |
|---|---|---|---|---|---:|---|
| GET | `/api/channels/platforms` | `@scarlett/server/dist/channels-DI1jIiLJ.js:119` | Read | N | 200 | Mounted |
| GET | `/api/channels/:platform/installations` | `@scarlett/server/dist/channels-DI1jIiLJ.js:147` | Read | N | 404 | Mounted |
| POST | `/api/channels/:platform/connect` | `@scarlett/server/dist/channels-DI1jIiLJ.js:171` | Mutating | N | 400 | Mounted |
| POST | `/api/channels/:platform/:agentId/reconcile` | `@scarlett/server/dist/channels-DI1jIiLJ.js:203` | Mutating | N | 400 | Mounted |
| POST | `/api/channels/:platform/:agentId/disconnect` | `@scarlett/server/dist/channels-DI1jIiLJ.js:228` | Mutating | N | 400 | Mounted |
## Datasets

| Method | Path | Handler chunk:line | Effect | Live LLM/provider | Curl status | Reachable in Scarlett? |
|---|---|---|---|---|---:|---|
| GET | `/api/datasets` | `@scarlett/server/dist/server/handlers/datasets.js:87` | Read | N | 200 | Mounted |
| POST | `/api/datasets` | `@scarlett/server/dist/server/handlers/datasets.js:87` | Mutating | N | 400 | Mounted |
| GET | `/api/datasets/:datasetId` | `@scarlett/server/dist/server/handlers/datasets.js:158` | Read | N | 404 | Mounted |
| PATCH | `/api/datasets/:datasetId` | `@scarlett/server/dist/server/handlers/datasets.js:158` | Mutating | N | 400 | Mounted |
| DELETE | `/api/datasets/:datasetId` | `@scarlett/server/dist/server/handlers/datasets.js:158` | Mutating | N | 400 | Mounted |
| GET | `/api/datasets/:datasetId/items` | `@scarlett/server/dist/server/handlers/datasets.js:261` | Read | N | 404 | Mounted |
| POST | `/api/datasets/:datasetId/items` | `@scarlett/server/dist/server/handlers/datasets.js:261` | Mutating | N | 400 | Mounted |
| POST | `/api/datasets/:datasetId/items/batch` | `@scarlett/server/dist/server/handlers/datasets.js:1056` | Mutating | N | 400 | Mounted |
| DELETE | `/api/datasets/:datasetId/items/batch` | `@scarlett/server/dist/server/handlers/datasets.js:1056` | Mutating | N | 400 | Mounted |
| GET | `/api/datasets/:datasetId/items/:itemId` | `@scarlett/server/dist/server/handlers/datasets.js:352` | Read | N | 404 | Mounted |
| PATCH | `/api/datasets/:datasetId/items/:itemId` | `@scarlett/server/dist/server/handlers/datasets.js:352` | Mutating | N | 400 | Mounted |
| DELETE | `/api/datasets/:datasetId/items/:itemId/purge` | `@scarlett/server/dist/server/handlers/datasets.js:416` | Mutating | N | 400 | Mounted |
| DELETE | `/api/datasets/:datasetId/items/:itemId` | `@scarlett/server/dist/server/handlers/datasets.js:352` | Mutating | N | 400 | Mounted |
| GET | `/api/datasets/:datasetId/versions` | `@scarlett/server/dist/server/handlers/datasets.js:979` | Read | N | 404 | Mounted |
| GET | `/api/datasets/:datasetId/items/:itemId/history` | `@scarlett/server/dist/server/handlers/datasets.js:1008` | Read | N | 404 | Mounted |
| GET | `/api/datasets/:datasetId/items/:itemId/versions/:datasetVersion` | `@scarlett/server/dist/server/handlers/datasets.js:1030` | Read | N | 400 | Mounted |
| GET | `/api/datasets/:datasetId/experiments` | `@scarlett/server/dist/server/handlers/datasets.js:593` | Read | N | 404 | Mounted |
| POST | `/api/datasets/:datasetId/experiments` | `@scarlett/server/dist/server/handlers/datasets.js:593` | Mutating | N | 400 | Mounted |
| POST | `/api/datasets/:datasetId/experiments/:experimentId/items/:itemId/run` | `@scarlett/server/dist/server/handlers/datasets.js:708` | Mutating | N | 400 | Mounted |
| POST | `/api/datasets/:datasetId/experiments/:experimentId/results` | `@scarlett/server/dist/server/handlers/datasets.js:741` | Mutating | N | 400 | Mounted |
| POST | `/api/datasets/:datasetId/experiments/:experimentId/finalize` | `@scarlett/server/dist/server/handlers/datasets.js:777` | Mutating | N | 400 | Mounted |
| GET | `/api/datasets/:datasetId/experiments/:experimentId` | `@scarlett/server/dist/server/handlers/datasets.js:797` | Read | N | 404 | Mounted |
| DELETE | `/api/datasets/:datasetId/experiments/:experimentId` | `@scarlett/server/dist/server/handlers/datasets.js:797` | Mutating | N | 400 | Mounted |
| PATCH | `/api/datasets/:datasetId/experiments/:experimentId` | `@scarlett/server/dist/server/handlers/datasets.js:797` | Mutating | N | 400 | Mounted |
| GET | `/api/datasets/:datasetId/experiments/:experimentId/results` | `@scarlett/server/dist/server/handlers/datasets.js:741` | Read | N | 404 | Mounted |
| PATCH | `/api/datasets/:datasetId/experiments/:experimentId/results/:resultId` | `@scarlett/server/dist/server/handlers/datasets.js:912` | Mutating | N | 400 | Mounted |
| POST | `/api/datasets/:datasetId/compare` | `@scarlett/server/dist/server/handlers/datasets.js:945` | Mutating | N | 400 | Mounted |
| POST | `/api/datasets/:datasetId/generate-items` | `@scarlett/server/dist/server/handlers/datasets.js:1141` | Mutating | Y | 400 | Mounted |
| POST | `/api/datasets/cluster-failures` | `@scarlett/server/dist/server/handlers/datasets.js:1220` | Mutating | Y | 400 | Mounted |
## Editor builder

| Method | Path | Handler chunk:line | Effect | Live LLM/provider | Curl status | Reachable in Scarlett? |
|---|---|---|---|---|---:|---|
| GET | `/api/editor/builder/settings` | `@scarlett/server/dist/editor-builder-BadnzqFM.js:78` | Read | N | 200 | Mounted |
| GET | `/api/editor/workflow-builder/settings` | `@scarlett/server/dist/workflow-builder-C13VjvPi.js:17` | Read | N | 200 | Mounted |
| POST | `/api/editor/workflow-builder/stream` | `@scarlett/server/dist/workflow-builder-C13VjvPi.js:42` | Mutating | Y | 400 | Mounted |
| GET | `/api/editor/builder/models/available` | `@scarlett/server/dist/editor-builder-BadnzqFM.js:182` | Read | N | 200 | Mounted |
| GET | `/api/editor/builder/infrastructure` | `@scarlett/server/dist/editor-builder-BadnzqFM.js:223` | Read | N | 200 | Mounted |
| GET | `/api/editor/builder/registries` | `@scarlett/server/dist/builder-registry-DvnU_YM0.js:168` | Read | N | 200 | Mounted |
| GET | `/api/editor/builder/registries/:registryId/search` | `@scarlett/server/dist/builder-registry-DvnU_YM0.js:192` | Read | N | 400 | Mounted |
| GET | `/api/editor/builder/registries/:registryId/popular` | `@scarlett/server/dist/builder-registry-DvnU_YM0.js:222` | Read | N | 404 | Mounted |
| GET | `/api/editor/builder/registries/:registryId/preview` | `@scarlett/server/dist/builder-registry-DvnU_YM0.js:252` | Read | N | 400 | Mounted |
| POST | `/api/editor/builder/registries/:registryId/install` | `@scarlett/server/dist/builder-registry-DvnU_YM0.js:291` | Mutating | N | 400 | Mounted |
## Embedders

| Method | Path | Handler chunk:line | Effect | Live LLM/provider | Curl status | Reachable in Scarlett? |
|---|---|---|---|---|---:|---|
| GET | `/api/embedders` | `@scarlett/server/dist/vector-Bz-glead.js:289` | Read | N | 200 | Mounted |
## Experiments

| Method | Path | Handler chunk:line | Effect | Live LLM/provider | Curl status | Reachable in Scarlett? |
|---|---|---|---|---|---:|---|
| GET | `/api/experiments` | `@scarlett/server/dist/server/handlers/datasets.js:470` | Read | N | 200 | Mounted |
| GET | `/api/experiments/review-summary` | `@scarlett/server/dist/server/handlers/datasets.js:511` | Read | N | 200 | Mounted |
| GET | `/api/experiments/:experimentId` | `@scarlett/server/dist/server/handlers/datasets.js:534` | Read | N | 404 | Mounted |
| DELETE | `/api/experiments/:experimentId` | `@scarlett/server/dist/server/handlers/datasets.js:534` | Mutating | N | 400 | Mounted |
## Knowledge (opt-in)

| Method | Path | Handler chunk:line | Effect | Live LLM/provider | Curl status | Reachable in Scarlett? |
|---|---|---|---|---|---:|---|
| GET | `/api/knowledge` | `@scarlett/server/dist/knowledge-BxAzi7GS.js:197` | Read | N | 404 | Not mounted (opt-in route absent) |
| GET | `/api/knowledge/:knowledgeKey/tree` | `@scarlett/server/dist/knowledge-BxAzi7GS.js:219` | Read | N | 404 | Not mounted (opt-in route absent) |
| GET | `/api/knowledge/:knowledgeKey/pages/:pageId` | `@scarlett/server/dist/knowledge-BxAzi7GS.js:248` | Read | N | 404 | Not mounted (opt-in route absent) |
| GET | `/api/knowledge/:knowledgeKey/graph` | `@scarlett/server/dist/knowledge-BxAzi7GS.js:347` | Read | N | 404 | Not mounted (opt-in route absent) |
| GET | `/api/knowledge/:knowledgeKey/link-counts` | `@scarlett/server/dist/knowledge-BxAzi7GS.js:293` | Read | N | 404 | Not mounted (opt-in route absent) |
| GET | `/api/knowledge/:knowledgeKey/pages/:pageId/links` | `@scarlett/server/dist/knowledge-BxAzi7GS.js:318` | Read | N | 404 | Not mounted (opt-in route absent) |
| GET | `/api/knowledge/:knowledgeKey/search` | `@scarlett/server/dist/knowledge-BxAzi7GS.js:378` | Read | N | 404 | Not mounted (opt-in route absent) |
| GET | `/api/knowledge/:knowledgeKey/activity` | `@scarlett/server/dist/knowledge-BxAzi7GS.js:406` | Read | N | 404 | Not mounted (opt-in route absent) |
| GET | `/api/knowledge/:knowledgeKey/events` | `@scarlett/server/dist/knowledge-BxAzi7GS.js:464` | Read | N | 404 | Not mounted (opt-in route absent) |
## Logs

| Method | Path | Handler chunk:line | Effect | Live LLM/provider | Curl status | Reachable in Scarlett? |
|---|---|---|---|---|---:|---|
| GET | `/api/logs/transports` | `@scarlett/server/dist/logs-EbPb9KkB.js:15` | Read | N | 200 | Mounted |
| GET | `/api/logs` | `@scarlett/server/dist/logs-EbPb9KkB.js:33` | Read | N | 400 | Mounted |
| GET | `/api/logs/:runId` | `@scarlett/server/dist/logs-EbPb9KkB.js:61` | Read | N | 400 | Mounted |
## MCP

| Method | Path | Handler chunk:line | Effect | Live LLM/provider | Curl status | Reachable in Scarlett? |
|---|---|---|---|---|---:|---|
| ALL | `/api/mcp` | `@scarlett/server/dist/routes-BZIBhu2P.js:790-829` | Mutating | N | 405 | Mounted |
| GET | `/api/mcp/builtin` | `@scarlett/server/dist/routes-BZIBhu2P.js:801` | Read | N | 200 | Mounted |
| GET | `/api/mcp/v0/servers` | `@scarlett/server/dist/mcp-C7rIfLyo.js:40` | Read | N | 200 | Mounted |
| GET | `/api/mcp/v0/servers/:id` | `@scarlett/server/dist/mcp-C7rIfLyo.js:88` | Read | N | 404 | Mounted |
| GET | `/api/mcp/:serverId/tools` | `@scarlett/server/dist/mcp-C7rIfLyo.js:113` | Read | N | 404 | Mounted |
| GET | `/api/mcp/:serverId/tools/:toolId` | `@scarlett/server/dist/mcp-C7rIfLyo.js:131` | Read | N | 404 | Mounted |
| POST | `/api/mcp/:serverId/tools/:toolId/execute` | `@scarlett/server/dist/mcp-C7rIfLyo.js:151` | Mutating | N | 400 | Mounted |
| GET | `/api/mcp/:serverId/resources` | `@scarlett/server/dist/mcp-C7rIfLyo.js:192` | Read | N | 404 | Mounted |
| POST | `/api/mcp/:serverId/resources/read` | `@scarlett/server/dist/mcp-C7rIfLyo.js:210` | Mutating | N | 400 | Mounted |
| GET | `/api/mcp/:serverId/events` | `@scarlett/server/dist/mcp-C7rIfLyo.js:295` | Read | N | 404 | Mounted |
| POST | `/api/mcp/:serverId/events/:eventName/poll` | `@scarlett/server/dist/mcp-C7rIfLyo.js:313` | Mutating | N | 400 | Mounted |
| POST | `/api/mcp/:serverId/events/:eventName/stream` | `@scarlett/server/dist/mcp-C7rIfLyo.js:341` | Mutating | Y | 400 | Mounted |
| POST | `/api/mcp/:serverId/events/:eventName/emit` | `@scarlett/server/dist/mcp-C7rIfLyo.js:408` | Mutating | N | 400 | Mounted |
| GET | `/api/mcp/:serverId/tasks` | `@scarlett/server/dist/mcp-C7rIfLyo.js:448` | Read | N | 404 | Mounted |
| POST | `/api/mcp/:serverId/tasks/find` | `@scarlett/server/dist/mcp-C7rIfLyo.js:497` | Mutating | N | 400 | Mounted |
| POST | `/api/mcp/:serverId/tasks/:taskKey/cancel` | `@scarlett/server/dist/mcp-C7rIfLyo.js:522` | Mutating | N | 400 | Mounted |
| POST | `/api/mcp/:serverId/tasks/:taskKey/input` | `@scarlett/server/dist/mcp-C7rIfLyo.js:546` | Mutating | N | 400 | Mounted |
| ALL | `/api/mcp/:serverId/mcp` | `@scarlett/server/dist/mcp-C7rIfLyo.js:571` | Mutating | N | 404 | Mounted |
| ALL | `/api/mcp/:serverId/sse` | `@scarlett/server/dist/mcp-C7rIfLyo.js:590` | Mutating | N | 404 | Mounted |
| POST | `/api/mcp/:serverId/messages` | `@scarlett/server/dist/mcp-C7rIfLyo.js:611` | Mutating | N | 400 | Mounted |
## Memory

| Method | Path | Handler chunk:line | Effect | Live LLM/provider | Curl status | Reachable in Scarlett? |
|---|---|---|---|---|---:|---|
| GET | `/api/memory/status` | `@scarlett/server/dist/memory-DxnBHWL1.js:334` | Read | N | 400 | Mounted |
| GET | `/api/memory/config` | `@scarlett/server/dist/memory-DxnBHWL1.js:496` | Read | N | 400 | Mounted |
| GET | `/api/memory/observational-memory` | `@scarlett/server/dist/memory-DxnBHWL1.js:550` | Read | N | 400 | Mounted |
| POST | `/api/memory/observational-memory/buffer-status` | `@scarlett/server/dist/memory-DxnBHWL1.js:675` | Mutating | N | 400 | Mounted |
| GET | `/api/memory/threads` | `@scarlett/server/dist/memory-DxnBHWL1.js:781` | Read | N | 200 | Mounted |
| GET | `/api/memory/threads/:threadId` | `@scarlett/server/dist/memory-DxnBHWL1.js:910` | Read | N | 404 | Mounted |
| GET | `/api/memory/threads/:threadId/messages` | `@scarlett/server/dist/memory-DxnBHWL1.js:1001` | Read | N | 404 | Mounted |
| GET | `/api/memory/threads/:threadId/working-memory` | `@scarlett/server/dist/memory-DxnBHWL1.js:1129` | Read | N | 400 | Mounted |
| GET | `/api/memory/working-memory` | `@scarlett/server/dist/memory-DxnBHWL1.js:1204` | Read | N | 400 | Mounted |
| POST | `/api/memory/save-messages` | `@scarlett/server/dist/memory-DxnBHWL1.js:1276` | Mutating | N | 400 | Mounted |
| POST | `/api/memory/threads` | `@scarlett/server/dist/memory-DxnBHWL1.js:781` | Mutating | N | 400 | Mounted |
| PATCH | `/api/memory/threads/:threadId` | `@scarlett/server/dist/memory-DxnBHWL1.js:910` | Mutating | N | 400 | Mounted |
| DELETE | `/api/memory/threads/:threadId` | `@scarlett/server/dist/memory-DxnBHWL1.js:910` | Mutating | N | 400 | Mounted |
| POST | `/api/memory/threads/:threadId/clone` | `@scarlett/server/dist/memory-DxnBHWL1.js:1582` | Mutating | N | 400 | Mounted |
| POST | `/api/memory/threads/:threadId/transfer` | `@scarlett/server/dist/memory-DxnBHWL1.js:1642` | Mutating | N | 400 | Mounted |
| POST | `/api/memory/threads/:threadId/working-memory` | `@scarlett/server/dist/memory-DxnBHWL1.js:1129` | Mutating | N | 400 | Mounted |
| POST | `/api/memory/messages/delete` | `@scarlett/server/dist/memory-DxnBHWL1.js:1769` | Mutating | N | 400 | Mounted |
| GET | `/api/memory/search` | `@scarlett/server/dist/memory-DxnBHWL1.js:1838` | Read | N | 400 | Mounted |
| GET | `/api/memory/network/status` | `@scarlett/server/dist/memory-DxnBHWL1.js:2016` | Read | N | 400 | Mounted |
| GET | `/api/memory/network/threads` | `@scarlett/server/dist/memory-DxnBHWL1.js:2028` | Read | N | 200 | Mounted |
| GET | `/api/memory/network/threads/:threadId` | `@scarlett/server/dist/memory-DxnBHWL1.js:2040` | Read | N | 404 | Mounted |
| GET | `/api/memory/network/threads/:threadId/messages` | `@scarlett/server/dist/memory-DxnBHWL1.js:2053` | Read | N | 404 | Mounted |
| POST | `/api/memory/network/save-messages` | `@scarlett/server/dist/memory-DxnBHWL1.js:2066` | Mutating | N | 400 | Mounted |
| POST | `/api/memory/network/threads` | `@scarlett/server/dist/memory-DxnBHWL1.js:2028` | Mutating | N | 400 | Mounted |
| PATCH | `/api/memory/network/threads/:threadId` | `@scarlett/server/dist/memory-DxnBHWL1.js:2040` | Mutating | N | 400 | Mounted |
| DELETE | `/api/memory/network/threads/:threadId` | `@scarlett/server/dist/memory-DxnBHWL1.js:2040` | Mutating | N | 400 | Mounted |
| POST | `/api/memory/network/messages/delete` | `@scarlett/server/dist/memory-DxnBHWL1.js:2119` | Mutating | N | 400 | Mounted |
## Observability

| Method | Path | Handler chunk:line | Effect | Live LLM/provider | Curl status | Reachable in Scarlett? |
|---|---|---|---|---|---:|---|
| GET | `/api/observability/traces` | `@scarlett/server/dist/observability-BkIqjp9o.js:114` | Read | N | 501 | Mounted |
| GET | `/api/observability/traces/light` | `@scarlett/server/dist/observability-BkIqjp9o.js:157` | Read | N | 501 | Mounted |
| GET | `/api/observability/branches` | `@scarlett/server/dist/observability-BkIqjp9o.js:201` | Read | N | 501 | Mounted |
| GET | `/api/observability/traces/:traceId/branches/:spanId` | `@scarlett/server/dist/observability-BkIqjp9o.js:237` | Read | N | 501 | Mounted |
| GET | `/api/observability/traces/:traceId` | `@scarlett/server/dist/observability-BkIqjp9o.js:266` | Read | N | 501 | Mounted |
| GET | `/api/observability/traces/:traceId/light` | `@scarlett/server/dist/observability-BkIqjp9o.js:290` | Read | N | 501 | Mounted |
| GET | `/api/observability/traces/:traceId/spans/:spanId` | `@scarlett/server/dist/observability-BkIqjp9o.js:317` | Read | N | 501 | Mounted |
| GET | `/api/observability/traces/:traceId/trajectory` | `@scarlett/server/dist/observability-BkIqjp9o.js:347` | Read | N | 501 | Mounted |
| POST | `/api/observability/traces/delete` | `@scarlett/server/dist/observability-BkIqjp9o.js:379` | Mutating | N | 400 | Mounted |
| POST | `/api/observability/traces/score` | `@scarlett/server/dist/observability-BkIqjp9o.js:400` | Mutating | N | 400 | Mounted |
| GET | `/api/observability/traces/:traceId/:spanId/scores` | `@scarlett/server/dist/observability-BkIqjp9o.js:433` | Read | N | 200 | Mounted |
| POST | `/api/observability/traces/query` | `@scarlett/server/dist/server/handlers/observability-shared.js:499` | Mutating | N | 400 | Mounted |
| POST | `/api/observability/traces/aggregate` | `@scarlett/server/dist/server/handlers/observability-shared.js:506` | Mutating | N | 400 | Mounted |
| POST | `/api/observability/spans/aggregate` | `@scarlett/server/dist/server/handlers/observability-shared.js:527` | Mutating | N | 400 | Mounted |
| POST | `/api/observability/threads/query` | `@scarlett/server/dist/server/handlers/observability-shared.js:513` | Mutating | N | 400 | Mounted |
| POST | `/api/observability/spans/query` | `@scarlett/server/dist/server/handlers/observability-shared.js:520` | Mutating | N | 400 | Mounted |
| POST | `/api/observability/traces/query/fields` | `@scarlett/server/dist/server/handlers/observability-shared.js:534` | Mutating | N | 400 | Mounted |
| POST | `/api/observability/traces/query/values` | `@scarlett/server/dist/server/handlers/observability-shared.js:541` | Mutating | N | 400 | Mounted |
| GET | `/api/observability/metrics` | `@scarlett/server/dist/server/handlers/observability-shared.js:548` | Read | N | 501 | Mounted |
| GET | `/api/observability/logs` | `@scarlett/server/dist/server/handlers/observability-shared.js:554` | Read | N | 501 | Mounted |
| GET | `/api/observability/scores` | `@scarlett/server/dist/server/handlers/observability-shared.js:560` | Read | N | 501 | Mounted |
| POST | `/api/observability/scores` | `@scarlett/server/dist/server/handlers/observability-shared.js:560` | Mutating | N | 400 | Mounted |
| DELETE | `/api/observability/scores` | `@scarlett/server/dist/server/handlers/observability-shared.js:560` | Mutating | N | 400 | Mounted |
| GET | `/api/observability/scores/:scoreId` | `@scarlett/server/dist/server/handlers/observability-shared.js:579` | Read | N | 501 | Mounted |
| POST | `/api/observability/scores/aggregate` | `@scarlett/server/dist/server/handlers/observability-shared.js:585` | Mutating | N | 400 | Mounted |
| POST | `/api/observability/scores/breakdown` | `@scarlett/server/dist/server/handlers/observability-shared.js:592` | Mutating | N | 400 | Mounted |
| POST | `/api/observability/scores/timeseries` | `@scarlett/server/dist/server/handlers/observability-shared.js:599` | Mutating | N | 400 | Mounted |
| POST | `/api/observability/scores/percentiles` | `@scarlett/server/dist/server/handlers/observability-shared.js:606` | Mutating | N | 400 | Mounted |
| GET | `/api/observability/feedback` | `@scarlett/server/dist/server/handlers/observability-shared.js:613` | Read | N | 501 | Mounted |
| GET | `/api/observability/feedback/:feedbackId` | `@scarlett/server/dist/server/handlers/observability-shared.js:619` | Read | N | 501 | Mounted |
| POST | `/api/observability/feedback` | `@scarlett/server/dist/server/handlers/observability-shared.js:613` | Mutating | N | 400 | Mounted |
| PUT | `/api/observability/feedback/:feedbackId` | `@scarlett/server/dist/server/handlers/observability-shared.js:619` | Mutating | N | 400 | Mounted |
| DELETE | `/api/observability/feedback` | `@scarlett/server/dist/server/handlers/observability-shared.js:613` | Mutating | N | 400 | Mounted |
| PATCH | `/api/observability/feedback/:feedbackId/review-status` | `@scarlett/server/dist/server/handlers/observability-shared.js:645` | Mutating | N | 400 | Mounted |
| POST | `/api/observability/feedback/aggregate` | `@scarlett/server/dist/server/handlers/observability-shared.js:652` | Mutating | N | 400 | Mounted |
| POST | `/api/observability/feedback/breakdown` | `@scarlett/server/dist/server/handlers/observability-shared.js:659` | Mutating | N | 400 | Mounted |
| POST | `/api/observability/feedback/timeseries` | `@scarlett/server/dist/server/handlers/observability-shared.js:666` | Mutating | N | 400 | Mounted |
| POST | `/api/observability/feedback/percentiles` | `@scarlett/server/dist/server/handlers/observability-shared.js:673` | Mutating | N | 400 | Mounted |
| POST | `/api/observability/metrics/aggregate` | `@scarlett/server/dist/server/handlers/observability-shared.js:680` | Mutating | N | 400 | Mounted |
| POST | `/api/observability/metrics/breakdown` | `@scarlett/server/dist/server/handlers/observability-shared.js:687` | Mutating | N | 400 | Mounted |
| POST | `/api/observability/metrics/timeseries` | `@scarlett/server/dist/server/handlers/observability-shared.js:694` | Mutating | N | 400 | Mounted |
| POST | `/api/observability/metrics/percentiles` | `@scarlett/server/dist/server/handlers/observability-shared.js:701` | Mutating | N | 400 | Mounted |
| GET | `/api/observability/discovery/metric-names` | `@scarlett/server/dist/server/handlers/observability-shared.js:708` | Read | N | 501 | Mounted |
| GET | `/api/observability/discovery/metric-label-keys` | `@scarlett/server/dist/server/handlers/observability-shared.js:714` | Read | N | 400 | Mounted |
| GET | `/api/observability/discovery/metric-label-values` | `@scarlett/server/dist/server/handlers/observability-shared.js:720` | Read | N | 400 | Mounted |
| GET | `/api/observability/discovery/entity-types` | `@scarlett/server/dist/server/handlers/observability-shared.js:726` | Read | N | 501 | Mounted |
| GET | `/api/observability/discovery/entity-names` | `@scarlett/server/dist/server/handlers/observability-shared.js:732` | Read | N | 501 | Mounted |
| GET | `/api/observability/discovery/service-names` | `@scarlett/server/dist/server/handlers/observability-shared.js:738` | Read | N | 501 | Mounted |
| GET | `/api/observability/discovery/environments` | `@scarlett/server/dist/server/handlers/observability-shared.js:744` | Read | N | 501 | Mounted |
| GET | `/api/observability/discovery/tags` | `@scarlett/server/dist/server/handlers/observability-shared.js:750` | Read | N | 501 | Mounted |
| GET | `/api/observability/capabilities` | `@scarlett/server/dist/server/handlers/observability-shared.js:756` | Read | N | 200 | Mounted |
## Processor providers

| Method | Path | Handler chunk:line | Effect | Live LLM/provider | Curl status | Reachable in Scarlett? |
|---|---|---|---|---|---:|---|
| GET | `/api/processor-providers` | `@scarlett/server/dist/server/handlers/processor-providers.js:12` | Read | N | 500 | Mounted |
| GET | `/api/processor-providers/:providerId` | `@scarlett/server/dist/server/handlers/processor-providers.js:38` | Read | N | 500 | Mounted |
## Processors

| Method | Path | Handler chunk:line | Effect | Live LLM/provider | Curl status | Reachable in Scarlett? |
|---|---|---|---|---|---:|---|
| GET | `/api/processors` | `@scarlett/server/dist/server/handlers/processors.js:96` | Read | N | 200 | Mounted |
| GET | `/api/processors/:processorId` | `@scarlett/server/dist/server/handlers/processors.js:138` | Read | N | 404 | Mounted |
| POST | `/api/processors/:processorId/execute` | `@scarlett/server/dist/server/handlers/processors.js:178` | Mutating | N | 400 | Mounted |
## Schedules

| Method | Path | Handler chunk:line | Effect | Live LLM/provider | Curl status | Reachable in Scarlett? |
|---|---|---|---|---|---:|---|
| GET | `/api/schedules` | `@scarlett/server/dist/schedules-CP8eVRES.js:391` | Read | N | 200 | Mounted |
| GET | `/api/schedules/:scheduleId` | `@scarlett/server/dist/schedules-CP8eVRES.js:416` | Read | N | 404 | Mounted |
| POST | `/api/schedules` | `@scarlett/server/dist/schedules-CP8eVRES.js:391` | Mutating | N | 400 | Mounted |
| PATCH | `/api/schedules/:scheduleId` | `@scarlett/server/dist/schedules-CP8eVRES.js:416` | Mutating | N | 400 | Mounted |
| DELETE | `/api/schedules/:scheduleId` | `@scarlett/server/dist/schedules-CP8eVRES.js:416` | Mutating | N | 400 | Mounted |
| GET | `/api/schedules/:scheduleId/triggers` | `@scarlett/server/dist/schedules-CP8eVRES.js:596` | Read | N | 200 | Mounted |
| POST | `/api/schedules/:scheduleId/pause` | `@scarlett/server/dist/schedules-CP8eVRES.js:551` | Mutating | N | 400 | Mounted |
| POST | `/api/schedules/:scheduleId/resume` | `@scarlett/server/dist/schedules-CP8eVRES.js:566` | Mutating | N | 400 | Mounted |
| POST | `/api/schedules/:scheduleId/run` | `@scarlett/server/dist/schedules-CP8eVRES.js:581` | Mutating | N | 400 | Mounted |
## Scores

| Method | Path | Handler chunk:line | Effect | Live LLM/provider | Curl status | Reachable in Scarlett? |
|---|---|---|---|---|---:|---|
| GET | `/api/scores/scorers` | `@scarlett/server/dist/scores-e2wpnbas.js:107` | Read | N | 200 | Mounted |
| GET | `/api/scores/scorers/:scorerId` | `@scarlett/server/dist/scores-e2wpnbas.js:123` | Read | N | 200 | Mounted |
| GET | `/api/scores/run/:runId` | `@scarlett/server/dist/scores-e2wpnbas.js:142` | Read | N | 200 | Mounted |
| GET | `/api/scores/scorer/:scorerId` | `@scarlett/server/dist/scores-e2wpnbas.js:184` | Read | N | 200 | Mounted |
| GET | `/api/scores/entity/:entityType/:entityId` | `@scarlett/server/dist/scores-e2wpnbas.js:230` | Read | N | 200 | Mounted |
| POST | `/api/scores` | `@scarlett/server/dist/scores-e2wpnbas.js:281` | Mutating | N | 400 | Mounted |
## Stored resources

| Method | Path | Handler chunk:line | Effect | Live LLM/provider | Curl status | Reachable in Scarlett? |
|---|---|---|---|---|---:|---|
| GET | `/api/stored/agents` | `@scarlett/server/dist/server/handlers/stored-agents.js:163` | Read | N | 200 | Mounted |
| POST | `/api/stored/agents/preview-instructions` | `@scarlett/server/dist/server/handlers/stored-agents.js:843` | Mutating | N | 400 | Mounted |
| GET | `/api/stored/agents/:storedAgentId/dependents` | `@scarlett/server/dist/server/handlers/stored-agents.js:771` | Read | N | 404 | Mounted |
| POST | `/api/stored/agents/:storedAgentId/export` | `@scarlett/server/dist/server/handlers/stored-agents.js:307` | Mutating | N | 400 | Mounted |
| POST | `/api/stored/agents/:storedAgentId/change-request` | `@scarlett/server/dist/server/handlers/stored-agents.js:331` | Mutating | N | 400 | Mounted |
| GET | `/api/stored/agents/:storedAgentId` | `@scarlett/server/dist/server/handlers/stored-agents.js:385` | Read | N | 404 | Mounted |
| POST | `/api/stored/agents` | `@scarlett/server/dist/server/handlers/stored-agents.js:163` | Mutating | N | 400 | Mounted |
| PATCH | `/api/stored/agents/:storedAgentId` | `@scarlett/server/dist/server/handlers/stored-agents.js:385` | Mutating | N | 400 | Mounted |
| DELETE | `/api/stored/agents/:storedAgentId` | `@scarlett/server/dist/server/handlers/stored-agents.js:385` | Mutating | N | 400 | Mounted |
| GET | `/api/stored/agents/:agentId/versions` | `@scarlett/server/dist/server/handlers/agent-versions.js:57` | Read | N | 404 | Mounted |
| POST | `/api/stored/agents/:agentId/versions` | `@scarlett/server/dist/server/handlers/agent-versions.js:57` | Mutating | N | 400 | Mounted |
| GET | `/api/stored/agents/:agentId/versions/compare` | `@scarlett/server/dist/server/handlers/agent-versions.js:301` | Read | N | 400 | Mounted |
| GET | `/api/stored/agents/:agentId/versions/:versionId` | `@scarlett/server/dist/server/handlers/agent-versions.js:140` | Read | N | 404 | Mounted |
| POST | `/api/stored/agents/:agentId/versions/:versionId/activate` | `@scarlett/server/dist/server/handlers/agent-versions.js:171` | Mutating | N | 400 | Mounted |
| POST | `/api/stored/agents/:agentId/versions/:versionId/restore` | `@scarlett/server/dist/server/handlers/agent-versions.js:218` | Mutating | N | 400 | Mounted |
| DELETE | `/api/stored/agents/:agentId/versions/:versionId` | `@scarlett/server/dist/server/handlers/agent-versions.js:140` | Mutating | N | 400 | Mounted |
| PUT | `/api/stored/agents/:storedAgentId/favorite` | `@scarlett/server/dist/server/handlers/stored-agent-favorites.js:30` | Mutating | N | 400 | Mounted |
| DELETE | `/api/stored/agents/:storedAgentId/favorite` | `@scarlett/server/dist/server/handlers/stored-agent-favorites.js:30` | Mutating | N | 400 | Mounted |
| GET | `/api/stored/workflows` | `@scarlett/server/dist/dynamic-workflows-DF9X_oDG.js:215` | Read | N | 200 | Mounted |
| POST | `/api/stored/workflows` | `@scarlett/server/dist/dynamic-workflows-DF9X_oDG.js:215` | Mutating | N | 400 | Mounted |
| GET | `/api/stored/workflows/:dynamicWorkflowId` | `@scarlett/server/dist/dynamic-workflows-DF9X_oDG.js:248` | Read | N | 404 | Mounted |
| DELETE | `/api/stored/workflows/:dynamicWorkflowId` | `@scarlett/server/dist/dynamic-workflows-DF9X_oDG.js:248` | Mutating | N | 400 | Mounted |
| GET | `/api/stored/mcp-clients` | `@scarlett/server/dist/server/handlers/stored-mcp-clients.js:14` | Read | N | 200 | Mounted |
| GET | `/api/stored/mcp-clients/:storedMCPClientId` | `@scarlett/server/dist/server/handlers/stored-mcp-clients.js:47` | Read | N | 404 | Mounted |
| POST | `/api/stored/mcp-clients` | `@scarlett/server/dist/server/handlers/stored-mcp-clients.js:14` | Mutating | N | 400 | Mounted |
| PATCH | `/api/stored/mcp-clients/:storedMCPClientId` | `@scarlett/server/dist/server/handlers/stored-mcp-clients.js:47` | Mutating | N | 400 | Mounted |
| DELETE | `/api/stored/mcp-clients/:storedMCPClientId` | `@scarlett/server/dist/server/handlers/stored-mcp-clients.js:47` | Mutating | N | 400 | Mounted |
| GET | `/api/stored/mcp-clients/:mcpClientId/versions` | `@scarlett/server/dist/server/handlers/mcp-client-versions.js:13` | Read | N | 404 | Mounted |
| POST | `/api/stored/mcp-clients/:mcpClientId/versions` | `@scarlett/server/dist/server/handlers/mcp-client-versions.js:13` | Mutating | N | 400 | Mounted |
| GET | `/api/stored/mcp-clients/:mcpClientId/versions/compare` | `@scarlett/server/dist/server/handlers/mcp-client-versions.js:241` | Read | N | 400 | Mounted |
| GET | `/api/stored/mcp-clients/:mcpClientId/versions/:versionId` | `@scarlett/server/dist/server/handlers/mcp-client-versions.js:89` | Read | N | 404 | Mounted |
| POST | `/api/stored/mcp-clients/:mcpClientId/versions/:versionId/activate` | `@scarlett/server/dist/server/handlers/mcp-client-versions.js:119` | Mutating | N | 400 | Mounted |
| POST | `/api/stored/mcp-clients/:mcpClientId/versions/:versionId/restore` | `@scarlett/server/dist/server/handlers/mcp-client-versions.js:160` | Mutating | N | 400 | Mounted |
| DELETE | `/api/stored/mcp-clients/:mcpClientId/versions/:versionId` | `@scarlett/server/dist/server/handlers/mcp-client-versions.js:89` | Mutating | N | 400 | Mounted |
| GET | `/api/stored/prompt-blocks` | `@scarlett/server/dist/server/handlers/stored-prompt-blocks.js:25` | Read | N | 200 | Mounted |
| GET | `/api/stored/prompt-blocks/:storedPromptBlockId` | `@scarlett/server/dist/server/handlers/stored-prompt-blocks.js:69` | Read | N | 404 | Mounted |
| POST | `/api/stored/prompt-blocks` | `@scarlett/server/dist/server/handlers/stored-prompt-blocks.js:25` | Mutating | N | 400 | Mounted |
| PATCH | `/api/stored/prompt-blocks/:storedPromptBlockId` | `@scarlett/server/dist/server/handlers/stored-prompt-blocks.js:69` | Mutating | N | 400 | Mounted |
| DELETE | `/api/stored/prompt-blocks/:storedPromptBlockId` | `@scarlett/server/dist/server/handlers/stored-prompt-blocks.js:69` | Mutating | N | 400 | Mounted |
| GET | `/api/stored/prompt-blocks/:promptBlockId/versions` | `@scarlett/server/dist/server/handlers/prompt-block-versions.js:19` | Read | N | 404 | Mounted |
| POST | `/api/stored/prompt-blocks/:promptBlockId/versions` | `@scarlett/server/dist/server/handlers/prompt-block-versions.js:19` | Mutating | N | 400 | Mounted |
| GET | `/api/stored/prompt-blocks/:promptBlockId/versions/compare` | `@scarlett/server/dist/server/handlers/prompt-block-versions.js:247` | Read | N | 400 | Mounted |
| GET | `/api/stored/prompt-blocks/:promptBlockId/versions/:versionId` | `@scarlett/server/dist/server/handlers/prompt-block-versions.js:95` | Read | N | 404 | Mounted |
| POST | `/api/stored/prompt-blocks/:promptBlockId/versions/:versionId/activate` | `@scarlett/server/dist/server/handlers/prompt-block-versions.js:125` | Mutating | N | 400 | Mounted |
| POST | `/api/stored/prompt-blocks/:promptBlockId/versions/:versionId/restore` | `@scarlett/server/dist/server/handlers/prompt-block-versions.js:166` | Mutating | N | 400 | Mounted |
| DELETE | `/api/stored/prompt-blocks/:promptBlockId/versions/:versionId` | `@scarlett/server/dist/server/handlers/prompt-block-versions.js:95` | Mutating | N | 400 | Mounted |
| GET | `/api/stored/scorers` | `@scarlett/server/dist/server/handlers/stored-scorers.js:24` | Read | N | 200 | Mounted |
| GET | `/api/stored/scorers/:storedScorerId` | `@scarlett/server/dist/server/handlers/stored-scorers.js:57` | Read | N | 404 | Mounted |
| POST | `/api/stored/scorers` | `@scarlett/server/dist/server/handlers/stored-scorers.js:24` | Mutating | N | 400 | Mounted |
| PATCH | `/api/stored/scorers/:storedScorerId` | `@scarlett/server/dist/server/handlers/stored-scorers.js:57` | Mutating | N | 400 | Mounted |
| DELETE | `/api/stored/scorers/:storedScorerId` | `@scarlett/server/dist/server/handlers/stored-scorers.js:57` | Mutating | N | 400 | Mounted |
| GET | `/api/stored/scorers/:scorerId/versions` | `@scarlett/server/dist/server/handlers/scorer-versions.js:23` | Read | N | 404 | Mounted |
| POST | `/api/stored/scorers/:scorerId/versions` | `@scarlett/server/dist/server/handlers/scorer-versions.js:23` | Mutating | N | 400 | Mounted |
| GET | `/api/stored/scorers/:scorerId/versions/compare` | `@scarlett/server/dist/server/handlers/scorer-versions.js:251` | Read | N | 400 | Mounted |
| GET | `/api/stored/scorers/:scorerId/versions/:versionId` | `@scarlett/server/dist/server/handlers/scorer-versions.js:99` | Read | N | 404 | Mounted |
| POST | `/api/stored/scorers/:scorerId/versions/:versionId/activate` | `@scarlett/server/dist/server/handlers/scorer-versions.js:129` | Mutating | N | 400 | Mounted |
| POST | `/api/stored/scorers/:scorerId/versions/:versionId/restore` | `@scarlett/server/dist/server/handlers/scorer-versions.js:170` | Mutating | N | 400 | Mounted |
| DELETE | `/api/stored/scorers/:scorerId/versions/:versionId` | `@scarlett/server/dist/server/handlers/scorer-versions.js:99` | Mutating | N | 400 | Mounted |
| GET | `/api/stored/workspaces` | `@scarlett/server/dist/server/handlers/stored-workspaces.js:13` | Read | N | 200 | Mounted |
| GET | `/api/stored/workspaces/:storedWorkspaceId` | `@scarlett/server/dist/server/handlers/stored-workspaces.js:60` | Read | N | 404 | Mounted |
| POST | `/api/stored/workspaces` | `@scarlett/server/dist/server/handlers/stored-workspaces.js:13` | Mutating | N | 400 | Mounted |
| PATCH | `/api/stored/workspaces/:storedWorkspaceId` | `@scarlett/server/dist/server/handlers/stored-workspaces.js:60` | Mutating | N | 400 | Mounted |
| DELETE | `/api/stored/workspaces/:storedWorkspaceId` | `@scarlett/server/dist/server/handlers/stored-workspaces.js:60` | Mutating | N | 400 | Mounted |
| GET | `/api/stored/skills` | `@scarlett/server/dist/server/handlers/stored-skills.js:53` | Read | N | 200 | Mounted |
| GET | `/api/stored/skills/:storedSkillId` | `@scarlett/server/dist/server/handlers/stored-skills.js:155` | Read | N | 404 | Mounted |
| POST | `/api/stored/skills` | `@scarlett/server/dist/server/handlers/stored-skills.js:53` | Mutating | N | 400 | Mounted |
| PATCH | `/api/stored/skills/:storedSkillId` | `@scarlett/server/dist/server/handlers/stored-skills.js:155` | Mutating | N | 400 | Mounted |
| DELETE | `/api/stored/skills/:storedSkillId` | `@scarlett/server/dist/server/handlers/stored-skills.js:155` | Mutating | N | 400 | Mounted |
| POST | `/api/stored/skills/:storedSkillId/publish` | `@scarlett/server/dist/server/handlers/stored-skills.js:360` | Mutating | N | 400 | Mounted |
| PUT | `/api/stored/skills/:storedSkillId/favorite` | `@scarlett/server/dist/server/handlers/stored-skill-favorites.js:30` | Mutating | N | 400 | Mounted |
| DELETE | `/api/stored/skills/:storedSkillId/favorite` | `@scarlett/server/dist/server/handlers/stored-skill-favorites.js:30` | Mutating | N | 400 | Mounted |
## System

| Method | Path | Handler chunk:line | Effect | Live LLM/provider | Curl status | Reachable in Scarlett? |
|---|---|---|---|---|---:|---|
| GET | `/api/system/packages` | `@scarlett/server/dist/server/handlers/system.js:97` | Read | N | 200 | Mounted |
| GET | `/api/system/api-schema` | `@scarlett/server/dist/server/handlers/system.js:83` | Read | N | 200 | Mounted |
## Tool providers

| Method | Path | Handler chunk:line | Effect | Live LLM/provider | Curl status | Reachable in Scarlett? |
|---|---|---|---|---|---:|---|
| GET | `/api/tool-providers` | `@scarlett/server/dist/server/handlers/tool-providers.js:71` | Read | N | 500 | Mounted |
| GET | `/api/tool-providers/:providerId/toolkits` | `@scarlett/server/dist/server/handlers/tool-providers.js:96` | Read | N | 500 | Mounted |
| GET | `/api/tool-providers/:providerId/tools` | `@scarlett/server/dist/server/handlers/tool-providers.js:120` | Read | N | 500 | Mounted |
| GET | `/api/tool-providers/:providerId/tools/:toolSlug/schema` | `@scarlett/server/dist/server/handlers/tool-providers.js:149` | Read | N | 500 | Mounted |
| POST | `/api/tool-providers/:providerId/authorize` | `@scarlett/server/dist/server/handlers/tool-providers.js:175` | Mutating | N | 400 | Mounted |
| GET | `/api/tool-providers/:providerId/auth-status/:authId` | `@scarlett/server/dist/server/handlers/tool-providers.js:234` | Read | N | 500 | Mounted |
| POST | `/api/tool-providers/:providerId/connection-status` | `@scarlett/server/dist/server/handlers/tool-providers.js:257` | Mutating | N | 400 | Mounted |
| GET | `/api/tool-providers/:providerId/connections` | `@scarlett/server/dist/server/handlers/tool-providers.js:283` | Read | N | 400 | Mounted |
| GET | `/api/tool-providers/:providerId/connection-fields` | `@scarlett/server/dist/server/handlers/tool-providers.js:377` | Read | N | 400 | Mounted |
| DELETE | `/api/tool-providers/:providerId/connections/:connectionId` | `@scarlett/server/dist/server/handlers/tool-providers.js:404` | Mutating | N | 400 | Mounted |
| PATCH | `/api/tool-providers/:providerId/connections/:connectionId` | `@scarlett/server/dist/server/handlers/tool-providers.js:404` | Mutating | N | 400 | Mounted |
| GET | `/api/tool-providers/:providerId/connections/:connectionId/usage` | `@scarlett/server/dist/server/handlers/tool-providers.js:510` | Read | N | 500 | Mounted |
| GET | `/api/tool-providers/:providerId/health` | `@scarlett/server/dist/server/handlers/tool-providers.js:553` | Read | N | 500 | Mounted |
## Tools

| Method | Path | Handler chunk:line | Effect | Live LLM/provider | Curl status | Reachable in Scarlett? |
|---|---|---|---|---|---:|---|
| GET | `/api/tools` | `@scarlett/server/dist/tools-B7fo5-OU.js:103` | Read | N | 200 | Mounted |
| GET | `/api/tools/:toolId` | `@scarlett/server/dist/tools-B7fo5-OU.js:155` | Read | N | 404 | Mounted |
| POST | `/api/tools/:toolId/execute` | `@scarlett/server/dist/tools-B7fo5-OU.js:185` | Mutating | Y | 400 | Mounted |
## v1

| Method | Path | Handler chunk:line | Effect | Live LLM/provider | Curl status | Reachable in Scarlett? |
|---|---|---|---|---|---:|---|
| POST | `/api/v1/responses` | `@scarlett/server/dist/responses-DZTRtEIc.js:496` | Mutating | N | 400 | Mounted |
| GET | `/api/v1/responses/:responseId` | `@scarlett/server/dist/responses-DZTRtEIc.js:578` | Read | N | 404 | Mounted |
| DELETE | `/api/v1/responses/:responseId` | `@scarlett/server/dist/responses-DZTRtEIc.js:578` | Mutating | N | 400 | Mounted |
| POST | `/api/v1/conversations` | `@scarlett/server/dist/conversations-CNrEdB08.js:42` | Mutating | N | 400 | Mounted |
| GET | `/api/v1/conversations/:conversationId` | `@scarlett/server/dist/conversations-CNrEdB08.js:84` | Read | N | 404 | Mounted |
| GET | `/api/v1/conversations/:conversationId/items` | `@scarlett/server/dist/conversations-CNrEdB08.js:109` | Read | N | 404 | Mounted |
| DELETE | `/api/v1/conversations/:conversationId` | `@scarlett/server/dist/conversations-CNrEdB08.js:84` | Mutating | N | 400 | Mounted |
## Vector

| Method | Path | Handler chunk:line | Effect | Live LLM/provider | Curl status | Reachable in Scarlett? |
|---|---|---|---|---|---:|---|
| POST | `/api/vector/:vectorName/upsert` | `@scarlett/server/dist/vector-Bz-glead.js:120` | Mutating | N | 400 | Mounted |
| POST | `/api/vector/:vectorName/create-index` | `@scarlett/server/dist/vector-Bz-glead.js:146` | Mutating | N | 400 | Mounted |
| POST | `/api/vector/:vectorName/query` | `@scarlett/server/dist/vector-Bz-glead.js:177` | Mutating | N | 400 | Mounted |
| GET | `/api/vector/:vectorName/indexes` | `@scarlett/server/dist/vector-Bz-glead.js:204` | Read | N | 404 | Mounted |
| GET | `/api/vector/:vectorName/indexes/:indexName` | `@scarlett/server/dist/vector-Bz-glead.js:222` | Read | N | 404 | Mounted |
| DELETE | `/api/vector/:vectorName/indexes/:indexName` | `@scarlett/server/dist/vector-Bz-glead.js:222` | Mutating | N | 400 | Mounted |
## Vectors

| Method | Path | Handler chunk:line | Effect | Live LLM/provider | Curl status | Reachable in Scarlett? |
|---|---|---|---|---|---:|---|
| GET | `/api/vectors` | `@scarlett/server/dist/vector-Bz-glead.js:266` | Read | N | 200 | Mounted |
## Workflows

| Method | Path | Handler chunk:line | Effect | Live LLM/provider | Curl status | Reachable in Scarlett? |
|---|---|---|---|---|---:|---|
| GET | `/api/workflows` | `@scarlett/server/dist/workflows-BgvRRJka.js:143` | Read | N | 200 | Mounted |
| GET | `/api/workflows/run-counts` | `@scarlett/server/dist/workflows-BgvRRJka.js:191` | Read | N | 200 | Mounted |
| GET | `/api/workflows/:workflowId` | `@scarlett/server/dist/workflows-BgvRRJka.js:259` | Read | N | 404 | Mounted |
| GET | `/api/workflows/:workflowId/runs` | `@scarlett/server/dist/workflows-BgvRRJka.js:287` | Read | N | 404 | Mounted |
| GET | `/api/workflows/:workflowId/runs/:runId` | `@scarlett/server/dist/workflows-BgvRRJka.js:353` | Read | N | 404 | Mounted |
| DELETE | `/api/workflows/:workflowId/runs/:runId` | `@scarlett/server/dist/workflows-BgvRRJka.js:353` | Mutating | N | 400 | Mounted |
| POST | `/api/workflows/:workflowId/create-run` | `@scarlett/server/dist/workflows-BgvRRJka.js:422` | Mutating | N | 400 | Mounted |
| POST | `/api/workflows/:workflowId/stream` | `@scarlett/server/dist/workflows-BgvRRJka.js:458` | Mutating | Y | 400 | Mounted |
| POST | `/api/workflows/:workflowId/resume-stream` | `@scarlett/server/dist/workflows-BgvRRJka.js:501` | Mutating | N | 400 | Mounted |
| POST | `/api/workflows/:workflowId/start-async` | `@scarlett/server/dist/workflows-BgvRRJka.js:546` | Mutating | N | 400 | Mounted |
| POST | `/api/workflows/:workflowId/start` | `@scarlett/server/dist/workflows-BgvRRJka.js:588` | Mutating | N | 400 | Mounted |
| POST | `/api/workflows/:workflowId/observe` | `@scarlett/server/dist/workflows-BgvRRJka.js:631` | Mutating | N | 400 | Mounted |
| POST | `/api/workflows/:workflowId/resume-async` | `@scarlett/server/dist/workflows-BgvRRJka.js:673` | Mutating | N | 400 | Mounted |
| POST | `/api/workflows/:workflowId/resume-no-wait` | `@scarlett/server/dist/workflows-BgvRRJka.js:725` | Mutating | N | 400 | Mounted |
| POST | `/api/workflows/:workflowId/resume` | `@scarlett/server/dist/workflows-BgvRRJka.js:762` | Mutating | N | 400 | Mounted |
| POST | `/api/workflows/:workflowId/runs/:runId/cancel` | `@scarlett/server/dist/workflows-BgvRRJka.js:1065` | Mutating | N | 400 | Mounted |
| POST | `/api/workflows/:workflowId/time-travel` | `@scarlett/server/dist/workflows-BgvRRJka.js:979` | Mutating | N | 400 | Mounted |
| POST | `/api/workflows/:workflowId/time-travel-async` | `@scarlett/server/dist/workflows-BgvRRJka.js:942` | Mutating | N | 400 | Mounted |
| POST | `/api/workflows/:workflowId/time-travel-stream` | `@scarlett/server/dist/workflows-BgvRRJka.js:1022` | Mutating | N | 400 | Mounted |
| POST | `/api/workflows/:workflowId/restart` | `@scarlett/server/dist/workflows-BgvRRJka.js:842` | Mutating | N | 400 | Mounted |
| POST | `/api/workflows/:workflowId/restart-async` | `@scarlett/server/dist/workflows-BgvRRJka.js:805` | Mutating | N | 400 | Mounted |
| POST | `/api/workflows/:workflowId/restart-all-active-workflow-runs` | `@scarlett/server/dist/workflows-BgvRRJka.js:911` | Mutating | N | 400 | Mounted |
| POST | `/api/workflows/:workflowId/restart-all-active-workflow-runs-async` | `@scarlett/server/dist/workflows-BgvRRJka.js:885` | Mutating | N | 400 | Mounted |
| POST | `/api/workflows/:workflowId/runs/:runId/steps/execute` | `@scarlett/server/dist/workflows-BgvRRJka.js:1223` | Mutating | N | 400 | Mounted |
| POST | `/api/workflows/events` | `@scarlett/server/dist/workflows-BgvRRJka.js:1327` | Mutating | N | 400 | Mounted |
| POST | `/api/workflows/:workflowId/stream-legacy` | `@scarlett/server/dist/workflows-BgvRRJka.js:1103` | Mutating | N | 400 | Mounted |
| POST | `/api/workflows/:workflowId/observe-stream-legacy` | `@scarlett/server/dist/workflows-BgvRRJka.js:1148` | Mutating | N | 400 | Mounted |
## Workspaces

| Method | Path | Handler chunk:line | Effect | Live LLM/provider | Curl status | Reachable in Scarlett? |
|---|---|---|---|---|---:|---|
| GET | `/api/workspaces` | `@scarlett/server/dist/workspace-CgIZRc2P.js:205` | Read | N | 200 | Mounted |
| GET | `/api/workspaces/:workspaceId` | `@scarlett/server/dist/workspace-CgIZRc2P.js:306` | Read | N | 200 | Mounted |
| GET | `/api/workspaces/:workspaceId/fs/read` | `@scarlett/server/dist/workspace-CgIZRc2P.js:374` | Read | N | 400 | Mounted |
| POST | `/api/workspaces/:workspaceId/fs/write` | `@scarlett/server/dist/workspace-CgIZRc2P.js:403` | Mutating | N | 400 | Mounted |
| GET | `/api/workspaces/:workspaceId/fs/list` | `@scarlett/server/dist/workspace-CgIZRc2P.js:433` | Read | N | 400 | Mounted |
| DELETE | `/api/workspaces/:workspaceId/fs/delete` | `@scarlett/server/dist/workspace-CgIZRc2P.js:464` | Mutating | N | 400 | Mounted |
| POST | `/api/workspaces/:workspaceId/fs/mkdir` | `@scarlett/server/dist/workspace-CgIZRc2P.js:501` | Mutating | N | 400 | Mounted |
| GET | `/api/workspaces/:workspaceId/fs/stat` | `@scarlett/server/dist/workspace-CgIZRc2P.js:529` | Read | N | 400 | Mounted |
| GET | `/api/workspaces/:workspaceId/search` | `@scarlett/server/dist/workspace-CgIZRc2P.js:561` | Read | N | 400 | Mounted |
| POST | `/api/workspaces/:workspaceId/index` | `@scarlett/server/dist/workspace-CgIZRc2P.js:612` | Mutating | N | 400 | Mounted |
| GET | `/api/workspaces/:workspaceId/skills/search` | `@scarlett/server/dist/workspace-CgIZRc2P.js:792` | Read | N | 400 | Mounted |
| GET | `/api/workspaces/:workspaceId/skills` | `@scarlett/server/dist/workspace-CgIZRc2P.js:641` | Read | N | 200 | Mounted |
| GET | `/api/workspaces/:workspaceId/skills/:skillName` | `@scarlett/server/dist/workspace-CgIZRc2P.js:691` | Read | N | 404 | Mounted |
| GET | `/api/workspaces/:workspaceId/skills/:skillName/references` | `@scarlett/server/dist/workspace-CgIZRc2P.js:729` | Read | N | 404 | Mounted |
| GET | `/api/workspaces/:workspaceId/skills/:skillName/references/:referencePath` | `@scarlett/server/dist/workspace-CgIZRc2P.js:759` | Read | N | 404 | Mounted |
| GET | `/api/workspaces/:workspaceId/skills-sh/search` | `@scarlett/server/dist/workspace-CgIZRc2P.js:836` | Read | N | 400 | Mounted |
| GET | `/api/workspaces/:workspaceId/skills-sh/popular` | `@scarlett/server/dist/workspace-CgIZRc2P.js:872` | Read | N | 500 | Mounted |
| GET | `/api/workspaces/:workspaceId/skills-sh/preview` | `@scarlett/server/dist/workspace-CgIZRc2P.js:944` | Read | N | 400 | Mounted |
| POST | `/api/workspaces/:workspaceId/skills-sh/install` | `@scarlett/server/dist/workspace-CgIZRc2P.js:972` | Mutating | N | 400 | Mounted |
| POST | `/api/workspaces/:workspaceId/skills-sh/remove` | `@scarlett/server/dist/workspace-CgIZRc2P.js:1036` | Mutating | N | 400 | Mounted |
| POST | `/api/workspaces/:workspaceId/skills-sh/update` | `@scarlett/server/dist/workspace-CgIZRc2P.js:1077` | Mutating | N | 400 | Mounted |
