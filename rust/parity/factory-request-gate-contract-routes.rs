&[
    Route {
        path: "/web/factory/projects",
        methods: &["GET", "POST"],
    },
    Route {
        path: "/web/factory/projects/{id}",
        methods: &["GET", "PATCH", "DELETE"],
    },
    Route {
        path: "/web/factory/projects/{id}/environment",
        methods: &["GET", "PATCH"],
    },
    Route {
        path: "/web/factory/projects/{id}/environment/build",
        methods: &["POST"],
    },
    Route {
        path: "/web/factory/projects/{id}/environment/builds",
        methods: &["GET"],
    },
    Route {
        path: "/web/factory/projects/{id}/environment/builds/{buildId}",
        methods: &["GET"],
    },
    Route {
        path: "/web/factory/projects/{id}/sandbox-envs",
        methods: &["GET"],
    },
    Route {
        path: "/web/factory/projects/{id}/sandbox-envs/{name}",
        methods: &["PUT", "PATCH", "DELETE"],
    },
    Route {
        path: "/web/factory/projects/{id}/metrics",
        methods: &["GET"],
    },
    Route {
        path: "/web/factory/projects/{id}/health/thresholds",
        methods: &["GET"],
    },
    Route {
        path: "/web/factory/projects/{id}/boards",
        methods: &["GET", "POST"],
    },
    Route {
        path: "/web/factory/projects/{id}/boards/{boardKey}",
        methods: &["GET", "PATCH", "DELETE"],
    },
    Route {
        path: "/web/factory/projects/{id}/boards/{boardKey}/phases",
        methods: &["GET"],
    },
    Route {
        path: "/web/factory/projects/{id}/boards/{boardKey}/reset",
        methods: &["POST"],
    },
    Route {
        path: "/web/factory/projects/{id}/intake-routes",
        methods: &["GET", "POST"],
    },
    Route {
        path: "/web/factory/projects/{id}/intake-routes/{routeId}",
        methods: &["GET", "PATCH", "DELETE"],
    },
    Route {
        path: "/web/factory/projects/{id}/intake-routes/reroute",
        methods: &["GET", "POST"],
    },
    Route {
        path: "/web/factory/projects/{id}/intake-routes/reorder",
        methods: &["POST"],
    },
    Route {
        path: "/web/factory/projects/{id}/intake-order",
        methods: &["GET", "PUT"],
    },
    Route {
        path: "/web/factory/projects/{id}/intake/not-routed",
        methods: &["GET"],
    },
    Route {
        path: "/web/factory/projects/{id}/intake/not-routed/{decisionId}/route-again",
        methods: &["POST"],
    },
    Route {
        path: "/web/factory/projects/{id}/intake/skipped",
        methods: &["GET"],
    },
    Route {
        path: "/web/factory/projects/{id}/intake/dry-run",
        methods: &["POST"],
    },
    Route {
        path: "/web/factory/projects/{id}/intake/test",
        methods: &["POST"],
    },
    Route {
        path: "/web/factory/projects/{id}/work-items",
        methods: &["GET", "POST"],
    },
    Route {
        path: "/web/factory/projects/{id}/work-items/starters",
        methods: &["GET"],
    },
    Route {
        path: "/web/factory/projects/{id}/work-items/activity",
        methods: &["GET"],
    },
    Route {
        path: "/web/factory/projects/{id}/work-items/filter-options",
        methods: &["GET"],
    },
    Route {
        path: "/web/factory/projects/{id}/session-rows",
        methods: &["GET"],
    },
    Route {
        path: "/web/factory/projects/{id}/session-activity",
        methods: &["GET"],
    },
    Route {
        path: "/web/factory/work-items/{id}",
        methods: &["PATCH", "DELETE"],
    },
    Route {
        path: "/web/factory/projects/{id}/work-items/{workItemId}/transition",
        methods: &["POST"],
    },
    Route {
        path: "/web/factory/projects/{id}/work-items/{workItemId}/working-pull-request",
        methods: &["PUT"],
    },
    Route {
        path: "/web/factory/projects/{id}/work-items/{workItemId}/session-repository",
        methods: &["GET"],
    },
    Route {
        path: "/web/factory/projects/{id}/runs/start",
        methods: &["POST"],
    },
    Route {
        path: "/web/factory/projects/{id}/work-items/{workItemId}/automation-runs",
        methods: &["POST"],
    },
    Route {
        path: "/web/factory/projects/{id}/decisions",
        methods: &["GET"],
    },
    Route {
        path: "/web/factory/projects/{id}/run-queue",
        methods: &["GET"],
    },
    Route {
        path: "/web/factory/projects/{id}/decisions/{decisionId}/approve",
        methods: &["POST"],
    },
    Route {
        path: "/web/factory/projects/{id}/decisions/{decisionId}/dismiss",
        methods: &["POST"],
    },
    Route {
        path: "/web/factory/projects/{id}/decisions/{decisionId}/retry",
        methods: &["POST"],
    },
    Route {
        path: "/web/factory/projects/{id}/attention",
        methods: &["GET"],
    },
    Route {
        path: "/web/factory/projects/{id}/attention/read-all",
        methods: &["POST"],
    },
    Route {
        path: "/web/factory/projects/{id}/attention/{kind}/{sourceId}/{occurrence}/read",
        methods: &["POST"],
    },
    Route {
        path: "/web/factory/projects/{id}/attention/{kind}/{sourceId}/{occurrence}/archive",
        methods: &["POST"],
    },
    Route {
        path: "/web/factory/projects/{id}/attention/{kind}/{sourceId}/{occurrence}/restore",
        methods: &["POST"],
    },
    Route {
        path: "/web/factory/skills",
        methods: &["GET"],
    },
    Route {
        path: "/web/factory/projects/{id}/skills",
        methods: &["POST"],
    },
    Route {
        path: "/web/factory/projects/{id}/skills/{name}",
        methods: &["PUT", "DELETE"],
    },
]
