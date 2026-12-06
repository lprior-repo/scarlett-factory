# Mastra `/api/*` route census

Source of truth: installed `@mastra/server` under `node_modules/@mastra/deployer/node_modules/@mastra/server/dist`. `routes-BZIBhu2P.js:1293-1333` composes `ALL_SERVER_ROUTES` and filters the opt-in routes into `SERVER_ROUTES`; deployer mounts the registry in `node_modules/@mastra/deployer/dist/server/index.js:5177`. Scarlett configuration is `src/mastra/index.ts:131-171` (LocalFactoryAuth, Pg storage, no `knowledge` option). The runtime curl statuses are from the shipped app started in the disposable bwrap lab (`--unshare-net`, disposable PostgreSQL). The route list probe substituted `probe` for path parameters, sent invalid JSON `{` to body-method routes to stop before handler mutation, and used GET for `ALL` routes; status codes are the observed results. `Y` means handler source directly invokes a model/provider/tool/speech call; it does not mean the probe executed that operation. `N` means no such call is made in the handler. Mounted routes may return errors when Scarlett does not configure the associated feature.

Default registry routes: 444; opt-in routes: 9; deployer-owned browser routes: 3; total entries: 456.

## A2A

| Method | Path | Handler chunk:line | Effect | Live LLM/provider | Curl status | Reachable in Scarlett? |
|---|---|---|---|---|---:|---|
| GET | `/api/.well-known/:agentId/agent-card.json` | `@mastra/server/dist/a2a-DYsJO-go.js:2080` | Read | N | 404 | Mounted |
## A2A

| Method | Path | Handler chunk:line | Effect | Live LLM/provider | Curl status | Reachable in Scarlett? |
|---|---|---|---|---|---:|---|
| POST | `/api/a2a/:agentId` | `@mastra/server/dist/a2a-DYsJO-go.js:2119` | Mutating | N | 400 | Mounted |
## Agent builder

| Method | Path | Handler chunk:line | Effect | Live LLM/provider | Curl status | Reachable in Scarlett? |
|---|---|---|---|---|---:|---|
| GET | `/api/agent-builder` | `@mastra/server/dist/agent-builder-BzgkZkc7.js:45` | Read | N | 200 | Mounted |
| GET | `/api/agent-builder/:actionId` | `@mastra/server/dist/agent-builder-BzgkZkc7.js:69` | Read | N | 400 | Mounted |
| GET | `/api/agent-builder/:actionId/runs` | `@mastra/server/dist/agent-builder-BzgkZkc7.js:101` | Read | N | 400 | Mounted |
| GET | `/api/agent-builder/:actionId/runs/:runId` | `@mastra/server/dist/agent-builder-BzgkZkc7.js:134` | Read | N | 400 | Mounted |
| POST | `/api/agent-builder/:actionId/create-run` | `@mastra/server/dist/agent-builder-BzgkZkc7.js:171` | Mutating | N | 400 | Mounted |
| POST | `/api/agent-builder/:actionId/stream` | `@mastra/server/dist/agent-builder-BzgkZkc7.js:207` | Mutating | N | 400 | Mounted |
| POST | `/api/agent-builder/:actionId/stream-legacy` | `@mastra/server/dist/agent-builder-BzgkZkc7.js:555` | Mutating | N | 400 | Mounted |
| POST | `/api/agent-builder/:actionId/start-async` | `@mastra/server/dist/agent-builder-BzgkZkc7.js:245` | Mutating | N | 400 | Mounted |
| POST | `/api/agent-builder/:actionId/start` | `@mastra/server/dist/agent-builder-BzgkZkc7.js:283` | Mutating | N | 400 | Mounted |
| POST | `/api/agent-builder/:actionId/observe` | `@mastra/server/dist/agent-builder-BzgkZkc7.js:321` | Mutating | N | 400 | Mounted |
| POST | `/api/agent-builder/:actionId/observe-stream-legacy` | `@mastra/server/dist/agent-builder-BzgkZkc7.js:593` | Mutating | N | 400 | Mounted |
| POST | `/api/agent-builder/:actionId/resume-async` | `@mastra/server/dist/agent-builder-BzgkZkc7.js:357` | Mutating | N | 400 | Mounted |
| POST | `/api/agent-builder/:actionId/resume-no-wait` | `@mastra/server/dist/agent-builder-BzgkZkc7.js:403` | Mutating | N | 400 | Mounted |
| POST | `/api/agent-builder/:actionId/resume` | `@mastra/server/dist/agent-builder-BzgkZkc7.js:442` | Mutating | N | 400 | Mounted |
| POST | `/api/agent-builder/:actionId/resume-stream` | `@mastra/server/dist/agent-builder-BzgkZkc7.js:481` | Mutating | N | 400 | Mounted |
| POST | `/api/agent-builder/:actionId/runs/:runId/cancel` | `@mastra/server/dist/agent-builder-BzgkZkc7.js:520` | Mutating | N | 400 | Mounted |
## Agent controller

| Method | Path | Handler chunk:line | Effect | Live LLM/provider | Curl status | Reachable in Scarlett? |
|---|---|---|---|---|---:|---|
| GET | `/api/agent-controller` | `@mastra/server/dist/agent-controller-iTmSe1qY.js:582` | Read | N | 200 | Mounted |
| GET | `/api/agent-controller/:controllerId/modes` | `@mastra/server/dist/agent-controller-iTmSe1qY.js:1292` | Read | N | 404 | Mounted |
| GET | `/api/agent-controller/:controllerId/models` | `@mastra/server/dist/agent-controller-iTmSe1qY.js:1648` | Read | N | 404 | Mounted |
| GET | `/api/agent-controller/:controllerId/active-runs` | `@mastra/server/dist/agent-controller-iTmSe1qY.js:1319` | Read | N | 404 | Mounted |
| POST | `/api/agent-controller/:controllerId/sessions` | `@mastra/server/dist/agent-controller-iTmSe1qY.js:602` | Mutating | N | 400 | Mounted |
| GET | `/api/agent-controller/:controllerId/sessions/:sessionId` | `@mastra/server/dist/agent-controller-iTmSe1qY.js:1210` | Read | N | 404 | Mounted |
| GET | `/api/agent-controller/:controllerId/sessions/:sessionId/threads` | `@mastra/server/dist/agent-controller-iTmSe1qY.js:1338` | Read | N | 404 | Mounted |
| POST | `/api/agent-controller/:controllerId/sessions/:sessionId/threads` | `@mastra/server/dist/agent-controller-iTmSe1qY.js:1338` | Mutating | N | 400 | Mounted |
| DELETE | `/api/agent-controller/:controllerId/sessions/:sessionId/threads/:threadId` | `@mastra/server/dist/agent-controller-iTmSe1qY.js:1470` | Mutating | N | 400 | Mounted |
| PUT | `/api/agent-controller/:controllerId/sessions/:sessionId/threads/:threadId` | `@mastra/server/dist/agent-controller-iTmSe1qY.js:1470` | Mutating | N | 400 | Mounted |
| POST | `/api/agent-controller/:controllerId/sessions/:sessionId/threads/clone` | `@mastra/server/dist/agent-controller-iTmSe1qY.js:1521` | Mutating | N | 400 | Mounted |
| GET | `/api/agent-controller/:controllerId/sessions/:sessionId/threads/:threadId/messages` | `@mastra/server/dist/agent-controller-iTmSe1qY.js:1553` | Read | N | 404 | Mounted |
| GET | `/api/agent-controller/:controllerId/sessions/:sessionId/stream` | `@mastra/server/dist/agent-controller-iTmSe1qY.js:768` | Read | N | 404 | Mounted |
| POST | `/api/agent-controller/:controllerId/sessions/:sessionId/messages` | `@mastra/server/dist/agent-controller-iTmSe1qY.js:918` | Mutating | N | 400 | Mounted |
| POST | `/api/agent-controller/:controllerId/sessions/:sessionId/steer` | `@mastra/server/dist/agent-controller-iTmSe1qY.js:1064` | Mutating | N | 400 | Mounted |
| POST | `/api/agent-controller/:controllerId/sessions/:sessionId/follow-up` | `@mastra/server/dist/agent-controller-iTmSe1qY.js:1616` | Mutating | N | 400 | Mounted |
| POST | `/api/agent-controller/:controllerId/sessions/:sessionId/abort` | `@mastra/server/dist/agent-controller-iTmSe1qY.js:952` | Mutating | N | 400 | Mounted |
| POST | `/api/agent-controller/:controllerId/sessions/:sessionId/tool-approval` | `@mastra/server/dist/agent-controller-iTmSe1qY.js:973` | Mutating | N | 400 | Mounted |
| POST | `/api/agent-controller/:controllerId/sessions/:sessionId/tool-suspension` | `@mastra/server/dist/agent-controller-iTmSe1qY.js:1026` | Mutating | N | 400 | Mounted |
| POST | `/api/agent-controller/:controllerId/sessions/:sessionId/mode` | `@mastra/server/dist/agent-controller-iTmSe1qY.js:1098` | Mutating | N | 400 | Mounted |
| POST | `/api/agent-controller/:controllerId/sessions/:sessionId/model` | `@mastra/server/dist/agent-controller-iTmSe1qY.js:1120` | Mutating | N | 400 | Mounted |
| POST | `/api/agent-controller/:controllerId/sessions/:sessionId/thread` | `@mastra/server/dist/agent-controller-iTmSe1qY.js:1142` | Mutating | N | 400 | Mounted |
| POST | `/api/agent-controller/:controllerId/sessions/:sessionId/threads/:threadId/owner` | `@mastra/server/dist/agent-controller-iTmSe1qY.js:1168` | Mutating | N | 400 | Mounted |
| POST | `/api/agent-controller/:controllerId/sessions/:sessionId/notifications` | `@mastra/server/dist/agent-controller-iTmSe1qY.js:1396` | Mutating | N | 400 | Mounted |
| GET | `/api/agent-controller/:controllerId/workspace` | `@mastra/server/dist/agent-controller-iTmSe1qY.js:1676` | Read | N | 404 | Mounted |
| GET | `/api/agent-controller/:controllerId/sessions/:sessionId/om` | `@mastra/server/dist/agent-controller-iTmSe1qY.js:1700` | Read | N | 404 | Mounted |
| POST | `/api/agent-controller/:controllerId/sessions/:sessionId/resource` | `@mastra/server/dist/agent-controller-iTmSe1qY.js:1722` | Mutating | N | 400 | Mounted |
| GET | `/api/agent-controller/:controllerId/sessions/:sessionId/resources` | `@mastra/server/dist/agent-controller-iTmSe1qY.js:1746` | Read | N | 404 | Mounted |
| GET | `/api/agent-controller/:controllerId/sessions/:sessionId/goal` | `@mastra/server/dist/agent-controller-iTmSe1qY.js:1774` | Read | N | 404 | Mounted |
| POST | `/api/agent-controller/:controllerId/sessions/:sessionId/goal` | `@mastra/server/dist/agent-controller-iTmSe1qY.js:1774` | Mutating | N | 400 | Mounted |
| PUT | `/api/agent-controller/:controllerId/sessions/:sessionId/goal` | `@mastra/server/dist/agent-controller-iTmSe1qY.js:1774` | Mutating | N | 400 | Mounted |
| DELETE | `/api/agent-controller/:controllerId/sessions/:sessionId/goal` | `@mastra/server/dist/agent-controller-iTmSe1qY.js:1774` | Mutating | N | 400 | Mounted |
| GET | `/api/agent-controller/:controllerId/sessions/:sessionId/permissions` | `@mastra/server/dist/agent-controller-iTmSe1qY.js:1883` | Read | N | 404 | Mounted |
| PUT | `/api/agent-controller/:controllerId/sessions/:sessionId/permissions/category` | `@mastra/server/dist/agent-controller-iTmSe1qY.js:1907` | Mutating | N | 400 | Mounted |
| PUT | `/api/agent-controller/:controllerId/sessions/:sessionId/permissions/tool` | `@mastra/server/dist/agent-controller-iTmSe1qY.js:1932` | Mutating | N | 400 | Mounted |
| PUT | `/api/agent-controller/:controllerId/sessions/:sessionId/state` | `@mastra/server/dist/agent-controller-iTmSe1qY.js:1958` | Mutating | N | 400 | Mounted |
## Agents

