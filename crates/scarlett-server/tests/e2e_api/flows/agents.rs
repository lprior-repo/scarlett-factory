use serde_json::{json, Value};

use super::{Step, get, post};

const AGENT: &str = "flow-agent";
const CLONE: &str = "flow-agent-clone";
const STORED: &str = "/api/stored/agents";

fn no_body(op: &'static str, path: &str) -> Step {
    Step::new(op, path, None)
}

fn stream(op: &'static str, path: &str, body: Value) -> Step {
    post(op, path, body).status(&[200, 500])
}

fn model_call(op: &'static str, path: &str, body: Value) -> Step {
    post(op, path, body).status(&[500])
}

pub fn steps() -> Vec<Step> {
    let agent = format!("{STORED}/{AGENT}");
    let mut steps = vec![
        post("POST /api/stored/agents", STORED, json!({
            "id": AGENT,
            "name": "Flow agent",
            "instructions": "Write release notes",
            "model": {"provider": "openai", "name": "gpt-4o-mini"},
            "modelList": [
                {"id": "primary", "provider": "openai", "modelId": "gpt-4o-mini", "enabled": true, "maxRetries": 0},
                {"id": "backup", "provider": "anthropic", "modelId": "claude-3-5-haiku", "enabled": true, "maxRetries": 1}
            ]
        }))
        .has("/id", json!(AGENT)),
        post("POST /api/agents/:agentId/clone", &format!("/api/agents/{AGENT}/clone"), json!({
            "newId": CLONE,
            "newName": "Flow agent clone",
            "metadata": {"team": "release"}
        }))
        .status(&[200, 201]),
        post("POST /api/agents/:agentId/model", &format!("/api/agents/{AGENT}/model"), json!({
            "provider": "openai",
            "modelId": "gpt-4o"
        }))
        .read(&format!("/api/agents/{AGENT}"), "/modelId", json!("gpt-4o")),
        post("POST /api/agents/:agentId/models/:modelConfigId", &format!("/api/agents/{AGENT}/models/backup"), json!({
            "model": {"provider": "anthropic", "modelId": "claude-3-5-haiku", "modelVersion": "2024-10-22"},
            "maxRetries": 2,
            "enabled": true
        })),
        post("POST /api/agents/:agentId/models/reorder", &format!("/api/agents/{AGENT}/models/reorder"), json!({
            "reorderedModelIds": ["backup", "primary"]
        })),
        no_body("POST /api/agents/:agentId/model/reset", &format!("/api/agents/{AGENT}/model/reset")),
        post("POST /api/agents/:agentId/instructions/enhance", &format!("/api/agents/{AGENT}/instructions/enhance"), json!({
            "instructions": "Write release notes"
        }))
        .status(&[200, 500]),
        post("POST /api/agents/:agentId/speak", &format!("/api/agents/{AGENT}/speak"), json!({
            "text": "Release notes are ready",
            "speakerId": "default",
            "options": {"format": "mp3"}
        }))
        .status(&[200, 500]),
        post("POST /api/agents/:agentId/voice/speak", &format!("/api/agents/{AGENT}/voice/speak"), json!({
            "text": "Release notes are ready",
            "speakerId": "default",
            "options": {"format": "mp3"}
        }))
        .status(&[200, 500]),
        post("POST /api/agents/:agentId/listen", &format!("/api/agents/{AGENT}/listen"), json!({
            "audio": "",
            "options": {"language": "en"}
        }))
        .status(&[200, 400, 500]),
        post("POST /api/agents/:agentId/voice/listen", &format!("/api/agents/{AGENT}/voice/listen"), json!({
            "audio": "",
            "options": {"language": "en"}
        }))
        .status(&[200, 400, 500]),
        post("POST /api/agents/:agentId/observe", &format!("/api/agents/{AGENT}/observe"), json!({
            "runId": "flow-run",
            "offset": 0
        }))
        .status(&[200, 404]),
        post("POST /api/agents/:agentId/recover", &format!("/api/agents/{AGENT}/recover"), json!({
            "runId": "flow-run"
        }))
        .status(&[200, 404]),
        post("POST /api/agents/:agentId/runs/:runId/abort", &format!("/api/agents/{AGENT}/runs/flow-run/abort"), json!({})),
        post("POST /api/agents/:agentId/threads/abort", &format!("/api/agents/{AGENT}/threads/abort"), json!({
            "threadId": "flow-thread"
        }))
        .status(&[200, 404]),
        post("POST /api/agents/:agentId/threads/signals/cancel", &format!("/api/agents/{AGENT}/threads/signals/cancel"), json!({
            "threadId": "flow-thread"
        }))
        .status(&[200, 404]),
        post("POST /api/agents/:agentId/threads/subscribe", &format!("/api/agents/{AGENT}/threads/subscribe"), json!({
            "threadId": "flow-thread"
        }))
        .status(&[200, 404]),
        post("PUT /api/agents/:agentId/threads/:threadId/objective", &format!("/api/agents/{AGENT}/threads/flow-thread/objective"), json!({
            "objective": "Ship the release notes",
            "judgeModelId": "primary",
            "maxRuns": 3
        }))
        .status(&[200, 404]),
        post("PATCH /api/agents/:agentId/threads/:threadId/objective", &format!("/api/agents/{AGENT}/threads/flow-thread/objective"), json!({
            "status": "paused",
            "judgeModelId": "primary",
            "maxRuns": 3
        }))
        .status(&[200, 404]),
        post("POST /api/agents/:agentId/signals", &format!("/api/agents/{AGENT}/signals"), json!({
            "type": "user-message",
            "contents": "continue"
        }))
        .status(&[200, 400, 404]),
        post("POST /api/agents/:agentId/queue-signal", &format!("/api/agents/{AGENT}/queue-signal"), json!({
            "type": "user-message",
            "contents": "continue"
        }))
        .status(&[200, 400, 404]),
        post("POST /api/agents/:agentId/queue-message", &format!("/api/agents/{AGENT}/queue-message"), json!({
            "messages": "Write release notes",
            "threadId": "flow-thread"
        }))
        .status(&[200, 400, 404]),
        post("POST /api/agents/:agentId/tools/:toolId/execute", &format!("/api/agents/{AGENT}/tools/echo/execute"), json!({
            "data": {"text": "hello"}
        }))
        .status(&[200, 404]),
        post("POST /api/agents/:agentId/browser/stream-ticket", &format!("/api/agents/{AGENT}/browser/stream-ticket"), json!({
            "sessionId": "flow-browser"
        }))
        .status(&[200, 400, 404]),
        post("POST /api/agents/:agentId/browser/close", &format!("/api/agents/{AGENT}/browser/close"), json!({
            "sessionId": "flow-browser"
        }))
        .status(&[200, 404]),
        post("POST /api/stored/agents/:agentId/versions", &format!("{agent}/versions"), json!({
            "changeMessage": "Initial version"
        }))
        .status(&[200, 201])
        .save("version", "/version/id"),
        no_body("POST /api/stored/agents/:agentId/versions/:versionId/activate", &format!("{agent}/versions/{{version}}/activate"))
            .status(&[200]),
        no_body("POST /api/stored/agents/:agentId/versions/:versionId/restore", &format!("{agent}/versions/{{version}}/restore"))
            .status(&[200]),
        post("POST /api/stored/agents/:storedAgentId/change-request", &format!("{agent}/change-request"), json!({
            "changeMessage": "Tighten the instructions",
            "userName": "flow-owner"
        }))
        .status(&[200, 201]),
        post("POST /api/stored/agents/:storedAgentId/export", &format!("{agent}/export"), json!({
            "instructions": "Write release notes"
        }))
        .status(&[200]),
        post("PUT /api/stored/agents/:storedAgentId/favorite", &format!("{agent}/favorite"), json!({
            "favorite": true
        }))
        .status(&[200]),
        post("POST /api/stored/agents/preview-instructions", "/api/stored/agents/preview-instructions", json!({
            "blocks": [{"type": "prompt_block_ref", "id": "missing-block"}],
            "context": {"user": {"name": "Flow"}}
        }))
        .status(&[200, 400, 404]),
    ];
    steps.extend(stored_resources());
    steps.extend(generation());
    steps.extend(builder());
    steps.push(get(&format!("/api/agents/{AGENT}")).has("/modelId", json!("gpt-4o")));
    steps
}

