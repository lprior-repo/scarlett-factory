# Scarlett `/api/*` route census

This checked-in fixture defines HTTP status expectations for loopback smoke probes; it is not an inventory of routes verified on the current build. The command probes read-only GET routes without live model or provider dependencies, substitutes `probe` for path parameters, and skips explicitly excluded paths. Mutating and optional entries document the probe inventory; they are not exercised by this command.

Fixture inventory: 444 default route entries, 9 optional entries, 3 operator browser entries, 456 total. The status column is an expectation, not fresh execution evidence.

## A2A

| Method | Path | Effect | Live model/provider | Expected status | Fixture profile |
| --- | --- | --- | --- | ---: | --- |
| GET | `/api/.well-known/:agentId/agent-card.json` | Read | N | 404 | Default |
## A2A

| Method | Path | Effect | Live model/provider | Expected status | Fixture profile |
| --- | --- | --- | --- | ---: | --- |
| POST | `/api/a2a/:agentId` | Mutating | N | 400 | Default |
## Agent builder

| Method | Path | Effect | Live model/provider | Expected status | Fixture profile |
| --- | --- | --- | --- | ---: | --- |
| GET | `/api/agent-builder` | Read | N | 200 | Default |
| GET | `/api/agent-builder/:actionId` | Read | N | 400 | Default |
| GET | `/api/agent-builder/:actionId/runs` | Read | N | 400 | Default |
| GET | `/api/agent-builder/:actionId/runs/:runId` | Read | N | 400 | Default |
| POST | `/api/agent-builder/:actionId/create-run` | Mutating | N | 400 | Default |
| POST | `/api/agent-builder/:actionId/stream` | Mutating | N | 400 | Default |
| POST | `/api/agent-builder/:actionId/stream-legacy` | Mutating | N | 400 | Default |
| POST | `/api/agent-builder/:actionId/start-async` | Mutating | N | 400 | Default |
| POST | `/api/agent-builder/:actionId/start` | Mutating | N | 400 | Default |
| POST | `/api/agent-builder/:actionId/observe` | Mutating | N | 400 | Default |
| POST | `/api/agent-builder/:actionId/observe-stream-legacy` | Mutating | N | 400 | Default |
| POST | `/api/agent-builder/:actionId/resume-async` | Mutating | N | 400 | Default |
| POST | `/api/agent-builder/:actionId/resume-no-wait` | Mutating | N | 400 | Default |
| POST | `/api/agent-builder/:actionId/resume` | Mutating | N | 400 | Default |
| POST | `/api/agent-builder/:actionId/resume-stream` | Mutating | N | 400 | Default |
| POST | `/api/agent-builder/:actionId/runs/:runId/cancel` | Mutating | N | 400 | Default |
## Agent controller

| Method | Path | Effect | Live model/provider | Expected status | Fixture profile |
| --- | --- | --- | --- | ---: | --- |
| GET | `/api/agent-controller` | Read | N | 200 | Default |
| GET | `/api/agent-controller/:controllerId/modes` | Read | N | 404 | Default |
| GET | `/api/agent-controller/:controllerId/models` | Read | N | 404 | Default |
| GET | `/api/agent-controller/:controllerId/active-runs` | Read | N | 404 | Default |
| POST | `/api/agent-controller/:controllerId/sessions` | Mutating | N | 400 | Default |
| GET | `/api/agent-controller/:controllerId/sessions/:sessionId` | Read | N | 404 | Default |
| GET | `/api/agent-controller/:controllerId/sessions/:sessionId/threads` | Read | N | 404 | Default |
| POST | `/api/agent-controller/:controllerId/sessions/:sessionId/threads` | Mutating | N | 400 | Default |
| DELETE | `/api/agent-controller/:controllerId/sessions/:sessionId/threads/:threadId` | Mutating | N | 400 | Default |
| PUT | `/api/agent-controller/:controllerId/sessions/:sessionId/threads/:threadId` | Mutating | N | 400 | Default |
| POST | `/api/agent-controller/:controllerId/sessions/:sessionId/threads/clone` | Mutating | N | 400 | Default |
| GET | `/api/agent-controller/:controllerId/sessions/:sessionId/threads/:threadId/messages` | Read | N | 404 | Default |
| GET | `/api/agent-controller/:controllerId/sessions/:sessionId/stream` | Read | N | 404 | Default |
| POST | `/api/agent-controller/:controllerId/sessions/:sessionId/messages` | Mutating | N | 400 | Default |
| POST | `/api/agent-controller/:controllerId/sessions/:sessionId/steer` | Mutating | N | 400 | Default |
| POST | `/api/agent-controller/:controllerId/sessions/:sessionId/follow-up` | Mutating | N | 400 | Default |
| POST | `/api/agent-controller/:controllerId/sessions/:sessionId/abort` | Mutating | N | 400 | Default |
| POST | `/api/agent-controller/:controllerId/sessions/:sessionId/tool-approval` | Mutating | N | 400 | Default |
| POST | `/api/agent-controller/:controllerId/sessions/:sessionId/tool-suspension` | Mutating | N | 400 | Default |
| POST | `/api/agent-controller/:controllerId/sessions/:sessionId/mode` | Mutating | N | 400 | Default |
| POST | `/api/agent-controller/:controllerId/sessions/:sessionId/model` | Mutating | N | 400 | Default |
| POST | `/api/agent-controller/:controllerId/sessions/:sessionId/thread` | Mutating | N | 400 | Default |
| POST | `/api/agent-controller/:controllerId/sessions/:sessionId/threads/:threadId/owner` | Mutating | N | 400 | Default |
| POST | `/api/agent-controller/:controllerId/sessions/:sessionId/notifications` | Mutating | N | 400 | Default |
| GET | `/api/agent-controller/:controllerId/workspace` | Read | N | 404 | Default |
| GET | `/api/agent-controller/:controllerId/sessions/:sessionId/om` | Read | N | 404 | Default |
| POST | `/api/agent-controller/:controllerId/sessions/:sessionId/resource` | Mutating | N | 400 | Default |
| GET | `/api/agent-controller/:controllerId/sessions/:sessionId/resources` | Read | N | 404 | Default |
| GET | `/api/agent-controller/:controllerId/sessions/:sessionId/goal` | Read | N | 404 | Default |
| POST | `/api/agent-controller/:controllerId/sessions/:sessionId/goal` | Mutating | N | 400 | Default |
| PUT | `/api/agent-controller/:controllerId/sessions/:sessionId/goal` | Mutating | N | 400 | Default |
| DELETE | `/api/agent-controller/:controllerId/sessions/:sessionId/goal` | Mutating | N | 400 | Default |
| GET | `/api/agent-controller/:controllerId/sessions/:sessionId/permissions` | Read | N | 404 | Default |
| PUT | `/api/agent-controller/:controllerId/sessions/:sessionId/permissions/category` | Mutating | N | 400 | Default |
| PUT | `/api/agent-controller/:controllerId/sessions/:sessionId/permissions/tool` | Mutating | N | 400 | Default |
| PUT | `/api/agent-controller/:controllerId/sessions/:sessionId/state` | Mutating | N | 400 | Default |
## Agents