| Method | Path | Handler chunk:line | Effect | Live LLM/provider | Curl status | Reachable in Scarlett? |
|---|---|---|---|---|---:|---|
| GET | `/api/agents` | `@mastra/server/dist/agents-BahA1CGQ.js:1073` | Read | N | 200 | Mounted |
| GET | `/api/agents/providers` | `@mastra/server/dist/agents-BahA1CGQ.js:1525` | Read | N | 200 | Mounted |
| GET | `/api/agents/:agentId` | `@mastra/server/dist/agents-BahA1CGQ.js:1183` | Read | N | 404 | Mounted |
| POST | `/api/agents/:agentId/clone` | `@mastra/server/dist/agents-BahA1CGQ.js:1222` | Mutating | N | 400 | Mounted |
| GET | `/api/agents/:agentId/voice/speakers` | `@mastra/server/dist/agents-F3VR5Dkn.js:289` | Read | N | 404 | Mounted |
| GET | `/api/agents/:agentId/speakers` | `@mastra/server/dist/agents-F3VR5Dkn.js:316` | Read | N | 404 | Mounted |
| POST | `/api/agents/:agentId/generate` | `@mastra/server/dist/agents-BahA1CGQ.js:1267` | Mutating | Y | 400 | Mounted |
| POST | `/api/agents/:agentId/generate/vnext` | `@mastra/server/dist/agents-BahA1CGQ.js:1543` | Mutating | Y | 400 | Mounted |
| POST | `/api/agents/:agentId/stream` | `@mastra/server/dist/agents-BahA1CGQ.js:1556` | Mutating | Y | 400 | Mounted |
| POST | `/api/agents/:agentId/stream-until-idle` | `@mastra/server/dist/agents-BahA1CGQ.js:2425` | Mutating | N | 400 | Mounted |
| POST | `/api/agents/:agentId/stream/vnext` | `@mastra/server/dist/agents-BahA1CGQ.js:2494` | Mutating | Y | 400 | Mounted |
| POST | `/api/agents/:agentId/observe` | `@mastra/server/dist/agents-BahA1CGQ.js:2508` | Mutating | N | 400 | Mounted |
| POST | `/api/agents/:agentId/send-message` | `@mastra/server/dist/agents-BahA1CGQ.js:1826` | Mutating | N | 400 | Mounted |
| POST | `/api/agents/:agentId/queue-message` | `@mastra/server/dist/agents-BahA1CGQ.js:1854` | Mutating | N | 400 | Mounted |
| POST | `/api/agents/:agentId/queue-signal` | `@mastra/server/dist/agents-BahA1CGQ.js:1882` | Mutating | N | 400 | Mounted |
| POST | `/api/agents/:agentId/signals` | `@mastra/server/dist/agents-BahA1CGQ.js:1674` | Mutating | N | 400 | Mounted |
| POST | `/api/agents/:agentId/runs/:runId/abort` | `@mastra/server/dist/agents-BahA1CGQ.js:2016` | Mutating | N | 400 | Mounted |
| POST | `/api/agents/:agentId/threads/abort` | `@mastra/server/dist/agents-BahA1CGQ.js:2061` | Mutating | N | 400 | Mounted |
| GET | `/api/agents/:agentId/threads/:threadId/objective` | `@mastra/server/dist/agents-BahA1CGQ.js:2184` | Read | N | 404 | Mounted |
| PUT | `/api/agents/:agentId/threads/:threadId/objective` | `@mastra/server/dist/agents-BahA1CGQ.js:2184` | Mutating | N | 400 | Mounted |
| PATCH | `/api/agents/:agentId/threads/:threadId/objective` | `@mastra/server/dist/agents-BahA1CGQ.js:2184` | Mutating | N | 400 | Mounted |
| DELETE | `/api/agents/:agentId/threads/:threadId/objective` | `@mastra/server/dist/agents-BahA1CGQ.js:2184` | Mutating | N | 400 | Mounted |
| POST | `/api/agents/:agentId/threads/signals/cancel` | `@mastra/server/dist/agents-BahA1CGQ.js:2106` | Mutating | N | 400 | Mounted |
| POST | `/api/agents/:agentId/threads/subscribe` | `@mastra/server/dist/agents-BahA1CGQ.js:2312` | Mutating | N | 400 | Mounted |
| POST | `/api/agents/:agentId/tools/:toolId/execute` | `@mastra/server/dist/tools-B7fo5-OU.js:259` | Mutating | Y | 400 | Mounted |
| POST | `/api/agents/:agentId/approve-tool-call` | `@mastra/server/dist/agents-BahA1CGQ.js:2646` | Mutating | N | 400 | Mounted |
| POST | `/api/agents/:agentId/send-tool-approval` | `@mastra/server/dist/agents-BahA1CGQ.js:2710` | Mutating | N | 400 | Mounted |
| GET | `/api/agents/:agentId/suspended-runs` | `@mastra/server/dist/agents-BahA1CGQ.js:2760` | Read | N | 404 | Mounted |
| POST | `/api/agents/:agentId/decline-tool-call` | `@mastra/server/dist/agents-BahA1CGQ.js:2808` | Mutating | N | 400 | Mounted |
| POST | `/api/agents/:agentId/resume-stream` | `@mastra/server/dist/agents-BahA1CGQ.js:2856` | Mutating | N | 400 | Mounted |
| POST | `/api/agents/:agentId/recover` | `@mastra/server/dist/agents-BahA1CGQ.js:2949` | Mutating | N | 400 | Mounted |
| POST | `/api/agents/:agentId/approve-tool-call-generate` | `@mastra/server/dist/agents-BahA1CGQ.js:3082` | Mutating | N | 400 | Mounted |
| POST | `/api/agents/:agentId/decline-tool-call-generate` | `@mastra/server/dist/agents-BahA1CGQ.js:3128` | Mutating | N | 400 | Mounted |
| POST | `/api/agents/:agentId/approve-network-tool-call` | `@mastra/server/dist/agents-BahA1CGQ.js:3221` | Mutating | N | 400 | Mounted |
| POST | `/api/agents/:agentId/decline-network-tool-call` | `@mastra/server/dist/agents-BahA1CGQ.js:3255` | Mutating | N | 400 | Mounted |
| POST | `/api/agents/:agentId/resume-stream-until-idle` | `@mastra/server/dist/agents-BahA1CGQ.js:2989` | Mutating | N | 400 | Mounted |
| POST | `/api/agents/:agentId/network` | `@mastra/server/dist/agents-BahA1CGQ.js:3174` | Mutating | N | 400 | Mounted |
| POST | `/api/agents/:agentId/model` | `@mastra/server/dist/agents-BahA1CGQ.js:3289` | Mutating | N | 400 | Mounted |
| POST | `/api/agents/:agentId/model/reset` | `@mastra/server/dist/agents-BahA1CGQ.js:3316` | Mutating | N | 400 | Mounted |
| POST | `/api/agents/:agentId/models/reorder` | `@mastra/server/dist/agents-BahA1CGQ.js:3341` | Mutating | N | 400 | Mounted |
| POST | `/api/agents/:agentId/models/:modelConfigId` | `@mastra/server/dist/agents-BahA1CGQ.js:3376` | Mutating | N | 400 | Mounted |
| POST | `/api/agents/:agentId/instructions/enhance` | `@mastra/server/dist/agents-BahA1CGQ.js:3482` | Mutating | Y | 400 | Mounted |
| GET | `/api/agents/:agentId/tools/:toolId` | `@mastra/server/dist/tools-B7fo5-OU.js:232` | Read | N | 404 | Mounted |
| GET | `/api/agents/:agentId/plans/file` | `@mastra/server/dist/plans-Bd8sjRNg.js:20` | Read | N | 400 | Mounted |
| GET | `/api/agents/:agentId/skills/:skillName` | `@mastra/server/dist/agents-BahA1CGQ.js:3569` | Read | N | 404 | Mounted |
| POST | `/api/agents/:agentId/voice/speak` | `@mastra/server/dist/agents-F3VR5Dkn.js:329` | Mutating | N | 400 | Mounted |
| POST | `/api/agents/:agentId/speak` | `@mastra/server/dist/agents-F3VR5Dkn.js:365` | Mutating | N | 400 | Mounted |
| POST | `/api/agents/:agentId/voice/listen` | `@mastra/server/dist/agents-F3VR5Dkn.js:379` | Mutating | N | 400 | Mounted |
| POST | `/api/agents/:agentId/listen` | `@mastra/server/dist/agents-F3VR5Dkn.js:409` | Mutating | N | 400 | Mounted |
| GET | `/api/agents/:agentId/voice/listener` | `@mastra/server/dist/agents-F3VR5Dkn.js:423` | Read | N | 404 | Mounted |
| POST | `/api/agents/:agentId/streamVNext` | `@mastra/server/dist/agents-BahA1CGQ.js:3514` | Mutating | N | 400 | Mounted |
| POST | `/api/agents/:agentId/stream/vnext/ui` | `@mastra/server/dist/agents-BahA1CGQ.js:3530` | Mutating | N | 400 | Mounted |
| POST | `/api/agents/:agentId/stream/ui` | `@mastra/server/dist/agents-BahA1CGQ.js:3555` | Mutating | N | 400 | Mounted |
| POST | `/api/agents/:agentId/generate-legacy` | `@mastra/server/dist/agents-BahA1CGQ.js:1349` | Mutating | N | 400 | Mounted |
| POST | `/api/agents/:agentId/stream-legacy` | `@mastra/server/dist/agents-BahA1CGQ.js:1406` | Mutating | N | 400 | Mounted |
| GET | `/api/agents/:agentId/browser/session` | `@mastra/deployer/dist/server/index.js:5137-5140` | Read | N | 200 | Mounted |
| POST | `/api/agents/:agentId/browser/stream-ticket` | `@mastra/deployer/dist/server/index.js:3509-3526` | Mutating | N | 200 | Mounted |
| POST | `/api/agents/:agentId/browser/close` | `@mastra/deployer/dist/server/index.js:3542-3571` | Mutating | N | 404 | Handler path returned 404 |
## Auth

