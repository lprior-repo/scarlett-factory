const ROUTES: &[Route] = &[
    Route {
        method: "ALL",
        path: "/api/mcp",
    },
    Route {
        method: "ALL",
        path: "/api/mcp/:serverId/mcp",
    },
    Route {
        method: "ALL",
        path: "/api/mcp/:serverId/sse",
    },
    Route {
        method: "DELETE",
        path: "/api/agent-controller/:controllerId/sessions/:sessionId/goal",
    },
    Route {
        method: "DELETE",
        path: "/api/agent-controller/:controllerId/sessions/:sessionId/permissions/grants/categories/:category",
    },
    Route {
        method: "DELETE",
        path: "/api/agent-controller/:controllerId/sessions/:sessionId/threads/:threadId",
    },
    Route {
        method: "DELETE",
        path: "/api/agents/:agentId/threads/:threadId/objective",
    },
    Route {
        method: "DELETE",
        path: "/api/datasets/:datasetId",
    },
    Route {
        method: "DELETE",
        path: "/api/datasets/:datasetId/experiments/:experimentId",
    },
    Route {
        method: "DELETE",
        path: "/api/datasets/:datasetId/items/:itemId",
    },
    Route {
        method: "DELETE",
        path: "/api/datasets/:datasetId/items/:itemId/purge",
    },
    Route {
        method: "DELETE",
        path: "/api/datasets/:datasetId/items/batch",
    },
    Route {
        method: "DELETE",
        path: "/api/experiments/:experimentId",
    },
    Route {
        method: "DELETE",
        path: "/api/memory/threads/:threadId",
    },
    Route {
        method: "DELETE",
        path: "/api/observability/feedback",
    },
    Route {
        method: "DELETE",
        path: "/api/observability/scores",
    },
    Route {
        method: "DELETE",
        path: "/api/schedules/:scheduleId",
    },
    Route {
        method: "DELETE",
        path: "/api/stored/agents/:agentId/versions/:versionId",
    },
    Route {
        method: "DELETE",
        path: "/api/stored/agents/:storedAgentId",
    },
    Route {
        method: "DELETE",
        path: "/api/stored/agents/:storedAgentId/favorite",
    },
    Route {
        method: "DELETE",
        path: "/api/stored/mcp-clients/:mcpClientId/versions/:versionId",
    },
    Route {
        method: "DELETE",
        path: "/api/stored/mcp-clients/:storedMCPClientId",
    },
    Route {
        method: "DELETE",
        path: "/api/stored/prompt-blocks/:promptBlockId/versions/:versionId",
    },
    Route {
        method: "DELETE",
        path: "/api/stored/prompt-blocks/:storedPromptBlockId",
    },
    Route {
        method: "DELETE",
        path: "/api/stored/scorers/:scorerId/versions/:versionId",
    },
    Route {
        method: "DELETE",
        path: "/api/stored/scorers/:storedScorerId",
    },
    Route {
        method: "DELETE",
        path: "/api/stored/skills/:storedSkillId",
    },
    Route {
        method: "DELETE",
        path: "/api/stored/skills/:storedSkillId/favorite",
    },
    Route {
        method: "DELETE",
        path: "/api/stored/workflows/:dynamicWorkflowId",
    },
    Route {
        method: "DELETE",
        path: "/api/stored/workspaces/:storedWorkspaceId",
    },
    Route {
        method: "DELETE",
        path: "/api/tool-providers/:providerId/connections/:connectionId",
    },
    Route {
        method: "DELETE",
        path: "/api/v1/conversations/:conversationId",
    },
    Route {
        method: "DELETE",
        path: "/api/v1/environments/:id",
    },
    Route {
        method: "DELETE",
        path: "/api/v1/mcp-servers/:id",
    },
    Route {
        method: "DELETE",
        path: "/api/v1/responses/:responseId",
    },
    Route {
        method: "DELETE",
        path: "/api/vector/:vectorName/indexes/:indexName",
    },
    Route {
        method: "DELETE",
        path: "/api/workflows/:workflowId/runs/:runId",
    },
    Route {
        method: "DELETE",
        path: "/api/workspaces/:workspaceId/fs/delete",
    },
    Route {
        method: "DELETE",
        path: "/web/config/custom-providers/:id",
    },
    Route {
        method: "DELETE",
        path: "/web/config/providers/:provider/key",
    },
    Route {
        method: "DELETE",
        path: "/web/config/providers/:provider/oauth",
    },
    Route {
        method: "DELETE",
        path: "/web/config/providers/:provider/oauth/session/:sessionId",
    },
    Route {
        method: "DELETE",
        path: "/web/factory/projects/:id",
    },
    Route {
        method: "DELETE",
        path: "/web/factory/projects/:id/boards/:boardKey",
    },
    Route {
        method: "DELETE",
        path: "/web/factory/projects/:id/intake-routes/:routeId",
    },
    Route {
        method: "DELETE",
        path: "/web/factory/projects/:id/repositories/:projectRepositoryId",
    },
    Route {
        method: "DELETE",
        path: "/web/factory/projects/:id/sandbox-envs/:name",
    },
    Route {
        method: "DELETE",
        path: "/web/factory/projects/:id/skills/:name",
    },
    Route {
        method: "DELETE",
        path: "/web/factory/projects/:id/source-control-connections/:connectionId",
    },
    Route {
        method: "DELETE",
        path: "/web/factory/work-items/:id",
    },
    Route {
        method: "DELETE",
        path: "/web/github/pat",
    },
    Route {
        method: "DELETE",
        path: "/web/intake/bindings",
    },
    Route {
        method: "DELETE",
        path: "/web/user-sessions/:sessionId",
    },
    Route {
        method: "GET",
        path: "/.well-known/oauth-protected-resource",
    },
    Route {
        method: "GET",
        path: "/.well-known/oauth-protected-resource/api/mcp",
    },
    Route {
        method: "GET",
        path: "/api",
    },
    Route {
        method: "GET",
        path: "/api/agent-builder",
    },
    Route {
        method: "GET",
        path: "/api/agent-builder/:actionId",
    },
    Route {
        method: "GET",
        path: "/api/agent-builder/:actionId/runs",
    },
    Route {
        method: "GET",
        path: "/api/agent-builder/:actionId/runs/:runId",
    },
    Route {
        method: "GET",
        path: "/api/agent-controller",
    },
    Route {
        method: "GET",
        path: "/api/agent-controller/:controllerId/active-runs",
    },
    Route {
        method: "GET",
        path: "/api/agent-controller/:controllerId/models",
    },
    Route {
        method: "GET",
        path: "/api/agent-controller/:controllerId/modes",
    },
    Route {
        method: "GET",
        path: "/api/agent-controller/:controllerId/sessions/:sessionId",
    },
    Route {
        method: "GET",
        path: "/api/agent-controller/:controllerId/sessions/:sessionId/goal",
    },
    Route {
        method: "GET",
        path: "/api/agent-controller/:controllerId/sessions/:sessionId/om",
    },
    Route {
        method: "GET",
        path: "/api/agent-controller/:controllerId/sessions/:sessionId/permissions",
    },
    Route {
        method: "GET",
        path: "/api/agent-controller/:controllerId/sessions/:sessionId/resources",
    },
    Route {
        method: "GET",
        path: "/api/agent-controller/:controllerId/sessions/:sessionId/stream",
    },
    Route {
        method: "GET",
        path: "/api/agent-controller/:controllerId/sessions/:sessionId/threads",
    },
    Route {
        method: "GET",
        path: "/api/agent-controller/:controllerId/sessions/:sessionId/threads/:threadId/messages",
    },
    Route {
        method: "GET",
        path: "/api/agent-controller/:controllerId/workspace",
    },
    Route {
        method: "GET",
        path: "/api/agents",
    },
    Route {
        method: "GET",
        path: "/api/agents/:agentId",
    },
    Route {
        method: "GET",
        path: "/api/agents/:agentId/browser/session",
    },
    Route {
        method: "GET",
        path: "/api/agents/:agentId/plans/file",
    },
    Route {
        method: "GET",
        path: "/api/agents/:agentId/skills/:skillName",
    },
    Route {
        method: "GET",
        path: "/api/agents/:agentId/suspended-runs",
    },
    Route {
        method: "GET",
        path: "/api/agents/:agentId/threads/:threadId/objective",
    },
    Route {
        method: "GET",
        path: "/api/agents/:agentId/tools/:toolId",
    },
    Route {
        method: "GET",
        path: "/api/agents/:agentId/voice/listener",
    },
    Route {
        method: "GET",
        path: "/api/agents/:agentId/voice/speakers",
    },
    Route {
        method: "GET",
        path: "/api/agents/providers",
    },
    Route {
        method: "GET",
        path: "/api/auth/capabilities",
    },
    Route {
        method: "GET",
        path: "/api/auth/me",
    },
    Route {
        method: "GET",
        path: "/api/auth/permission-patterns",
    },
    Route {
        method: "GET",
        path: "/api/auth/roles/:roleId/permissions",
    },
    Route {
        method: "GET",
        path: "/api/auth/sso/callback",
    },
    Route {
        method: "GET",
        path: "/api/auth/sso/login",
    },
    Route {
        method: "GET",
        path: "/api/background-tasks",
    },
    Route {
        method: "GET",
        path: "/api/background-tasks/:backgroundTaskId",
    },
    Route {
        method: "GET",
        path: "/api/background-tasks/stream",
    },
    Route {
        method: "GET",
        path: "/api/channels/:platform/installations",
    },
    Route {
        method: "GET",
        path: "/api/channels/platforms",
    },
    Route {
        method: "GET",
        path: "/api/datasets",
    },
    Route {
        method: "GET",
        path: "/api/datasets/:datasetId",
    },
    Route {
        method: "GET",
        path: "/api/datasets/:datasetId/experiments",
    },
    Route {
        method: "GET",
        path: "/api/datasets/:datasetId/experiments/:experimentId",
    },
    Route {
        method: "GET",
        path: "/api/datasets/:datasetId/experiments/:experimentId/results",
    },
    Route {
        method: "GET",
        path: "/api/datasets/:datasetId/items",
    },
    Route {
        method: "GET",
        path: "/api/datasets/:datasetId/items/:itemId",
    },
    Route {
        method: "GET",
        path: "/api/datasets/:datasetId/items/:itemId/history",
    },
    Route {
        method: "GET",
        path: "/api/datasets/:datasetId/items/:itemId/versions/:datasetVersion",
    },
    Route {
        method: "GET",
        path: "/api/datasets/:datasetId/versions",
    },
    Route {
        method: "GET",
        path: "/api/editor/builder/infrastructure",
    },
    Route {
        method: "GET",
        path: "/api/editor/builder/models/available",
    },
    Route {
        method: "GET",
        path: "/api/editor/builder/registries",
    },
    Route {
        method: "GET",
        path: "/api/editor/builder/registries/:registryId/popular",
    },
    Route {
        method: "GET",
        path: "/api/editor/builder/registries/:registryId/preview",
    },
    Route {
        method: "GET",
        path: "/api/editor/builder/registries/:registryId/search",
    },
    Route {
        method: "GET",
        path: "/api/editor/builder/settings",
    },
    Route {
        method: "GET",
        path: "/api/editor/workflow-builder/settings",
    },
    Route {
        method: "GET",
        path: "/api/embedders",
    },
    Route {
        method: "GET",
        path: "/api/experiments",
    },
    Route {
        method: "GET",
        path: "/api/experiments/:experimentId",
    },
    Route {
        method: "GET",
        path: "/api/experiments/review-summary",
    },
    Route {
        method: "GET",
        path: "/api/factory/fleet/status",
    },
    Route {
        method: "GET",
        path: "/api/knowledge",
    },
    Route {
        method: "GET",
        path: "/api/knowledge/:knowledgeKey/activity",
    },
    Route {
        method: "GET",
        path: "/api/knowledge/:knowledgeKey/events",
    },
    Route {
        method: "GET",
        path: "/api/knowledge/:knowledgeKey/graph",
    },
    Route {
        method: "GET",
        path: "/api/knowledge/:knowledgeKey/link-counts",
    },
    Route {
        method: "GET",
        path: "/api/knowledge/:knowledgeKey/pages/:pageId",
    },
    Route {
        method: "GET",
        path: "/api/knowledge/:knowledgeKey/pages/:pageId/item-links",
    },
    Route {
        method: "GET",
        path: "/api/knowledge/:knowledgeKey/pages/:pageId/links",
    },
    Route {
        method: "GET",
        path: "/api/knowledge/:knowledgeKey/pages/:pageId/sequence",
    },
    Route {
        method: "GET",
        path: "/api/knowledge/:knowledgeKey/search",
    },
    Route {
        method: "GET",
        path: "/api/knowledge/:knowledgeKey/tree",
    },
    Route {
        method: "GET",
        path: "/api/logs",
    },
    Route {
        method: "GET",
        path: "/api/logs/:runId",
    },
    Route {
        method: "GET",
        path: "/api/logs/transports",
    },
    Route {
        method: "GET",
        path: "/api/mcp/:serverId/events",
    },
    Route {
        method: "GET",
        path: "/api/mcp/:serverId/resources",
    },
    Route {
        method: "GET",
        path: "/api/mcp/:serverId/tasks",
    },
    Route {
        method: "GET",
        path: "/api/mcp/:serverId/tools",
    },
    Route {
        method: "GET",
        path: "/api/mcp/:serverId/tools/:toolId",
    },
    Route {
        method: "GET",
        path: "/api/mcp/builtin",
    },
    Route {
        method: "GET",
        path: "/api/mcp/v0/servers",
    },
    Route {
        method: "GET",
        path: "/api/mcp/v0/servers/:id",
    },
    Route {
        method: "GET",
        path: "/api/memory/config",
    },
    Route {
        method: "GET",
        path: "/api/memory/configurations",
    },
    Route {
        method: "GET",
        path: "/api/memory/observational-memory",
    },
    Route {
        method: "GET",
        path: "/api/memory/search",
    },
    Route {
        method: "GET",
        path: "/api/memory/status",
    },
    Route {
        method: "GET",
        path: "/api/memory/threads",
    },
    Route {
        method: "GET",
        path: "/api/memory/threads/:threadId",
    },
    Route {
        method: "GET",
        path: "/api/memory/threads/:threadId/messages",
    },
    Route {
        method: "GET",
        path: "/api/memory/threads/:threadId/working-memory",
    },
    Route {
        method: "GET",
        path: "/api/memory/working-memory",
    },
    Route {
        method: "GET",
        path: "/api/observability/branches",
    },
    Route {
        method: "GET",
        path: "/api/observability/capabilities",
    },
    Route {
        method: "GET",
        path: "/api/observability/discovery/entity-names",
    },
    Route {
        method: "GET",
        path: "/api/observability/discovery/entity-types",
    },
    Route {
        method: "GET",
        path: "/api/observability/discovery/environments",
    },
    Route {
        method: "GET",
        path: "/api/observability/discovery/metric-label-keys",
    },
    Route {
        method: "GET",
        path: "/api/observability/discovery/metric-label-values",
    },
    Route {
        method: "GET",
        path: "/api/observability/discovery/metric-names",
    },
    Route {
        method: "GET",
        path: "/api/observability/discovery/service-names",
    },
    Route {
        method: "GET",
        path: "/api/observability/discovery/tags",
    },
    Route {
        method: "GET",
        path: "/api/observability/feedback",
    },
    Route {
        method: "GET",
        path: "/api/observability/feedback/:feedbackId",
    },
    Route {
        method: "GET",
        path: "/api/observability/logs",
    },
    Route {
        method: "GET",
        path: "/api/observability/metrics",
    },
    Route {
        method: "GET",
        path: "/api/observability/scores",
    },
    Route {
        method: "GET",
        path: "/api/observability/scores/:scoreId",
    },
    Route {
        method: "GET",
        path: "/api/observability/traces",
    },
    Route {
        method: "GET",
        path: "/api/observability/traces/:traceId",
    },
    Route {
        method: "GET",
        path: "/api/observability/traces/:traceId/:spanId/scores",
    },
    Route {
        method: "GET",
        path: "/api/observability/traces/:traceId/branches/:spanId",
    },
    Route {
        method: "GET",
        path: "/api/observability/traces/:traceId/light",
    },
    Route {
        method: "GET",
        path: "/api/observability/traces/:traceId/scores",
    },
    Route {
        method: "GET",
        path: "/api/observability/traces/:traceId/scores/:scoreId",
    },
    Route {
        method: "GET",
        path: "/api/observability/traces/:traceId/spans/:spanId",
    },
    Route {
        method: "GET",
        path: "/api/observability/traces/:traceId/trajectory",
    },
    Route {
        method: "GET",
        path: "/api/observability/traces/light",
    },
    Route {
        method: "GET",
        path: "/api/openapi.json",
    },
    Route {
        method: "GET",
        path: "/api/processor-providers",
    },
    Route {
        method: "GET",
        path: "/api/processor-providers/:providerId",
    },
    Route {
        method: "GET",
        path: "/api/processors",
    },
    Route {
        method: "GET",
        path: "/api/processors/:processorId",
    },
    Route {
        method: "GET",
        path: "/api/schedules",
    },
    Route {
        method: "GET",
        path: "/api/schedules/:scheduleId",
    },
    Route {
        method: "GET",
        path: "/api/schedules/:scheduleId/triggers",
    },
    Route {
        method: "GET",
        path: "/api/scores/entity/:entityType/:entityId",
    },
    Route {
        method: "GET",
        path: "/api/scores/run/:runId",
    },
    Route {
        method: "GET",
        path: "/api/scores/scorer/:scorerId",
    },
    Route {
        method: "GET",
        path: "/api/scores/scorers",
    },
    Route {
        method: "GET",
        path: "/api/scores/scorers/:scorerId",
    },
    Route {
        method: "GET",
        path: "/api/stored/agents",
    },
    Route {
        method: "GET",
        path: "/api/stored/agents/:agentId/versions",
    },
    Route {
        method: "GET",
        path: "/api/stored/agents/:agentId/versions/:versionId",
    },
    Route {
        method: "GET",
        path: "/api/stored/agents/:agentId/versions/compare",
    },
    Route {
        method: "GET",
        path: "/api/stored/agents/:storedAgentId",
    },
    Route {
        method: "GET",
        path: "/api/stored/agents/:storedAgentId/dependents",
    },
    Route {
        method: "GET",
        path: "/api/stored/mcp-clients",
    },
    Route {
        method: "GET",
        path: "/api/stored/mcp-clients/:mcpClientId/versions",
    },
    Route {
        method: "GET",
        path: "/api/stored/mcp-clients/:mcpClientId/versions/:versionId",
    },
    Route {
        method: "GET",
        path: "/api/stored/mcp-clients/:mcpClientId/versions/compare",
    },
    Route {
        method: "GET",
        path: "/api/stored/mcp-clients/:storedMCPClientId",
    },
    Route {
        method: "GET",
        path: "/api/stored/prompt-blocks",
    },
    Route {
        method: "GET",
        path: "/api/stored/prompt-blocks/:promptBlockId/versions",
    },
    Route {
        method: "GET",
        path: "/api/stored/prompt-blocks/:promptBlockId/versions/:versionId",
    },
    Route {
        method: "GET",
        path: "/api/stored/prompt-blocks/:promptBlockId/versions/compare",
    },
    Route {
        method: "GET",
        path: "/api/stored/prompt-blocks/:storedPromptBlockId",
    },
    Route {
        method: "GET",
        path: "/api/stored/scorers",
    },
    Route {
        method: "GET",
        path: "/api/stored/scorers/:scorerId/versions",
    },
    Route {
        method: "GET",
        path: "/api/stored/scorers/:scorerId/versions/:versionId",
    },
    Route {
        method: "GET",
        path: "/api/stored/scorers/:scorerId/versions/compare",
    },
    Route {
        method: "GET",
        path: "/api/stored/scorers/:storedScorerId",
    },
    Route {
        method: "GET",
        path: "/api/stored/skills",
    },
    Route {
        method: "GET",
        path: "/api/stored/skills/:storedSkillId",
    },
    Route {
        method: "GET",
        path: "/api/stored/workflows",
    },
    Route {
        method: "GET",
        path: "/api/stored/workflows/:dynamicWorkflowId",
    },
    Route {
        method: "GET",
        path: "/api/stored/workspaces",
    },
    Route {
        method: "GET",
        path: "/api/stored/workspaces/:storedWorkspaceId",
    },
    Route {
        method: "GET",
        path: "/api/system/api-schema",
    },
    Route {
        method: "GET",
        path: "/api/system/packages",
    },
    Route {
        method: "GET",
        path: "/api/tool-providers",
    },
    Route {
        method: "GET",
        path: "/api/tool-providers/:providerId/auth-status/:authId",
    },
    Route {
        method: "GET",
        path: "/api/tool-providers/:providerId/connection-fields",
    },
    Route {
        method: "GET",
        path: "/api/tool-providers/:providerId/connections",
    },
    Route {
        method: "GET",
        path: "/api/tool-providers/:providerId/connections/:connectionId/usage",
    },
    Route {
        method: "GET",
        path: "/api/tool-providers/:providerId/health",
    },
    Route {
        method: "GET",
        path: "/api/tool-providers/:providerId/toolkits",
    },
    Route {
        method: "GET",
        path: "/api/tool-providers/:providerId/tools",
    },
    Route {
        method: "GET",
        path: "/api/tool-providers/:providerId/tools/:toolSlug/schema",
    },
    Route {
        method: "GET",
        path: "/api/tools",
    },
    Route {
        method: "GET",
        path: "/api/tools/:toolId",
    },
    Route {
        method: "GET",
        path: "/api/v1/conversations/:conversationId",
    },
    Route {
        method: "GET",
        path: "/api/v1/conversations/:conversationId/items",
    },
    Route {
        method: "GET",
        path: "/api/v1/environments",
    },
    Route {
        method: "GET",
        path: "/api/v1/environments/:id",
    },
    Route {
        method: "GET",
        path: "/api/v1/mcp-servers",
    },
    Route {
        method: "GET",
        path: "/api/v1/mcp-servers/:id",
    },
    Route {
        method: "GET",
        path: "/api/v1/responses/:responseId",
    },
    Route {
        method: "GET",
        path: "/api/v1/runs/:id/sandbox",
    },
    Route {
        method: "GET",
        path: "/api/v1/runs/:id/sandbox/file",
    },
    Route {
        method: "GET",
        path: "/api/v1/runs/:id/sandbox/files",
    },
    Route {
        method: "GET",
        path: "/api/v1/runs/:id/sandbox/services",
    },
    Route {
        method: "GET",
        path: "/api/v1/sandboxes",
    },
    Route {
        method: "GET",
        path: "/api/v1/sandboxes/:id",
    },
    Route {
        method: "GET",
        path: "/api/vector/:vectorName/indexes",
    },
    Route {
        method: "GET",
        path: "/api/vector/:vectorName/indexes/:indexName",
    },
    Route {
        method: "GET",
        path: "/api/vectors",
    },
    Route {
        method: "GET",
        path: "/api/workflows",
    },
    Route {
        method: "GET",
        path: "/api/workflows/:workflowId",
    },
    Route {
        method: "GET",
        path: "/api/workflows/:workflowId/runs",
    },
    Route {
        method: "GET",
        path: "/api/workflows/:workflowId/runs/:runId",
    },
    Route {
        method: "GET",
        path: "/api/workflows/run-counts",
    },
    Route {
        method: "GET",
        path: "/api/workspaces",
    },
    Route {
        method: "GET",
        path: "/api/workspaces/:workspaceId",
    },
    Route {
        method: "GET",
        path: "/api/workspaces/:workspaceId/fs/list",
    },
    Route {
        method: "GET",
        path: "/api/workspaces/:workspaceId/fs/read",
    },
    Route {
        method: "GET",
        path: "/api/workspaces/:workspaceId/fs/stat",
    },
    Route {
        method: "GET",
        path: "/api/workspaces/:workspaceId/search",
    },
    Route {
        method: "GET",
        path: "/api/workspaces/:workspaceId/skills",
    },
    Route {
        method: "GET",
        path: "/api/workspaces/:workspaceId/skills-sh/popular",
    },
    Route {
        method: "GET",
        path: "/api/workspaces/:workspaceId/skills-sh/preview",
    },
    Route {
        method: "GET",
        path: "/api/workspaces/:workspaceId/skills-sh/search",
    },
    Route {
        method: "GET",
        path: "/api/workspaces/:workspaceId/skills/:skillName",
    },
    Route {
        method: "GET",
        path: "/api/workspaces/:workspaceId/skills/:skillName/references",
    },
    Route {
        method: "GET",
        path: "/api/workspaces/:workspaceId/skills/:skillName/references/:referencePath",
    },
    Route {
        method: "GET",
        path: "/api/workspaces/:workspaceId/skills/search",
    },
    Route {
        method: "GET",
        path: "/auth/github/callback",
    },
    Route {
        method: "GET",
        path: "/auth/github/connect",
    },
    Route {
        method: "GET",
        path: "/auth/gitlab/callback",
    },
    Route {
        method: "GET",
        path: "/auth/gitlab/connect",
    },
    Route {
        method: "GET",
        path: "/auth/me",
    },
    Route {
        method: "GET",
        path: "/browser/:agentId/stream",
    },
    Route {
        method: "GET",
        path: "/health",
    },
    Route {
        method: "GET",
        path: "/swagger-ui",
    },
    Route {
        method: "GET",
        path: "/web/artifacts/list",
    },
    Route {
        method: "GET",
        path: "/web/codebase/resolve",
    },
    Route {
        method: "GET",
        path: "/web/config/custom-providers",
    },
    Route {
        method: "GET",
        path: "/web/config/default-model",
    },
    Route {
        method: "GET",
        path: "/web/config/features",
    },
    Route {
        method: "GET",
        path: "/web/config/models",
    },
    Route {
        method: "GET",
        path: "/web/config/om",
    },
    Route {
        method: "GET",
        path: "/web/config/providers",
    },
    Route {
        method: "GET",
        path: "/web/config/versions",
    },
    Route {
        method: "GET",
        path: "/web/factory/projects",
    },
    Route {
        method: "GET",
        path: "/web/factory/projects/:id",
    },
    Route {
        method: "GET",
        path: "/web/factory/projects/:id/attention",
    },
    Route {
        method: "GET",
        path: "/web/factory/projects/:id/audit",
    },
    Route {
        method: "GET",
        path: "/web/factory/projects/:id/boards",
    },
    Route {
        method: "GET",
        path: "/web/factory/projects/:id/boards/:boardKey",
    },
    Route {
        method: "GET",
        path: "/web/factory/projects/:id/boards/:boardKey/phases",
    },
    Route {
        method: "GET",
        path: "/web/factory/projects/:id/daily",
    },
    Route {
        method: "GET",
        path: "/web/factory/projects/:id/decisions",
    },
    Route {
        method: "GET",
        path: "/web/factory/projects/:id/events",
    },
    Route {
        method: "GET",
        path: "/web/factory/projects/:id/environment",
    },
    Route {
        method: "GET",
        path: "/web/factory/projects/:id/environment/builds",
    },
    Route {
        method: "GET",
        path: "/web/factory/projects/:id/environment/builds/:buildId",
    },
    Route {
        method: "GET",
        path: "/web/factory/projects/:id/feed-events",
    },
    Route {
        method: "GET",
        path: "/web/factory/projects/:id/goals",
    },
    Route {
        method: "GET",
        path: "/web/factory/projects/:id/health/thresholds",
    },
    Route {
        method: "GET",
        path: "/web/factory/projects/:id/intake-order",
    },
    Route {
        method: "GET",
        path: "/web/factory/projects/:id/intake-routes",
    },
    Route {
        method: "GET",
        path: "/web/factory/projects/:id/intake-routes/:routeId",
    },
    Route {
        method: "GET",
        path: "/web/factory/projects/:id/intake-routes/reroute",
    },
    Route {
        method: "GET",
        path: "/web/factory/projects/:id/intake/not-routed",
    },
    Route {
        method: "GET",
        path: "/web/factory/projects/:id/intake/skipped",
    },
    Route {
        method: "GET",
        path: "/web/factory/projects/:id/metrics",
    },
    Route {
        method: "GET",
        path: "/web/factory/projects/:id/run-queue",
    },
    Route {
        method: "GET",
        path: "/web/factory/projects/:id/sandbox-envs",
    },
    Route {
        method: "GET",
        path: "/web/factory/projects/:id/session-activity",
    },
    Route {
        method: "GET",
        path: "/web/factory/projects/:id/session-rows",
    },
    Route {
        method: "GET",
        path: "/web/factory/projects/:id/sessions",
    },
    Route {
        method: "GET",
        path: "/web/factory/projects/:id/source-control-connections",
    },
    Route {
        method: "GET",
        path: "/web/factory/projects/:id/work-items",
    },
    Route {
        method: "GET",
        path: "/web/factory/projects/:id/work-items/:workItemId/session-repository",
    },
    Route {
        method: "GET",
        path: "/web/factory/projects/:id/work-items/activity",
    },
    Route {
        method: "GET",
        path: "/web/factory/projects/:id/work-items/filter-options",
    },
    Route {
        method: "GET",
        path: "/web/factory/projects/:id/work-items/starters",
    },
    Route {
        method: "GET",
        path: "/web/factory/skills",
    },
    Route {
        method: "GET",
        path: "/web/fs/list",
    },
    Route {
        method: "GET",
        path: "/web/github/pat",
    },
    Route {
        method: "GET",
        path: "/web/github/projects/:id/issues/:number",
    },
    Route {
        method: "GET",
        path: "/web/github/projects/:id/prs/:number",
    },
    Route {
        method: "GET",
        path: "/web/github/repos",
    },
    Route {
        method: "GET",
        path: "/web/github/status",
    },
    Route {
        method: "GET",
        path: "/web/github/subscriptions",
    },
    Route {
        method: "GET",
        path: "/web/gitlab/issues/:issueId",
    },
    Route {
        method: "GET",
        path: "/web/gitlab/projects",
    },
    Route {
        method: "GET",
        path: "/web/gitlab/projects/:id/prs/:number",
    },
    Route {
        method: "GET",
        path: "/web/gitlab/status",
    },
    Route {
        method: "GET",
        path: "/web/gitlab/subscriptions",
    },
    Route {
        method: "GET",
        path: "/web/intake/bindings",
    },
    Route {
        method: "GET",
        path: "/web/intake/config",
    },
    Route {
        method: "GET",
        path: "/web/intake/items",
    },
    Route {
        method: "GET",
        path: "/web/intake/label-routes",
    },
    Route {
        method: "GET",
        path: "/web/intake/sources",
    },
    Route {
        method: "GET",
        path: "/web/linear/status",
    },
    Route {
        method: "GET",
        path: "/web/source-control/projects/:id/sessions",
    },
    Route {
        method: "GET",
        path: "/web/source-control/projects/:id/settings",
    },
    Route {
        method: "GET",
        path: "/web/status",
    },
    Route {
        method: "GET",
        path: "/web/user-sessions/:sessionId",
    },
    Route {
        method: "GET",
        path: "/web/voice/settings",
    },
    Route {
        method: "GET",
        path: "/web/workspace/changes",
    },
    Route {
        method: "GET",
        path: "/web/workspace/changes/patches",
    },
    Route {
        method: "GET",
        path: "/web/workspace/file",
    },
    Route {
        method: "GET",
        path: "/web/workspace/files",
    },
    Route {
        method: "GET",
        path: "/web/workspace/rendered/list",
    },
    Route {
        method: "GET",
        path: "/web/workspace/tree",
    },
    Route {
        method: "PATCH",
        path: "/api/agents/:agentId/threads/:threadId/objective",
    },
    Route {
        method: "PATCH",
        path: "/api/datasets/:datasetId",
    },
    Route {
        method: "PATCH",
        path: "/api/datasets/:datasetId/experiments/:experimentId",
    },
    Route {
        method: "PATCH",
        path: "/api/datasets/:datasetId/experiments/:experimentId/results/:resultId",
    },
    Route {
        method: "PATCH",
        path: "/api/datasets/:datasetId/items/:itemId",
    },
    Route {
        method: "PATCH",
        path: "/api/memory/threads/:threadId",
    },
    Route {
        method: "PATCH",
        path: "/api/observability/feedback/:feedbackId/review-status",
    },
    Route {
        method: "PATCH",
        path: "/api/schedules/:scheduleId",
    },
    Route {
        method: "PATCH",
        path: "/api/stored/agents/:storedAgentId",
    },
    Route {
        method: "PATCH",
        path: "/api/stored/mcp-clients/:storedMCPClientId",
    },
    Route {
        method: "PATCH",
        path: "/api/stored/prompt-blocks/:storedPromptBlockId",
    },
    Route {
        method: "PATCH",
        path: "/api/stored/scorers/:storedScorerId",
    },
    Route {
        method: "PATCH",
        path: "/api/stored/skills/:storedSkillId",
    },
    Route {
        method: "PATCH",
        path: "/api/stored/workspaces/:storedWorkspaceId",
    },
    Route {
        method: "PATCH",
        path: "/api/tool-providers/:providerId/connections/:connectionId",
    },
    Route {
        method: "PATCH",
        path: "/web/factory/projects/:id",
    },
    Route {
        method: "PATCH",
        path: "/web/factory/projects/:id/boards/:boardKey",
    },
    Route {
        method: "PATCH",
        path: "/web/factory/projects/:id/environment",
    },
    Route {
        method: "PATCH",
        path: "/web/factory/projects/:id/intake-routes/:routeId",
    },
    Route {
        method: "PATCH",
        path: "/web/factory/projects/:id/repositories/:projectRepositoryId",
    },
    Route {
        method: "PATCH",
        path: "/web/factory/projects/:id/sandbox-envs/:name",
    },
    Route {
        method: "PATCH",
        path: "/web/factory/work-items/:id",
    },
    Route {
        method: "POST",
        path: "/api/agent-builder/:actionId/create-run",
    },
    Route {
        method: "POST",
        path: "/api/agent-builder/:actionId/observe",
    },
    Route {
        method: "POST",
        path: "/api/agent-builder/:actionId/observe-stream-legacy",
    },
    Route {
        method: "POST",
        path: "/api/agent-builder/:actionId/resume",
    },
    Route {
        method: "POST",
        path: "/api/agent-builder/:actionId/resume-async",
    },
    Route {
        method: "POST",
        path: "/api/agent-builder/:actionId/resume-no-wait",
    },
    Route {
        method: "POST",
        path: "/api/agent-builder/:actionId/resume-stream",
    },
    Route {
        method: "POST",
        path: "/api/agent-builder/:actionId/runs/:runId/cancel",
    },
    Route {
        method: "POST",
        path: "/api/agent-builder/:actionId/start",
    },
    Route {
        method: "POST",
        path: "/api/agent-builder/:actionId/start-async",
    },
    Route {
        method: "POST",
        path: "/api/agent-builder/:actionId/stream",
    },
    Route {
        method: "POST",
        path: "/api/agent-builder/:actionId/stream-legacy",
    },
    Route {
        method: "POST",
        path: "/api/agent-controller/:controllerId/sessions",
    },
    Route {
        method: "POST",
        path: "/api/agent-controller/:controllerId/sessions/:sessionId/abort",
    },
    Route {
        method: "POST",
        path: "/api/agent-controller/:controllerId/sessions/:sessionId/follow-up",
    },
    Route {
        method: "POST",
        path: "/api/agent-controller/:controllerId/sessions/:sessionId/goal",
    },
    Route {
        method: "POST",
        path: "/api/agent-controller/:controllerId/sessions/:sessionId/messages",
    },
    Route {
        method: "POST",
        path: "/api/agent-controller/:controllerId/sessions/:sessionId/mode",
    },
    Route {
        method: "POST",
        path: "/api/agent-controller/:controllerId/sessions/:sessionId/model",
    },
    Route {
        method: "POST",
        path: "/api/agent-controller/:controllerId/sessions/:sessionId/notifications",
    },
    Route {
        method: "POST",
        path: "/api/agent-controller/:controllerId/sessions/:sessionId/resource",
    },
    Route {
        method: "POST",
        path: "/api/agent-controller/:controllerId/sessions/:sessionId/steer",
    },
    Route {
        method: "POST",
        path: "/api/agent-controller/:controllerId/sessions/:sessionId/thread",
    },
    Route {
        method: "POST",
        path: "/api/agent-controller/:controllerId/sessions/:sessionId/threads",
    },
    Route {
        method: "POST",
        path: "/api/agent-controller/:controllerId/sessions/:sessionId/threads/:threadId/owner",
    },
    Route {
        method: "POST",
        path: "/api/agent-controller/:controllerId/sessions/:sessionId/threads/clone",
    },
    Route {
        method: "POST",
        path: "/api/agent-controller/:controllerId/sessions/:sessionId/tool-approval",
    },
    Route {
        method: "POST",
        path: "/api/agent-controller/:controllerId/sessions/:sessionId/tool-suspension",
    },
    Route {
        method: "POST",
        path: "/api/agents/:agentId/browser/close",
    },
    Route {
        method: "POST",
        path: "/api/agents/:agentId/browser/stream-ticket",
    },
    Route {
        method: "POST",
        path: "/api/agents/:agentId/clone",
    },
    Route {
        method: "POST",
        path: "/api/agents/:agentId/generate",
    },
    Route {
        method: "POST",
        path: "/api/agents/:agentId/instructions/enhance",
    },
    Route {
        method: "POST",
        path: "/api/agents/:agentId/model",
    },
    Route {
        method: "POST",
        path: "/api/agents/:agentId/model/reset",
    },
    Route {
        method: "POST",
        path: "/api/agents/:agentId/models/:modelConfigId",
    },
    Route {
        method: "POST",
        path: "/api/agents/:agentId/models/reorder",
    },
    Route {
        method: "POST",
        path: "/api/agents/:agentId/network",
    },
    Route {
        method: "POST",
        path: "/api/agents/:agentId/observe",
    },
    Route {
        method: "POST",
        path: "/api/agents/:agentId/queue-message",
    },
    Route {
        method: "POST",
        path: "/api/agents/:agentId/queue-signal",
    },
    Route {
        method: "POST",
        path: "/api/agents/:agentId/recover",
    },
    Route {
        method: "POST",
        path: "/api/agents/:agentId/runs/:runId/abort",
    },
    Route {
        method: "POST",
        path: "/api/agents/:agentId/send-message",
    },
    Route {
        method: "POST",
        path: "/api/agents/:agentId/signals",
    },
    Route {
        method: "POST",
        path: "/api/agents/:agentId/stream",
    },
    Route {
        method: "POST",
        path: "/api/agents/:agentId/resume-stream",
    },
    Route {
        method: "POST",
        path: "/api/agents/:agentId/resume-stream-until-idle",
    },
    Route {
        method: "POST",
        path: "/api/agents/:agentId/send-tool-approval",
    },
    Route {
        method: "POST",
        path: "/api/agents/:agentId/stream-legacy",
    },
    Route {
        method: "POST",
        path: "/api/agents/:agentId/threads/abort",
    },
    Route {
        method: "POST",
        path: "/api/agents/:agentId/threads/signals/cancel",
    },
    Route {
        method: "POST",
        path: "/api/agents/:agentId/tools/:toolId/execute",
    },
    Route {
        method: "POST",
        path: "/api/agents/:agentId/voice/listen",
    },
    Route {
        method: "POST",
        path: "/api/agents/:agentId/voice/speak",
    },
    Route {
        method: "POST",
        path: "/api/auth/credentials/sign-in",
    },
    Route {
        method: "POST",
        path: "/api/auth/credentials/sign-up",
    },
    Route {
        method: "POST",
        path: "/api/auth/logout",
    },
    Route {
        method: "POST",
        path: "/api/auth/refresh",
    },
    Route {
        method: "POST",
        path: "/api/background-tasks/:backgroundTaskId/resume",
    },
    Route {
        method: "POST",
        path: "/api/channels/:platform/:agentId/disconnect",
    },
    Route {
        method: "POST",
        path: "/api/channels/:platform/:agentId/reconcile",
    },
    Route {
        method: "POST",
        path: "/api/channels/:platform/connect",
    },
    Route {
        method: "POST",
        path: "/api/datasets",
    },
    Route {
        method: "POST",
        path: "/api/datasets/:datasetId/compare",
    },
    Route {
        method: "POST",
        path: "/api/datasets/:datasetId/experiments",
    },
    Route {
        method: "POST",
        path: "/api/datasets/:datasetId/start-experiment",
    },
    Route {
        method: "POST",
        path: "/api/datasets/:datasetId/experiments/:experimentId/cancel",
    },
    Route {
        method: "POST",
        path: "/api/datasets/:datasetId/experiments/:experimentId/finalize",
    },
    Route {
        method: "POST",
        path: "/api/datasets/:datasetId/experiments/:experimentId/items/:itemId/run",
    },
    Route {
        method: "POST",
        path: "/api/datasets/:datasetId/experiments/:experimentId/results",
    },
    Route {
        method: "POST",
        path: "/api/datasets/:datasetId/generate-items",
    },
    Route {
        method: "POST",
        path: "/api/datasets/:datasetId/items",
    },
    Route {
        method: "POST",
        path: "/api/datasets/:datasetId/items/batch",
    },
    Route {
        method: "POST",
        path: "/api/datasets/cluster-failures",
    },
    Route {
        method: "POST",
        path: "/api/editor/builder/registries/:registryId/install",
    },
    Route {
        method: "POST",
        path: "/api/editor/workflow-builder/stream",
    },
    Route {
        method: "POST",
        path: "/api/mcp/:serverId/events/:eventName/emit",
    },
    Route {
        method: "POST",
        path: "/api/mcp/:serverId/events/:eventName/poll",
    },
    Route {
        method: "POST",
        path: "/api/mcp/:serverId/events/:eventName/stream",
    },
    Route {
        method: "POST",
        path: "/api/mcp/:serverId/messages",
    },
    Route {
        method: "POST",
        path: "/api/mcp/:serverId/resources/read",
    },
    Route {
        method: "POST",
        path: "/api/mcp/:serverId/tasks/:taskKey/cancel",
    },
    Route {
        method: "POST",
        path: "/api/mcp/:serverId/tasks/:taskKey/input",
    },
    Route {
        method: "POST",
        path: "/api/mcp/:serverId/tasks/find",
    },
    Route {
        method: "POST",
        path: "/api/mcp/:serverId/tools/:toolId/execute",
    },
    Route {
        method: "POST",
        path: "/api/memory/messages/delete",
    },
    Route {
        method: "POST",
        path: "/api/memory/observational-memory/buffer-status",
    },
    Route {
        method: "POST",
        path: "/api/memory/save-messages",
    },
    Route {
        method: "POST",
        path: "/api/memory/threads",
    },
    Route {
        method: "POST",
        path: "/api/memory/threads/:threadId/clone",
    },
    Route {
        method: "POST",
        path: "/api/memory/threads/:threadId/transfer",
    },
    Route {
        method: "POST",
        path: "/api/memory/threads/:threadId/working-memory",
    },
    Route {
        method: "POST",
        path: "/api/observability/feedback",
    },
    Route {
        method: "POST",
        path: "/api/observability/feedback/aggregate",
    },
    Route {
        method: "POST",
        path: "/api/observability/feedback/breakdown",
    },
    Route {
        method: "POST",
        path: "/api/observability/feedback/percentiles",
    },
    Route {
        method: "POST",
        path: "/api/observability/feedback/timeseries",
    },
    Route {
        method: "POST",
        path: "/api/observability/metrics/aggregate",
    },
    Route {
        method: "POST",
        path: "/api/observability/metrics/breakdown",
    },
    Route {
        method: "POST",
        path: "/api/observability/metrics/percentiles",
    },
    Route {
        method: "POST",
        path: "/api/observability/metrics/timeseries",
    },
    Route {
        method: "POST",
        path: "/api/observability/scores",
    },
    Route {
        method: "POST",
        path: "/api/observability/scores/aggregate",
    },
    Route {
        method: "POST",
        path: "/api/observability/scores/breakdown",
    },
    Route {
        method: "POST",
        path: "/api/observability/scores/percentiles",
    },
    Route {
        method: "POST",
        path: "/api/observability/scores/timeseries",
    },
    Route {
        method: "POST",
        path: "/api/observability/spans/aggregate",
    },
    Route {
        method: "POST",
        path: "/api/observability/spans/query",
    },
    Route {
        method: "POST",
        path: "/api/observability/threads/query",
    },
    Route {
        method: "POST",
        path: "/api/observability/traces/aggregate",
    },
    Route {
        method: "POST",
        path: "/api/observability/traces/delete",
    },
    Route {
        method: "POST",
        path: "/api/observability/traces/query",
    },
    Route {
        method: "POST",
        path: "/api/observability/traces/query/fields",
    },
    Route {
        method: "POST",
        path: "/api/observability/traces/query/values",
    },
    Route {
        method: "POST",
        path: "/api/observability/traces/score",
    },
    Route {
        method: "POST",
        path: "/api/processors/:processorId/execute",
    },
    Route {
        method: "POST",
        path: "/api/schedules",
    },
    Route {
        method: "POST",
        path: "/api/schedules/:scheduleId/pause",
    },
    Route {
        method: "POST",
        path: "/api/schedules/:scheduleId/resume",
    },
    Route {
        method: "POST",
        path: "/api/schedules/:scheduleId/run",
    },
    Route {
        method: "POST",
        path: "/api/scores",
    },
    Route {
        method: "POST",
        path: "/api/stored/agents",
    },
    Route {
        method: "POST",
        path: "/api/stored/agents/:agentId/versions",
    },
    Route {
        method: "POST",
        path: "/api/stored/agents/:agentId/versions/:versionId/activate",
    },
    Route {
        method: "POST",
        path: "/api/stored/agents/:agentId/versions/:versionId/restore",
    },
    Route {
        method: "POST",
        path: "/api/stored/agents/:storedAgentId/change-request",
    },
    Route {
        method: "POST",
        path: "/api/stored/agents/:storedAgentId/export",
    },
    Route {
        method: "POST",
        path: "/api/stored/agents/preview-instructions",
    },
    Route {
        method: "POST",
        path: "/api/stored/mcp-clients",
    },
    Route {
        method: "POST",
        path: "/api/stored/mcp-clients/:mcpClientId/versions",
    },
    Route {
        method: "POST",
        path: "/api/stored/mcp-clients/:mcpClientId/versions/:versionId/activate",
    },
    Route {
        method: "POST",
        path: "/api/stored/mcp-clients/:mcpClientId/versions/:versionId/restore",
    },
    Route {
        method: "POST",
        path: "/api/stored/prompt-blocks",
    },
    Route {
        method: "POST",
        path: "/api/stored/prompt-blocks/:promptBlockId/versions",
    },
    Route {
        method: "POST",
        path: "/api/stored/prompt-blocks/:promptBlockId/versions/:versionId/activate",
    },
    Route {
        method: "POST",
        path: "/api/stored/prompt-blocks/:promptBlockId/versions/:versionId/restore",
    },
    Route {
        method: "POST",
        path: "/api/stored/scorers",
    },
    Route {
        method: "POST",
        path: "/api/stored/scorers/:scorerId/versions",
    },
    Route {
        method: "POST",
        path: "/api/stored/scorers/:scorerId/versions/:versionId/activate",
    },
    Route {
        method: "POST",
        path: "/api/stored/scorers/:scorerId/versions/:versionId/restore",
    },
    Route {
        method: "POST",
        path: "/api/stored/skills",
    },
    Route {
        method: "POST",
        path: "/api/stored/skills/:storedSkillId/publish",
    },
    Route {
        method: "POST",
        path: "/api/stored/workflows",
    },
    Route {
        method: "POST",
        path: "/api/stored/workspaces",
    },
    Route {
        method: "POST",
        path: "/api/tool-providers/:providerId/authorize",
    },
    Route {
        method: "POST",
        path: "/api/tool-providers/:providerId/connection-status",
    },
    Route {
        method: "POST",
        path: "/api/tool-providers/:providerId/tools/:toolSlug/execute",
    },
    Route {
        method: "POST",
        path: "/api/tools/:toolId/execute",
    },
    Route {
        method: "POST",
        path: "/api/v1/conversations",
    },
    Route {
        method: "POST",
        path: "/api/v1/environments",
    },
    Route {
        method: "POST",
        path: "/api/v1/mcp-servers",
    },
    Route {
        method: "POST",
        path: "/api/v1/responses",
    },
    Route {
        method: "POST",
        path: "/api/v1/runs/:id/preview",
    },
    Route {
        method: "POST",
        path: "/api/v1/runs/:id/sandbox/vnc",
    },
    Route {
        method: "POST",
        path: "/api/v1/runs/:id/ssh",
    },
    Route {
        method: "POST",
        path: "/api/vector/:vectorName/create-index",
    },
    Route {
        method: "POST",
        path: "/api/vector/:vectorName/query",
    },
    Route {
        method: "POST",
        path: "/api/vector/:vectorName/upsert",
    },
    Route {
        method: "POST",
        path: "/api/workflows/:workflowId/create-run",
    },
    Route {
        method: "POST",
        path: "/api/workflows/:workflowId/observe",
    },
    Route {
        method: "POST",
        path: "/api/workflows/:workflowId/restart",
    },
    Route {
        method: "POST",
        path: "/api/workflows/:workflowId/resume",
    },
    Route {
        method: "POST",
        path: "/api/workflows/:workflowId/resume-async",
    },
    Route {
        method: "POST",
        path: "/api/workflows/:workflowId/resume-no-wait",
    },
    Route {
        method: "POST",
        path: "/api/workflows/:workflowId/resume-stream",
    },
    Route {
        method: "POST",
        path: "/api/workflows/:workflowId/runs/:runId/cancel",
    },
    Route {
        method: "POST",
        path: "/api/workflows/:workflowId/runs/:runId/steps/execute",
    },
    Route {
        method: "POST",
        path: "/api/workflows/:workflowId/start",
    },
    Route {
        method: "POST",
        path: "/api/workflows/:workflowId/stream",
    },
    Route {
        method: "POST",
        path: "/api/workflows/:workflowId/stream-legacy",
    },
    Route {
        method: "POST",
        path: "/api/workflows/:workflowId/observe-stream-legacy",
    },
    Route {
        method: "POST",
        path: "/api/workflows/:workflowId/time-travel",
    },
    Route {
        method: "POST",
        path: "/api/workflows/events",
    },
    Route {
        method: "POST",
        path: "/api/workspaces/:workspaceId/fs/mkdir",
    },
    Route {
        method: "POST",
        path: "/api/workspaces/:workspaceId/fs/write",
    },
    Route {
        method: "POST",
        path: "/api/workspaces/:workspaceId/index",
    },
    Route {
        method: "POST",
        path: "/api/workspaces/:workspaceId/skills-sh/install",
    },
    Route {
        method: "POST",
        path: "/api/workspaces/:workspaceId/skills-sh/remove",
    },
    Route {
        method: "POST",
        path: "/api/workspaces/:workspaceId/skills-sh/update",
    },
    Route {
        method: "POST",
        path: "/web/agent-controller/:controllerId/skills/invoke",
    },
    Route {
        method: "POST",
        path: "/web/agent-controller/:controllerId/skills/prepare",
    },
    Route {
        method: "POST",
        path: "/web/config/custom-providers",
    },
    Route {
        method: "POST",
        path: "/web/config/custom-providers/check",
    },
    Route {
        method: "POST",
        path: "/web/config/providers/:provider/oauth/complete",
    },
    Route {
        method: "POST",
        path: "/web/config/providers/:provider/oauth/poll",
    },
    Route {
        method: "POST",
        path: "/web/config/providers/:provider/oauth/start",
    },
    Route {
        method: "POST",
        path: "/web/factory/projects",
    },
    Route {
        method: "POST",
        path: "/web/factory/projects/:id/attention/:kind/:sourceId/:occurrence/archive",
    },
    Route {
        method: "POST",
        path: "/web/factory/projects/:id/attention/:kind/:sourceId/:occurrence/read",
    },
    Route {
        method: "POST",
        path: "/web/factory/projects/:id/attention/:kind/:sourceId/:occurrence/restore",
    },
    Route {
        method: "POST",
        path: "/web/factory/projects/:id/attention/read-all",
    },
    Route {
        method: "POST",
        path: "/web/factory/projects/:id/boards",
    },
    Route {
        method: "POST",
        path: "/web/factory/projects/:id/boards/:boardKey/reset",
    },
    Route {
        method: "POST",
        path: "/web/factory/projects/:id/decisions/:decisionId/approve",
    },
    Route {
        method: "POST",
        path: "/web/factory/projects/:id/decisions/:decisionId/dismiss",
    },
    Route {
        method: "POST",
        path: "/web/factory/projects/:id/decisions/:decisionId/retry",
    },
    Route {
        method: "POST",
        path: "/web/factory/projects/:id/environment/build",
    },
    Route {
        method: "POST",
        path: "/web/factory/projects/:id/intake-routes",
    },
    Route {
        method: "POST",
        path: "/web/factory/projects/:id/intake-routes/reorder",
    },
    Route {
        method: "POST",
        path: "/web/factory/projects/:id/intake-routes/reroute",
    },
    Route {
        method: "POST",
        path: "/web/factory/projects/:id/intake/dry-run",
    },
    Route {
        method: "POST",
        path: "/web/factory/projects/:id/intake/not-routed/:decisionId/route-again",
    },
    Route {
        method: "POST",
        path: "/web/factory/projects/:id/intake/test",
    },
    Route {
        method: "POST",
        path: "/web/factory/projects/:id/runs/start",
    },
    Route {
        method: "POST",
        path: "/web/factory/projects/:id/skills",
    },
    Route {
        method: "POST",
        path: "/web/factory/projects/:id/source-control-connections",
    },
    Route {
        method: "POST",
        path: "/web/factory/projects/:id/source-control-connections/:connectionId/repositories",
    },
    Route {
        method: "POST",
        path: "/web/factory/projects/:id/work-items",
    },
    Route {
        method: "POST",
        path: "/web/factory/projects/:id/work-items/:workItemId/automation-runs",
    },
    Route {
        method: "POST",
        path: "/web/factory/projects/:id/work-items/:workItemId/transition",
    },
    Route {
        method: "POST",
        path: "/web/github/pat",
    },
    Route {
        method: "POST",
        path: "/web/github/projects/:id/commit",
    },
    Route {
        method: "POST",
        path: "/web/github/projects/:id/pr",
    },
    Route {
        method: "POST",
        path: "/web/github/projects/:id/push",
    },
    Route {
        method: "POST",
        path: "/web/github/webhook",
    },
    Route {
        method: "POST",
        path: "/web/gitlab/projects/registration",
    },
    Route {
        method: "POST",
        path: "/web/gitlab/webhook",
    },
    Route {
        method: "POST",
        path: "/web/source-control/projects/:id/sessions",
    },
    Route {
        method: "POST",
        path: "/web/source-control/projects/:id/settings",
    },
    Route {
        method: "POST",
        path: "/web/telemetry/activity",
    },
    Route {
        method: "POST",
        path: "/web/user-sessions/:sessionId/owner",
    },
    Route {
        method: "POST",
        path: "/web/user-sessions/:sessionId/parked-approval",
    },
    Route {
        method: "POST",
        path: "/web/user-sessions/:sessionId/sandbox/recreate",
    },
    Route {
        method: "POST",
        path: "/web/user-sessions/:sessionId/sandbox/start",
    },
    Route {
        method: "POST",
        path: "/web/voice/live-session",
    },
    Route {
        method: "POST",
        path: "/web/voice/transcribe",
    },
    Route {
        method: "PUT",
        path: "/api/agent-controller/:controllerId/sessions/:sessionId/goal",
    },
    Route {
        method: "PUT",
        path: "/api/agent-controller/:controllerId/sessions/:sessionId/permissions/category",
    },
    Route {
        method: "PUT",
        path: "/api/agent-controller/:controllerId/sessions/:sessionId/permissions/tool",
    },
    Route {
        method: "PUT",
        path: "/api/agent-controller/:controllerId/sessions/:sessionId/state",
    },
    Route {
        method: "PUT",
        path: "/api/agent-controller/:controllerId/sessions/:sessionId/threads/:threadId",
    },
    Route {
        method: "PUT",
        path: "/api/agents/:agentId/threads/:threadId/objective",
    },
    Route {
        method: "PUT",
        path: "/api/observability/feedback/:feedbackId",
    },
    Route {
        method: "PUT",
        path: "/api/v1/environments/:id",
    },
    Route {
        method: "PUT",
        path: "/api/v1/mcp-servers/:id",
    },
    Route {
        method: "PUT",
        path: "/api/stored/agents/:storedAgentId/favorite",
    },
    Route {
        method: "PUT",
        path: "/api/stored/skills/:storedSkillId/favorite",
    },
    Route {
        method: "PUT",
        path: "/api/v1/runs/:id/sandbox/file",
    },
    Route {
        method: "PUT",
        path: "/web/config/default-model",
    },
    Route {
        method: "PUT",
        path: "/web/config/model-packs",
    },
    Route {
        method: "PUT",
        path: "/web/config/om/:role/model",
    },
    Route {
        method: "PUT",
        path: "/web/config/om/observe-attachments",
    },
    Route {
        method: "PUT",
        path: "/web/config/om/thresholds",
    },
    Route {
        method: "PUT",
        path: "/web/config/providers/:provider/key",
    },
    Route {
        method: "PUT",
        path: "/web/config/session-model",
    },
    Route {
        method: "PUT",
        path: "/web/factory/projects/:id/intake-order",
    },
    Route {
        method: "PUT",
        path: "/web/factory/projects/:id/sandbox-envs/:name",
    },
    Route {
        method: "PUT",
        path: "/web/factory/projects/:id/skills/:name",
    },
    Route {
        method: "PUT",
        path: "/web/factory/projects/:id/work-items/:workItemId/working-pull-request",
    },
    Route {
        method: "PUT",
        path: "/web/intake/bindings",
    },
    Route {
        method: "PUT",
        path: "/web/intake/config",
    },
    Route {
        method: "PUT",
        path: "/web/intake/label-routes",
    },
    Route {
        method: "PUT",
        path: "/web/user-sessions/:sessionId/title",
    },
    Route {
        method: "PUT",
        path: "/web/user-sessions/:sessionId/visibility",
    },
    Route {
        method: "PUT",
        path: "/web/voice/settings",
    },
    Route {
        method: "DELETE",
        path: "/web/factory/projects/:id/cost-budgets/:budgetId",
    },
    Route {
        method: "GET",
        path: "/web/factory/projects/:id/cost-approvals",
    },
    Route {
        method: "GET",
        path: "/web/factory/projects/:id/cost-budgets",
    },
    Route {
        method: "GET",
        path: "/web/factory/projects/:id/cost-routing",
    },
    Route {
        method: "GET",
        path: "/web/factory/projects/:id/routing-recommendations",
    },
    Route {
        method: "POST",
        path: "/web/factory/projects/:id/cost-approvals/:approvalId/approve",
    },
    Route {
        method: "POST",
        path: "/web/factory/projects/:id/cost-approvals/:approvalId/dismiss",
    },
    Route {
        method: "POST",
        path: "/web/factory/projects/:id/cost-budgets",
    },
    Route {
        method: "POST",
        path: "/web/factory/projects/:id/routing-recommendations/:recommendationId/approve",
    },
    Route {
        method: "POST",
        path: "/web/factory/projects/:id/routing-recommendations/:recommendationId/dismiss",
    },
    Route {
        method: "PUT",
        path: "/web/factory/projects/:id/cost-budgets/:budgetId",
    },
];
const GITLAB_ROUTES: &[Route] = &[
    Route {
        method: "GET",
        path: "/web/gitlab/issues/:issueId",
    },
    Route {
        method: "GET",
        path: "/web/gitlab/projects",
    },
    Route {
        method: "GET",
        path: "/web/gitlab/projects/:id/prs/:number",
    },
    Route {
        method: "GET",
        path: "/web/gitlab/status",
    },
    Route {
        method: "GET",
        path: "/web/gitlab/subscriptions",
    },
    Route {
        method: "POST",
        path: "/web/gitlab/projects/registration",
    },
    Route {
        method: "POST",
        path: "/web/gitlab/webhook",
    },
];