| Method | Path | Effect | Live model/provider | Expected status | Fixture profile |
| --- | --- | --- | --- | ---: | --- |
| GET | `/api/agents` | Read | N | 200 | Default |
| GET | `/api/agents/providers` | Read | N | 200 | Default |
| GET | `/api/agents/:agentId` | Read | N | 404 | Default |
| POST | `/api/agents/:agentId/clone` | Mutating | N | 400 | Default |
| GET | `/api/agents/:agentId/voice/speakers` | Read | N | 404 | Default |
| GET | `/api/agents/:agentId/speakers` | Read | N | 404 | Default |
| POST | `/api/agents/:agentId/generate` | Mutating | Y | 400 | Default |
| POST | `/api/agents/:agentId/generate/vnext` | Mutating | Y | 400 | Default |
| POST | `/api/agents/:agentId/stream` | Mutating | Y | 400 | Default |
| POST | `/api/agents/:agentId/stream-until-idle` | Mutating | N | 400 | Default |
| POST | `/api/agents/:agentId/stream/vnext` | Mutating | Y | 400 | Default |
| POST | `/api/agents/:agentId/observe` | Mutating | N | 400 | Default |
| POST | `/api/agents/:agentId/send-message` | Mutating | N | 400 | Default |
| POST | `/api/agents/:agentId/queue-message` | Mutating | N | 400 | Default |
| POST | `/api/agents/:agentId/queue-signal` | Mutating | N | 400 | Default |
| POST | `/api/agents/:agentId/signals` | Mutating | N | 400 | Default |
| POST | `/api/agents/:agentId/runs/:runId/abort` | Mutating | N | 400 | Default |
| POST | `/api/agents/:agentId/threads/abort` | Mutating | N | 400 | Default |
| GET | `/api/agents/:agentId/threads/:threadId/objective` | Read | N | 404 | Default |
| PUT | `/api/agents/:agentId/threads/:threadId/objective` | Mutating | N | 400 | Default |
| PATCH | `/api/agents/:agentId/threads/:threadId/objective` | Mutating | N | 400 | Default |
| DELETE | `/api/agents/:agentId/threads/:threadId/objective` | Mutating | N | 400 | Default |
| POST | `/api/agents/:agentId/threads/signals/cancel` | Mutating | N | 400 | Default |
| POST | `/api/agents/:agentId/threads/subscribe` | Mutating | N | 400 | Default |
| POST | `/api/agents/:agentId/tools/:toolId/execute` | Mutating | Y | 400 | Default |
| POST | `/api/agents/:agentId/approve-tool-call` | Mutating | N | 400 | Default |
| POST | `/api/agents/:agentId/send-tool-approval` | Mutating | N | 400 | Default |
| GET | `/api/agents/:agentId/suspended-runs` | Read | N | 404 | Default |
| POST | `/api/agents/:agentId/decline-tool-call` | Mutating | N | 400 | Default |
| POST | `/api/agents/:agentId/resume-stream` | Mutating | N | 400 | Default |
| POST | `/api/agents/:agentId/recover` | Mutating | N | 400 | Default |
| POST | `/api/agents/:agentId/approve-tool-call-generate` | Mutating | N | 400 | Default |
| POST | `/api/agents/:agentId/decline-tool-call-generate` | Mutating | N | 400 | Default |
| POST | `/api/agents/:agentId/approve-network-tool-call` | Mutating | N | 400 | Default |
| POST | `/api/agents/:agentId/decline-network-tool-call` | Mutating | N | 400 | Default |
| POST | `/api/agents/:agentId/resume-stream-until-idle` | Mutating | N | 400 | Default |
| POST | `/api/agents/:agentId/network` | Mutating | N | 400 | Default |
| POST | `/api/agents/:agentId/model` | Mutating | N | 400 | Default |
| POST | `/api/agents/:agentId/model/reset` | Mutating | N | 400 | Default |
| POST | `/api/agents/:agentId/models/reorder` | Mutating | N | 400 | Default |
| POST | `/api/agents/:agentId/models/:modelConfigId` | Mutating | N | 400 | Default |
| POST | `/api/agents/:agentId/instructions/enhance` | Mutating | Y | 400 | Default |
| GET | `/api/agents/:agentId/tools/:toolId` | Read | N | 404 | Default |
| GET | `/api/agents/:agentId/plans/file` | Read | N | 400 | Default |
| GET | `/api/agents/:agentId/skills/:skillName` | Read | N | 404 | Default |
| POST | `/api/agents/:agentId/voice/speak` | Mutating | N | 400 | Default |
| POST | `/api/agents/:agentId/speak` | Mutating | N | 400 | Default |
| POST | `/api/agents/:agentId/voice/listen` | Mutating | N | 400 | Default |
| POST | `/api/agents/:agentId/listen` | Mutating | N | 400 | Default |
| GET | `/api/agents/:agentId/voice/listener` | Read | N | 404 | Default |
| POST | `/api/agents/:agentId/streamVNext` | Mutating | N | 400 | Default |
| POST | `/api/agents/:agentId/stream/vnext/ui` | Mutating | N | 400 | Default |
| POST | `/api/agents/:agentId/stream/ui` | Mutating | N | 400 | Default |
| POST | `/api/agents/:agentId/generate-legacy` | Mutating | N | 400 | Default |
| POST | `/api/agents/:agentId/stream-legacy` | Mutating | N | 400 | Default |
| GET | `/api/agents/:agentId/browser/session` | Read | N | 200 | Default |
| POST | `/api/agents/:agentId/browser/stream-ticket` | Mutating | N | 200 | Default |
| POST | `/api/agents/:agentId/browser/close` | Mutating | N | 404 | Default; missing probe target |
## Auth