| Method | Path | Handler chunk:line | Effect | Live LLM/provider | Curl status | Reachable in Scarlett? |
|---|---|---|---|---|---:|---|
| GET | `/api/auth/capabilities` | `@mastra/server/dist/server/handlers/auth.js:119` | Read | N | 200 | Mounted |
| GET | `/api/auth/me` | `@mastra/server/dist/server/handlers/auth.js:186` | Read | N | 200 | Mounted |
| GET | `/api/auth/sso/login` | `@mastra/server/dist/server/handlers/auth.js:227` | Read | N | 404 | Mounted |
| GET | `/api/auth/sso/callback` | `@mastra/server/dist/server/handlers/auth.js:272` | Read | N | 400 | Mounted |
| POST | `/api/auth/logout` | `@mastra/server/dist/server/handlers/auth.js:343` | Mutating | N | 400 | Mounted |
| POST | `/api/auth/refresh` | `@mastra/server/dist/server/handlers/auth.js:383` | Mutating | N | 400 | Mounted |
| POST | `/api/auth/credentials/sign-in` | `@mastra/server/dist/server/handlers/auth.js:417` | Mutating | N | 400 | Mounted |
| POST | `/api/auth/credentials/sign-up` | `@mastra/server/dist/server/handlers/auth.js:454` | Mutating | N | 400 | Mounted |
| GET | `/api/auth/roles/:roleId/permissions` | `@mastra/server/dist/server/handlers/auth.js:500` | Read | N | 403 | Mounted |
| GET | `/api/auth/permission-patterns` | `@mastra/server/dist/server/handlers/auth.js:526` | Read | N | 200 | Mounted |
## Background tasks

| Method | Path | Handler chunk:line | Effect | Live LLM/provider | Curl status | Reachable in Scarlett? |
|---|---|---|---|---|---:|---|
| GET | `/api/background-tasks/stream` | `@mastra/server/dist/background-tasks-B9YLamYP.js:103` | Read | Y | 200 | Mounted |
| GET | `/api/background-tasks` | `@mastra/server/dist/background-tasks-B9YLamYP.js:139` | Read | N | 200 | Mounted |
| GET | `/api/background-tasks/:backgroundTaskId` | `@mastra/server/dist/background-tasks-B9YLamYP.js:162` | Read | N | 404 | Mounted |
| POST | `/api/background-tasks/:backgroundTaskId/resume` | `@mastra/server/dist/background-tasks-B9YLamYP.js:181` | Mutating | N | 400 | Mounted |
## Channels

| Method | Path | Handler chunk:line | Effect | Live LLM/provider | Curl status | Reachable in Scarlett? |
|---|---|---|---|---|---:|---|
| GET | `/api/channels/platforms` | `@mastra/server/dist/channels-DI1jIiLJ.js:119` | Read | N | 200 | Mounted |
| GET | `/api/channels/:platform/installations` | `@mastra/server/dist/channels-DI1jIiLJ.js:147` | Read | N | 404 | Mounted |
| POST | `/api/channels/:platform/connect` | `@mastra/server/dist/channels-DI1jIiLJ.js:171` | Mutating | N | 400 | Mounted |
| POST | `/api/channels/:platform/:agentId/reconcile` | `@mastra/server/dist/channels-DI1jIiLJ.js:203` | Mutating | N | 400 | Mounted |
| POST | `/api/channels/:platform/:agentId/disconnect` | `@mastra/server/dist/channels-DI1jIiLJ.js:228` | Mutating | N | 400 | Mounted |
## Datasets

| Method | Path | Handler chunk:line | Effect | Live LLM/provider | Curl status | Reachable in Scarlett? |
|---|---|---|---|---|---:|---|
| GET | `/api/datasets` | `@mastra/server/dist/server/handlers/datasets.js:87` | Read | N | 200 | Mounted |
| POST | `/api/datasets` | `@mastra/server/dist/server/handlers/datasets.js:87` | Mutating | N | 400 | Mounted |
| GET | `/api/datasets/:datasetId` | `@mastra/server/dist/server/handlers/datasets.js:158` | Read | N | 404 | Mounted |
| PATCH | `/api/datasets/:datasetId` | `@mastra/server/dist/server/handlers/datasets.js:158` | Mutating | N | 400 | Mounted |
| DELETE | `/api/datasets/:datasetId` | `@mastra/server/dist/server/handlers/datasets.js:158` | Mutating | N | 400 | Mounted |
| GET | `/api/datasets/:datasetId/items` | `@mastra/server/dist/server/handlers/datasets.js:261` | Read | N | 404 | Mounted |
| POST | `/api/datasets/:datasetId/items` | `@mastra/server/dist/server/handlers/datasets.js:261` | Mutating | N | 400 | Mounted |
| POST | `/api/datasets/:datasetId/items/batch` | `@mastra/server/dist/server/handlers/datasets.js:1056` | Mutating | N | 400 | Mounted |
| DELETE | `/api/datasets/:datasetId/items/batch` | `@mastra/server/dist/server/handlers/datasets.js:1056` | Mutating | N | 400 | Mounted |
| GET | `/api/datasets/:datasetId/items/:itemId` | `@mastra/server/dist/server/handlers/datasets.js:352` | Read | N | 404 | Mounted |
| PATCH | `/api/datasets/:datasetId/items/:itemId` | `@mastra/server/dist/server/handlers/datasets.js:352` | Mutating | N | 400 | Mounted |
| DELETE | `/api/datasets/:datasetId/items/:itemId/purge` | `@mastra/server/dist/server/handlers/datasets.js:416` | Mutating | N | 400 | Mounted |
| DELETE | `/api/datasets/:datasetId/items/:itemId` | `@mastra/server/dist/server/handlers/datasets.js:352` | Mutating | N | 400 | Mounted |
| GET | `/api/datasets/:datasetId/versions` | `@mastra/server/dist/server/handlers/datasets.js:979` | Read | N | 404 | Mounted |
| GET | `/api/datasets/:datasetId/items/:itemId/history` | `@mastra/server/dist/server/handlers/datasets.js:1008` | Read | N | 404 | Mounted |
| GET | `/api/datasets/:datasetId/items/:itemId/versions/:datasetVersion` | `@mastra/server/dist/server/handlers/datasets.js:1030` | Read | N | 400 | Mounted |
| GET | `/api/datasets/:datasetId/experiments` | `@mastra/server/dist/server/handlers/datasets.js:593` | Read | N | 404 | Mounted |
| POST | `/api/datasets/:datasetId/experiments` | `@mastra/server/dist/server/handlers/datasets.js:593` | Mutating | N | 400 | Mounted |
| POST | `/api/datasets/:datasetId/experiments/:experimentId/items/:itemId/run` | `@mastra/server/dist/server/handlers/datasets.js:708` | Mutating | N | 400 | Mounted |
| POST | `/api/datasets/:datasetId/experiments/:experimentId/results` | `@mastra/server/dist/server/handlers/datasets.js:741` | Mutating | N | 400 | Mounted |
| POST | `/api/datasets/:datasetId/experiments/:experimentId/finalize` | `@mastra/server/dist/server/handlers/datasets.js:777` | Mutating | N | 400 | Mounted |
| GET | `/api/datasets/:datasetId/experiments/:experimentId` | `@mastra/server/dist/server/handlers/datasets.js:797` | Read | N | 404 | Mounted |
| DELETE | `/api/datasets/:datasetId/experiments/:experimentId` | `@mastra/server/dist/server/handlers/datasets.js:797` | Mutating | N | 400 | Mounted |
| PATCH | `/api/datasets/:datasetId/experiments/:experimentId` | `@mastra/server/dist/server/handlers/datasets.js:797` | Mutating | N | 400 | Mounted |
| GET | `/api/datasets/:datasetId/experiments/:experimentId/results` | `@mastra/server/dist/server/handlers/datasets.js:741` | Read | N | 404 | Mounted |
| PATCH | `/api/datasets/:datasetId/experiments/:experimentId/results/:resultId` | `@mastra/server/dist/server/handlers/datasets.js:912` | Mutating | N | 400 | Mounted |
| POST | `/api/datasets/:datasetId/compare` | `@mastra/server/dist/server/handlers/datasets.js:945` | Mutating | N | 400 | Mounted |
| POST | `/api/datasets/:datasetId/generate-items` | `@mastra/server/dist/server/handlers/datasets.js:1141` | Mutating | Y | 400 | Mounted |
| POST | `/api/datasets/cluster-failures` | `@mastra/server/dist/server/handlers/datasets.js:1220` | Mutating | Y | 400 | Mounted |
## Editor builder

