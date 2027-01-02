use serde_json::{json, Value};

use super::{Step, get, post};

const AGENT: &str = "flow-agent";
const CLONE: &str = "flow-agent-clone";
const STORED: &str = "/api/stored/agents";

fn no_body(op: &'static str, path: &str) -> Step {
    Step::new(op, path, None)
}

fn stream(op: &'static str, path: &str, body: Value) -> Step {
    post(op, path, body).status(&[200]).text("data:")
}

fn model_call(op: &'static str, path: &str, body: Value) -> Step {
    post(op, path, body).has("/text", json!("scripted reply"))
}

pub fn steps() -> Vec<Step> {
    let agent = format!("{STORED}/{AGENT}");
    let mut steps = vec![
        post("POST /web/config/custom-providers", "/web/config/custom-providers", json!({
            "name": "scripted",
            "url": "{provider_url}",
            "apiKey": "scripted-key",
            "models": ["scripted"]
        }))
        .local(),
        post("POST /api/stored/agents", STORED, json!({
            "id": AGENT,
            "name": "Flow agent",
            "instructions": "Write release notes",
            "model": {"provider": "scripted", "name": "scripted"},
            "autoPublish": true
        }))
        .has("/id", json!(AGENT))
        .read(&agent, "/name", json!("Flow agent")),
        post("POST /api/agents/:agentId/clone", &format!("/api/agents/{AGENT}/clone"), json!({
            "newId": CLONE,
            "newName": "Flow agent clone",
            "metadata": {"team": "release"}
        }))
        .status(&[201])
        .has("/id", json!(CLONE)),
        post("POST /api/agents/:agentId/model", &format!("/api/agents/{AGENT}/model"), json!({
            "provider": "openai",
            "modelId": "gpt-4o"
        }))
        .read(&format!("/api/agents/{AGENT}"), "/modelId", json!("gpt-4o")),
        post("POST /api/agents/:agentId/models/:modelConfigId", &format!("/api/agents/{AGENT}/models/backup"), json!({
            "model": {"provider": "anthropic", "modelId": "claude-3-5-haiku", "modelVersion": "2024-10-22"},
            "maxRetries": 2,
            "enabled": true
        }))
        .status(&[200])
        .has("/message", json!("Model updated in model list")),
        post("POST /api/agents/:agentId/models/reorder", &format!("/api/agents/{AGENT}/models/reorder"), json!({
            "reorderedModelIds": ["backup", "primary"]
        }))
        .status(&[200])
        .has("/message", json!("Model list reordered")),
        no_body("POST /api/agents/:agentId/model/reset", &format!("/api/agents/{AGENT}/model/reset"))
            .status(&[200])
            .has("/message", json!("Agent model reset to original")),
        post("POST /api/agents/:agentId/instructions/enhance", &format!("/api/agents/{AGENT}/instructions/enhance"), json!({
            "instructions": "Write release notes"
        }))
        .status(&[502])
        .has("/error", json!("Invalid response from model provider")),
        post("POST /api/agents/:agentId/speak", &format!("/api/agents/{AGENT}/speak"), json!({
            "text": "Release notes are ready",
            "speakerId": "default",
            "options": {"format": "mp3"}
        }))
        .status(&[400])
        .has("/error", json!("No voice provider configured")),
        post("POST /api/agents/:agentId/voice/speak", &format!("/api/agents/{AGENT}/voice/speak"), json!({
            "text": "Release notes are ready",
            "speakerId": "default",
            "options": {"format": "mp3"}
        }))
        .status(&[400])
        .has("/error", json!("No voice provider configured")),
        post("POST /api/agents/:agentId/listen", &format!("/api/agents/{AGENT}/listen"), json!({
            "audio": "",
            "options": {"language": "en"}
        }))
        .status(&[400])
        .has("/error", json!("Invalid audio data.")),
        post("POST /api/agents/:agentId/voice/listen", &format!("/api/agents/{AGENT}/voice/listen"), json!({
            "audio": "",
            "options": {"language": "en"}
        }))
        .status(&[400])
        .has("/error", json!("Invalid audio data.")),
        post("POST /api/agents/:agentId/observe", &format!("/api/agents/{AGENT}/observe"), json!({
            "runId": "flow-run",
            "offset": 0
        }))
        .status(&[404])
        .has("/error", json!("Run not found")),
        post("POST /api/agents/:agentId/recover", &format!("/api/agents/{AGENT}/recover"), json!({
            "runId": "flow-run"
        }))
        .status(&[400])
        .has("/error", json!("Agent does not support recover. Only agents on a durable or evented execution engine can recover runs.")),
        post("POST /api/agents/:agentId/runs/:runId/abort", &format!("/api/agents/{AGENT}/runs/flow-run/abort"), json!({}))
            .status(&[404])
            .has("/error", json!("Run not found")),
        post("POST /api/agents/:agentId/threads/abort", &format!("/api/agents/{AGENT}/threads/abort"), json!({
            "threadId": "flow-thread"
        }))
        .status(&[404])
        .has("/error", json!("Thread not found")),
        post("POST /api/agents/:agentId/threads/signals/cancel", &format!("/api/agents/{AGENT}/threads/signals/cancel"), json!({
            "threadId": "flow-thread"
        }))
        .status(&[400])
        .has("/error", json!("Invalid request body")),
        post("POST /api/agents/:agentId/threads/subscribe", &format!("/api/agents/{AGENT}/threads/subscribe"), json!({
            "threadId": "flow-thread"
        }))
        .status(&[404])
        .has("/error", json!("Thread not found")),
        post("PUT /api/agents/:agentId/threads/:threadId/objective", &format!("/api/agents/{AGENT}/threads/flow-thread/objective"), json!({
            "objective": "Ship the release notes",
            "judgeModelId": "primary",
            "maxRuns": 3
        }))
        .status(&[404])
        .has("/error", json!(format!("agent controller \"{AGENT}\" not found"))),
        post("PATCH /api/agents/:agentId/threads/:threadId/objective", &format!("/api/agents/{AGENT}/threads/flow-thread/objective"), json!({
            "status": "paused",
            "judgeModelId": "primary",
            "maxRuns": 3
        }))
        .status(&[404])
        .has("/error", json!(format!("agent controller \"{AGENT}\" not found"))),
        post("POST /api/agents/:agentId/signals", &format!("/api/agents/{AGENT}/signals"), json!({
            "type": "user-message",
            "contents": "continue"
        }))
        .status(&[404])
        .has("/error", json!("Session not found")),
        post("POST /api/agents/:agentId/queue-signal", &format!("/api/agents/{AGENT}/queue-signal"), json!({
            "type": "user-message",
            "contents": "continue"
        }))
        .status(&[404])
        .has("/error", json!("Session not found")),
        post("POST /api/agents/:agentId/queue-message", &format!("/api/agents/{AGENT}/queue-message"), json!({
            "messages": "Write release notes",
            "threadId": "flow-thread"
        }))
        .status(&[404])
        .has("/error", json!("Session not found")),
        post("POST /api/agents/:agentId/tools/:toolId/execute", &format!("/api/agents/{AGENT}/tools/echo/execute"), json!({
            "data": {"text": "hello"}
        }))
        .status(&[404])
        .has("/error", json!("Tool not found")),
        post("POST /api/agents/:agentId/browser/stream-ticket", &format!("/api/agents/{AGENT}/browser/stream-ticket"), json!({
            "sessionId": "flow-browser"
        }))
        .status(&[404])
        .has("/error", json!("No browser session for this agent")),
        post("POST /api/agents/:agentId/browser/close", &format!("/api/agents/{AGENT}/browser/close"), json!({
            "sessionId": "flow-browser"
        }))
        .status(&[404])
        .has("/error", json!("No browser session for this agent")),
        post("POST /api/stored/agents/:agentId/versions", &format!("{agent}/versions"), json!({
            "changeMessage": "Initial version"
        }))
        .save("version", "/id")
        .has("/changeMessage", json!("Initial version")),
        no_body("POST /api/stored/agents/:agentId/versions/:versionId/activate", &format!("{agent}/versions/{{version}}/activate"))
            .has("/success", json!(true)),
        no_body("POST /api/stored/agents/:agentId/versions/:versionId/restore", &format!("{agent}/versions/{{version}}/restore"))
            .has("/changeMessage", json!("Restored from version 1")),
        post("POST /api/stored/agents/:storedAgentId/change-request", &format!("{agent}/change-request"), json!({
            "changeMessage": "Tighten the instructions",
            "userName": "flow-owner"
        }))
        .status(&[400])
        .has("/error", json!("Source control provider cannot open change requests")),
        post("POST /api/stored/agents/:storedAgentId/export", &format!("{agent}/export"), json!({}))
            .has("/agentId", json!(AGENT)),
        no_body("PUT /api/stored/agents/:storedAgentId/favorite", &format!("{agent}/favorite"))
            .has("/favorited", json!(true)),
        post("POST /api/stored/agents/preview-instructions", "/api/stored/agents/preview-instructions", json!({
            "blocks": [{"type": "prompt_block_ref", "id": "missing-block"}],
            "context": {"user": {"name": "Flow"}}
        }))
        .status(&[200])
        .has("/result", json!("")),
    ];
    steps.extend(stored_resources());
    steps.extend(generation());
    steps.extend(builder());
    steps.push(get(&format!("/api/agents/{AGENT}")).has("/modelId", json!("gpt-4o")));
    steps
}