| Method | Path | Effect | Live model/provider | Expected status | Fixture profile |
| --- | --- | --- | --- | ---: | --- |
| GET | `/api/auth/capabilities` | Read | N | 200 | Default |
| GET | `/api/auth/me` | Read | N | 200 | Default |
| GET | `/api/auth/sso/login` | Read | N | 404 | Default |
| GET | `/api/auth/sso/callback` | Read | N | 400 | Default |
| POST | `/api/auth/logout` | Mutating | N | 400 | Default |
| POST | `/api/auth/refresh` | Mutating | N | 400 | Default |
| POST | `/api/auth/credentials/sign-in` | Mutating | N | 400 | Default |
| POST | `/api/auth/credentials/sign-up` | Mutating | N | 400 | Default |
| GET | `/api/auth/roles/:roleId/permissions` | Read | N | 403 | Default |
| GET | `/api/auth/permission-patterns` | Read | N | 200 | Default |
## Background tasks

| Method | Path | Effect | Live model/provider | Expected status | Fixture profile |
| --- | --- | --- | --- | ---: | --- |
| GET | `/api/background-tasks/stream` | Read | Y | 200 | Default |
| GET | `/api/background-tasks` | Read | N | 200 | Default |
| GET | `/api/background-tasks/:backgroundTaskId` | Read | N | 404 | Default |
| POST | `/api/background-tasks/:backgroundTaskId/resume` | Mutating | N | 400 | Default |
## Channels

| Method | Path | Effect | Live model/provider | Expected status | Fixture profile |
| --- | --- | --- | --- | ---: | --- |
| GET | `/api/channels/platforms` | Read | N | 200 | Default |
| GET | `/api/channels/:platform/installations` | Read | N | 404 | Default |
| POST | `/api/channels/:platform/connect` | Mutating | N | 400 | Default |
| POST | `/api/channels/:platform/:agentId/reconcile` | Mutating | N | 400 | Default |
| POST | `/api/channels/:platform/:agentId/disconnect` | Mutating | N | 400 | Default |
## Datasets

| Method | Path | Effect | Live model/provider | Expected status | Fixture profile |
| --- | --- | --- | --- | ---: | --- |
| GET | `/api/datasets` | Read | N | 200 | Default |
| POST | `/api/datasets` | Mutating | N | 400 | Default |
| GET | `/api/datasets/:datasetId` | Read | N | 404 | Default |
| PATCH | `/api/datasets/:datasetId` | Mutating | N | 400 | Default |
| DELETE | `/api/datasets/:datasetId` | Mutating | N | 400 | Default |
| GET | `/api/datasets/:datasetId/items` | Read | N | 404 | Default |
| POST | `/api/datasets/:datasetId/items` | Mutating | N | 400 | Default |
| POST | `/api/datasets/:datasetId/items/batch` | Mutating | N | 400 | Default |
| DELETE | `/api/datasets/:datasetId/items/batch` | Mutating | N | 400 | Default |
| GET | `/api/datasets/:datasetId/items/:itemId` | Read | N | 404 | Default |
| PATCH | `/api/datasets/:datasetId/items/:itemId` | Mutating | N | 400 | Default |
| DELETE | `/api/datasets/:datasetId/items/:itemId/purge` | Mutating | N | 400 | Default |
| DELETE | `/api/datasets/:datasetId/items/:itemId` | Mutating | N | 400 | Default |
| GET | `/api/datasets/:datasetId/versions` | Read | N | 404 | Default |
| GET | `/api/datasets/:datasetId/items/:itemId/history` | Read | N | 404 | Default |
| GET | `/api/datasets/:datasetId/items/:itemId/versions/:datasetVersion` | Read | N | 400 | Default |
| GET | `/api/datasets/:datasetId/experiments` | Read | N | 404 | Default |
| POST | `/api/datasets/:datasetId/experiments` | Mutating | N | 400 | Default |
| POST | `/api/datasets/:datasetId/experiments/:experimentId/items/:itemId/run` | Mutating | N | 400 | Default |
| POST | `/api/datasets/:datasetId/experiments/:experimentId/results` | Mutating | N | 400 | Default |
| POST | `/api/datasets/:datasetId/experiments/:experimentId/finalize` | Mutating | N | 400 | Default |
| GET | `/api/datasets/:datasetId/experiments/:experimentId` | Read | N | 404 | Default |
| DELETE | `/api/datasets/:datasetId/experiments/:experimentId` | Mutating | N | 400 | Default |
| PATCH | `/api/datasets/:datasetId/experiments/:experimentId` | Mutating | N | 400 | Default |
| GET | `/api/datasets/:datasetId/experiments/:experimentId/results` | Read | N | 404 | Default |
| PATCH | `/api/datasets/:datasetId/experiments/:experimentId/results/:resultId` | Mutating | N | 400 | Default |
| POST | `/api/datasets/:datasetId/compare` | Mutating | N | 400 | Default |
| POST | `/api/datasets/:datasetId/generate-items` | Mutating | Y | 400 | Default |
| POST | `/api/datasets/cluster-failures` | Mutating | Y | 400 | Default |
## Editor builder