| Method | Path | Handler chunk:line | Effect | Live LLM/provider | Curl status | Reachable in Scarlett? |
|---|---|---|---|---|---:|---|
| GET | `/api/editor/builder/settings` | `@mastra/server/dist/editor-builder-BadnzqFM.js:78` | Read | N | 200 | Mounted |
| GET | `/api/editor/workflow-builder/settings` | `@mastra/server/dist/workflow-builder-C13VjvPi.js:17` | Read | N | 200 | Mounted |
| POST | `/api/editor/workflow-builder/stream` | `@mastra/server/dist/workflow-builder-C13VjvPi.js:42` | Mutating | Y | 400 | Mounted |
| GET | `/api/editor/builder/models/available` | `@mastra/server/dist/editor-builder-BadnzqFM.js:182` | Read | N | 200 | Mounted |
| GET | `/api/editor/builder/infrastructure` | `@mastra/server/dist/editor-builder-BadnzqFM.js:223` | Read | N | 200 | Mounted |
| GET | `/api/editor/builder/registries` | `@mastra/server/dist/builder-registry-DvnU_YM0.js:168` | Read | N | 200 | Mounted |
| GET | `/api/editor/builder/registries/:registryId/search` | `@mastra/server/dist/builder-registry-DvnU_YM0.js:192` | Read | N | 400 | Mounted |
| GET | `/api/editor/builder/registries/:registryId/popular` | `@mastra/server/dist/builder-registry-DvnU_YM0.js:222` | Read | N | 404 | Mounted |
| GET | `/api/editor/builder/registries/:registryId/preview` | `@mastra/server/dist/builder-registry-DvnU_YM0.js:252` | Read | N | 400 | Mounted |
| POST | `/api/editor/builder/registries/:registryId/install` | `@mastra/server/dist/builder-registry-DvnU_YM0.js:291` | Mutating | N | 400 | Mounted |
## Embedders

| Method | Path | Handler chunk:line | Effect | Live LLM/provider | Curl status | Reachable in Scarlett? |
|---|---|---|---|---|---:|---|
| GET | `/api/embedders` | `@mastra/server/dist/vector-Bz-glead.js:289` | Read | N | 200 | Mounted |
## Experiments

| Method | Path | Handler chunk:line | Effect | Live LLM/provider | Curl status | Reachable in Scarlett? |
|---|---|---|---|---|---:|---|
| GET | `/api/experiments` | `@mastra/server/dist/server/handlers/datasets.js:470` | Read | N | 200 | Mounted |
| GET | `/api/experiments/review-summary` | `@mastra/server/dist/server/handlers/datasets.js:511` | Read | N | 200 | Mounted |
| GET | `/api/experiments/:experimentId` | `@mastra/server/dist/server/handlers/datasets.js:534` | Read | N | 404 | Mounted |
| DELETE | `/api/experiments/:experimentId` | `@mastra/server/dist/server/handlers/datasets.js:534` | Mutating | N | 400 | Mounted |
## Knowledge (opt-in)

| Method | Path | Handler chunk:line | Effect | Live LLM/provider | Curl status | Reachable in Scarlett? |
|---|---|---|---|---|---:|---|
| GET | `/api/knowledge` | `@mastra/server/dist/knowledge-BxAzi7GS.js:197` | Read | N | 404 | Not mounted (opt-in route absent) |
| GET | `/api/knowledge/:knowledgeKey/tree` | `@mastra/server/dist/knowledge-BxAzi7GS.js:219` | Read | N | 404 | Not mounted (opt-in route absent) |
| GET | `/api/knowledge/:knowledgeKey/pages/:pageId` | `@mastra/server/dist/knowledge-BxAzi7GS.js:248` | Read | N | 404 | Not mounted (opt-in route absent) |
| GET | `/api/knowledge/:knowledgeKey/graph` | `@mastra/server/dist/knowledge-BxAzi7GS.js:347` | Read | N | 404 | Not mounted (opt-in route absent) |
| GET | `/api/knowledge/:knowledgeKey/link-counts` | `@mastra/server/dist/knowledge-BxAzi7GS.js:293` | Read | N | 404 | Not mounted (opt-in route absent) |
| GET | `/api/knowledge/:knowledgeKey/pages/:pageId/links` | `@mastra/server/dist/knowledge-BxAzi7GS.js:318` | Read | N | 404 | Not mounted (opt-in route absent) |
| GET | `/api/knowledge/:knowledgeKey/search` | `@mastra/server/dist/knowledge-BxAzi7GS.js:378` | Read | N | 404 | Not mounted (opt-in route absent) |
| GET | `/api/knowledge/:knowledgeKey/activity` | `@mastra/server/dist/knowledge-BxAzi7GS.js:406` | Read | N | 404 | Not mounted (opt-in route absent) |
| GET | `/api/knowledge/:knowledgeKey/events` | `@mastra/server/dist/knowledge-BxAzi7GS.js:464` | Read | N | 404 | Not mounted (opt-in route absent) |
## Logs

| Method | Path | Handler chunk:line | Effect | Live LLM/provider | Curl status | Reachable in Scarlett? |
|---|---|---|---|---|---:|---|
| GET | `/api/logs/transports` | `@mastra/server/dist/logs-EbPb9KkB.js:15` | Read | N | 200 | Mounted |
| GET | `/api/logs` | `@mastra/server/dist/logs-EbPb9KkB.js:33` | Read | N | 400 | Mounted |
| GET | `/api/logs/:runId` | `@mastra/server/dist/logs-EbPb9KkB.js:61` | Read | N | 400 | Mounted |
## MCP

| Method | Path | Handler chunk:line | Effect | Live LLM/provider | Curl status | Reachable in Scarlett? |
|---|---|---|---|---|---:|---|
| ALL | `/api/mcp` | `@mastra/server/dist/routes-BZIBhu2P.js:790-829` | Mutating | N | 405 | Mounted |
| GET | `/api/mcp/builtin` | `@mastra/server/dist/routes-BZIBhu2P.js:801` | Read | N | 200 | Mounted |
| GET | `/api/mcp/v0/servers` | `@mastra/server/dist/mcp-C7rIfLyo.js:40` | Read | N | 200 | Mounted |
| GET | `/api/mcp/v0/servers/:id` | `@mastra/server/dist/mcp-C7rIfLyo.js:88` | Read | N | 404 | Mounted |
| GET | `/api/mcp/:serverId/tools` | `@mastra/server/dist/mcp-C7rIfLyo.js:113` | Read | N | 404 | Mounted |
| GET | `/api/mcp/:serverId/tools/:toolId` | `@mastra/server/dist/mcp-C7rIfLyo.js:131` | Read | N | 404 | Mounted |
| POST | `/api/mcp/:serverId/tools/:toolId/execute` | `@mastra/server/dist/mcp-C7rIfLyo.js:151` | Mutating | N | 400 | Mounted |
| GET | `/api/mcp/:serverId/resources` | `@mastra/server/dist/mcp-C7rIfLyo.js:192` | Read | N | 404 | Mounted |
| POST | `/api/mcp/:serverId/resources/read` | `@mastra/server/dist/mcp-C7rIfLyo.js:210` | Mutating | N | 400 | Mounted |
| GET | `/api/mcp/:serverId/events` | `@mastra/server/dist/mcp-C7rIfLyo.js:295` | Read | N | 404 | Mounted |
| POST | `/api/mcp/:serverId/events/:eventName/poll` | `@mastra/server/dist/mcp-C7rIfLyo.js:313` | Mutating | N | 400 | Mounted |
| POST | `/api/mcp/:serverId/events/:eventName/stream` | `@mastra/server/dist/mcp-C7rIfLyo.js:341` | Mutating | Y | 400 | Mounted |
| POST | `/api/mcp/:serverId/events/:eventName/emit` | `@mastra/server/dist/mcp-C7rIfLyo.js:408` | Mutating | N | 400 | Mounted |
| GET | `/api/mcp/:serverId/tasks` | `@mastra/server/dist/mcp-C7rIfLyo.js:448` | Read | N | 404 | Mounted |
| POST | `/api/mcp/:serverId/tasks/find` | `@mastra/server/dist/mcp-C7rIfLyo.js:497` | Mutating | N | 400 | Mounted |
| POST | `/api/mcp/:serverId/tasks/:taskKey/cancel` | `@mastra/server/dist/mcp-C7rIfLyo.js:522` | Mutating | N | 400 | Mounted |
| POST | `/api/mcp/:serverId/tasks/:taskKey/input` | `@mastra/server/dist/mcp-C7rIfLyo.js:546` | Mutating | N | 400 | Mounted |
| ALL | `/api/mcp/:serverId/mcp` | `@mastra/server/dist/mcp-C7rIfLyo.js:571` | Mutating | N | 404 | Mounted |
| ALL | `/api/mcp/:serverId/sse` | `@mastra/server/dist/mcp-C7rIfLyo.js:590` | Mutating | N | 404 | Mounted |
| POST | `/api/mcp/:serverId/messages` | `@mastra/server/dist/mcp-C7rIfLyo.js:611` | Mutating | N | 400 | Mounted |
## Memory

