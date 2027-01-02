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
    let missing_run = "00000000-0000-4000-8000-000000000001";
    vec![
        post("POST /api/stored/workflows", "/api/stored/workflows", workflow())
            .status(&[200])
            .has("/id", json!("flow-greeting")),
        post(
            "POST /api/workflows/:workflowId/create-run",
            "/api/workflows/flow-greeting/create-run?runId=flow-run-1",
            json!({}),
        )
        .status(&[200])
        .has("/runId", json!("flow-run-1"))
        .read("/api/workflows/flow-greeting/runs/flow-run-1", "/status", json!("pending")),
        post(
            "POST /api/workflows/:workflowId/create-run",
            "/api/workflows/flow-greeting/create-run?runId=flow-run-bad",
            json!({"inputData":{}}),
        )
        .status(&[400])
        .has("/error", json!("Invalid body")),
        post(
            "POST /api/workflows/:workflowId/start",
            "/api/workflows/flow-greeting/start?runId=flow-run-1",
            json!({"inputData":{"name":"Ada"}}),
        )
        .status(&[200])
        .has("/message", json!("Workflow run started"))
        .read("/api/workflows/flow-greeting/runs/flow-run-1", "/status", json!("success"))
        .read("/api/workflows/flow-greeting/runs/flow-run-1", "/result/greeting", json!("Hello, Ada!")),
        post(
            "POST /api/workflows/:workflowId/start",
            &format!("/api/workflows/flow-greeting/start?runId={missing_run}"),
            json!({"inputData":{"name":"Ada"}}),
        )
        .status(&[404]).has("/error", json!("Workflow run not found")),
        post(
            "POST /api/workflows/:workflowId/start-async",
            "/api/workflows/flow-greeting/start-async?runId=flow-run-2",
            json!({"inputData":{"name":"Grace"}}),
        )
        .status(&[200])
        .read("/api/workflows/flow-greeting/runs/flow-run-2", "/status", json!("success")),
        post(
            "POST /api/workflows/:workflowId/stream",
            "/api/workflows/flow-greeting/stream?runId=flow-run-3",
            json!({"inputData":{"name":"Linus"}}),
        )
        .status(&[200])
        .read("/api/workflows/flow-greeting/runs/flow-run-3", "/result/greeting", json!("Hello, Linus!")),
        post(
            "POST /api/workflows/:workflowId/stream",
            "/api/workflows/flow-greeting/stream",
            json!({"inputData":{"name":"Linus"}}),
        )
        .status(&[400]).has("/error", json!("Invalid query parameters")).has("/issues/0/field", json!("runId")),
        post(
            "POST /api/workflows/:workflowId/stream-legacy",
            "/api/workflows/flow-greeting/stream-legacy?runId=flow-run-4",
            json!({"inputData":{"name":"Ken"}}),
        )
        .status(&[200])
        .read("/api/workflows/flow-greeting/runs/flow-run-4", "/result/greeting", json!("Hello, Ken!")),
        post(
            "POST /api/workflows/:workflowId/observe",
            "/api/workflows/flow-greeting/observe?runId=flow-run-1",
            json!({}),
        )
        .status(&[200]),
        post(
            "POST /api/workflows/:workflowId/observe",
            &format!("/api/workflows/flow-greeting/observe?runId={missing_run}"),
            json!({}),
        )
        .status(&[404]).has("/error", json!("Workflow run not found")),
        post(
            "POST /api/workflows/:workflowId/observe-stream-legacy",
            "/api/workflows/flow-greeting/observe-stream-legacy?runId=flow-run-1",
            json!({}),
        )
        .status(&[200]),
        post(
            "POST /api/workflows/:workflowId/restart",
            "/api/workflows/flow-greeting/restart?runId=flow-run-1",
            json!({}),
        )
        .status(&[200])
        .has("/message", json!("Workflow run restarted")),
        post(
            "POST /api/workflows/:workflowId/restart",
            &format!("/api/workflows/flow-greeting/restart?runId={missing_run}"),
            json!({}),
        )
        .status(&[404]).has("/error", json!("Workflow run not found")),
        post(
            "POST /api/workflows/:workflowId/restart-async",
            &format!("/api/workflows/flow-greeting/restart-async?runId={missing_run}"),
            json!({}),
        )
        .status(&[404]).has("/error", json!("Workflow run not found")),
        post(
            "POST /api/workflows/:workflowId/restart-all-active-workflow-runs",
            "/api/workflows/flow-greeting/restart-all-active-workflow-runs",
            json!({}),
        )
        .status(&[200])
        .has("/message", json!("All active workflow runs restarted")),
        post(
            "POST /api/workflows/:workflowId/restart-all-active-workflow-runs-async",
            "/api/workflows/flow-greeting/restart-all-active-workflow-runs-async",
            json!({}),
        )
        .status(&[200])
        .has("/message", json!("All active workflow runs restarted")),
        post(
            "POST /api/workflows/:workflowId/resume",
            "/api/workflows/flow-greeting/resume?runId=flow-run-1",
            json!({"step":"format","resumeData":{}}),
        )
        .status(&[200])
        .has("/message", json!("Workflow run resumed")),
        post(
            "POST /api/workflows/:workflowId/resume",
            &format!("/api/workflows/flow-greeting/resume?runId={missing_run}"),
            json!({"step":"format","resumeData":{}}),
        )
        .status(&[404]).has("/error", json!("Workflow run not found")),
        post(
            "POST /api/workflows/:workflowId/resume-async",
            &format!("/api/workflows/flow-greeting/resume-async?runId={missing_run}"),
            json!({"step":"format","resumeData":{}}),
        )
        .status(&[404]).has("/error", json!("Workflow run not found")),
        post(
            "POST /api/workflows/:workflowId/resume-no-wait",
            &format!("/api/workflows/flow-greeting/resume-no-wait?runId={missing_run}"),
            json!({"step":"format","resumeData":{}}),
        )
        .status(&[404]).has("/error", json!("Workflow run not found")),
        post(
            "POST /api/workflows/:workflowId/resume-stream",
            &format!("/api/workflows/flow-greeting/resume-stream?runId={missing_run}"),
            json!({"step":"format","resumeData":{}}),
        )
        .status(&[404]).has("/error", json!("Workflow run not found")),
        post(
            "POST /api/workflows/:workflowId/create-run",
            "/api/workflows/flow-greeting/create-run?runId=flow-run-5",
            json!({}),
        )
        .status(&[200])
        .has("/runId", json!("flow-run-5")),
        post(
            "POST /api/workflows/:workflowId/runs/:runId/cancel",
            "/api/workflows/flow-greeting/runs/flow-run-5/cancel",
            json!({}),
        )
        .status(&[200])
        .has("/message", json!("Workflow run cancelled"))
        .read("/api/workflows/flow-greeting/runs/flow-run-5", "/status", json!("canceled")),
        post(
            "POST /api/workflows/:workflowId/runs/:runId/cancel",
            &format!("/api/workflows/flow-greeting/runs/{missing_run}/cancel"),
            json!({}),
        )
        .status(&[404]).has("/error", json!("Workflow run not found")),
        post(
            "POST /api/workflows/:workflowId/runs/:runId/steps/execute",
            &format!("/api/workflows/flow-greeting/runs/{missing_run}/steps/execute"),
            json!({"stepId":"format","executionPath":[0],"input":{},"stepResults":{},"state":{},"requestContext":{}}),
        )
        .status(&[404]).has("/error", json!("Workflow run not found")),
        post(
            "POST /api/workflows/:workflowId/time-travel",
            "/api/workflows/flow-greeting/time-travel?runId=flow-run-1",
            json!({"step":"format","inputData":{"name":"Ada"}}),
        )
        .status(&[200]),
        post(
            "POST /api/workflows/:workflowId/time-travel",
            &format!("/api/workflows/flow-greeting/time-travel?runId={missing_run}"),
            json!({"step":"format","inputData":{"name":"Ada"}}),
        )
        .status(&[404]).has("/error", json!("Workflow run not found")),
        post(
            "POST /api/workflows/:workflowId/time-travel-async",
            &format!("/api/workflows/flow-greeting/time-travel-async?runId={missing_run}"),
            json!({"step":"format","inputData":{"name":"Ada"}}),
        )
        .status(&[404]).has("/error", json!("Workflow run not found")),
        post(
            "POST /api/workflows/:workflowId/time-travel-stream",
            &format!("/api/workflows/flow-greeting/time-travel-stream?runId={missing_run}"),
            json!({"step":"format","inputData":{"name":"Ada"}}),
        )
        .status(&[404]).has("/error", json!("Workflow run not found")),
        post(
            "POST /api/workflows/events",
            "/api/workflows/events",
            json!({"event":{"id":"evt-1","type":"step-finished","runId":"flow-run-1","createdAt":"2027-01-01T00:00:00Z","data":{"workflowId":"flow-greeting","runId":"flow-run-other"}}}),
        )
        .status(&[400])
        .has("/error", json!("Workflow event does not match its run")),
        get("/api/workflows/flow-greeting/runs/flow-run-1")
            .has("/status", json!("success")),
        post(
            "POST /api/schedules",
            "/api/schedules",
            json!({"id":"flow-yearly","agentId":"flow-agent","prompt":"report","cron":"0 0 1 1 *","timezone":"UTC","name":"Yearly report","metadata":{"k":"v"}}),
        )
        .status(&[200])
        .save("schedule", "/id")
        .has("/status", json!("active"))
        .read("/api/schedules/{schedule}", "/prompt", json!("report")),
        post(
            "POST /api/schedules",
            "/api/schedules",
            json!({"agentId":"flow-agent","prompt":"report","cron":"not a cron"}),
        )
        .status(&[400]).text("Invalid cron expression").text("not a cron"),
        post(
            "POST /api/schedules/:scheduleId/pause",
            "/api/schedules/{schedule}/pause",
            json!({}),
        )
        .status(&[200])
        .has("/status", json!("paused"))
        .read("/api/schedules/{schedule}", "/status", json!("paused")),
        post(
            "POST /api/schedules/:scheduleId/pause",
            &format!("/api/schedules/{missing_run}/pause"),
            json!({}),
        )
        .status(&[404]).has("/error", json!("Schedule not found")),
        post(
            "POST /api/schedules/:scheduleId/resume",
            "/api/schedules/{schedule}/resume",
            json!({}),
        )
        .status(&[200])
        .has("/status", json!("active"))
        .read("/api/schedules/{schedule}", "/status", json!("active")),
        post(
            "POST /api/schedules/:scheduleId/run",
            "/api/schedules/{schedule}/run",
            json!({}),
        )
        .status(&[200])
        .has("/scheduleId", json!("flow-yearly")),
        post(
            "POST /api/schedules/:scheduleId/run",
            &format!("/api/schedules/{missing_run}/run"),
            json!({}),
        )
        .status(&[404]).has("/error", json!("Schedule not found")),
        post(
            "POST /api/vector/:vectorName/create-index",
            "/api/vector/flow-vectors/create-index",
            json!({"indexName":"flow-index","dimension":3,"metric":"cosine"}),
        )
        .status(&[200])
        .has("/success", json!(true))
        .read("/api/vector/flow-vectors/indexes/flow-index", "/dimension", json!(3)),
        post(
            "POST /api/vector/:vectorName/create-index",
            "/api/vector/flow-vectors/create-index",
            json!({"indexName":"flow-bad","dimension":0}),
        )
        .status(&[400]).has("/error", json!("Invalid request index, indexName and positive dimension number are required.")),
        post(
            "POST /api/vector/:vectorName/upsert",
            "/api/vector/flow-vectors/upsert",
            json!({"indexName":"flow-index","ids":["v1","v2"],"vectors":[[1.0,0.0,0.0],[0.0,1.0,0.0]],"metadata":[{"k":"a"},{"k":"b"}]}),
        )
        .status(&[200])
        .has("/ids/0", json!("v1"))
        .read("/api/vector/flow-vectors/indexes/flow-index", "/count", json!(2)),
        post(
            "POST /api/vector/:vectorName/upsert",
            "/api/vector/flow-vectors/upsert",
            json!({"indexName":"flow-index","ids":["v1"]}),
        )
        .status(&[400]).has("/error", json!("Invalid request body")).has("/issues/0/field", json!("vectors")),
        post(
            "POST /api/vector/:vectorName/query",
            "/api/vector/flow-vectors/query",
            json!({"indexName":"flow-index","queryVector":[1.0,0.0,0.0],"topK":1,"includeVector":false}),
        )
        .status(&[200])
        .has("/0/id", json!("v1"))
        .has("/0/metadata/k", json!("a")),
        post(
            "POST /api/vector/:vectorName/query",
            "/api/vector/flow-vectors/query",
            json!({"indexName":"flow-index"}),
        )
        .status(&[400]).has("/error", json!("Invalid request body")).has("/issues/0/field", json!("queryVector")),
        post(
            "POST /api/workspaces/:workspaceId/fs/mkdir",
            "/api/workspaces/flow-workspace/fs/mkdir",
            json!({"path":"flow/docs","recursive":true}),
        )
        .status(&[404])
        .has("/error", json!("Workspace not found")),
        post(
            "POST /api/workspaces/:workspaceId/fs/write",
            "/api/workspaces/flow-workspace/fs/write",
            json!({"path":"flow/docs/readme.txt","content":"hello"}),
        )
        .status(&[404])
        .has("/error", json!("Workspace not found")),
        post(
            "POST /api/workspaces/:workspaceId/index",
            "/api/workspaces/flow-workspace/index",
            json!({}),
        )
        .status(&[404])
        .has("/error", json!("Workspace not found")),
        post(
            "POST /api/workspaces/:workspaceId/skills-sh/install",
            "/api/workspaces/flow-workspace/skills-sh/install",
            json!({"owner":"flow","repo":"skills","skillName":"flow-skill"}),
        )
        .status(&[404])
        .has("/error", json!("Workspace not found")),
        post(
            "POST /api/workspaces/:workspaceId/skills-sh/remove",
            "/api/workspaces/flow-workspace/skills-sh/remove",
            json!({"skillName":"flow-skill"}),
        )
        .status(&[404])
        .has("/error", json!("Workspace not found")),
        post(
            "POST /api/workspaces/:workspaceId/skills-sh/update",
            "/api/workspaces/flow-workspace/skills-sh/update",
            json!({"skillName":"flow-skill"}),
        )
        .status(&[404])
        .has("/error", json!("Workspace not found")),
        post(
            "POST /api/tool-providers/:providerId/authorize",
            "/api/tool-providers/flow-provider/authorize",
            json!({"toolkit":"github","label":"Flow connection"}),
        )
        .status(&[404])
        .has("/error", json!("Provider not found")),
        post(
            "POST /api/tool-providers/:providerId/connection-status",
            "/api/tool-providers/flow-provider/connection-status",
            json!({"items":[{"connectionId":"flow-connection","toolkit":"github"}]}),
        )
        .status(&[404])
        .has("/error", json!("Provider not found")),
        post(
            "PATCH /api/tool-providers/:providerId/connections/:connectionId",
            "/api/tool-providers/flow-provider/connections/flow-connection",
            json!({"label":"Renamed connection"}),
        )
        .status(&[404])
        .has("/error", json!("Provider not found")),
        post(
            "POST /api/channels/:platform/connect",
            "/api/channels/slack/connect",
            json!({}),
        )
        .status(&[501]).has("/error", json!("Not implemented")).has("/operation", json!("CONNECT_CHANNEL_ROUTE")),
        post(
            "POST /api/channels/:platform/:agentId/reconcile",
            "/api/channels/slack/flow-agent/reconcile",
            json!({}),
        )
        .status(&[501]).has("/error", json!("Not implemented")).has("/operation", json!("RECONCILE_CHANNEL_ROUTE")),
        post(
            "POST /api/channels/:platform/:agentId/disconnect",
            "/api/channels/slack/flow-agent/disconnect",
            json!({}),
        )
        .status(&[501]).has("/error", json!("Not implemented")).has("/operation", json!("DISCONNECT_CHANNEL_ROUTE")),
        post(
            "POST /api/vault/requests/submit",
            "/api/vault/requests/submit",
            json!({}),
        )
        .status(&[501]).has("/error", json!("Not implemented")).has("/operation", json!("SUBMIT_VAULT_REQUEST_ROUTE")),
        post(
            "POST /api/memory/threads",
            "/api/memory/threads?agentId=flow-agent",
            json!({"threadId":"flow-thread","resourceId":"flow-resource","title":"Flow thread","metadata":{"k":"v"}}),
        )
        .status(&[200])
        .save("flow_thread", "/id")
        .has("/title", json!("Flow thread"))
        .read("/api/memory/threads/flow-thread?agentId=flow-agent", "/resourceId", json!("flow-resource")),
        post(
            "POST /api/memory/threads",
            "/api/memory/threads?agentId=flow-agent",
            json!({"threadId":"flow-thread-2","resourceId":"flow-resource","title":"Flow thread two"}),
        )
        .status(&[200])
        .save("flow_thread_2", "/id"),
        post(
            "POST /api/memory/save-messages",
            "/api/memory/save-messages?agentId=flow-agent",
            json!({"messages":[{"id":"flow-m1","role":"user","content":{"format":2,"parts":[{"type":"text","text":"hi"}]},"threadId":"{flow_thread}","resourceId":"flow-resource","createdAt":"2027-01-01T00:00:00Z"}]}),
        )
        .status(&[200])
        .read("/api/memory/threads/{flow_thread}/messages?agentId=flow-agent", "/messages/0/id", json!("flow-m1")),
        post(
            "POST /api/memory/save-messages",
            "/api/memory/save-messages?agentId=flow-agent",
            json!({}),
        )
        .status(&[400])
        .has("/error", json!("Messages should be an array")),
        post(
            "POST /api/memory/save-messages",
            "/api/memory/save-messages?agentId=flow-agent",
            json!({"messages":[{"id":"flow-m9","role":"user","content":{"format":2,"parts":[{"type":"text","text":"hi"}]},"threadId":"00000000-0000-4000-8000-000000000001","resourceId":"flow-resource","createdAt":"2027-01-01T00:00:00Z"}]}),
        )
        .status(&[404]).has("/error", json!("Thread 00000000-0000-4000-8000-000000000001 not found")),
        post(
            "POST /api/memory/threads/:threadId/clone",
            "/api/memory/threads/{flow_thread}/clone?agentId=flow-agent",
            json!({"newThreadId":"flow-clone","resourceId":"flow-resource","title":"Flow clone"}),
        )
        .status(&[200])
        .has("/thread/id", json!("flow-clone"))
        .read("/api/memory/threads/flow-clone?agentId=flow-agent", "/title", json!("Flow clone")),
        post(
            "POST /api/memory/threads/:threadId/clone",
            "/api/memory/threads/00000000-0000-4000-8000-000000000001/clone?agentId=flow-agent",
            json!({"resourceId":"flow-resource"}),
        )
        .status(&[404]).has("/error", json!("Thread not found")),
        post(
            "POST /api/memory/threads/:threadId/branch",
            "/api/memory/threads/{flow_thread}/branch?agentId=flow-agent",
            json!({"branchPointMessageId":"flow-m1","title":"Flow branch"}),
        )
        .status(&[200])
        .has("/thread/title", json!("Flow branch")),
        post(
            "POST /api/memory/threads/:threadId/transfer",
            "/api/memory/threads/{flow_thread_2}/transfer?agentId=flow-agent",
            json!({"resourceId":"flow-resource-2"}),
        )
        .status(&[200])
        .read("/api/memory/threads/{flow_thread_2}?agentId=flow-agent", "/resourceId", json!("flow-resource-2")),
        post(
            "POST /api/memory/threads/:threadId/transfer",
            "/api/memory/threads/{flow_thread_2}/transfer?agentId=flow-agent",
            json!({}),
        )
        .status(&[400]).has("/error", json!("Invalid request body")).has("/issues/0/field", json!("resourceId")),
        post(
            "POST /api/memory/threads/:threadId/working-memory",
            "/api/memory/threads/{flow_thread}/working-memory?agentId=flow-agent",
            json!({"workingMemory":"# Notes","resourceId":"flow-resource","memoryConfig":{"workingMemory":{"enabled":true,"scope":"resource"}}}),
        )
        .status(&[200])
        .has("/success", json!(true))
        .read("/api/memory/threads/{flow_thread}/working-memory?agentId=flow-agent&resourceId=flow-resource&memoryConfig=%7B%22workingMemory%22%3A%7B%22enabled%22%3Atrue%2C%22scope%22%3A%22resource%22%7D%7D", "/workingMemory", json!("# Notes")),
        post(
            "POST /api/memory/threads/:threadId/working-memory",
            "/api/memory/threads/{flow_thread}/working-memory?agentId=flow-agent",
            json!({"resourceId":"flow-resource"}),
        )
        .status(&[400]).has("/error", json!("Invalid request body")).has("/issues/0/field", json!("workingMemory")),
        post(
            "POST /api/memory/observational-memory/buffer-status",
            "/api/memory/observational-memory/buffer-status",
            json!({"agentId":"flow-agent","resourceId":"flow-resource","threadId":"{flow_thread}"}),
        )
        .status(&[200])
        .has("/record", json!(null)),
        post(
            "POST /api/memory/observational-memory/buffer-status",
            "/api/memory/observational-memory/buffer-status",
            json!({"resourceId":"flow-resource"}),
        )
        .status(&[400]).has("/error", json!("Invalid request body")).has("/issues/0/field", json!("agentId")),
        post(
            "POST /api/memory/messages/delete",
            "/api/memory/messages/delete?agentId=flow-agent",
            json!({"messageIds":["flow-m1"]}),
        )
        .status(&[200])
        .has("/success", json!(true))
        .read("/api/memory/threads/{flow_thread}/messages?agentId=flow-agent", "/total", json!(0)),
        post(
            "POST /api/memory/messages/delete",
            "/api/memory/messages/delete?agentId=flow-agent",
            json!({}),
        )
        .status(&[400]).has("/error", json!("Invalid request body")).has("/issues/0/field", json!("messageIds")),
        post(
            "POST /api/memory/network/threads",
            "/api/memory/network/threads?agentId=flow-agent",
            json!({"resourceId":"flow-resource","title":"Flow network thread","metadata":{"k":"v"}}),
        )
        .status(&[200])
        .save("network_thread", "/id")
        .has("/title", json!("Flow network thread")),
        post(
            "PATCH /api/memory/network/threads/:threadId",
            "/api/memory/network/threads/{network_thread}?agentId=flow-agent",
            json!({"title":"Renamed network thread","resourceId":"flow-resource"}),
        )
        .status(&[200])
        .has("/title", json!("Renamed network thread")),
        post(
            "POST /api/memory/network/save-messages",
            "/api/memory/network/save-messages?agentId=flow-agent",
            json!({"messages":[{"id":"nm1","role":"user","content":{"format":2,"parts":[{"type":"text","text":"hi"}]},"threadId":"{network_thread}","resourceId":"flow-resource","createdAt":"2027-01-01T00:00:00Z"}]}),
        )
        .status(&[200])
        .read("/api/memory/threads/{network_thread}/messages?agentId=flow-agent", "/messages/0/id", json!("nm1")),
        post(
            "POST /api/memory/network/messages/delete",
            "/api/memory/network/messages/delete?agentId=flow-agent",
            json!({"messageIds":["nm1"]}),
        )
        .status(&[200])
        .read("/api/memory/threads/{network_thread}/messages?agentId=flow-agent", "/total", json!(0)),
        post("POST /api/datasets", "/api/datasets", json!({"name":"Flow Dataset"}))
            .status(&[200])
            .save("flow_dataset", "/id")
            .has("/name", json!("Flow Dataset"))
            .read("/api/datasets/{flow_dataset}", "/name", json!("Flow Dataset")),
        post("POST /api/datasets", "/api/datasets", json!({}))
            .status(&[400]).has("/error", json!("Invalid request body")).has("/issues/0/field", json!("name")),
        post(
            "POST /api/datasets/:datasetId/items",
            "/api/datasets/{flow_dataset}/items",
            json!({"input":{"name":"Ada"},"groundTruth":{"greeting":"Hello, Ada!"}}),
        )
        .status(&[200])
        .save("flow_item", "/id")
        .read("/api/datasets/{flow_dataset}/items", "/items/0/groundTruth/greeting", json!("Hello, Ada!")),
        post(
            "POST /api/datasets/:datasetId/items",
            "/api/datasets/00000000-0000-4000-8000-000000000001/items",
            json!({"input":{"name":"Ada"}}),
        )
        .status(&[404]).has("/error", json!("Dataset not found")),
        post(
            "PATCH /api/datasets/:datasetId/items/:itemId",
            "/api/datasets/{flow_dataset}/items/{flow_item}",
            json!({"groundTruth":{"greeting":"Hello, Ada Lovelace!"}}),
        )
        .status(&[200])
        .has("/groundTruth/greeting", json!("Hello, Ada Lovelace!"))
        .read("/api/datasets/{flow_dataset}/items", "/items/0/groundTruth/greeting", json!("Hello, Ada Lovelace!")),
        post(
            "PATCH /api/datasets/:datasetId/items/:itemId",
            "/api/datasets/{flow_dataset}/items/00000000-0000-4000-8000-000000000001",
            json!({"groundTruth":{"greeting":"x"}}),
        )
        .status(&[404]).has("/error", json!("Item not found: 00000000-0000-4000-8000-000000000001")),
        post(
            "POST /api/datasets/:datasetId/items/batch",
            "/api/datasets/{flow_dataset}/items/batch",
            json!({"items":[{"input":{"name":"Grace"},"groundTruth":{"greeting":"Hello, Grace!"}}]}),
        )
        .status(&[200])
        .has("/count", json!(1))
        .read("/api/datasets/{flow_dataset}/items", "/items/0/groundTruth/greeting", json!("Hello, Grace!")),
        post(
            "POST /api/datasets/:datasetId/items/batch",
            "/api/datasets/{flow_dataset}/items/batch",
            json!({}),
        )
        .status(&[400]).has("/error", json!("Invalid request body")).has("/issues/0/field", json!("items")),
        post(
            "POST /api/datasets/:datasetId/experiments",
            "/api/datasets/{flow_dataset}/experiments",
            json!({"start":false}),
        )
        .status(&[200])
        .save("flow_exp_a", "/experimentId")
        .has("/status", json!("running"))
        .read("/api/datasets/{flow_dataset}/experiments/{flow_exp_a}", "/status", json!("running")),
        post(
            "POST /api/datasets/:datasetId/experiments",
            "/api/datasets/{flow_dataset}/experiments",
            json!({"start":false}),
        )
        .status(&[200])
        .save("flow_exp_b", "/experimentId"),
        post(
            "POST /api/datasets/:datasetId/experiments",
            "/api/datasets/00000000-0000-4000-8000-000000000001/experiments",
            json!({"start":false}),
        )
        .status(&[404]).has("/error", json!("Dataset not found")),
        post(
            "PATCH /api/datasets/:datasetId/experiments/:experimentId",
            "/api/datasets/{flow_dataset}/experiments/{flow_exp_a}",
            json!({"name":"Renamed experiment"}),
        )
        .status(&[200])
        .has("/name", json!("Renamed experiment"))
        .read("/api/datasets/{flow_dataset}/experiments/{flow_exp_a}", "/name", json!("Renamed experiment")),
        post(
            "PATCH /api/datasets/:datasetId/experiments/:experimentId",
            "/api/datasets/{flow_dataset}/experiments/00000000-0000-4000-8000-000000000001",
            json!({"name":"x"}),
        )
        .status(&[404]).has("/error", json!("Experiment not found: 00000000-0000-4000-8000-000000000001")),
        post(
            "POST /api/datasets/:datasetId/experiments/:experimentId/results",
            "/api/datasets/{flow_dataset}/experiments/{flow_exp_a}/results",
            json!({"itemId":"{flow_item}","output":{"greeting":"Hello"}}),
        )
        .status(&[200])
        .save("flow_result", "/id")
        .read("/api/datasets/{flow_dataset}/experiments/{flow_exp_a}/results", "/results/0/output/greeting", json!("Hello")),
        post(
            "POST /api/datasets/:datasetId/experiments/:experimentId/results",
            "/api/datasets/{flow_dataset}/experiments/00000000-0000-4000-8000-000000000001/results",
            json!({"itemId":"{flow_item}","output":{}}),
        )
        .status(&[404]).has("/error", json!("Experiment not found: 00000000-0000-4000-8000-000000000001")),
        post(
            "PATCH /api/datasets/:datasetId/experiments/:experimentId/results/:resultId",
            "/api/datasets/{flow_dataset}/experiments/{flow_exp_a}/results/{flow_result}",
            json!({"status":"reviewed"}),
        )
        .status(&[200])
        .has("/status", json!("reviewed"))
        .read("/api/datasets/{flow_dataset}/experiments/{flow_exp_a}/results", "/results/0/status", json!("reviewed")),
        post(
            "PATCH /api/datasets/:datasetId/experiments/:experimentId/results/:resultId",
            "/api/datasets/{flow_dataset}/experiments/{flow_exp_a}/results/{flow_result}",
            json!({"status":"bogus"}),
        )
        .status(&[400]).has("/error", json!("Invalid request body")).has("/issues/0/field", json!("status")),
        post(
            "POST /api/datasets/:datasetId/experiments/:experimentId/items/:itemId/run",
            "/api/datasets/{flow_dataset}/experiments/{flow_exp_a}/items/{flow_item}/run",
            json!({}),
        )
        .status(&[400]).has("/error", json!("Experiment {flow_exp_a} has no target; ingest results via submitExperimentResult instead")),
        post(
            "POST /api/datasets/:datasetId/compare",
            "/api/datasets/{flow_dataset}/compare",
            json!({"experimentIds":["{flow_exp_a}","{flow_exp_b}"]}),
        )
        .status(&[200])
        .has("/baselineId", json!("{flow_exp_a}")),
        post(
            "POST /api/datasets/:datasetId/compare",
            "/api/datasets/{flow_dataset}/compare",
            json!({"experimentIds":["{flow_exp_a}"]}),
        )
        .status(&[400]).has("/error", json!("Invalid request body")).has("/issues/0/field", json!("experimentIds")),
        post(
            "POST /api/datasets/:datasetId/experiments/:experimentId/finalize",
            "/api/datasets/{flow_dataset}/experiments/{flow_exp_a}/finalize",
            json!({}),
        )
        .status(&[200])
        .has("/status", json!("completed"))
        .read("/api/datasets/{flow_dataset}/experiments/{flow_exp_a}", "/status", json!("completed")),
        post(
            "POST /api/datasets/:datasetId/experiments/:experimentId/finalize",
            "/api/datasets/{flow_dataset}/experiments/00000000-0000-4000-8000-000000000001/finalize",
            json!({}),
        )
        .status(&[404]).has("/error", json!("Experiment not found: 00000000-0000-4000-8000-000000000001")),
        post(
            "POST /api/datasets/:datasetId/generate-items",
            "/api/datasets/{flow_dataset}/generate-items",
            json!({"modelId":"not-a-model","prompt":"greeting test items","count":1}),
        )
        .status(&[500]).text("Attempted to parse provider/model").text("not-a-model"),
        post(
            "POST /api/datasets/cluster-failures",
            "/api/datasets/cluster-failures",
            json!({"modelId":"not-a-model","items":[{"id":"failed-1","input":{"request":"refund"},"error":"duplicate charge","scores":{"accuracy":0.1}}],"availableTags":["billing"]}),
        )
        .status(&[500]).text("Attempted to parse provider/model").text("not-a-model"),
        post(
            "POST /api/datasets/cluster-failures",
            "/api/datasets/cluster-failures",
            json!({"modelId":"not-a-model","items":[]}),
        )
        .status(&[400]).has("/error", json!("Invalid request body")).has("/issues/0/field", json!("items")),
    ]
}