fn stored_resources() -> Vec<Step> {
    let change = json!({"changeMessage": "Second"});
    let mut steps = Vec::new();
    steps.push(
        post("POST /api/stored/mcp-clients", "/api/stored/mcp-clients", json!({
            "id": "flow-mcp",
            "name": "Flow MCP",
            "servers": {"echo": {"type": "stdio", "command": "echo", "args": ["hi"]}}
        }))
        .has("/id", json!("flow-mcp"))
        .read("/api/stored/mcp-clients/flow-mcp?status=draft", "/name", json!("Flow MCP")),
    );
    steps.push(
        post("POST /api/stored/prompt-blocks", "/api/stored/prompt-blocks", json!({
            "id": "flow-prompt",
            "name": "Flow prompt",
            "content": "Be brief."
        }))
        .has("/id", json!("flow-prompt"))
        .read("/api/stored/prompt-blocks/flow-prompt?status=draft", "/content", json!("Be brief.")),
    );
    steps.push(
        post("POST /api/stored/scorers", "/api/stored/scorers", json!({
            "id": "flow-scorer",
            "name": "Flow scorer",
            "type": "llm-judge",
            "model": {"provider": "scripted", "name": "scripted"},
            "instructions": "Score 0 or 1."
        }))
        .has("/id", json!("flow-scorer"))
        .read("/api/stored/scorers/flow-scorer?status=draft", "/instructions", json!("Score 0 or 1.")),
    );
    steps.push(
        post("POST /api/stored/skills", "/api/stored/skills", json!({
            "id": "flow-skill",
            "name": "flow-skill",
            "description": "Flow skill",
            "instructions": "Do the flow."
        }))
        .has("/id", json!("flow-skill"))
        .read("/api/stored/skills/flow-skill?status=draft", "/instructions", json!("Do the flow.")),
    );
    for (kind, id, save) in [
        ("mcp-clients", "flow-mcp", "flow_mcp_version"),
        ("prompt-blocks", "flow-prompt", "flow_prompt_version"),
        ("scorers", "flow-scorer", "flow_scorer_version"),
    ] {
        let base = format!("/api/stored/{kind}/{id}/versions");
        let (create, activate, restore) = match kind {
            "mcp-clients" => (
                "POST /api/stored/mcp-clients/:mcpClientId/versions",
                "POST /api/stored/mcp-clients/:mcpClientId/versions/:versionId/activate",
                "POST /api/stored/mcp-clients/:mcpClientId/versions/:versionId/restore",
            ),
            "prompt-blocks" => (
                "POST /api/stored/prompt-blocks/:promptBlockId/versions",
                "POST /api/stored/prompt-blocks/:promptBlockId/versions/:versionId/activate",
                "POST /api/stored/prompt-blocks/:promptBlockId/versions/:versionId/restore",
            ),
            _ => (
                "POST /api/stored/scorers/:scorerId/versions",
                "POST /api/stored/scorers/:scorerId/versions/:versionId/activate",
                "POST /api/stored/scorers/:scorerId/versions/:versionId/restore",
            ),
        };
        steps.push(
            post(create, &base, change.clone())
                .save(save, "/id")
                .has("/changeMessage", json!("Second"))
                .read(&format!("{base}/{{{save}}}"), "/changeMessage", json!("Second")),
        );
        steps.push(
            no_body(activate, &format!("{base}/{{{save}}}/activate"))
                .has("/success", json!(true))
                .has("/message", json!("Version 2 is now active")),
        );
        steps.push(
            no_body(restore, &format!("{base}/{{{save}}}/restore"))
                .has("/changeMessage", json!("Restored from version 2")),
        );
    }
    steps.push(
        no_body("PUT /api/stored/skills/:storedSkillId/favorite", "/api/stored/skills/flow-skill/favorite")
            .has("/favorited", json!(true))
            .has("/favoriteCount", json!(1)),
    );
    steps.push(
        post("POST /api/stored/workflows", "/api/stored/workflows", json!({
            "id": "flow-workflow",
            "name": "Flow workflow",
            "steps": []
        }))
        .status(&[400])
        .has("/error", json!("Invalid request body")),
    );
    steps
}