| Method | Path | Handler chunk:line | Effect | Live LLM/provider | Curl status | Reachable in Scarlett? |
|---|---|---|---|---|---:|---|
| GET | `/api/memory/status` | `@mastra/server/dist/memory-DxnBHWL1.js:334` | Read | N | 400 | Mounted |
| GET | `/api/memory/config` | `@mastra/server/dist/memory-DxnBHWL1.js:496` | Read | N | 400 | Mounted |
| GET | `/api/memory/observational-memory` | `@mastra/server/dist/memory-DxnBHWL1.js:550` | Read | N | 400 | Mounted |
| POST | `/api/memory/observational-memory/buffer-status` | `@mastra/server/dist/memory-DxnBHWL1.js:675` | Mutating | N | 400 | Mounted |
| GET | `/api/memory/threads` | `@mastra/server/dist/memory-DxnBHWL1.js:781` | Read | N | 200 | Mounted |
| GET | `/api/memory/threads/:threadId` | `@mastra/server/dist/memory-DxnBHWL1.js:910` | Read | N | 404 | Mounted |
| GET | `/api/memory/threads/:threadId/messages` | `@mastra/server/dist/memory-DxnBHWL1.js:1001` | Read | N | 404 | Mounted |
| GET | `/api/memory/threads/:threadId/working-memory` | `@mastra/server/dist/memory-DxnBHWL1.js:1129` | Read | N | 400 | Mounted |
| GET | `/api/memory/working-memory` | `@mastra/server/dist/memory-DxnBHWL1.js:1204` | Read | N | 400 | Mounted |
| POST | `/api/memory/save-messages` | `@mastra/server/dist/memory-DxnBHWL1.js:1276` | Mutating | N | 400 | Mounted |
| POST | `/api/memory/threads` | `@mastra/server/dist/memory-DxnBHWL1.js:781` | Mutating | N | 400 | Mounted |
| PATCH | `/api/memory/threads/:threadId` | `@mastra/server/dist/memory-DxnBHWL1.js:910` | Mutating | N | 400 | Mounted |
| DELETE | `/api/memory/threads/:threadId` | `@mastra/server/dist/memory-DxnBHWL1.js:910` | Mutating | N | 400 | Mounted |
| POST | `/api/memory/threads/:threadId/clone` | `@mastra/server/dist/memory-DxnBHWL1.js:1582` | Mutating | N | 400 | Mounted |
| POST | `/api/memory/threads/:threadId/transfer` | `@mastra/server/dist/memory-DxnBHWL1.js:1642` | Mutating | N | 400 | Mounted |
| POST | `/api/memory/threads/:threadId/working-memory` | `@mastra/server/dist/memory-DxnBHWL1.js:1129` | Mutating | N | 400 | Mounted |
| POST | `/api/memory/messages/delete` | `@mastra/server/dist/memory-DxnBHWL1.js:1769` | Mutating | N | 400 | Mounted |
| GET | `/api/memory/search` | `@mastra/server/dist/memory-DxnBHWL1.js:1838` | Read | N | 400 | Mounted |
| GET | `/api/memory/network/status` | `@mastra/server/dist/memory-DxnBHWL1.js:2016` | Read | N | 400 | Mounted |
| GET | `/api/memory/network/threads` | `@mastra/server/dist/memory-DxnBHWL1.js:2028` | Read | N | 200 | Mounted |
| GET | `/api/memory/network/threads/:threadId` | `@mastra/server/dist/memory-DxnBHWL1.js:2040` | Read | N | 404 | Mounted |
| GET | `/api/memory/network/threads/:threadId/messages` | `@mastra/server/dist/memory-DxnBHWL1.js:2053` | Read | N | 404 | Mounted |
| POST | `/api/memory/network/save-messages` | `@mastra/server/dist/memory-DxnBHWL1.js:2066` | Mutating | N | 400 | Mounted |
| POST | `/api/memory/network/threads` | `@mastra/server/dist/memory-DxnBHWL1.js:2028` | Mutating | N | 400 | Mounted |
| PATCH | `/api/memory/network/threads/:threadId` | `@mastra/server/dist/memory-DxnBHWL1.js:2040` | Mutating | N | 400 | Mounted |
| DELETE | `/api/memory/network/threads/:threadId` | `@mastra/server/dist/memory-DxnBHWL1.js:2040` | Mutating | N | 400 | Mounted |
| POST | `/api/memory/network/messages/delete` | `@mastra/server/dist/memory-DxnBHWL1.js:2119` | Mutating | N | 400 | Mounted |
## Observability

| Method | Path | Handler chunk:line | Effect | Live LLM/provider | Curl status | Reachable in Scarlett? |
|---|---|---|---|---|---:|---|
| GET | `/api/observability/traces` | `@mastra/server/dist/observability-BkIqjp9o.js:114` | Read | N | 501 | Mounted |
| GET | `/api/observability/traces/light` | `@mastra/server/dist/observability-BkIqjp9o.js:157` | Read | N | 501 | Mounted |
| GET | `/api/observability/branches` | `@mastra/server/dist/observability-BkIqjp9o.js:201` | Read | N | 501 | Mounted |
| GET | `/api/observability/traces/:traceId/branches/:spanId` | `@mastra/server/dist/observability-BkIqjp9o.js:237` | Read | N | 501 | Mounted |
| GET | `/api/observability/traces/:traceId` | `@mastra/server/dist/observability-BkIqjp9o.js:266` | Read | N | 501 | Mounted |
| GET | `/api/observability/traces/:traceId/light` | `@mastra/server/dist/observability-BkIqjp9o.js:290` | Read | N | 501 | Mounted |
| GET | `/api/observability/traces/:traceId/spans/:spanId` | `@mastra/server/dist/observability-BkIqjp9o.js:317` | Read | N | 501 | Mounted |
| GET | `/api/observability/traces/:traceId/trajectory` | `@mastra/server/dist/observability-BkIqjp9o.js:347` | Read | N | 501 | Mounted |
| POST | `/api/observability/traces/delete` | `@mastra/server/dist/observability-BkIqjp9o.js:379` | Mutating | N | 400 | Mounted |
| POST | `/api/observability/traces/score` | `@mastra/server/dist/observability-BkIqjp9o.js:400` | Mutating | N | 400 | Mounted |
| GET | `/api/observability/traces/:traceId/:spanId/scores` | `@mastra/server/dist/observability-BkIqjp9o.js:433` | Read | N | 200 | Mounted |
| POST | `/api/observability/traces/query` | `@mastra/server/dist/server/handlers/observability-shared.js:499` | Mutating | N | 400 | Mounted |
| POST | `/api/observability/traces/aggregate` | `@mastra/server/dist/server/handlers/observability-shared.js:506` | Mutating | N | 400 | Mounted |
| POST | `/api/observability/spans/aggregate` | `@mastra/server/dist/server/handlers/observability-shared.js:527` | Mutating | N | 400 | Mounted |
| POST | `/api/observability/threads/query` | `@mastra/server/dist/server/handlers/observability-shared.js:513` | Mutating | N | 400 | Mounted |
| POST | `/api/observability/spans/query` | `@mastra/server/dist/server/handlers/observability-shared.js:520` | Mutating | N | 400 | Mounted |
| POST | `/api/observability/traces/query/fields` | `@mastra/server/dist/server/handlers/observability-shared.js:534` | Mutating | N | 400 | Mounted |
| POST | `/api/observability/traces/query/values` | `@mastra/server/dist/server/handlers/observability-shared.js:541` | Mutating | N | 400 | Mounted |
| GET | `/api/observability/metrics` | `@mastra/server/dist/server/handlers/observability-shared.js:548` | Read | N | 501 | Mounted |
| GET | `/api/observability/logs` | `@mastra/server/dist/server/handlers/observability-shared.js:554` | Read | N | 501 | Mounted |
| GET | `/api/observability/scores` | `@mastra/server/dist/server/handlers/observability-shared.js:560` | Read | N | 501 | Mounted |
| POST | `/api/observability/scores` | `@mastra/server/dist/server/handlers/observability-shared.js:560` | Mutating | N | 400 | Mounted |
| DELETE | `/api/observability/scores` | `@mastra/server/dist/server/handlers/observability-shared.js:560` | Mutating | N | 400 | Mounted |
| GET | `/api/observability/scores/:scoreId` | `@mastra/server/dist/server/handlers/observability-shared.js:579` | Read | N | 501 | Mounted |
| POST | `/api/observability/scores/aggregate` | `@mastra/server/dist/server/handlers/observability-shared.js:585` | Mutating | N | 400 | Mounted |
| POST | `/api/observability/scores/breakdown` | `@mastra/server/dist/server/handlers/observability-shared.js:592` | Mutating | N | 400 | Mounted |
| POST | `/api/observability/scores/timeseries` | `@mastra/server/dist/server/handlers/observability-shared.js:599` | Mutating | N | 400 | Mounted |
| POST | `/api/observability/scores/percentiles` | `@mastra/server/dist/server/handlers/observability-shared.js:606` | Mutating | N | 400 | Mounted |
| GET | `/api/observability/feedback` | `@mastra/server/dist/server/handlers/observability-shared.js:613` | Read | N | 501 | Mounted |
| GET | `/api/observability/feedback/:feedbackId` | `@mastra/server/dist/server/handlers/observability-shared.js:619` | Read | N | 501 | Mounted |
| POST | `/api/observability/feedback` | `@mastra/server/dist/server/handlers/observability-shared.js:613` | Mutating | N | 400 | Mounted |
| PUT | `/api/observability/feedback/:feedbackId` | `@mastra/server/dist/server/handlers/observability-shared.js:619` | Mutating | N | 400 | Mounted |
| DELETE | `/api/observability/feedback` | `@mastra/server/dist/server/handlers/observability-shared.js:613` | Mutating | N | 400 | Mounted |
| PATCH | `/api/observability/feedback/:feedbackId/review-status` | `@mastra/server/dist/server/handlers/observability-shared.js:645` | Mutating | N | 400 | Mounted |
| POST | `/api/observability/feedback/aggregate` | `@mastra/server/dist/server/handlers/observability-shared.js:652` | Mutating | N | 400 | Mounted |
| POST | `/api/observability/feedback/breakdown` | `@mastra/server/dist/server/handlers/observability-shared.js:659` | Mutating | N | 400 | Mounted |
| POST | `/api/observability/feedback/timeseries` | `@mastra/server/dist/server/handlers/observability-shared.js:666` | Mutating | N | 400 | Mounted |
| POST | `/api/observability/feedback/percentiles` | `@mastra/server/dist/server/handlers/observability-shared.js:673` | Mutating | N | 400 | Mounted |
| POST | `/api/observability/metrics/aggregate` | `@mastra/server/dist/server/handlers/observability-shared.js:680` | Mutating | N | 400 | Mounted |
| POST | `/api/observability/metrics/breakdown` | `@mastra/server/dist/server/handlers/observability-shared.js:687` | Mutating | N | 400 | Mounted |
| POST | `/api/observability/metrics/timeseries` | `@mastra/server/dist/server/handlers/observability-shared.js:694` | Mutating | N | 400 | Mounted |
| POST | `/api/observability/metrics/percentiles` | `@mastra/server/dist/server/handlers/observability-shared.js:701` | Mutating | N | 400 | Mounted |
| GET | `/api/observability/discovery/metric-names` | `@mastra/server/dist/server/handlers/observability-shared.js:708` | Read | N | 501 | Mounted |
| GET | `/api/observability/discovery/metric-label-keys` | `@mastra/server/dist/server/handlers/observability-shared.js:714` | Read | N | 400 | Mounted |
| GET | `/api/observability/discovery/metric-label-values` | `@mastra/server/dist/server/handlers/observability-shared.js:720` | Read | N | 400 | Mounted |
| GET | `/api/observability/discovery/entity-types` | `@mastra/server/dist/server/handlers/observability-shared.js:726` | Read | N | 501 | Mounted |
| GET | `/api/observability/discovery/entity-names` | `@mastra/server/dist/server/handlers/observability-shared.js:732` | Read | N | 501 | Mounted |
| GET | `/api/observability/discovery/service-names` | `@mastra/server/dist/server/handlers/observability-shared.js:738` | Read | N | 501 | Mounted |
| GET | `/api/observability/discovery/environments` | `@mastra/server/dist/server/handlers/observability-shared.js:744` | Read | N | 501 | Mounted |
| GET | `/api/observability/discovery/tags` | `@mastra/server/dist/server/handlers/observability-shared.js:750` | Read | N | 501 | Mounted |
| GET | `/api/observability/capabilities` | `@mastra/server/dist/server/handlers/observability-shared.js:756` | Read | N | 200 | Mounted |
## Processor providers

