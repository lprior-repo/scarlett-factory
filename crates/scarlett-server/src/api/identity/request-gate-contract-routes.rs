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
        path: "/web/factory/projects/{id}/environment/builds/{build_id}",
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
    Route { path: "/web/factory/projects/{id}/interviews", methods: &["GET", "POST"] },
    Route { path: "/web/factory/projects/{id}/goals/roadmap", methods: &["GET", "POST"] },
    Route { path: "/web/factory/projects/{id}/spec-trace", methods: &["GET", "POST"] },
    Route {
        path: "/web/factory/projects/{id}/goals",
        methods: &["GET"],
    },
    Route {
        path: "/web/factory/projects/{id}/goals/assessments",
        methods: &["POST"],
    },
    Route {
        path: "/web/factory/projects/{id}/goals/improvement-decisions",
        methods: &["POST"],
    },
    Route {
        path: "/web/factory/projects/{id}/goals/bet-verdicts",
        methods: &["POST"],
    },
    Route { path: "/web/factory/projects/{id}/fleet", methods: &["GET"] },
    Route { path: "/web/factory/projects/{id}/capacity-holds", methods: &["GET"] },
    Route { path: "/web/factory/projects/{id}/routing-review", methods: &["GET", "POST"] },
    Route { path: "/web/factory/projects/{id}/capacity-grants", methods: &["POST"] },
    Route { path: "/web/factory/projects/{id}/work-items/{item}/planning-defer", methods: &["POST"] },
    Route { path: "/web/factory/projects/{id}/work-items/{item}/planning-resume", methods: &["POST"] },
    Route {
        path: "/web/factory/projects/{id}/daily",
        methods: &["GET"],
    },
    Route {
        path: "/web/factory/projects/{id}/review-decisions",
        methods: &["POST"],
    },
    Route {
        path: "/web/factory/projects/{id}/events",
        methods: &["GET"],
    },
    Route {
        path: "/web/factory/projects/{id}/costs/summary",
        methods: &["GET"],
    },
    Route {
        path: "/web/factory/projects/{id}/costs/models",
        methods: &["GET"],
    },
    Route {
        path: "/web/factory/projects/{id}/costs/runs",
        methods: &["GET"],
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
        path: "/web/factory/projects/{id}/boards/{board_key}",
        methods: &["GET", "PATCH", "DELETE"],
    },
    Route {
        path: "/web/factory/projects/{id}/boards/{board_key}/phases",
        methods: &["GET"],
    },
    Route {
        path: "/web/factory/projects/{id}/boards/{board_key}/reset",
        methods: &["POST"],
    },
    Route {
        path: "/web/factory/projects/{id}/intake-routes",
        methods: &["GET", "POST"],
    },
    Route {
        path: "/web/factory/projects/{id}/intake-routes/{route_id}",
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
        path: "/web/factory/projects/{id}/intake/not-routed/{decision_id}/route-again",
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
        path: "/web/factory/projects/{id}/work-items/{work_item_id}/transition",
        methods: &["POST"],
    },
    Route {
        path: "/web/factory/projects/{id}/work-items/{work_item_id}/working-pull-request",
        methods: &["PUT"],
    },
    Route {
        path: "/web/factory/projects/{id}/work-items/{work_item_id}/session-repository",
        methods: &["GET"],
    },
    Route {
        path: "/web/factory/projects/{id}/work-items/{work_item_id}/rust-gates",
        methods: &["GET"],
    },
    Route {
        path: "/web/factory/projects/{id}/runs/start",
        methods: &["POST"],
    },
    Route {
        path: "/web/factory/projects/{id}/work-items/{work_item_id}/automation-runs",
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
        path: "/web/factory/projects/{id}/decisions/{decision_id}/approve",
        methods: &["POST"],
    },
    Route {
        path: "/web/factory/projects/{id}/decisions/{decision_id}/dismiss",
        methods: &["POST"],
    },
    Route {
        path: "/web/factory/projects/{id}/decisions/{decision_id}/retry",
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
        path: "/web/factory/projects/{id}/attention/{kind}/{source_id}/{occurrence}/read",
        methods: &["POST"],
    },
    Route {
        path: "/web/factory/projects/{id}/attention/{kind}/{source_id}/{occurrence}/archive",
        methods: &["POST"],
    },
    Route {
        path: "/web/factory/projects/{id}/attention/{kind}/{source_id}/{occurrence}/restore",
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
    Route {
        path: "/web/config/features",
        methods: &["GET"],
    },
    Route {
        path: "/web/config/versions",
        methods: &["GET"],
    },
    Route {
        path: "/web/config/providers",
        methods: &["GET"],
    },
    Route {
        path: "/web/config/providers/{provider}/key",
        methods: &["PUT", "DELETE"],
    },
    Route {
        path: "/web/config/custom-providers",
        methods: &["GET", "POST"],
    },
    Route {
        path: "/web/config/custom-providers/{id}",
        methods: &["DELETE"],
    },
    Route {
        path: "/web/config/custom-providers/check",
        methods: &["POST"],
    },
    Route {
        path: "/web/config/models",
        methods: &["GET"],
    },
    Route {
        path: "/web/config/om",
        methods: &["GET"],
    },
    Route {
        path: "/web/config/om/{role}/model",
        methods: &["PUT"],
    },
    Route {
        path: "/web/config/om/thresholds",
        methods: &["PUT"],
    },
    Route {
        path: "/web/config/om/observe-attachments",
        methods: &["PUT"],
    },
    Route {
        path: "/web/factory/projects/{id}/feed-events",
        methods: &["GET"],
    },
    Route {
        path: "/web/fs/list",
        methods: &["GET"],
    },
    Route {
        path: "/web/artifacts/list",
        methods: &["GET"],
    },
    Route {
        path: "/web/workspace/rendered/list",
        methods: &["GET"],
    },
    Route {
        path: "/web/workspace/changes",
        methods: &["GET"],
    },
    Route {
        path: "/web/workspace/changes/patches",
        methods: &["GET"],
    },
    Route {
        path: "/web/workspace/tree",
        methods: &["GET"],
    },
    Route {
        path: "/web/workspace/files",
        methods: &["GET"],
    },
    Route {
        path: "/web/workspace/file",
        methods: &["GET"],
    },
    Route {
        path: "/web/codebase/resolve",
        methods: &["GET"],
    },
    Route {
        path: "/web/intake/config",
        methods: &["GET", "PUT"],
    },
    Route {
        path: "/web/intake/bindings",
        methods: &["GET", "PUT", "DELETE"],
    },
    Route {
        path: "/web/intake/sources",
        methods: &["GET"],
    },
    Route {
        path: "/web/intake/items",
        methods: &["GET"],
    },
    Route { path: "/web/intake/items/import", methods: &["POST"] },
    Route {
        path: "/web/factory/projects/{id}/knowledge/tree",
        methods: &["GET"],
    },
    Route {
        path: "/web/factory/projects/{id}/knowledge/pages/{page_id}",
        methods: &["GET"],
    },
    Route {
        path: "/web/factory/projects/{id}/knowledge/graph",
        methods: &["GET"],
    },
    Route {
        path: "/web/factory/projects/{id}/knowledge/search",
        methods: &["GET"],
    },
    Route {
        path: "/web/factory/projects/{id}/knowledge/events",
        methods: &["GET"],
    },
    Route {
        path: "/web/factory/projects/{id}/knowledge/activity",
        methods: &["GET"],
    },
    Route {
        path: "/web/config/default-model",
        methods: &["GET", "PUT"],
    },
    Route {
        path: "/web/config/model-packs",
        methods: &["PUT"],
    },
    Route {
        path: "/web/config/session-model",
        methods: &["PUT"],
    },
    Route {
        path: "/web/config/providers/{provider}/oauth/start",
        methods: &["POST"],
    },
    Route {
        path: "/web/config/providers/{provider}/oauth/complete",
        methods: &["POST"],
    },
    Route {
        path: "/web/config/providers/{provider}/oauth/poll",
        methods: &["POST"],
    },
    Route {
        path: "/web/config/providers/{provider}/oauth/session/{session_id}",
        methods: &["DELETE"],
    },
    Route {
        path: "/web/config/providers/{provider}/oauth",
        methods: &["DELETE"],
    },
    Route {
        path: "/web/factory/projects/{id}/source-control-connections",
        methods: &["GET", "POST"],
    },
    Route {
        path: "/web/factory/projects/{id}/source-control-connections/{connection_id}",
        methods: &["DELETE"],
    },
    Route {
        path: "/web/factory/projects/{id}/source-control-connections/{connection_id}/repositories",
        methods: &["POST"],
    },
    Route {
        path: "/web/factory/projects/{id}/repositories/{project_repository_id}",
        methods: &["PATCH", "DELETE"],
    },
    Route {
        path: "/web/agent-controller/{controller_id}/skills/prepare",
        methods: &["POST"],
    },
    Route {
        path: "/web/agent-controller/{controller_id}/skills/invoke",
        methods: &["POST"],
    },
    Route {
        path: "/web/factory/projects/{id}/sessions",
        methods: &["GET"],
    },
    Route {
        path: "/web/user-sessions/{session_id}/parked-approval",
        methods: &["POST"],
    },
    Route {
        path: "/web/source-control/projects/{id}/sessions",
        methods: &["GET", "POST"],
    },
    Route {
        path: "/web/user-sessions/{session_id}",
        methods: &["GET", "DELETE"],
    },
    Route {
        path: "/web/user-sessions/{session_id}/sandbox/start",
        methods: &["POST"],
    },
    Route {
        path: "/web/user-sessions/{session_id}/sandbox/recreate",
        methods: &["POST"],
    },
    Route {
        path: "/web/user-sessions/{session_id}/owner",
        methods: &["POST"],
    },
    Route {
        path: "/web/user-sessions/{session_id}/visibility",
        methods: &["PUT"],
    },
    Route {
        path: "/web/user-sessions/{session_id}/title",
        methods: &["PUT"],
    },
    Route {
        path: "/web/source-control/projects/{id}/settings",
        methods: &["GET", "POST"],
    },
    Route {
        path: "/web/github/status",
        methods: &["GET"],
    },
    Route {
        path: "/web/linear/status",
        methods: &["GET"],
    },
    Route {
        path: "/web/status",
        methods: &["GET"],
    },
    Route {
        path: "/web/telemetry/activity",
        methods: &["POST"],
    },
    Route {
        path: "/web/voice/settings",
        methods: &["GET", "PUT"],
    },
    Route {
        path: "/web/voice/transcribe",
        methods: &["POST"],
    },
    Route {
        path: "/web/voice/live-session",
        methods: &["POST"],
    },
]