fn generation() -> Vec<Step> {
    let a = format!("/api/agents/{AGENT}");
    let msg = json!({"messages":[{"role":"user","content":"Write release notes"}],"maxSteps":1});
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
        .has("/id", json!("flow-1"))
        .has("/result/status/state", json!("completed"))
        .text("scripted reply"),
    ]
}

fn builder() -> Vec<Step> {
    let base = "/api/agent-builder/workflow-builder";
    let input = json!({"inputData": {"action": "create", "workflowName": "flow-builder", "description": "Pause"}, "requestContext": {"controller": {"session": {"modelId": "openai/gpt-4o-mini"}}}});
    vec![
        post("POST /api/agent-builder/:actionId/create-run", &format!("{base}/create-run?runId=flow-builder-run"), input.clone())
            .status(&[400])
            .has("/error", json!("Workflow builder project root is not configured")),
        post("POST /api/agent-builder/:actionId/observe", &format!("{base}/observe?runId=flow-builder-run"), json!({})).status(&[404]).has("/error", json!("Workflow run not found")),
        post("POST /api/agent-builder/:actionId/observe-stream-legacy", &format!("{base}/observe-stream-legacy?runId=flow-builder-run"), json!({})).status(&[404]).has("/error", json!("Workflow run not found")),
        post("POST /api/agent-builder/:actionId/resume", &format!("{base}/resume?runId=flow-builder-run"), json!({"resumeData": {"approved": true}})).status(&[400]).has("/error", json!("Workflow builder project root is not configured")),
        post("POST /api/agent-builder/:actionId/resume-async", &format!("{base}/resume-async?runId=flow-builder-run"), json!({"resumeData": {"approved": true}})).status(&[400]).has("/error", json!("Workflow builder project root is not configured")),
        post("POST /api/agent-builder/:actionId/resume-no-wait", &format!("{base}/resume-no-wait?runId=flow-builder-run"), json!({"resumeData": {"approved": true}})).status(&[400]).has("/error", json!("Workflow builder project root is not configured")),
        post("POST /api/agent-builder/:actionId/resume-stream", &format!("{base}/resume-stream?runId=flow-builder-run"), json!({"resumeData": {"approved": true}})).status(&[400]).has("/error", json!("Workflow builder project root is not configured")),
        post("POST /api/agent-builder/:actionId/runs/:runId/cancel", &format!("{base}/runs/flow-builder-run/cancel"), json!({})).status(&[404]).has("/error", json!("Workflow run not found")),
        post("POST /api/agent-builder/:actionId/start", &format!("{base}/start?runId=flow-builder-run"), input.clone()).status(&[400]).has("/error", json!("Workflow builder project root is not configured")),
        post("POST /api/agent-builder/:actionId/start-async", &format!("{base}/start-async?runId=flow-builder-run"), input.clone()).status(&[400]).has("/error", json!("Workflow builder project root is not configured")),
        post("POST /api/agent-builder/:actionId/stream", &format!("{base}/stream"), input.clone()).status(&[400]).has("/error", json!("Workflow builder project root is not configured")),
        post("POST /api/agent-builder/:actionId/stream-legacy", &format!("{base}/stream-legacy"), input).status(&[400]).has("/error", json!("Workflow builder project root is not configured")),
    ]
}