| Method | Path | Handler chunk:line | Effect | Live LLM/provider | Curl status | Reachable in Scarlett? |
|---|---|---|---|---|---:|---|
| GET | `/api/processor-providers` | `@mastra/server/dist/server/handlers/processor-providers.js:12` | Read | N | 500 | Mounted |
| GET | `/api/processor-providers/:providerId` | `@mastra/server/dist/server/handlers/processor-providers.js:38` | Read | N | 500 | Mounted |
## Processors

| Method | Path | Handler chunk:line | Effect | Live LLM/provider | Curl status | Reachable in Scarlett? |
|---|---|---|---|---|---:|---|
| GET | `/api/processors` | `@mastra/server/dist/server/handlers/processors.js:96` | Read | N | 200 | Mounted |
| GET | `/api/processors/:processorId` | `@mastra/server/dist/server/handlers/processors.js:138` | Read | N | 404 | Mounted |
| POST | `/api/processors/:processorId/execute` | `@mastra/server/dist/server/handlers/processors.js:178` | Mutating | N | 400 | Mounted |
## Schedules

| Method | Path | Handler chunk:line | Effect | Live LLM/provider | Curl status | Reachable in Scarlett? |
|---|---|---|---|---|---:|---|
| GET | `/api/schedules` | `@mastra/server/dist/schedules-CP8eVRES.js:391` | Read | N | 200 | Mounted |
| GET | `/api/schedules/:scheduleId` | `@mastra/server/dist/schedules-CP8eVRES.js:416` | Read | N | 404 | Mounted |
| POST | `/api/schedules` | `@mastra/server/dist/schedules-CP8eVRES.js:391` | Mutating | N | 400 | Mounted |
| PATCH | `/api/schedules/:scheduleId` | `@mastra/server/dist/schedules-CP8eVRES.js:416` | Mutating | N | 400 | Mounted |
| DELETE | `/api/schedules/:scheduleId` | `@mastra/server/dist/schedules-CP8eVRES.js:416` | Mutating | N | 400 | Mounted |
| GET | `/api/schedules/:scheduleId/triggers` | `@mastra/server/dist/schedules-CP8eVRES.js:596` | Read | N | 200 | Mounted |
| POST | `/api/schedules/:scheduleId/pause` | `@mastra/server/dist/schedules-CP8eVRES.js:551` | Mutating | N | 400 | Mounted |
| POST | `/api/schedules/:scheduleId/resume` | `@mastra/server/dist/schedules-CP8eVRES.js:566` | Mutating | N | 400 | Mounted |
| POST | `/api/schedules/:scheduleId/run` | `@mastra/server/dist/schedules-CP8eVRES.js:581` | Mutating | N | 400 | Mounted |
## Scores

| Method | Path | Handler chunk:line | Effect | Live LLM/provider | Curl status | Reachable in Scarlett? |
|---|---|---|---|---|---:|---|
| GET | `/api/scores/scorers` | `@mastra/server/dist/scores-e2wpnbas.js:107` | Read | N | 200 | Mounted |
| GET | `/api/scores/scorers/:scorerId` | `@mastra/server/dist/scores-e2wpnbas.js:123` | Read | N | 200 | Mounted |
| GET | `/api/scores/run/:runId` | `@mastra/server/dist/scores-e2wpnbas.js:142` | Read | N | 200 | Mounted |
| GET | `/api/scores/scorer/:scorerId` | `@mastra/server/dist/scores-e2wpnbas.js:184` | Read | N | 200 | Mounted |
| GET | `/api/scores/entity/:entityType/:entityId` | `@mastra/server/dist/scores-e2wpnbas.js:230` | Read | N | 200 | Mounted |
| POST | `/api/scores` | `@mastra/server/dist/scores-e2wpnbas.js:281` | Mutating | N | 400 | Mounted |
## Stored resources

| Method | Path | Handler chunk:line | Effect | Live LLM/provider | Curl status | Reachable in Scarlett? |
|---|---|---|---|---|---:|---|
| GET | `/api/stored/agents` | `@mastra/server/dist/server/handlers/stored-agents.js:163` | Read | N | 200 | Mounted |
| POST | `/api/stored/agents/preview-instructions` | `@mastra/server/dist/server/handlers/stored-agents.js:843` | Mutating | N | 400 | Mounted |
| GET | `/api/stored/agents/:storedAgentId/dependents` | `@mastra/server/dist/server/handlers/stored-agents.js:771` | Read | N | 404 | Mounted |
| POST | `/api/stored/agents/:storedAgentId/export` | `@mastra/server/dist/server/handlers/stored-agents.js:307` | Mutating | N | 400 | Mounted |
| POST | `/api/stored/agents/:storedAgentId/change-request` | `@mastra/server/dist/server/handlers/stored-agents.js:331` | Mutating | N | 400 | Mounted |
| GET | `/api/stored/agents/:storedAgentId` | `@mastra/server/dist/server/handlers/stored-agents.js:385` | Read | N | 404 | Mounted |
| POST | `/api/stored/agents` | `@mastra/server/dist/server/handlers/stored-agents.js:163` | Mutating | N | 400 | Mounted |
| PATCH | `/api/stored/agents/:storedAgentId` | `@mastra/server/dist/server/handlers/stored-agents.js:385` | Mutating | N | 400 | Mounted |
| DELETE | `/api/stored/agents/:storedAgentId` | `@mastra/server/dist/server/handlers/stored-agents.js:385` | Mutating | N | 400 | Mounted |
| GET | `/api/stored/agents/:agentId/versions` | `@mastra/server/dist/server/handlers/agent-versions.js:57` | Read | N | 404 | Mounted |
| POST | `/api/stored/agents/:agentId/versions` | `@mastra/server/dist/server/handlers/agent-versions.js:57` | Mutating | N | 400 | Mounted |
| GET | `/api/stored/agents/:agentId/versions/compare` | `@mastra/server/dist/server/handlers/agent-versions.js:301` | Read | N | 400 | Mounted |
| GET | `/api/stored/agents/:agentId/versions/:versionId` | `@mastra/server/dist/server/handlers/agent-versions.js:140` | Read | N | 404 | Mounted |
| POST | `/api/stored/agents/:agentId/versions/:versionId/activate` | `@mastra/server/dist/server/handlers/agent-versions.js:171` | Mutating | N | 400 | Mounted |
| POST | `/api/stored/agents/:agentId/versions/:versionId/restore` | `@mastra/server/dist/server/handlers/agent-versions.js:218` | Mutating | N | 400 | Mounted |
| DELETE | `/api/stored/agents/:agentId/versions/:versionId` | `@mastra/server/dist/server/handlers/agent-versions.js:140` | Mutating | N | 400 | Mounted |
| PUT | `/api/stored/agents/:storedAgentId/favorite` | `@mastra/server/dist/server/handlers/stored-agent-favorites.js:30` | Mutating | N | 400 | Mounted |
| DELETE | `/api/stored/agents/:storedAgentId/favorite` | `@mastra/server/dist/server/handlers/stored-agent-favorites.js:30` | Mutating | N | 400 | Mounted |
| GET | `/api/stored/workflows` | `@mastra/server/dist/dynamic-workflows-DF9X_oDG.js:215` | Read | N | 200 | Mounted |
| POST | `/api/stored/workflows` | `@mastra/server/dist/dynamic-workflows-DF9X_oDG.js:215` | Mutating | N | 400 | Mounted |
| GET | `/api/stored/workflows/:dynamicWorkflowId` | `@mastra/server/dist/dynamic-workflows-DF9X_oDG.js:248` | Read | N | 404 | Mounted |
| DELETE | `/api/stored/workflows/:dynamicWorkflowId` | `@mastra/server/dist/dynamic-workflows-DF9X_oDG.js:248` | Mutating | N | 400 | Mounted |
| GET | `/api/stored/mcp-clients` | `@mastra/server/dist/server/handlers/stored-mcp-clients.js:14` | Read | N | 200 | Mounted |
| GET | `/api/stored/mcp-clients/:storedMCPClientId` | `@mastra/server/dist/server/handlers/stored-mcp-clients.js:47` | Read | N | 404 | Mounted |
| POST | `/api/stored/mcp-clients` | `@mastra/server/dist/server/handlers/stored-mcp-clients.js:14` | Mutating | N | 400 | Mounted |
| PATCH | `/api/stored/mcp-clients/:storedMCPClientId` | `@mastra/server/dist/server/handlers/stored-mcp-clients.js:47` | Mutating | N | 400 | Mounted |
| DELETE | `/api/stored/mcp-clients/:storedMCPClientId` | `@mastra/server/dist/server/handlers/stored-mcp-clients.js:47` | Mutating | N | 400 | Mounted |
| GET | `/api/stored/mcp-clients/:mcpClientId/versions` | `@mastra/server/dist/server/handlers/mcp-client-versions.js:13` | Read | N | 404 | Mounted |
| POST | `/api/stored/mcp-clients/:mcpClientId/versions` | `@mastra/server/dist/server/handlers/mcp-client-versions.js:13` | Mutating | N | 400 | Mounted |
| GET | `/api/stored/mcp-clients/:mcpClientId/versions/compare` | `@mastra/server/dist/server/handlers/mcp-client-versions.js:241` | Read | N | 400 | Mounted |
| GET | `/api/stored/mcp-clients/:mcpClientId/versions/:versionId` | `@mastra/server/dist/server/handlers/mcp-client-versions.js:89` | Read | N | 404 | Mounted |
| POST | `/api/stored/mcp-clients/:mcpClientId/versions/:versionId/activate` | `@mastra/server/dist/server/handlers/mcp-client-versions.js:119` | Mutating | N | 400 | Mounted |
| POST | `/api/stored/mcp-clients/:mcpClientId/versions/:versionId/restore` | `@mastra/server/dist/server/handlers/mcp-client-versions.js:160` | Mutating | N | 400 | Mounted |
| DELETE | `/api/stored/mcp-clients/:mcpClientId/versions/:versionId` | `@mastra/server/dist/server/handlers/mcp-client-versions.js:89` | Mutating | N | 400 | Mounted |
| GET | `/api/stored/prompt-blocks` | `@mastra/server/dist/server/handlers/stored-prompt-blocks.js:25` | Read | N | 200 | Mounted |
| GET | `/api/stored/prompt-blocks/:storedPromptBlockId` | `@mastra/server/dist/server/handlers/stored-prompt-blocks.js:69` | Read | N | 404 | Mounted |
| POST | `/api/stored/prompt-blocks` | `@mastra/server/dist/server/handlers/stored-prompt-blocks.js:25` | Mutating | N | 400 | Mounted |
| PATCH | `/api/stored/prompt-blocks/:storedPromptBlockId` | `@mastra/server/dist/server/handlers/stored-prompt-blocks.js:69` | Mutating | N | 400 | Mounted |
| DELETE | `/api/stored/prompt-blocks/:storedPromptBlockId` | `@mastra/server/dist/server/handlers/stored-prompt-blocks.js:69` | Mutating | N | 400 | Mounted |
| GET | `/api/stored/prompt-blocks/:promptBlockId/versions` | `@mastra/server/dist/server/handlers/prompt-block-versions.js:19` | Read | N | 404 | Mounted |
| POST | `/api/stored/prompt-blocks/:promptBlockId/versions` | `@mastra/server/dist/server/handlers/prompt-block-versions.js:19` | Mutating | N | 400 | Mounted |
| GET | `/api/stored/prompt-blocks/:promptBlockId/versions/compare` | `@mastra/server/dist/server/handlers/prompt-block-versions.js:247` | Read | N | 400 | Mounted |
| GET | `/api/stored/prompt-blocks/:promptBlockId/versions/:versionId` | `@mastra/server/dist/server/handlers/prompt-block-versions.js:95` | Read | N | 404 | Mounted |
| POST | `/api/stored/prompt-blocks/:promptBlockId/versions/:versionId/activate` | `@mastra/server/dist/server/handlers/prompt-block-versions.js:125` | Mutating | N | 400 | Mounted |
| POST | `/api/stored/prompt-blocks/:promptBlockId/versions/:versionId/restore` | `@mastra/server/dist/server/handlers/prompt-block-versions.js:166` | Mutating | N | 400 | Mounted |
| DELETE | `/api/stored/prompt-blocks/:promptBlockId/versions/:versionId` | `@mastra/server/dist/server/handlers/prompt-block-versions.js:95` | Mutating | N | 400 | Mounted |
| GET | `/api/stored/scorers` | `@mastra/server/dist/server/handlers/stored-scorers.js:24` | Read | N | 200 | Mounted |
| GET | `/api/stored/scorers/:storedScorerId` | `@mastra/server/dist/server/handlers/stored-scorers.js:57` | Read | N | 404 | Mounted |
| POST | `/api/stored/scorers` | `@mastra/server/dist/server/handlers/stored-scorers.js:24` | Mutating | N | 400 | Mounted |
| PATCH | `/api/stored/scorers/:storedScorerId` | `@mastra/server/dist/server/handlers/stored-scorers.js:57` | Mutating | N | 400 | Mounted |
| DELETE | `/api/stored/scorers/:storedScorerId` | `@mastra/server/dist/server/handlers/stored-scorers.js:57` | Mutating | N | 400 | Mounted |
| GET | `/api/stored/scorers/:scorerId/versions` | `@mastra/server/dist/server/handlers/scorer-versions.js:23` | Read | N | 404 | Mounted |
| POST | `/api/stored/scorers/:scorerId/versions` | `@mastra/server/dist/server/handlers/scorer-versions.js:23` | Mutating | N | 400 | Mounted |
| GET | `/api/stored/scorers/:scorerId/versions/compare` | `@mastra/server/dist/server/handlers/scorer-versions.js:251` | Read | N | 400 | Mounted |
| GET | `/api/stored/scorers/:scorerId/versions/:versionId` | `@mastra/server/dist/server/handlers/scorer-versions.js:99` | Read | N | 404 | Mounted |
| POST | `/api/stored/scorers/:scorerId/versions/:versionId/activate` | `@mastra/server/dist/server/handlers/scorer-versions.js:129` | Mutating | N | 400 | Mounted |
| POST | `/api/stored/scorers/:scorerId/versions/:versionId/restore` | `@mastra/server/dist/server/handlers/scorer-versions.js:170` | Mutating | N | 400 | Mounted |
| DELETE | `/api/stored/scorers/:scorerId/versions/:versionId` | `@mastra/server/dist/server/handlers/scorer-versions.js:99` | Mutating | N | 400 | Mounted |
| GET | `/api/stored/workspaces` | `@mastra/server/dist/server/handlers/stored-workspaces.js:13` | Read | N | 200 | Mounted |
| GET | `/api/stored/workspaces/:storedWorkspaceId` | `@mastra/server/dist/server/handlers/stored-workspaces.js:60` | Read | N | 404 | Mounted |
| POST | `/api/stored/workspaces` | `@mastra/server/dist/server/handlers/stored-workspaces.js:13` | Mutating | N | 400 | Mounted |
| PATCH | `/api/stored/workspaces/:storedWorkspaceId` | `@mastra/server/dist/server/handlers/stored-workspaces.js:60` | Mutating | N | 400 | Mounted |
| DELETE | `/api/stored/workspaces/:storedWorkspaceId` | `@mastra/server/dist/server/handlers/stored-workspaces.js:60` | Mutating | N | 400 | Mounted |
| GET | `/api/stored/skills` | `@mastra/server/dist/server/handlers/stored-skills.js:53` | Read | N | 200 | Mounted |
| GET | `/api/stored/skills/:storedSkillId` | `@mastra/server/dist/server/handlers/stored-skills.js:155` | Read | N | 404 | Mounted |
| POST | `/api/stored/skills` | `@mastra/server/dist/server/handlers/stored-skills.js:53` | Mutating | N | 400 | Mounted |
| PATCH | `/api/stored/skills/:storedSkillId` | `@mastra/server/dist/server/handlers/stored-skills.js:155` | Mutating | N | 400 | Mounted |
| DELETE | `/api/stored/skills/:storedSkillId` | `@mastra/server/dist/server/handlers/stored-skills.js:155` | Mutating | N | 400 | Mounted |
| POST | `/api/stored/skills/:storedSkillId/publish` | `@mastra/server/dist/server/handlers/stored-skills.js:360` | Mutating | N | 400 | Mounted |
| PUT | `/api/stored/skills/:storedSkillId/favorite` | `@mastra/server/dist/server/handlers/stored-skill-favorites.js:30` | Mutating | N | 400 | Mounted |
| DELETE | `/api/stored/skills/:storedSkillId/favorite` | `@mastra/server/dist/server/handlers/stored-skill-favorites.js:30` | Mutating | N | 400 | Mounted |
## System