fn stored_resources() -> Vec<Step> {
    let mcp = "/api/stored/mcp-clients/flow-mcp/versions";
    let prompt = "/api/stored/prompt-blocks/flow-prompt/versions";
    let scorer = "/api/stored/scorers/flow-scorer/versions";
    let change = json!({"changeMessage": "Initial"});
    vec![
        post("POST /api/stored/mcp-clients/:mcpClientId/versions", mcp, change.clone()).status(&[200, 201, 404]),
        no_body("POST /api/stored/mcp-clients/:mcpClientId/versions/:versionId/activate", &format!("{mcp}/flow-version/activate")).status(&[200, 404]),
        no_body("POST /api/stored/mcp-clients/:mcpClientId/versions/:versionId/restore", &format!("{mcp}/flow-version/restore")).status(&[200, 404]),
        post("POST /api/stored/prompt-blocks/:promptBlockId/versions", prompt, change.clone()).status(&[200, 201, 404]),
        no_body("POST /api/stored/prompt-blocks/:promptBlockId/versions/:versionId/activate", &format!("{prompt}/flow-version/activate")).status(&[200, 404]),
        no_body("POST /api/stored/prompt-blocks/:promptBlockId/versions/:versionId/restore", &format!("{prompt}/flow-version/restore")).status(&[200, 404]),
        post("POST /api/stored/scorers/:scorerId/versions", scorer, change).status(&[200, 201, 404]),
        no_body("POST /api/stored/scorers/:scorerId/versions/:versionId/activate", &format!("{scorer}/flow-version/activate")).status(&[200, 404]),
        no_body("POST /api/stored/scorers/:scorerId/versions/:versionId/restore", &format!("{scorer}/flow-version/restore")).status(&[200, 404]),
        post("PUT /api/stored/skills/:storedSkillId/favorite", "/api/stored/skills/flow-skill/favorite", json!({"favorite": true})).status(&[200, 404]),
        post("POST /api/stored/skills/:storedSkillId/publish", "/api/stored/skills/flow-skill/publish", json!({})).status(&[200, 404]),
        post("POST /api/stored/workflows", "/api/stored/workflows", json!({
            "id": "flow-workflow",
            "name": "Flow workflow",
            "steps": []
        }))
        .status(&[200, 201, 400]),
    ]
}