| Method | Path | Effect | Live model/provider | Expected status | Fixture profile |
| --- | --- | --- | --- | ---: | --- |
| GET | `/api/editor/builder/settings` | Read | N | 200 | Default |
| GET | `/api/editor/workflow-builder/settings` | Read | N | 200 | Default |
| POST | `/api/editor/workflow-builder/stream` | Mutating | Y | 400 | Default |
| GET | `/api/editor/builder/models/available` | Read | N | 200 | Default |
| GET | `/api/editor/builder/infrastructure` | Read | N | 200 | Default |
| GET | `/api/editor/builder/registries` | Read | N | 200 | Default |
| GET | `/api/editor/builder/registries/:registryId/search` | Read | N | 400 | Default |
| GET | `/api/editor/builder/registries/:registryId/popular` | Read | N | 404 | Default |
| GET | `/api/editor/builder/registries/:registryId/preview` | Read | N | 400 | Default |
| POST | `/api/editor/builder/registries/:registryId/install` | Mutating | N | 400 | Default |
## Embedders

| Method | Path | Effect | Live model/provider | Expected status | Fixture profile |
| --- | --- | --- | --- | ---: | --- |
| GET | `/api/embedders` | Read | N | 200 | Default |
## Experiments

| Method | Path | Effect | Live model/provider | Expected status | Fixture profile |
| --- | --- | --- | --- | ---: | --- |
| GET | `/api/experiments` | Read | N | 200 | Default |
| GET | `/api/experiments/review-summary` | Read | N | 200 | Default |
| GET | `/api/experiments/:experimentId` | Read | N | 404 | Default |
| DELETE | `/api/experiments/:experimentId` | Mutating | N | 400 | Default |
## Knowledge (opt-in)

| Method | Path | Effect | Live model/provider | Expected status | Fixture profile |
| --- | --- | --- | --- | ---: | --- |
| GET | `/api/knowledge` | Read | N | 404 | Optional (disabled) |
| GET | `/api/knowledge/:knowledgeKey/tree` | Read | N | 404 | Optional (disabled) |
| GET | `/api/knowledge/:knowledgeKey/pages/:pageId` | Read | N | 404 | Optional (disabled) |
| GET | `/api/knowledge/:knowledgeKey/graph` | Read | N | 404 | Optional (disabled) |
| GET | `/api/knowledge/:knowledgeKey/link-counts` | Read | N | 404 | Optional (disabled) |
| GET | `/api/knowledge/:knowledgeKey/pages/:pageId/links` | Read | N | 404 | Optional (disabled) |
| GET | `/api/knowledge/:knowledgeKey/search` | Read | N | 404 | Optional (disabled) |
| GET | `/api/knowledge/:knowledgeKey/activity` | Read | N | 404 | Optional (disabled) |
| GET | `/api/knowledge/:knowledgeKey/events` | Read | N | 404 | Optional (disabled) |
## Logs

| Method | Path | Effect | Live model/provider | Expected status | Fixture profile |
| --- | --- | --- | --- | ---: | --- |
| GET | `/api/logs/transports` | Read | N | 200 | Default |
| GET | `/api/logs` | Read | N | 400 | Default |
| GET | `/api/logs/:runId` | Read | N | 400 | Default |
## MCP

| Method | Path | Effect | Live model/provider | Expected status | Fixture profile |
| --- | --- | --- | --- | ---: | --- |
| ALL | `/api/mcp` | Mutating | N | 405 | Default |
| GET | `/api/mcp/builtin` | Read | N | 200 | Default |
| GET | `/api/mcp/v0/servers` | Read | N | 200 | Default |
| GET | `/api/mcp/v0/servers/:id` | Read | N | 404 | Default |
| GET | `/api/mcp/:serverId/tools` | Read | N | 404 | Default |
| GET | `/api/mcp/:serverId/tools/:toolId` | Read | N | 404 | Default |
| POST | `/api/mcp/:serverId/tools/:toolId/execute` | Mutating | N | 400 | Default |
| GET | `/api/mcp/:serverId/resources` | Read | N | 404 | Default |
| POST | `/api/mcp/:serverId/resources/read` | Mutating | N | 400 | Default |
| GET | `/api/mcp/:serverId/events` | Read | N | 404 | Default |
| POST | `/api/mcp/:serverId/events/:eventName/poll` | Mutating | N | 400 | Default |
| POST | `/api/mcp/:serverId/events/:eventName/stream` | Mutating | Y | 400 | Default |
| POST | `/api/mcp/:serverId/events/:eventName/emit` | Mutating | N | 400 | Default |
| GET | `/api/mcp/:serverId/tasks` | Read | N | 404 | Default |
| POST | `/api/mcp/:serverId/tasks/find` | Mutating | N | 400 | Default |
| POST | `/api/mcp/:serverId/tasks/:taskKey/cancel` | Mutating | N | 400 | Default |
| POST | `/api/mcp/:serverId/tasks/:taskKey/input` | Mutating | N | 400 | Default |
| ALL | `/api/mcp/:serverId/mcp` | Mutating | N | 404 | Default |
| ALL | `/api/mcp/:serverId/sse` | Mutating | N | 404 | Default |
| POST | `/api/mcp/:serverId/messages` | Mutating | N | 400 | Default |
## Memory

