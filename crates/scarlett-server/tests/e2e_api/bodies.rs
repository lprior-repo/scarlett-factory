use serde_json::{Value, json};

use super::Kind;

pub const ADDITIONAL_CASES: &[(&str, &str, Kind)] = &[
    ("GET", "/api/v1/classifiers", Kind::Read),
    ("POST", "/api/v1/classifiers", Kind::Write),
    ("GET", "/api/v1/classifiers/{id}", Kind::Read),
    ("GET", "/api/v1/classifiers/by-name/{name}", Kind::Read),
    ("POST", "/api/v1/classifiers/{id}/classify", Kind::Write),
    ("DELETE", "/api/v1/classifiers/{id}", Kind::Write),
    ("GET", "/api/v1/gateways", Kind::Read),
    ("GET", "/api/memory/configurations", Kind::Read),
    ("GET", "/web/factory/projects/:id/cost-approvals", Kind::Read),
    ("GET", "/web/factory/projects/:id/cost-budgets", Kind::Read),
    ("GET", "/web/factory/projects/:id/cost-routing", Kind::Read),
    ("GET", "/web/factory/projects/:id/events", Kind::Read),
    ("GET", "/web/factory/projects/:id/routing-recommendations", Kind::Read),
    ("POST", "/web/factory/projects/:id/cost-approvals/:approvalId/approve", Kind::Write),
    ("POST", "/web/factory/projects/:id/cost-approvals/:approvalId/dismiss", Kind::Write),
    ("POST", "/web/factory/projects/:id/cost-budgets", Kind::Write),
    ("POST", "/web/factory/projects/:id/routing-recommendations/:recommendationId/approve", Kind::Write),
    ("POST", "/web/factory/projects/:id/routing-recommendations/:recommendationId/dismiss", Kind::Write),
    ("PUT", "/web/factory/projects/:id/cost-budgets/:budgetId", Kind::Write),
    ("DELETE", "/web/factory/projects/:id/cost-budgets/:budgetId", Kind::Write),
    ("POST", "/api/agents/:agentId/prepare", Kind::Write),
    ("POST", "/api/datasets/:datasetId/experiments/:experimentId/cancel", Kind::Write),
    ("POST", "/api/datasets/:datasetId/start-experiment", Kind::Write),
    ("POST", "/api/tool-providers/:providerId/tools/:toolSlug/execute", Kind::Write),
];

pub fn project_case(method: &str, path: &str) -> bool {
    ADDITIONAL_CASES.iter().any(|(verb, template, _)| {
        *verb == method && template.starts_with("/web/factory/projects/") && super::normalize(template) == path
    })
}

pub fn raw_body(method: &str, path: &str) -> Option<&'static [u8]> {
    match (method, path) {
        ("PUT", "/api/v1/runs/*/artifacts/content/*" | "/api/v1/runs/*/sandbox/file")
        | ("POST", "/api/v1/runs/*/blobs") => Some(b"sweep content"),
        _ => None,
    }
}

pub fn no_body(method: &str, path: &str) -> bool {
    matches!((method, path), ("POST",
        "/api/v1/health/diagnostics" | "/api/v1/models/*/test" | "/api/v1/providers/test"
        | "/api/v1/runs/*/approve" | "/api/v1/runs/*/archive" | "/api/v1/runs/*/cancel"
        | "/api/v1/runs/*/pause" | "/api/v1/runs/*/retry" | "/api/v1/runs/*/unarchive"
        | "/api/v1/runs/*/unpause" | "/api/v1/sessions/*/turns/*/interrupt"
        | "/api/datasets/*/experiments/*/cancel"))
}