fn generation() -> Vec<Step> {
    let a = format!("/api/agents/{AGENT}");
    let msg = json!({"messages": "Write release notes", "maxSteps": 1});
    vec![
        model_call("POST /api/agents/:agentId/generate", &format!("{a}/generate"), msg.clone()),
        model_call("POST /api/agents/:agentId/generate-legacy", &format!("{a}/generate-legacy"), msg.clone()),
        model_call("POST /api/agents/:agentId/generate/vnext", &format!("{a}/generate/vnext"), msg.clone()),
        stream("POST /api/agents/:agentId/stream", &format!("{a}/stream"), msg.clone()),
        stream("POST /api/agents/:agentId/stream-legacy", &format!("{a}/stream-legacy"), msg.clone()),
        stream("POST /api/agents/:agentId/stream-until-idle", &format!("{a}/stream-until-idle"), msg.clone()),
        stream("POST /api/agents/:agentId/stream/ui", &format!("{a}/stream/ui"), msg.clone()),
        stream("POST /api/agents/:agentId/stream/vnext", &format!("{a}/stream/vnext"), msg.clone()),
        stream("POST /api/agents/:agentId/stream/vnext/ui", &format!("{a}/stream/vnext/ui"), msg.clone()),
        stream("POST /api/agents/:agentId/streamVNext", &format!("{a}/streamVNext"), msg.clone()),
        stream("POST /api/agents/:agentId/send-message", &format!("{a}/send-message"), msg.clone()),
        stream("POST /api/agents/:agentId/network", &format!("{a}/network"), msg.clone()),
        stream("POST /api/agents/:agentId/resume-stream", &format!("{a}/resume-stream"), json!({"runId": "flow-run", "resumeData": {"approved": true}})),
        stream("POST /api/agents/:agentId/resume-stream-until-idle", &format!("{a}/resume-stream-until-idle"), json!({"runId": "flow-run", "resumeData": {"approved": true}})),
        stream("POST /api/agents/:agentId/send-tool-approval", &format!("{a}/send-tool-approval"), json!({"runId": "flow-run", "toolCallId": "flow-call", "approved": true})),
        stream("POST /api/agents/:agentId/approve-tool-call", &format!("{a}/approve-tool-call"), json!({"runId": "flow-run", "toolCallId": "flow-call"})),
        stream("POST /api/agents/:agentId/decline-tool-call", &format!("{a}/decline-tool-call"), json!({"runId": "flow-run", "toolCallId": "flow-call"})),
        stream("POST /api/agents/:agentId/approve-tool-call-generate", &format!("{a}/approve-tool-call-generate"), json!({"runId": "flow-run", "toolCallId": "flow-call"})),
        stream("POST /api/agents/:agentId/decline-tool-call-generate", &format!("{a}/decline-tool-call-generate"), json!({"runId": "flow-run", "toolCallId": "flow-call"})),
        stream("POST /api/agents/:agentId/approve-network-tool-call", &format!("{a}/approve-network-tool-call"), json!({"runId": "flow-run", "toolCallId": "flow-call"})),
        stream("POST /api/agents/:agentId/decline-network-tool-call", &format!("{a}/decline-network-tool-call"), json!({"runId": "flow-run", "toolCallId": "flow-call"})),
        post("POST /api/a2a/:agentId", &format!("/api/a2a/{AGENT}"), json!({
            "jsonrpc": "2.0",
            "id": "flow-1",
            "method": "message/send",
            "params": {"message": {"role": "user", "parts": [{"kind": "text", "text": "hi"}], "messageId": "flow-msg"}}
        }))
        .status(&[200, 400, 500]),
    ]
}