| Method | Path | Effect | Live model/provider | Expected status | Fixture profile |
| --- | --- | --- | --- | ---: | --- |
| GET | `/api/memory/status` | Read | N | 400 | Default |
| GET | `/api/memory/config` | Read | N | 400 | Default |
| GET | `/api/memory/observational-memory` | Read | N | 400 | Default |
| POST | `/api/memory/observational-memory/buffer-status` | Mutating | N | 400 | Default |
| GET | `/api/memory/threads` | Read | N | 200 | Default |
| GET | `/api/memory/threads/:threadId` | Read | N | 404 | Default |
| GET | `/api/memory/threads/:threadId/messages` | Read | N | 404 | Default |
| GET | `/api/memory/threads/:threadId/working-memory` | Read | N | 400 | Default |
| GET | `/api/memory/working-memory` | Read | N | 400 | Default |
| POST | `/api/memory/save-messages` | Mutating | N | 400 | Default |
| POST | `/api/memory/threads` | Mutating | N | 400 | Default |
| PATCH | `/api/memory/threads/:threadId` | Mutating | N | 400 | Default |
| DELETE | `/api/memory/threads/:threadId` | Mutating | N | 400 | Default |
| POST | `/api/memory/threads/:threadId/clone` | Mutating | N | 400 | Default |
| POST | `/api/memory/threads/:threadId/transfer` | Mutating | N | 400 | Default |
| POST | `/api/memory/threads/:threadId/working-memory` | Mutating | N | 400 | Default |
| POST | `/api/memory/messages/delete` | Mutating | N | 400 | Default |
| GET | `/api/memory/search` | Read | N | 400 | Default |
| GET | `/api/memory/network/status` | Read | N | 400 | Default |
| GET | `/api/memory/network/threads` | Read | N | 200 | Default |
| GET | `/api/memory/network/threads/:threadId` | Read | N | 404 | Default |
| GET | `/api/memory/network/threads/:threadId/messages` | Read | N | 404 | Default |
| POST | `/api/memory/network/save-messages` | Mutating | N | 400 | Default |
| POST | `/api/memory/network/threads` | Mutating | N | 400 | Default |
| PATCH | `/api/memory/network/threads/:threadId` | Mutating | N | 400 | Default |
| DELETE | `/api/memory/network/threads/:threadId` | Mutating | N | 400 | Default |
| POST | `/api/memory/network/messages/delete` | Mutating | N | 400 | Default |
## Observability

| Method | Path | Effect | Live model/provider | Expected status | Fixture profile |
| --- | --- | --- | --- | ---: | --- |
| GET | `/api/observability/traces` | Read | N | 501 | Default |
| GET | `/api/observability/traces/light` | Read | N | 501 | Default |
| GET | `/api/observability/branches` | Read | N | 501 | Default |
| GET | `/api/observability/traces/:traceId/branches/:spanId` | Read | N | 501 | Default |
| GET | `/api/observability/traces/:traceId` | Read | N | 501 | Default |
| GET | `/api/observability/traces/:traceId/light` | Read | N | 501 | Default |
| GET | `/api/observability/traces/:traceId/spans/:spanId` | Read | N | 501 | Default |
| GET | `/api/observability/traces/:traceId/trajectory` | Read | N | 501 | Default |
| POST | `/api/observability/traces/delete` | Mutating | N | 400 | Default |
| POST | `/api/observability/traces/score` | Mutating | N | 400 | Default |
| GET | `/api/observability/traces/:traceId/:spanId/scores` | Read | N | 200 | Default |
| POST | `/api/observability/traces/query` | Mutating | N | 400 | Default |
| POST | `/api/observability/traces/aggregate` | Mutating | N | 400 | Default |
| POST | `/api/observability/spans/aggregate` | Mutating | N | 400 | Default |
| POST | `/api/observability/threads/query` | Mutating | N | 400 | Default |
| POST | `/api/observability/spans/query` | Mutating | N | 400 | Default |
| POST | `/api/observability/traces/query/fields` | Mutating | N | 400 | Default |
| POST | `/api/observability/traces/query/values` | Mutating | N | 400 | Default |
| GET | `/api/observability/metrics` | Read | N | 501 | Default |
| GET | `/api/observability/logs` | Read | N | 501 | Default |
| GET | `/api/observability/scores` | Read | N | 501 | Default |
| POST | `/api/observability/scores` | Mutating | N | 400 | Default |
| DELETE | `/api/observability/scores` | Mutating | N | 400 | Default |
| GET | `/api/observability/scores/:scoreId` | Read | N | 501 | Default |
| POST | `/api/observability/scores/aggregate` | Mutating | N | 400 | Default |
| POST | `/api/observability/scores/breakdown` | Mutating | N | 400 | Default |
| POST | `/api/observability/scores/timeseries` | Mutating | N | 400 | Default |
| POST | `/api/observability/scores/percentiles` | Mutating | N | 400 | Default |
| GET | `/api/observability/feedback` | Read | N | 501 | Default |
| GET | `/api/observability/feedback/:feedbackId` | Read | N | 501 | Default |
| POST | `/api/observability/feedback` | Mutating | N | 400 | Default |
| PUT | `/api/observability/feedback/:feedbackId` | Mutating | N | 400 | Default |
| DELETE | `/api/observability/feedback` | Mutating | N | 400 | Default |
| PATCH | `/api/observability/feedback/:feedbackId/review-status` | Mutating | N | 400 | Default |
| POST | `/api/observability/feedback/aggregate` | Mutating | N | 400 | Default |
| POST | `/api/observability/feedback/breakdown` | Mutating | N | 400 | Default |
| POST | `/api/observability/feedback/timeseries` | Mutating | N | 400 | Default |
| POST | `/api/observability/feedback/percentiles` | Mutating | N | 400 | Default |
| POST | `/api/observability/metrics/aggregate` | Mutating | N | 400 | Default |
| POST | `/api/observability/metrics/breakdown` | Mutating | N | 400 | Default |
| POST | `/api/observability/metrics/timeseries` | Mutating | N | 400 | Default |
| POST | `/api/observability/metrics/percentiles` | Mutating | N | 400 | Default |
| GET | `/api/observability/discovery/metric-names` | Read | N | 501 | Default |
| GET | `/api/observability/discovery/metric-label-keys` | Read | N | 400 | Default |
| GET | `/api/observability/discovery/metric-label-values` | Read | N | 400 | Default |
| GET | `/api/observability/discovery/entity-types` | Read | N | 501 | Default |
| GET | `/api/observability/discovery/entity-names` | Read | N | 501 | Default |
| GET | `/api/observability/discovery/service-names` | Read | N | 501 | Default |
| GET | `/api/observability/discovery/environments` | Read | N | 501 | Default |
| GET | `/api/observability/discovery/tags` | Read | N | 501 | Default |
| GET | `/api/observability/capabilities` | Read | N | 200 | Default |
## Processor providers

| Method | Path | Effect | Live model/provider | Expected status | Fixture profile |
| --- | --- | --- | --- | ---: | --- |
| GET | `/api/processor-providers` | Read | N | 500 | Default |
| GET | `/api/processor-providers/:providerId` | Read | N | 500 | Default |
## Processors