pub fn body(method: &str, normalized_path: &str) -> Option<Value> {
    let agent = || json!({"name":"sweep","instructions":"Answer.","model":{"provider":"scripted","name":"scripted"}});
    Some(match (method, normalized_path) {
        ("POST", "/api/stored/agents") => agent(),
        ("PATCH", "/api/stored/agents/*") => json!({"description":"sweep"}),
        ("POST", "/api/stored/skills") => {
            json!({"name":"sweep","description":"d","instructions":"i"})
        }
        ("PATCH", "/api/stored/skills/*") => json!({"description":"sweep"}),
        ("POST", "/api/stored/workspaces") => json!({"name":"sweep"}),
        ("PATCH", "/api/stored/workspaces/*") => json!({"description":"sweep"}),
        ("POST", "/api/stored/mcp-clients") => {
            json!({"name":"sweep","servers":{"s":{"type":"http","url":"https://example.invalid/mcp"}}})
        }
        ("PATCH", "/api/stored/mcp-clients/*") => json!({"description":"sweep"}),
        ("POST", "/api/stored/prompt-blocks") => json!({"name":"sweep","content":"hello"}),
        ("PATCH", "/api/stored/prompt-blocks/*") => json!({"description":"sweep"}),
        ("POST", "/api/stored/scorers") => {
            json!({"name":"sweep","type":"llm-judge","instructions":"rate"})
        }
        ("PATCH", "/api/stored/scorers/*") => json!({"description":"sweep"}),
        ("POST", "/api/datasets") => json!({"name":"sweep"}),
        ("PATCH", "/api/datasets/*") => json!({"description":"sweep"}),
        ("POST", "/api/memory/threads") => json!({"resourceId":"sweep"}),
        ("PATCH", "/api/memory/threads/*") => json!({"title":"sweep"}),
        ("POST", "/api/schedules") => json!({"agentId":"sweep","prompt":"x","cron":"0 0 1 1 *"}),
        ("PATCH", "/api/schedules/*") => json!({"prompt":"sweep"}),
        ("POST", "/api/channels/*/connect") => json!({"agentId":"sweep"}),
        ("POST", "/api/v1/providers/*/credentials/test") => json!({"api_key":"sweep-test-key"}),
        ("POST", "/api/v1/runs/*/pair") => json!({"stage_id":"writer@1"}),
        ("POST", "/api/v1/runs/*/pair/*/messages") => json!({"text":"hello"}),
        ("POST", "/api/v1/runs/*/pull_request") => json!({"force":false}),
        ("PUT", "/api/v1/runs/*/pull_request") => json!({"html_url":"https://github.com/scarlett/factory/pull/1"}),
        ("POST", "/api/v1/runs/*/pull_request/merge") => json!({"method":"merge"}),
        ("POST", "/api/v1/system/prune/runs") => json!({"dry_run":true}),
        ("POST", "/api/v1/variables") => json!({"name":"SWEEP","value":"v"}),
        ("PUT", "/api/v1/variables/*") => json!({"value":"v"}),
        ("POST", "/api/v1/secrets") => json!({"name":"SWEEP","value":"v","type":"token"}),
        ("POST", "/api/v1/runs") => {
            json!({"version":1,"cwd":"/work","target":{"path":"e2e.yaml"},"workflows":{"e2e.yaml":{"source":"version: scarlett/v1\nname: e2e\nwhen:\n  manual: {}\nsteps:\n  - id: wait\n    run: sleep 120\n","files":{}}}})
        }
        ("POST", "/api/background-tasks/*/resume") => json!({"resumeData":{"answer":"Paris"}}),
        ("POST", "/api/editor/builder/registries/*/install") => json!({"owner":"example","repo":"skills","skillName":"demo"}),
        ("POST", "/api/editor/workflow-builder/stream") => json!({"messages":[{"role":"user","content":"Create a workflow"}],"model":"openai/gpt-4o-mini"}),
        ("POST", "/api/processors/*/execute") => json!({"phase":"inputStep","messages":[{"role":"user","content":"Review this patch."}]}),
        ("POST", "/api/scores") => json!({"score":{"id":"sweep-score","scorerId":"sweep-scorer","entityId":"sweep-entity","entityType":"CUSTOM","runId":"sweep-run","traceId":"sweep-trace","spanId":"sweep-span","score":0.75,"source":"LIVE","input":{"question":"q"},"output":{"answer":"a"},"scorer":{"name":"sweep-scorer"}}}),
        ("POST", "/api/stored/skills/*/publish") => json!({"skillPath":"sweep-skill"}),
        ("POST", "/api/tools/*/execute") => json!({"data":{}}),
        ("POST", "/api/v1/completions") => json!({"provider":"missing-provider","model":"m","stream":false,"messages":[{"role":"user","content":[{"type":"text","text":"hi"}]}]}),
        ("POST", "/api/v1/conversations") => json!({"agent_id":"sweep","resource_id":"sweep-resource"}),
        ("POST", "/api/v1/responses") => json!({"agent_id":"missing-sweep-agent","input":"Hello","store":false}),
        ("POST", "/api/v1/insights/execute") => json!({"sql":"SELECT 1 AS one"}),
        ("POST", "/api/v1/insights/queries") => json!({"name":"sweep query","sql":"SELECT 1 AS one"}),
        ("PUT", "/api/v1/insights/queries/*") => json!({"name":"updated query","sql":"SELECT 2 AS two"}),
        ("PUT", "/api/v1/mcp-servers/*") => json!({"display_name":"Sweep server","transport":{"type":"http","url":"https://example.invalid/mcp","headers":{}},"startup_timeout_secs":10,"tool_timeout_secs":10}),
        ("POST", "/api/v1/runs/*/deny") => json!({"reason":"Needs review"}),
        ("POST", "/api/v1/runs/*/fork" | "/api/v1/runs/*/rewind") => json!({"target":"prepare"}),
        ("POST", "/api/v1/runs/*/interrupt") => json!({"text":"Stop for review"}),
        ("POST", "/api/v1/runs/*/preview") => json!({"port":8080,"expires_in_secs":60,"signed":false}),
        ("POST", "/api/v1/runs/*/questions/*/answer") => json!({"kind":"text","text":"approved"}),
        ("POST", "/api/v1/runs/*/sessions") => json!({"title":"Sweep session"}),
        ("POST", "/api/v1/sessions/*/turns") => json!({"input":"Read the work item"}),
        ("POST", "/api/v1/runs/*/ssh") => json!({"ttl_minutes":5}),
        ("POST", "/api/v1/runs/*/start") => json!({"resume":false}),
        ("POST", "/api/v1/runs/*/steer") => json!({"text":"Review the changes","interrupt":false}),
        ("PUT", "/web/user-sessions/*/visibility") => json!({"visibility":"private"}),
        ("POST", "/api/v1/classifiers") => json!({"name":"sweep-priority","provider":"scripted","model":"scripted","instructions":"Assign urgency.","labels":["normal","urgent"]}),
        ("POST", "/api/v1/classifiers/*/classify") => json!({"input":"The service is unavailable"}),
        ("POST", "/web/factory/projects/*/cost-budgets") => json!({"tier":"cheap","unit":"microUsd","period":"daily","limit":"3000"}),
        ("PUT", "/web/factory/projects/*/cost-budgets/*") => json!({"expectedRevision":1,"limit":"4000"}),
        ("DELETE", "/web/factory/projects/*/cost-budgets/*") | ("POST", "/web/factory/projects/*/cost-approvals/*/approve") => json!({"expectedRevision":1}),
        ("POST", "/web/factory/projects/*/cost-approvals/*/dismiss" | "/web/factory/projects/*/routing-recommendations/*/dismiss") => json!({"expectedRevision":1,"reason":"Keep the current policy"}),
        ("POST", "/web/factory/projects/*/routing-recommendations/*/approve") => json!({"expectedRevision":1,"proposedModelId":"scripted/scripted"}),
        ("POST", "/api/agents/*/prepare") => json!({"messages":"Summarize this work item"}),
        ("POST", "/api/datasets/*/start-experiment") => json!({"id":"sweep-experiment","name":"Sweep experiment","start":true,"targetType":"workflow","targetId":"sweep-workflow"}),
        ("POST", "/api/tool-providers/*/tools/*/execute") => json!({"connectionId":"sweep-connection","arguments":{"query":"status"}}),
        _ => return None,
    })
}