fn builder() -> Vec<Step> {
    let base = "/api/agent-builder/workflow-builder";
    let input = json!({"inputData": {"action": "create", "workflowName": "flow-builder", "description": "Pause"}, "requestContext": {"controller": {"session": {"modelId": "openai/gpt-4o-mini"}}}});
    vec![
        post("POST /api/agent-builder/:actionId/create-run", &format!("{base}/create-run?runId=flow-builder-run"), input.clone())
            .status(&[200, 500]),
        post("POST /api/agent-builder/:actionId/observe", &format!("{base}/observe?runId=flow-builder-run"), json!({})).status(&[200, 404]),
        post("POST /api/agent-builder/:actionId/observe-stream-legacy", &format!("{base}/observe-stream-legacy?runId=flow-builder-run"), json!({})).status(&[200, 404]),
        post("POST /api/agent-builder/:actionId/resume", &format!("{base}/resume?runId=flow-builder-run"), json!({"resumeData": {"approved": true}})).status(&[200, 404]),
        post("POST /api/agent-builder/:actionId/resume-async", &format!("{base}/resume-async?runId=flow-builder-run"), json!({"resumeData": {"approved": true}})).status(&[200, 404]),
        post("POST /api/agent-builder/:actionId/resume-no-wait", &format!("{base}/resume-no-wait?runId=flow-builder-run"), json!({"resumeData": {"approved": true}})).status(&[200, 404]),
        post("POST /api/agent-builder/:actionId/resume-stream", &format!("{base}/resume-stream?runId=flow-builder-run"), json!({"resumeData": {"approved": true}})).status(&[200, 404]),
        post("POST /api/agent-builder/:actionId/runs/:runId/cancel", &format!("{base}/runs/flow-builder-run/cancel"), json!({})).status(&[200, 404]),
        post("POST /api/agent-builder/:actionId/start", &format!("{base}/start?runId=flow-builder-run"), input.clone()).status(&[200, 500]),
        post("POST /api/agent-builder/:actionId/start-async", &format!("{base}/start-async?runId=flow-builder-run"), input.clone()).status(&[200, 500]),
        post("POST /api/agent-builder/:actionId/stream", &format!("{base}/stream"), input.clone()).status(&[200, 500]),
        post("POST /api/agent-builder/:actionId/stream-legacy", &format!("{base}/stream-legacy"), input).status(&[200, 500]),
    ]
}
