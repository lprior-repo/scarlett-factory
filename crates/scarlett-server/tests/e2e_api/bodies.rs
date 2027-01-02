use serde_json::{Value, json};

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
        ("POST", "/api/v1/variables") => json!({"name":"SWEEP","value":"v"}),
        ("PUT", "/api/v1/variables/*") => json!({"value":"v"}),
        ("POST", "/api/v1/secrets") => json!({"name":"SWEEP","value":"v","type":"token"}),
        ("POST", "/api/v1/runs") => {
            json!({"version":1,"cwd":"/work","target":{"path":"e2e.fabro"},"workflows":{"e2e.fabro":{"source":"digraph e2e { start [shape=Mdiamond]; exit [shape=Msquare]; start -> exit }","files":{}}}})
        }
        _ => return None,
    })
}