| Method | Path | Effect | Live model/provider | Expected status | Fixture profile |
| --- | --- | --- | --- | ---: | --- |
| GET | `/api/processors` | Read | N | 200 | Default |
| GET | `/api/processors/:processorId` | Read | N | 404 | Default |
| POST | `/api/processors/:processorId/execute` | Mutating | N | 400 | Default |
## Schedules

| Method | Path | Effect | Live model/provider | Expected status | Fixture profile |
| --- | --- | --- | --- | ---: | --- |
| GET | `/api/schedules` | Read | N | 200 | Default |
| GET | `/api/schedules/:scheduleId` | Read | N | 404 | Default |
| POST | `/api/schedules` | Mutating | N | 400 | Default |
| PATCH | `/api/schedules/:scheduleId` | Mutating | N | 400 | Default |
| DELETE | `/api/schedules/:scheduleId` | Mutating | N | 400 | Default |
| GET | `/api/schedules/:scheduleId/triggers` | Read | N | 200 | Default |
| POST | `/api/schedules/:scheduleId/pause` | Mutating | N | 400 | Default |
| POST | `/api/schedules/:scheduleId/resume` | Mutating | N | 400 | Default |
| POST | `/api/schedules/:scheduleId/run` | Mutating | N | 400 | Default |
## Scores

| Method | Path | Effect | Live model/provider | Expected status | Fixture profile |
| --- | --- | --- | --- | ---: | --- |
| GET | `/api/scores/scorers` | Read | N | 200 | Default |
| GET | `/api/scores/scorers/:scorerId` | Read | N | 200 | Default |
| GET | `/api/scores/run/:runId` | Read | N | 200 | Default |
| GET | `/api/scores/scorer/:scorerId` | Read | N | 200 | Default |
| GET | `/api/scores/entity/:entityType/:entityId` | Read | N | 200 | Default |
| POST | `/api/scores` | Mutating | N | 400 | Default |
## Stored resources

| Method | Path | Effect | Live model/provider | Expected status | Fixture profile |
| --- | --- | --- | --- | ---: | --- |
| GET | `/api/stored/agents` | Read | N | 200 | Default |
| POST | `/api/stored/agents/preview-instructions` | Mutating | N | 400 | Default |
| GET | `/api/stored/agents/:storedAgentId/dependents` | Read | N | 404 | Default |
| POST | `/api/stored/agents/:storedAgentId/export` | Mutating | N | 400 | Default |
| POST | `/api/stored/agents/:storedAgentId/change-request` | Mutating | N | 400 | Default |
| GET | `/api/stored/agents/:storedAgentId` | Read | N | 404 | Default |
| POST | `/api/stored/agents` | Mutating | N | 400 | Default |
| PATCH | `/api/stored/agents/:storedAgentId` | Mutating | N | 400 | Default |
| DELETE | `/api/stored/agents/:storedAgentId` | Mutating | N | 400 | Default |
| GET | `/api/stored/agents/:agentId/versions` | Read | N | 404 | Default |
| POST | `/api/stored/agents/:agentId/versions` | Mutating | N | 400 | Default |
| GET | `/api/stored/agents/:agentId/versions/compare` | Read | N | 400 | Default |
| GET | `/api/stored/agents/:agentId/versions/:versionId` | Read | N | 404 | Default |
| POST | `/api/stored/agents/:agentId/versions/:versionId/activate` | Mutating | N | 400 | Default |
| POST | `/api/stored/agents/:agentId/versions/:versionId/restore` | Mutating | N | 400 | Default |
| DELETE | `/api/stored/agents/:agentId/versions/:versionId` | Mutating | N | 400 | Default |
| PUT | `/api/stored/agents/:storedAgentId/favorite` | Mutating | N | 400 | Default |
| DELETE | `/api/stored/agents/:storedAgentId/favorite` | Mutating | N | 400 | Default |
| GET | `/api/stored/workflows` | Read | N | 200 | Default |
| POST | `/api/stored/workflows` | Mutating | N | 400 | Default |
| GET | `/api/stored/workflows/:dynamicWorkflowId` | Read | N | 404 | Default |
| DELETE | `/api/stored/workflows/:dynamicWorkflowId` | Mutating | N | 400 | Default |
| GET | `/api/stored/mcp-clients` | Read | N | 200 | Default |
| GET | `/api/stored/mcp-clients/:storedMCPClientId` | Read | N | 404 | Default |
| POST | `/api/stored/mcp-clients` | Mutating | N | 400 | Default |
| PATCH | `/api/stored/mcp-clients/:storedMCPClientId` | Mutating | N | 400 | Default |
| DELETE | `/api/stored/mcp-clients/:storedMCPClientId` | Mutating | N | 400 | Default |
| GET | `/api/stored/mcp-clients/:mcpClientId/versions` | Read | N | 404 | Default |
| POST | `/api/stored/mcp-clients/:mcpClientId/versions` | Mutating | N | 400 | Default |
| GET | `/api/stored/mcp-clients/:mcpClientId/versions/compare` | Read | N | 400 | Default |
| GET | `/api/stored/mcp-clients/:mcpClientId/versions/:versionId` | Read | N | 404 | Default |
| POST | `/api/stored/mcp-clients/:mcpClientId/versions/:versionId/activate` | Mutating | N | 400 | Default |
| POST | `/api/stored/mcp-clients/:mcpClientId/versions/:versionId/restore` | Mutating | N | 400 | Default |
| DELETE | `/api/stored/mcp-clients/:mcpClientId/versions/:versionId` | Mutating | N | 400 | Default |
| GET | `/api/stored/prompt-blocks` | Read | N | 200 | Default |
| GET | `/api/stored/prompt-blocks/:storedPromptBlockId` | Read | N | 404 | Default |
| POST | `/api/stored/prompt-blocks` | Mutating | N | 400 | Default |
| PATCH | `/api/stored/prompt-blocks/:storedPromptBlockId` | Mutating | N | 400 | Default |
| DELETE | `/api/stored/prompt-blocks/:storedPromptBlockId` | Mutating | N | 400 | Default |
| GET | `/api/stored/prompt-blocks/:promptBlockId/versions` | Read | N | 404 | Default |
| POST | `/api/stored/prompt-blocks/:promptBlockId/versions` | Mutating | N | 400 | Default |
| GET | `/api/stored/prompt-blocks/:promptBlockId/versions/compare` | Read | N | 400 | Default |
| GET | `/api/stored/prompt-blocks/:promptBlockId/versions/:versionId` | Read | N | 404 | Default |
| POST | `/api/stored/prompt-blocks/:promptBlockId/versions/:versionId/activate` | Mutating | N | 400 | Default |
| POST | `/api/stored/prompt-blocks/:promptBlockId/versions/:versionId/restore` | Mutating | N | 400 | Default |
| DELETE | `/api/stored/prompt-blocks/:promptBlockId/versions/:versionId` | Mutating | N | 400 | Default |
| GET | `/api/stored/scorers` | Read | N | 200 | Default |
| GET | `/api/stored/scorers/:storedScorerId` | Read | N | 404 | Default |
| POST | `/api/stored/scorers` | Mutating | N | 400 | Default |
| PATCH | `/api/stored/scorers/:storedScorerId` | Mutating | N | 400 | Default |
| DELETE | `/api/stored/scorers/:storedScorerId` | Mutating | N | 400 | Default |
| GET | `/api/stored/scorers/:scorerId/versions` | Read | N | 404 | Default |
| POST | `/api/stored/scorers/:scorerId/versions` | Mutating | N | 400 | Default |
| GET | `/api/stored/scorers/:scorerId/versions/compare` | Read | N | 400 | Default |
| GET | `/api/stored/scorers/:scorerId/versions/:versionId` | Read | N | 404 | Default |
| POST | `/api/stored/scorers/:scorerId/versions/:versionId/activate` | Mutating | N | 400 | Default |
| POST | `/api/stored/scorers/:scorerId/versions/:versionId/restore` | Mutating | N | 400 | Default |
| DELETE | `/api/stored/scorers/:scorerId/versions/:versionId` | Mutating | N | 400 | Default |
| GET | `/api/stored/workspaces` | Read | N | 200 | Default |
| GET | `/api/stored/workspaces/:storedWorkspaceId` | Read | N | 404 | Default |
| POST | `/api/stored/workspaces` | Mutating | N | 400 | Default |
| PATCH | `/api/stored/workspaces/:storedWorkspaceId` | Mutating | N | 400 | Default |
| DELETE | `/api/stored/workspaces/:storedWorkspaceId` | Mutating | N | 400 | Default |
| GET | `/api/stored/skills` | Read | N | 200 | Default |
| GET | `/api/stored/skills/:storedSkillId` | Read | N | 404 | Default |
| POST | `/api/stored/skills` | Mutating | N | 400 | Default |
| PATCH | `/api/stored/skills/:storedSkillId` | Mutating | N | 400 | Default |
| DELETE | `/api/stored/skills/:storedSkillId` | Mutating | N | 400 | Default |
| POST | `/api/stored/skills/:storedSkillId/publish` | Mutating | N | 400 | Default |
| PUT | `/api/stored/skills/:storedSkillId/favorite` | Mutating | N | 400 | Default |
| DELETE | `/api/stored/skills/:storedSkillId/favorite` | Mutating | N | 400 | Default |
## System

