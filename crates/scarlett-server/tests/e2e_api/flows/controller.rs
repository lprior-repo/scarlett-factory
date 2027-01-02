use serde_json::json;

use super::{Step, post};

pub fn steps() -> Vec<Step> {
    let session = "/api/agent-controller/code/sessions/ctl-s1";
    vec![
        post(
            "POST /api/agent-controller/:controllerId/sessions",
            "/api/agent-controller/code/sessions",
            json!({"sessionId":"ctl-s1","resourceId":"local","threadId":"ctl-t1"}),
        )
        .status(&[200])
        .has("/threadId", json!("ctl-t1")),
        post(
            "POST /api/agent-controller/:controllerId/sessions/:sessionId/messages",
            &format!("{session}/messages"),
            json!({"message":"flow message","requestContext":{"source":"e2e-api"}}),
        )
        .status(&[200]),
        post(
            "POST /api/agent-controller/:controllerId/sessions/:sessionId/follow-up",
            &format!("{session}/follow-up"),
            json!({"message":"flow follow-up"}),
        )
        .status(&[200]),
        post(
            "POST /api/agent-controller/:controllerId/sessions/:sessionId/steer",
            &format!("{session}/steer"),
            json!({"message":"flow steer"}),
        )
        .status(&[200]),
        post(
            "POST /api/agent-controller/:controllerId/sessions/:sessionId/abort",
            &format!("{session}/abort"),
            json!({"reason":"flow abort"}),
        )
        .status(&[200]),
        post(
            "POST /api/agent-controller/:controllerId/sessions/:sessionId/goal",
            &format!("{session}/goal"),
            json!({"objective":"Ship the controller flow","maxRuns":2}),
        )
        .status(&[200])
        .read(&format!("{session}/goal"), "/goal/objective", json!("Ship the controller flow")),
        post(
            "PUT /api/agent-controller/:controllerId/sessions/:sessionId/goal",
            &format!("{session}/goal"),
            json!({"maxRuns":3}),
        )
        .status(&[200])
        .read(&format!("{session}/goal"), "/goal/maxRuns", json!(3)),
        post(
            "POST /api/agent-controller/:controllerId/sessions/:sessionId/mode",
            &format!("{session}/mode"),
            json!({"modeId":"plan"}),
        )
        .status(&[200])
        .has("/ok", json!(true)),
        post(
            "POST /api/agent-controller/:controllerId/sessions/:sessionId/model",
            &format!("{session}/model"),
            json!({"modelId":"offline-fixture/synthetic-model"}),
        )
        .status(&[200])
        .has("/ok", json!(true)),
        post(
            "POST /api/agent-controller/:controllerId/sessions/:sessionId/notifications",
            &format!("{session}/notifications"),
            json!({"source":"e2e-api","kind":"session-update","summary":"flow notification","priority":"low","dedupeKey":"ctl-flow-notification"}),
        )
        .status(&[200]),
        post(
            "PUT /api/agent-controller/:controllerId/sessions/:sessionId/permissions/category",
            &format!("{session}/permissions/category"),
            json!({"category":"execute","policy":"deny"}),
        )
        .status(&[200]),
        post(
            "PUT /api/agent-controller/:controllerId/sessions/:sessionId/permissions/tool",
            &format!("{session}/permissions/tool"),
            json!({"toolName":"bash","policy":"ask"}),
        )
        .status(&[200]),
        post(
            "POST /api/agent-controller/:controllerId/sessions/:sessionId/resource",
            &format!("{session}/resource"),
            json!({"newResourceId":"ctl-s1"}),
        )
        .status(&[200]),
        post(
            "PUT /api/agent-controller/:controllerId/sessions/:sessionId/state",
            &format!("{session}/state"),
            json!({"state":{"flowMarker":"ctl"}}),
        )
        .status(&[200]),
        post(
            "POST /api/agent-controller/:controllerId/sessions/:sessionId/thread",
            &format!("{session}/thread"),
            json!({"threadId":"ctl-t1"}),
        )
        .status(&[200])
        .has("/ok", json!(true)),
        post(
            "POST /api/agent-controller/:controllerId/sessions/:sessionId/threads",
            &format!("{session}/threads"),
            json!({"title":"Flow created thread"}),
        )
        .status(&[200])
        .save("thread", "/id")
        .has("/title", json!("Flow created thread")),
        post(
            "PUT /api/agent-controller/:controllerId/sessions/:sessionId/threads/:threadId",
            &format!("{session}/threads/ctl-t1"),
            json!({"title":"Flow renamed thread"}),
        )
        .status(&[200]),
        post(
            "POST /api/agent-controller/:controllerId/sessions/:sessionId/threads/:threadId/owner",
            &format!("{session}/threads/ctl-t1/owner"),
            json!({"ownerId":"local"}),
        )
        .status(&[200]),
        post(
            "POST /api/agent-controller/:controllerId/sessions/:sessionId/threads/clone",
            &format!("{session}/threads/clone"),
            json!({"sourceThreadId":"ctl-t1","title":"Flow conversation copy"}),
        )
        .status(&[200])
        .save("clone", "/id"),
        post(
            "POST /api/agent-controller/:controllerId/sessions/:sessionId/tool-approval",
            &format!("{session}/tool-approval"),
            json!({"toolCallId":"ctl-flow-call","approved":true,"alwaysAllowCategory":false}),
        )
        .status(&[200])
        .has("/reason", json!("not_pending")),
        post(
            "POST /api/agent-controller/:controllerId/sessions/:sessionId/tool-suspension",
            &format!("{session}/tool-suspension"),
            json!({"toolCallId":"ctl-flow-call","runId":"ctl-flow-run","resumeData":{"action":"approved","feedback":"flow"}}),
        )
        .status(&[200])
        .has("/reason", json!("not_pending")),
        post(
            "POST /web/agent-controller/:controllerId/skills/prepare",
            "/web/agent-controller/code/skills/prepare",
            json!({"sessionId":"ctl-s1","name":"no-such-skill"}),
        )
        .local()
        .status(&[404])
        .has("/error", json!("skill_not_found")),
        post(
            "POST /web/agent-controller/:controllerId/skills/invoke",
            "/web/agent-controller/code/skills/invoke",
            json!({"sessionId":"ctl-s1","name":"no-such-skill","arguments":"flow"}),
        )
        .local()
        .status(&[404])
        .has("/error", json!("skill_not_found")),
        post(
            "POST /web/config/custom-providers",
            "/web/config/custom-providers",
            json!({"name":"Controller flow provider","url":"https://fixture.example.invalid/v1","apiKey":"synthetic-flow-provider-key","models":["synthetic-model"],"check":false}),
        )
        .local()
        .status(&[200])
        .save("provider", "/provider/id"),
        post(
            "POST /web/config/custom-providers/check",
            "/web/config/custom-providers/check",
            json!({"name":"Controller flow provider","url":"https://fixture.example.invalid/v1","apiKey":"synthetic-flow-provider-key","models":["synthetic-model"]}),
        )
        .local()
        .status(&[200]),
        post(
            "PUT /web/config/default-model",
            "/web/config/default-model",
            json!({"modelId":"offline-fixture/synthetic-model"}),
        )
        .local()
        .status(&[200])
        .read("/web/config/default-model", "/modelId", json!("offline-fixture/synthetic-model")),
        post(
            "PUT /web/config/model-packs",
            "/web/config/model-packs",
            json!({"modelPacks":[{"id":"synthetic-fast","name":"Synthetic Fast","models":[{"modelId":"offline-fixture/synthetic-model","thinkingLevel":"low"}]}],"defaultModelPackId":"synthetic-fast"}),
        )
        .local()
        .status(&[200])
        .has("/defaultModelPackId", json!("synthetic-fast")),
        post(
            "PUT /web/config/om/:role/model",
            "/web/config/om/observer/model",
            json!({"modelId":"anthropic/claude-x"}),
        )
        .local()
        .status(&[200])
        .read("/web/config/om/observer/model", "/modelId", json!("anthropic/claude-x")),
        post(
            "PUT /web/config/om/observe-attachments",
            "/web/config/om/observe-attachments",
            json!({"value":true}),
        )
        .local()
        .status(&[200]),
        post(
            "PUT /web/config/om/thresholds",
            "/web/config/om/thresholds",
            json!({"observationThreshold":42000.5,"reflectionThreshold":1500.4}),
        )
        .local()
        .status(&[200]),
        post(
            "PUT /web/config/providers/:provider/key",
            "/web/config/providers/{provider}/key",
            json!({"key":"synthetic-flow-provider-key-rotated","scope":"user"}),
        )
        .local()
        .status(&[200]),
        post(
            "PUT /web/config/session-model",
            "/web/config/session-model",
            json!({"resourceId":"local","sessionId":"ctl-s1","threadId":"ctl-t1","selection":{"kind":"pack","packId":"synthetic-fast"}}),
        )
        .local()
        .status(&[200]),
        post(
            "POST /web/telemetry/activity",
            "/web/telemetry/activity",
            json!({"activity":"page_view","page":"work"}),
        )
        .local()
        .status(&[200]),
        post(
            "POST /web/user-sessions/:sessionId/owner",
            "/web/user-sessions/ctl-s1/owner",
            json!({"expectedOwnerId":"stale-owner"}),
        )
        .local()
        .status(&[409])
        .has("/currentOwnerId", json!("local")),
        post(
            "POST /web/user-sessions/:sessionId/parked-approval",
            "/web/user-sessions/ctl-s1/parked-approval",
            json!({"decision":"approve","toolCallId":"ctl-flow-call"}),
        )
        .local()
        .status(&[409]).has("/error", json!("Nothing is waiting on that tool call any more: the run that asked has ended or it was already answered. Message the session with factory_signal_session if it should try again.")),
        post(
            "POST /web/user-sessions/:sessionId/sandbox/recreate",
            "/web/user-sessions/ctl-s1/sandbox/recreate",
            json!({"reason":"flow"}),
        )
        .local()
        .status(&[409]).has("/error", json!("Recreating sandboxes is not available on this server.")),
        post(
            "POST /web/user-sessions/:sessionId/sandbox/start",
            "/web/user-sessions/ctl-s1/sandbox/start",
            json!({"reason":"flow"}),
        )
        .local()
        .status(&[409]).has("/error", json!("This session has no sandbox to start.")),
        post(
            "PUT /web/user-sessions/:sessionId/title",
            "/web/user-sessions/ctl-s1/title",
            json!({"title":"Flow session title"}),
        )
        .local()
        .status(&[200])
        .has("/title", json!("Flow session title")),
    ]
}