| Method | Path | Handler chunk:line | Effect | Live LLM/provider | Curl status | Reachable in Scarlett? |
|---|---|---|---|---|---:|---|
| GET | `/api/system/packages` | `@mastra/server/dist/server/handlers/system.js:97` | Read | N | 200 | Mounted |
| GET | `/api/system/api-schema` | `@mastra/server/dist/server/handlers/system.js:83` | Read | N | 200 | Mounted |
## Tool providers

| Method | Path | Handler chunk:line | Effect | Live LLM/provider | Curl status | Reachable in Scarlett? |
|---|---|---|---|---|---:|---|
| GET | `/api/tool-providers` | `@mastra/server/dist/server/handlers/tool-providers.js:71` | Read | N | 500 | Mounted |
| GET | `/api/tool-providers/:providerId/toolkits` | `@mastra/server/dist/server/handlers/tool-providers.js:96` | Read | N | 500 | Mounted |
| GET | `/api/tool-providers/:providerId/tools` | `@mastra/server/dist/server/handlers/tool-providers.js:120` | Read | N | 500 | Mounted |
| GET | `/api/tool-providers/:providerId/tools/:toolSlug/schema` | `@mastra/server/dist/server/handlers/tool-providers.js:149` | Read | N | 500 | Mounted |
| POST | `/api/tool-providers/:providerId/authorize` | `@mastra/server/dist/server/handlers/tool-providers.js:175` | Mutating | N | 400 | Mounted |
| GET | `/api/tool-providers/:providerId/auth-status/:authId` | `@mastra/server/dist/server/handlers/tool-providers.js:234` | Read | N | 500 | Mounted |
| POST | `/api/tool-providers/:providerId/connection-status` | `@mastra/server/dist/server/handlers/tool-providers.js:257` | Mutating | N | 400 | Mounted |
| GET | `/api/tool-providers/:providerId/connections` | `@mastra/server/dist/server/handlers/tool-providers.js:283` | Read | N | 400 | Mounted |
| GET | `/api/tool-providers/:providerId/connection-fields` | `@mastra/server/dist/server/handlers/tool-providers.js:377` | Read | N | 400 | Mounted |
| DELETE | `/api/tool-providers/:providerId/connections/:connectionId` | `@mastra/server/dist/server/handlers/tool-providers.js:404` | Mutating | N | 400 | Mounted |
| PATCH | `/api/tool-providers/:providerId/connections/:connectionId` | `@mastra/server/dist/server/handlers/tool-providers.js:404` | Mutating | N | 400 | Mounted |
| GET | `/api/tool-providers/:providerId/connections/:connectionId/usage` | `@mastra/server/dist/server/handlers/tool-providers.js:510` | Read | N | 500 | Mounted |
| GET | `/api/tool-providers/:providerId/health` | `@mastra/server/dist/server/handlers/tool-providers.js:553` | Read | N | 500 | Mounted |
## Tools

| Method | Path | Handler chunk:line | Effect | Live LLM/provider | Curl status | Reachable in Scarlett? |
|---|---|---|---|---|---:|---|
| GET | `/api/tools` | `@mastra/server/dist/tools-B7fo5-OU.js:103` | Read | N | 200 | Mounted |
| GET | `/api/tools/:toolId` | `@mastra/server/dist/tools-B7fo5-OU.js:155` | Read | N | 404 | Mounted |
| POST | `/api/tools/:toolId/execute` | `@mastra/server/dist/tools-B7fo5-OU.js:185` | Mutating | Y | 400 | Mounted |
## v1

| Method | Path | Handler chunk:line | Effect | Live LLM/provider | Curl status | Reachable in Scarlett? |
|---|---|---|---|---|---:|---|
| POST | `/api/v1/responses` | `@mastra/server/dist/responses-DZTRtEIc.js:496` | Mutating | N | 400 | Mounted |
| GET | `/api/v1/responses/:responseId` | `@mastra/server/dist/responses-DZTRtEIc.js:578` | Read | N | 404 | Mounted |
| DELETE | `/api/v1/responses/:responseId` | `@mastra/server/dist/responses-DZTRtEIc.js:578` | Mutating | N | 400 | Mounted |
| POST | `/api/v1/conversations` | `@mastra/server/dist/conversations-CNrEdB08.js:42` | Mutating | N | 400 | Mounted |
| GET | `/api/v1/conversations/:conversationId` | `@mastra/server/dist/conversations-CNrEdB08.js:84` | Read | N | 404 | Mounted |
| GET | `/api/v1/conversations/:conversationId/items` | `@mastra/server/dist/conversations-CNrEdB08.js:109` | Read | N | 404 | Mounted |
| DELETE | `/api/v1/conversations/:conversationId` | `@mastra/server/dist/conversations-CNrEdB08.js:84` | Mutating | N | 400 | Mounted |
## Vector