| Method | Path | Effect | Live model/provider | Expected status | Fixture profile |
| --- | --- | --- | --- | ---: | --- |
| GET | `/api/system/packages` | Read | N | 200 | Default |
| GET | `/api/system/api-schema` | Read | N | 200 | Default |
## Tool providers

| Method | Path | Effect | Live model/provider | Expected status | Fixture profile |
| --- | --- | --- | --- | ---: | --- |
| GET | `/api/tool-providers` | Read | N | 500 | Default |
| GET | `/api/tool-providers/:providerId/toolkits` | Read | N | 500 | Default |
| GET | `/api/tool-providers/:providerId/tools` | Read | N | 500 | Default |
| GET | `/api/tool-providers/:providerId/tools/:toolSlug/schema` | Read | N | 500 | Default |
| POST | `/api/tool-providers/:providerId/authorize` | Mutating | N | 400 | Default |
| GET | `/api/tool-providers/:providerId/auth-status/:authId` | Read | N | 500 | Default |
| POST | `/api/tool-providers/:providerId/connection-status` | Mutating | N | 400 | Default |
| GET | `/api/tool-providers/:providerId/connections` | Read | N | 400 | Default |
| GET | `/api/tool-providers/:providerId/connection-fields` | Read | N | 400 | Default |
| DELETE | `/api/tool-providers/:providerId/connections/:connectionId` | Mutating | N | 400 | Default |
| PATCH | `/api/tool-providers/:providerId/connections/:connectionId` | Mutating | N | 400 | Default |
| GET | `/api/tool-providers/:providerId/connections/:connectionId/usage` | Read | N | 500 | Default |
| GET | `/api/tool-providers/:providerId/health` | Read | N | 500 | Default |
## Tools

| Method | Path | Effect | Live model/provider | Expected status | Fixture profile |
| --- | --- | --- | --- | ---: | --- |
| GET | `/api/tools` | Read | N | 200 | Default |
| GET | `/api/tools/:toolId` | Read | N | 404 | Default |
| POST | `/api/tools/:toolId/execute` | Mutating | Y | 400 | Default |
## v1

| Method | Path | Effect | Live model/provider | Expected status | Fixture profile |
| --- | --- | --- | --- | ---: | --- |
| POST | `/api/v1/responses` | Mutating | N | 400 | Default |
| GET | `/api/v1/responses/:responseId` | Read | N | 404 | Default |
| DELETE | `/api/v1/responses/:responseId` | Mutating | N | 400 | Default |
| POST | `/api/v1/conversations` | Mutating | N | 400 | Default |
| GET | `/api/v1/conversations/:conversationId` | Read | N | 404 | Default |
| GET | `/api/v1/conversations/:conversationId/items` | Read | N | 404 | Default |
| DELETE | `/api/v1/conversations/:conversationId` | Mutating | N | 400 | Default |
## Vector

