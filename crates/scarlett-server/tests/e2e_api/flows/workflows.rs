use serde_json::{json, Value};

use super::{Step, get, post};

fn workflow() -> Value {
    json!({
        "id": "flow-greeting",
        "inputSchema": {"type":"object","properties":{"name":{"type":"string"}},"required":["name"]},
        "outputSchema": {"type":"object","properties":{"greeting":{"type":"string"}},"required":["greeting"]},
        "graph": [{"type":"mapping","id":"format","mapConfig":json!({"greeting":{"template":"Hello, ${initData.name}!"}}).to_string()}]
    })
}

pub fn steps() -> Vec<Step> {
    vec![
        post("POST /api/stored/workflows", "/api/stored/workflows", workflow())
            .status(&[200, 201])
            .has("/id", json!("flow-greeting")),
        post(
            "POST /api/workflows/:workflowId/create-run",
            "/api/workflows/flow-greeting/create-run?runId=flow-run-1",
            json!({}),
        )
        .status(&[200])
        .save("run", "/runId"),
        post(
            "POST /api/workflows/:workflowId/start",
            "/api/workflows/flow-greeting/start?runId=flow-run-1",
            json!({"inputData":{"name":"Ada"}}),
        )
        .status(&[200])
        .read("/api/workflows/flow-greeting/runs/flow-run-1", "/status", json!("success")),
        post(
            "POST /api/workflows/:workflowId/start-async",
            "/api/workflows/flow-greeting/start-async?runId=flow-run-2",
            json!({"inputData":{"name":"Grace"}}),
        )
        .status(&[200, 202]),
        post(
            "POST /api/workflows/:workflowId/stream",
            "/api/workflows/flow-greeting/stream?runId=flow-run-3",
            json!({"inputData":{"name":"Linus"}}),
        )
        .status(&[200]),
        post(
            "POST /api/workflows/:workflowId/stream-legacy",
            "/api/workflows/flow-greeting/stream-legacy?runId=flow-run-4",
            json!({"inputData":{"name":"Ken"}}),
        )
        .status(&[200]),
        post(
            "POST /api/workflows/:workflowId/observe",
            "/api/workflows/flow-greeting/observe?runId=flow-run-1",
            json!({}),
        )
        .status(&[200]),
        post(
            "POST /api/workflows/:workflowId/observe-stream-legacy",
            "/api/workflows/flow-greeting/observe-stream-legacy?runId=flow-run-1",
            json!({}),
        )
        .status(&[200]),
        post(
            "POST /api/workflows/:workflowId/restart",
            "/api/workflows/flow-greeting/restart?runId=flow-run-1",
            json!({"inputData":{"name":"Ada"}}),
        )
        .status(&[200, 409]),
        post(
            "POST /api/workflows/:workflowId/restart-async",
            "/api/workflows/flow-greeting/restart-async?runId=flow-run-1",
            json!({"inputData":{"name":"Ada"}}),
        )
        .status(&[200, 202, 409]),
        post(
            "POST /api/workflows/:workflowId/restart-all-active-workflow-runs",
            "/api/workflows/flow-greeting/restart-all-active-workflow-runs",
            json!({}),
        )
        .status(&[200]),
        post(
            "POST /api/workflows/:workflowId/restart-all-active-workflow-runs-async",
            "/api/workflows/flow-greeting/restart-all-active-workflow-runs-async",
            json!({}),
        )
        .status(&[200, 202]),
        post(
            "POST /api/workflows/:workflowId/resume",
            "/api/workflows/flow-greeting/resume?runId=flow-run-1",
            json!({"step":"format","resumeData":{}}),
        )
        .status(&[200, 400, 409]),
        post(
            "POST /api/workflows/:workflowId/resume-async",
            "/api/workflows/flow-greeting/resume-async?runId=flow-run-1",
            json!({"step":"format","resumeData":{}}),
        )
        .status(&[200, 202, 400, 409]),
        post(
            "POST /api/workflows/:workflowId/resume-no-wait",
            "/api/workflows/flow-greeting/resume-no-wait?runId=flow-run-1",
            json!({"step":"format","resumeData":{}}),
        )
        .status(&[200, 202, 400, 409]),
        post(
            "POST /api/workflows/:workflowId/resume-stream",
            "/api/workflows/flow-greeting/resume-stream?runId=flow-run-1",
            json!({"step":"format","resumeData":{}}),
        )
        .status(&[200, 400, 409]),
        post(
            "POST /api/workflows/:workflowId/runs/:runId/cancel",
            "/api/workflows/flow-greeting/runs/flow-run-3/cancel",
            json!({}),
        )
        .status(&[200, 409]),
        post(
            "POST /api/workflows/:workflowId/runs/:runId/steps/execute",
            "/api/workflows/flow-greeting/runs/flow-run-1/steps/execute",
            json!({"stepId":"format","inputData":{"name":"Ada"}}),
        )
        .status(&[200, 400, 404, 409]),
        post(
            "POST /api/workflows/:workflowId/time-travel",
            "/api/workflows/flow-greeting/time-travel?runId=flow-run-1",
            json!({"step":"format","inputData":{"name":"Ada"}}),
        )
        .status(&[200, 400, 409]),
        post(
            "POST /api/workflows/:workflowId/time-travel-async",
            "/api/workflows/flow-greeting/time-travel-async?runId=flow-run-1",
            json!({"step":"format","inputData":{"name":"Ada"}}),
        )
        .status(&[200, 202, 400, 409]),
        post(
            "POST /api/workflows/:workflowId/time-travel-stream",
            "/api/workflows/flow-greeting/time-travel-stream?runId=flow-run-1",
            json!({"step":"format","inputData":{"name":"Ada"}}),
        )
        .status(&[200, 400, 409]),
        post(
            "POST /api/workflows/events",
            "/api/workflows/events",
            json!({"event":{"id":"evt-1","type":"step-finished","runId":"flow-run-1","createdAt":"2027-01-01T00:00:00Z","data":{"workflowId":"flow-greeting","runId":"flow-run-1"}}}),
        )
        .status(&[400, 403, 404, 409]),
        get("/api/workflows/flow-greeting/runs/flow-run-1")
            .has("/status", json!("success")),
        post(
            "POST /api/schedules",
            "/api/schedules",
            json!({"id":"flow-yearly","agentId":"flow-agent","prompt":"report","cron":"0 0 1 1 *","timezone":"UTC","name":"Yearly report","metadata":{"k":"v"}}),
        )
        .status(&[200, 400, 404])
        .save("schedule", "/id"),
        post(
            "POST /api/schedules/:scheduleId/pause",
            "/api/schedules/flow-yearly/pause",
            json!({}),
        )
        .status(&[200, 404])
        .read("/api/schedules/flow-yearly", "/status", json!("paused")),
        post(
            "POST /api/schedules/:scheduleId/resume",
            "/api/schedules/flow-yearly/resume",
            json!({}),
        )
        .status(&[200, 404])
        .read("/api/schedules/flow-yearly", "/status", json!("active")),
        post(
            "POST /api/schedules/:scheduleId/run",
            "/api/schedules/flow-yearly/run",
            json!({}),
        )
        .status(&[200, 202, 404]),
        post(
            "POST /api/vector/:vectorName/create-index",
            "/api/vector/flow-vectors/create-index",
            json!({"indexName":"flow-index","dimension":3,"metric":"cosine"}),
        )
        .status(&[200]),
        post(
            "POST /api/vector/:vectorName/upsert",
            "/api/vector/flow-vectors/upsert",
            json!({"indexName":"flow-index","ids":["v1","v2"],"vectors":[[1.0,0.0,0.0],[0.0,1.0,0.0]],"metadata":[{"k":"a"},{"k":"b"}]}),
        )
        .status(&[200]),
        post(
            "POST /api/vector/:vectorName/query",
            "/api/vector/flow-vectors/query",
            json!({"indexName":"flow-index","queryVector":[1.0,0.0,0.0],"topK":1,"includeVector":false}),
        )
        .status(&[200])
        .has("/results/0/id", json!("v1")),
        post(
            "POST /api/workspaces/:workspaceId/fs/mkdir",
            "/api/workspaces/flow-workspace/fs/mkdir",
            json!({"path":"flow/docs","recursive":true}),
        )
        .status(&[200, 404]),
        post(
            "POST /api/workspaces/:workspaceId/fs/write",
            "/api/workspaces/flow-workspace/fs/write",
            json!({"path":"flow/docs/readme.txt","content":"hello"}),
        )
        .status(&[200, 404]),
        post(
            "POST /api/workspaces/:workspaceId/index",
            "/api/workspaces/flow-workspace/index",
            json!({}),
        )
        .status(&[200, 202, 404]),
        post(
            "POST /api/workspaces/:workspaceId/skills-sh/install",
            "/api/workspaces/flow-workspace/skills-sh/install",
            json!({"owner":"flow","repo":"skills","skillName":"flow-skill"}),
        )
        .status(&[200, 400, 404, 502]),
        post(
            "POST /api/workspaces/:workspaceId/skills-sh/remove",
            "/api/workspaces/flow-workspace/skills-sh/remove",
            json!({"skillName":"flow-skill"}),
        )
        .status(&[200, 400, 404]),
        post(
            "POST /api/workspaces/:workspaceId/skills-sh/update",
            "/api/workspaces/flow-workspace/skills-sh/update",
            json!({"skillName":"flow-skill"}),
        )
        .status(&[200, 400, 404, 502]),
        post(
            "POST /api/tool-providers/:providerId/authorize",
            "/api/tool-providers/flow-provider/authorize",
            json!({"toolkit":"github","label":"Flow connection"}),
        )
        .status(&[200, 400, 404, 502]),
        post(
            "POST /api/tool-providers/:providerId/connection-status",
            "/api/tool-providers/flow-provider/connection-status",
            json!({"items":[{"connectionId":"flow-connection","toolkit":"github"}]}),
        )
        .status(&[200, 400, 404]),
        post(
            "PATCH /api/tool-providers/:providerId/connections/:connectionId",
            "/api/tool-providers/flow-provider/connections/flow-connection",
            json!({"label":"Renamed connection"}),
        )
        .status(&[200, 404])
        .read("/api/tool-providers/flow-provider/connections", "/0/label", json!("Renamed connection")),
        post(
            "POST /api/channels/:platform/connect",
            "/api/channels/slack/connect",
            json!({}),
        )
        .status(&[501]),
        post(
            "POST /api/channels/:platform/:agentId/reconcile",
            "/api/channels/slack/flow-agent/reconcile",
            json!({}),
        )
        .status(&[501]),
        post(
            "POST /api/channels/:platform/:agentId/disconnect",
            "/api/channels/slack/flow-agent/disconnect",
            json!({}),
        )
        .status(&[501]),
        post(
            "POST /api/vault/requests/submit",
            "/api/vault/requests/submit",
            json!({}),
        )
        .status(&[501]),
        post(
            "POST /api/memory/save-messages",
            "/api/memory/save-messages?agentId=flow-agent",
            json!({"messages":[{"id":"m1","role":"user","content":{"format":2,"parts":[{"type":"text","text":"hi"}]},"threadId":"flow-thread","resourceId":"flow-resource","createdAt":"2027-01-01T00:00:00Z"}]}),
        )
        .status(&[200, 404]),
        post(
            "POST /api/memory/messages/delete",
            "/api/memory/messages/delete?agentId=flow-agent",
            json!({"messageIds":["m1"]}),
        )
        .status(&[200, 404]),
        post(
            "POST /api/memory/network/threads",
            "/api/memory/network/threads",
            json!({"resourceId":"flow-resource","title":"Flow thread","metadata":{"k":"v"}}),
        )
        .status(&[200, 201])
        .save("network_thread", "/thread/id"),
        post(
            "PATCH /api/memory/network/threads/:threadId",
            "/api/memory/network/threads/{network_thread}",
            json!({"title":"Renamed thread","resourceId":"flow-resource"}),
        )
        .status(&[200])
        .has("/title", json!("Renamed thread")),
        post(
            "POST /api/memory/network/save-messages",
            "/api/memory/network/save-messages",
            json!({"messages":[{"id":"nm1","role":"user","content":{"format":2,"parts":[{"type":"text","text":"hi"}]},"threadId":"{network_thread}","resourceId":"flow-resource","createdAt":"2027-01-01T00:00:00Z"}]}),
        )
        .status(&[200]),
        post(
            "POST /api/memory/network/messages/delete",
            "/api/memory/network/messages/delete",
            json!({"messageIds":["nm1"]}),
        )
        .status(&[200]),
        post(
            "POST /api/memory/observational-memory/buffer-status",
            "/api/memory/observational-memory/buffer-status?agentId=flow-agent",
            json!({"threadId":"flow-thread","resourceId":"flow-resource"}),
        )
        .status(&[200, 404]),
        post(
            "POST /api/memory/threads/:threadId/branch",
            "/api/memory/threads/flow-thread/branch?agentId=flow-agent",
            json!({"resourceId":"flow-resource","fromMessageId":"m1"}),
        )
        .status(&[200, 201, 404]),
        post(
            "POST /api/memory/threads/:threadId/clone",
            "/api/memory/threads/flow-thread/clone?agentId=flow-agent",
            json!({"resourceId":"flow-resource"}),
        )
        .status(&[200, 201, 404]),
        post(
            "POST /api/memory/threads/:threadId/transfer",
            "/api/memory/threads/flow-thread/transfer?agentId=flow-agent",
            json!({"resourceId":"flow-resource","toResourceId":"flow-resource-2"}),
        )
        .status(&[200, 404]),
        post(
            "POST /api/memory/threads/:threadId/working-memory",
            "/api/memory/threads/flow-thread/working-memory?agentId=flow-agent",
            json!({"resourceId":"flow-resource","content":"# Notes\n- flow"}),
        )
        .status(&[200, 404]),
        post(
            "POST /api/datasets/:datasetId/compare",
            "/api/datasets/flow-dataset/compare",
            json!({"experimentIds":["flow-exp-a","flow-exp-b"]}),
        )
        .status(&[200, 400, 404]),
        post(
            "POST /api/datasets/:datasetId/experiments",
            "/api/datasets/flow-dataset/experiments",
            json!({"start":false,"scorerIds":["flow-scorer"],"targetType":"agent","targetId":"flow-agent"}),
        )
        .status(&[200, 201, 400, 404])
        .save("experiment", "/experiment/id"),
        post(
            "PATCH /api/datasets/:datasetId/experiments/:experimentId",
            "/api/datasets/flow-dataset/experiments/{experiment}",
            json!({"name":"Renamed experiment"}),
        )
        .status(&[200, 404]),
        post(
            "POST /api/datasets/:datasetId/experiments/:experimentId/finalize",
            "/api/datasets/flow-dataset/experiments/{experiment}/finalize",
            json!({}),
        )
        .status(&[200, 400, 409]),
        post(
            "POST /api/datasets/:datasetId/experiments/:experimentId/items/:itemId/run",
            "/api/datasets/flow-dataset/experiments/{experiment}/items/flow-item/run",
            json!({}),
        )
        .status(&[200, 202, 400, 404, 409]),
        post(
            "POST /api/datasets/:datasetId/experiments/:experimentId/results",
            "/api/datasets/flow-dataset/experiments/{experiment}/results",
            json!({"itemId":"flow-item","output":{"greeting":"Hello"}}),
        )
        .status(&[200, 201, 400, 404, 409]),
        post(
            "PATCH /api/datasets/:datasetId/experiments/:experimentId/results/:resultId",
            "/api/datasets/flow-dataset/experiments/{experiment}/results/flow-result",
            json!({"output":{"greeting":"Hi"}}),
        )
        .status(&[200, 404, 409]),
        post(
            "POST /api/datasets/:datasetId/generate-items",
            "/api/datasets/flow-dataset/generate-items",
            json!({"count":1}),
        )
        .status(&[200, 400, 404, 502]),
        post(
            "POST /api/datasets/:datasetId/items",
            "/api/datasets/flow-dataset/items",
            json!({"input":{"name":"Ada"},"groundTruth":{"greeting":"Hello, Ada!"}}),
        )
        .status(&[200, 201, 404])
        .save("item", "/item/id"),
        post(
            "PATCH /api/datasets/:datasetId/items/:itemId",
            "/api/datasets/flow-dataset/items/{item}",
            json!({"groundTruth":{"greeting":"Hello, Ada!"}}),
        )
        .status(&[200, 404]),
        post(
            "POST /api/datasets/:datasetId/items/batch",
            "/api/datasets/flow-dataset/items/batch",
            json!({"items":[{"input":{"name":"Grace"},"groundTruth":{"greeting":"Hello, Grace!"}}]}),
        )
        .status(&[200, 201, 404]),
        post(
            "POST /api/datasets/cluster-failures",
            "/api/datasets/cluster-failures",
            json!({"datasetId":"flow-dataset","experimentIds":["flow-exp-a"]}),
        )
        .status(&[200, 400, 404]),
    ]
}