| Method | Path | Handler chunk:line | Effect | Live LLM/provider | Curl status | Reachable in Scarlett? |
|---|---|---|---|---|---:|---|
| POST | `/api/vector/:vectorName/upsert` | `@mastra/server/dist/vector-Bz-glead.js:120` | Mutating | N | 400 | Mounted |
| POST | `/api/vector/:vectorName/create-index` | `@mastra/server/dist/vector-Bz-glead.js:146` | Mutating | N | 400 | Mounted |
| POST | `/api/vector/:vectorName/query` | `@mastra/server/dist/vector-Bz-glead.js:177` | Mutating | N | 400 | Mounted |
| GET | `/api/vector/:vectorName/indexes` | `@mastra/server/dist/vector-Bz-glead.js:204` | Read | N | 404 | Mounted |
| GET | `/api/vector/:vectorName/indexes/:indexName` | `@mastra/server/dist/vector-Bz-glead.js:222` | Read | N | 404 | Mounted |
| DELETE | `/api/vector/:vectorName/indexes/:indexName` | `@mastra/server/dist/vector-Bz-glead.js:222` | Mutating | N | 400 | Mounted |
## Vectors

| Method | Path | Handler chunk:line | Effect | Live LLM/provider | Curl status | Reachable in Scarlett? |
|---|---|---|---|---|---:|---|
| GET | `/api/vectors` | `@mastra/server/dist/vector-Bz-glead.js:266` | Read | N | 200 | Mounted |
## Workflows

| Method | Path | Handler chunk:line | Effect | Live LLM/provider | Curl status | Reachable in Scarlett? |
|---|---|---|---|---|---:|---|
| GET | `/api/workflows` | `@mastra/server/dist/workflows-BgvRRJka.js:143` | Read | N | 200 | Mounted |
| GET | `/api/workflows/run-counts` | `@mastra/server/dist/workflows-BgvRRJka.js:191` | Read | N | 200 | Mounted |
| GET | `/api/workflows/:workflowId` | `@mastra/server/dist/workflows-BgvRRJka.js:259` | Read | N | 404 | Mounted |
| GET | `/api/workflows/:workflowId/runs` | `@mastra/server/dist/workflows-BgvRRJka.js:287` | Read | N | 404 | Mounted |
| GET | `/api/workflows/:workflowId/runs/:runId` | `@mastra/server/dist/workflows-BgvRRJka.js:353` | Read | N | 404 | Mounted |
| DELETE | `/api/workflows/:workflowId/runs/:runId` | `@mastra/server/dist/workflows-BgvRRJka.js:353` | Mutating | N | 400 | Mounted |
| POST | `/api/workflows/:workflowId/create-run` | `@mastra/server/dist/workflows-BgvRRJka.js:422` | Mutating | N | 400 | Mounted |
| POST | `/api/workflows/:workflowId/stream` | `@mastra/server/dist/workflows-BgvRRJka.js:458` | Mutating | Y | 400 | Mounted |
| POST | `/api/workflows/:workflowId/resume-stream` | `@mastra/server/dist/workflows-BgvRRJka.js:501` | Mutating | N | 400 | Mounted |
| POST | `/api/workflows/:workflowId/start-async` | `@mastra/server/dist/workflows-BgvRRJka.js:546` | Mutating | N | 400 | Mounted |
| POST | `/api/workflows/:workflowId/start` | `@mastra/server/dist/workflows-BgvRRJka.js:588` | Mutating | N | 400 | Mounted |
| POST | `/api/workflows/:workflowId/observe` | `@mastra/server/dist/workflows-BgvRRJka.js:631` | Mutating | N | 400 | Mounted |
| POST | `/api/workflows/:workflowId/resume-async` | `@mastra/server/dist/workflows-BgvRRJka.js:673` | Mutating | N | 400 | Mounted |
| POST | `/api/workflows/:workflowId/resume-no-wait` | `@mastra/server/dist/workflows-BgvRRJka.js:725` | Mutating | N | 400 | Mounted |
| POST | `/api/workflows/:workflowId/resume` | `@mastra/server/dist/workflows-BgvRRJka.js:762` | Mutating | N | 400 | Mounted |
| POST | `/api/workflows/:workflowId/runs/:runId/cancel` | `@mastra/server/dist/workflows-BgvRRJka.js:1065` | Mutating | N | 400 | Mounted |
| POST | `/api/workflows/:workflowId/time-travel` | `@mastra/server/dist/workflows-BgvRRJka.js:979` | Mutating | N | 400 | Mounted |
| POST | `/api/workflows/:workflowId/time-travel-async` | `@mastra/server/dist/workflows-BgvRRJka.js:942` | Mutating | N | 400 | Mounted |
| POST | `/api/workflows/:workflowId/time-travel-stream` | `@mastra/server/dist/workflows-BgvRRJka.js:1022` | Mutating | N | 400 | Mounted |
| POST | `/api/workflows/:workflowId/restart` | `@mastra/server/dist/workflows-BgvRRJka.js:842` | Mutating | N | 400 | Mounted |
| POST | `/api/workflows/:workflowId/restart-async` | `@mastra/server/dist/workflows-BgvRRJka.js:805` | Mutating | N | 400 | Mounted |
| POST | `/api/workflows/:workflowId/restart-all-active-workflow-runs` | `@mastra/server/dist/workflows-BgvRRJka.js:911` | Mutating | N | 400 | Mounted |
| POST | `/api/workflows/:workflowId/restart-all-active-workflow-runs-async` | `@mastra/server/dist/workflows-BgvRRJka.js:885` | Mutating | N | 400 | Mounted |
| POST | `/api/workflows/:workflowId/runs/:runId/steps/execute` | `@mastra/server/dist/workflows-BgvRRJka.js:1223` | Mutating | N | 400 | Mounted |
| POST | `/api/workflows/events` | `@mastra/server/dist/workflows-BgvRRJka.js:1327` | Mutating | N | 400 | Mounted |
| POST | `/api/workflows/:workflowId/stream-legacy` | `@mastra/server/dist/workflows-BgvRRJka.js:1103` | Mutating | N | 400 | Mounted |
| POST | `/api/workflows/:workflowId/observe-stream-legacy` | `@mastra/server/dist/workflows-BgvRRJka.js:1148` | Mutating | N | 400 | Mounted |
## Workspaces

| Method | Path | Handler chunk:line | Effect | Live LLM/provider | Curl status | Reachable in Scarlett? |
|---|---|---|---|---|---:|---|
| GET | `/api/workspaces` | `@mastra/server/dist/workspace-CgIZRc2P.js:205` | Read | N | 200 | Mounted |
| GET | `/api/workspaces/:workspaceId` | `@mastra/server/dist/workspace-CgIZRc2P.js:306` | Read | N | 200 | Mounted |
| GET | `/api/workspaces/:workspaceId/fs/read` | `@mastra/server/dist/workspace-CgIZRc2P.js:374` | Read | N | 400 | Mounted |
| POST | `/api/workspaces/:workspaceId/fs/write` | `@mastra/server/dist/workspace-CgIZRc2P.js:403` | Mutating | N | 400 | Mounted |
| GET | `/api/workspaces/:workspaceId/fs/list` | `@mastra/server/dist/workspace-CgIZRc2P.js:433` | Read | N | 400 | Mounted |
| DELETE | `/api/workspaces/:workspaceId/fs/delete` | `@mastra/server/dist/workspace-CgIZRc2P.js:464` | Mutating | N | 400 | Mounted |
| POST | `/api/workspaces/:workspaceId/fs/mkdir` | `@mastra/server/dist/workspace-CgIZRc2P.js:501` | Mutating | N | 400 | Mounted |
| GET | `/api/workspaces/:workspaceId/fs/stat` | `@mastra/server/dist/workspace-CgIZRc2P.js:529` | Read | N | 400 | Mounted |
| GET | `/api/workspaces/:workspaceId/search` | `@mastra/server/dist/workspace-CgIZRc2P.js:561` | Read | N | 400 | Mounted |
| POST | `/api/workspaces/:workspaceId/index` | `@mastra/server/dist/workspace-CgIZRc2P.js:612` | Mutating | N | 400 | Mounted |
| GET | `/api/workspaces/:workspaceId/skills/search` | `@mastra/server/dist/workspace-CgIZRc2P.js:792` | Read | N | 400 | Mounted |
| GET | `/api/workspaces/:workspaceId/skills` | `@mastra/server/dist/workspace-CgIZRc2P.js:641` | Read | N | 200 | Mounted |
| GET | `/api/workspaces/:workspaceId/skills/:skillName` | `@mastra/server/dist/workspace-CgIZRc2P.js:691` | Read | N | 404 | Mounted |
| GET | `/api/workspaces/:workspaceId/skills/:skillName/references` | `@mastra/server/dist/workspace-CgIZRc2P.js:729` | Read | N | 404 | Mounted |
| GET | `/api/workspaces/:workspaceId/skills/:skillName/references/:referencePath` | `@mastra/server/dist/workspace-CgIZRc2P.js:759` | Read | N | 404 | Mounted |
| GET | `/api/workspaces/:workspaceId/skills-sh/search` | `@mastra/server/dist/workspace-CgIZRc2P.js:836` | Read | N | 400 | Mounted |
| GET | `/api/workspaces/:workspaceId/skills-sh/popular` | `@mastra/server/dist/workspace-CgIZRc2P.js:872` | Read | N | 500 | Mounted |
| GET | `/api/workspaces/:workspaceId/skills-sh/preview` | `@mastra/server/dist/workspace-CgIZRc2P.js:944` | Read | N | 400 | Mounted |
| POST | `/api/workspaces/:workspaceId/skills-sh/install` | `@mastra/server/dist/workspace-CgIZRc2P.js:972` | Mutating | N | 400 | Mounted |
| POST | `/api/workspaces/:workspaceId/skills-sh/remove` | `@mastra/server/dist/workspace-CgIZRc2P.js:1036` | Mutating | N | 400 | Mounted |
| POST | `/api/workspaces/:workspaceId/skills-sh/update` | `@mastra/server/dist/workspace-CgIZRc2P.js:1077` | Mutating | N | 400 | Mounted |