| Method | Path | Effect | Live model/provider | Expected status | Fixture profile |
| --- | --- | --- | --- | ---: | --- |
| POST | `/api/vector/:vectorName/upsert` | Mutating | N | 400 | Default |
| POST | `/api/vector/:vectorName/create-index` | Mutating | N | 400 | Default |
| POST | `/api/vector/:vectorName/query` | Mutating | N | 400 | Default |
| GET | `/api/vector/:vectorName/indexes` | Read | N | 404 | Default |
| GET | `/api/vector/:vectorName/indexes/:indexName` | Read | N | 404 | Default |
| DELETE | `/api/vector/:vectorName/indexes/:indexName` | Mutating | N | 400 | Default |
## Vectors

| Method | Path | Effect | Live model/provider | Expected status | Fixture profile |
| --- | --- | --- | --- | ---: | --- |
| GET | `/api/vectors` | Read | N | 200 | Default |
## Workflows

| Method | Path | Effect | Live model/provider | Expected status | Fixture profile |
| --- | --- | --- | --- | ---: | --- |
| GET | `/api/workflows` | Read | N | 200 | Default |
| GET | `/api/workflows/run-counts` | Read | N | 200 | Default |
| GET | `/api/workflows/:workflowId` | Read | N | 404 | Default |
| GET | `/api/workflows/:workflowId/runs` | Read | N | 404 | Default |
| GET | `/api/workflows/:workflowId/runs/:runId` | Read | N | 404 | Default |
| DELETE | `/api/workflows/:workflowId/runs/:runId` | Mutating | N | 400 | Default |
| POST | `/api/workflows/:workflowId/create-run` | Mutating | N | 400 | Default |
| POST | `/api/workflows/:workflowId/stream` | Mutating | Y | 400 | Default |
| POST | `/api/workflows/:workflowId/resume-stream` | Mutating | N | 400 | Default |
| POST | `/api/workflows/:workflowId/start-async` | Mutating | N | 400 | Default |
| POST | `/api/workflows/:workflowId/start` | Mutating | N | 400 | Default |
| POST | `/api/workflows/:workflowId/observe` | Mutating | N | 400 | Default |
| POST | `/api/workflows/:workflowId/resume-async` | Mutating | N | 400 | Default |
| POST | `/api/workflows/:workflowId/resume-no-wait` | Mutating | N | 400 | Default |
| POST | `/api/workflows/:workflowId/resume` | Mutating | N | 400 | Default |
| POST | `/api/workflows/:workflowId/runs/:runId/cancel` | Mutating | N | 400 | Default |
| POST | `/api/workflows/:workflowId/time-travel` | Mutating | N | 400 | Default |
| POST | `/api/workflows/:workflowId/time-travel-async` | Mutating | N | 400 | Default |
| POST | `/api/workflows/:workflowId/time-travel-stream` | Mutating | N | 400 | Default |
| POST | `/api/workflows/:workflowId/restart` | Mutating | N | 400 | Default |
| POST | `/api/workflows/:workflowId/restart-async` | Mutating | N | 400 | Default |
| POST | `/api/workflows/:workflowId/restart-all-active-workflow-runs` | Mutating | N | 400 | Default |
| POST | `/api/workflows/:workflowId/restart-all-active-workflow-runs-async` | Mutating | N | 400 | Default |
| POST | `/api/workflows/:workflowId/runs/:runId/steps/execute` | Mutating | N | 400 | Default |
| POST | `/api/workflows/events` | Mutating | N | 400 | Default |
| POST | `/api/workflows/:workflowId/stream-legacy` | Mutating | N | 400 | Default |
| POST | `/api/workflows/:workflowId/observe-stream-legacy` | Mutating | N | 400 | Default |
## Workspaces

| Method | Path | Effect | Live model/provider | Expected status | Fixture profile |
| --- | --- | --- | --- | ---: | --- |
| GET | `/api/workspaces` | Read | N | 200 | Default |
| GET | `/api/workspaces/:workspaceId` | Read | N | 200 | Default |
| GET | `/api/workspaces/:workspaceId/fs/read` | Read | N | 400 | Default |
| POST | `/api/workspaces/:workspaceId/fs/write` | Mutating | N | 400 | Default |
| GET | `/api/workspaces/:workspaceId/fs/list` | Read | N | 400 | Default |
| DELETE | `/api/workspaces/:workspaceId/fs/delete` | Mutating | N | 400 | Default |
| POST | `/api/workspaces/:workspaceId/fs/mkdir` | Mutating | N | 400 | Default |
| GET | `/api/workspaces/:workspaceId/fs/stat` | Read | N | 400 | Default |
| GET | `/api/workspaces/:workspaceId/search` | Read | N | 400 | Default |
| POST | `/api/workspaces/:workspaceId/index` | Mutating | N | 400 | Default |
| GET | `/api/workspaces/:workspaceId/skills/search` | Read | N | 400 | Default |
| GET | `/api/workspaces/:workspaceId/skills` | Read | N | 200 | Default |
| GET | `/api/workspaces/:workspaceId/skills/:skillName` | Read | N | 404 | Default |
| GET | `/api/workspaces/:workspaceId/skills/:skillName/references` | Read | N | 404 | Default |
| GET | `/api/workspaces/:workspaceId/skills/:skillName/references/:referencePath` | Read | N | 404 | Default |
| GET | `/api/workspaces/:workspaceId/skills-sh/search` | Read | N | 400 | Default |
| GET | `/api/workspaces/:workspaceId/skills-sh/popular` | Read | N | 500 | Default |
| GET | `/api/workspaces/:workspaceId/skills-sh/preview` | Read | N | 400 | Default |
| POST | `/api/workspaces/:workspaceId/skills-sh/install` | Mutating | N | 400 | Default |
| POST | `/api/workspaces/:workspaceId/skills-sh/remove` | Mutating | N | 400 | Default |
| POST | `/api/workspaces/:workspaceId/skills-sh/update` | Mutating | N | 400 | Default |
