use serde_json::json;

use super::{Step, post};

const VALID_YAML: &str = "version: scarlett/v1\nname: example\nwhen:\n  manual: {}\nsteps:\n  - id: start\n    step: noop\n";

fn manifest(source: &str) -> serde_json::Value {
    json!({
        "version": 1,
        "cwd": "/work",
        "target": {"path": "workflow.yaml"},
        "workflows": {"workflow.yaml": {"source": source, "files": {}}},
        "parent_id": null,
        "title": null,
        "goal": null
    })
}

fn create_run(name: &'static str) -> Step {
    post("POST /api/v1/runs", "/api/v1/runs", manifest(VALID_YAML))
        .status(&[201])
        .save(name, "/id")
}

pub fn steps() -> Vec<Step> {
    vec![
        post(
            "POST /api/v1/validate",
            "/api/v1/validate",
            manifest(VALID_YAML),
        )
        .has("/ok", json!(true)),
        post(
            "POST /api/v1/validate",
            "/api/v1/validate",
            manifest("not a workflow"),
        )
        .status(&[422])
        .has("/errors/0/code", json!("workflow_source_unsupported")),
        post(
            "POST /api/v1/preflight",
            "/api/v1/preflight",
            manifest(VALID_YAML),
        )
        .has("/ok", json!(true)),
        post(
            "POST /api/v1/workflow-versions",
            "/api/v1/workflow-versions",
            json!({
                "entrypoint": "workflow.yaml",
                "files": {"workflow.yaml": VALID_YAML},
                "workflow_dependencies": {}
            }),
        )
        .status(&[201])
        .save("runs_version", "/workflow_version_id"),
        post(
            "POST /api/v1/workflow-versions",
            "/api/v1/workflow-versions",
            json!({"entrypoint": 7}),
        )
        .status(&[422])
        .has("/errors/0/code", json!("workflow_version_invalid")),
        post(
            "POST /api/v1/graph/render",
            "/api/v1/graph/render",
            json!({
                "manifest": manifest(VALID_YAML),
                "format": "svg",
                "direction": "lr"
            }),
        ),
        create_run("runs_a"),
        create_run("runs_b"),
        create_run("runs_c"),
        Step::new(
            "PATCH /api/v1/runs/{id}",
            "/api/v1/runs/{runs_a}",
            Some(json!({"title": "Flow runs renamed"})),
        )
        .has("/title", json!("Flow runs renamed"))
        .read("/api/v1/runs/{runs_a}", "/title", json!("Flow runs renamed")),
        post(
            "PUT /api/v1/runs/{id}/parent",
            "/api/v1/runs/{runs_b}/parent",
            json!({"parent_id": "{runs_a}"}),
        )
        .read("/api/v1/runs/{runs_a}", "/children_count", json!(1)),
        post(
            "POST /api/v1/runs/archive",
            "/api/v1/runs/archive",
            json!({"run_ids": ["{runs_a}"]}),
        )
        .has("/summary/requested", json!(1))
        .has("/summary/succeeded", json!(1)),
        post(
            "POST /api/v1/runs/archive",
            "/api/v1/runs/archive",
            json!({"run_ids": []}),
        )
        .status(&[400]).has("/errors/0/detail", json!("run_ids must contain at least one run ID.")),
        post(
            "POST /api/v1/runs/unarchive",
            "/api/v1/runs/unarchive",
            json!({"run_ids": ["{runs_a}"]}),
        )
        .has("/summary/succeeded", json!(1)),
        post(
            "POST /api/v1/runs/delete",
            "/api/v1/runs/delete",
            json!({"run_ids": ["{runs_c}"], "force": true}),
        )
        .has("/summary/succeeded", json!(1)),
        post(
            "POST /api/v1/mcp-servers",
            "/api/v1/mcp-servers",
            json!({
                "id": "flow-mcp",
                "display_name": "Flow MCP",
                "description": null,
                "transport": {"type": "stdio", "command": ["echo", "hi"], "env": {}},
                "startup_timeout_secs": 5,
                "tool_timeout_secs": 30
            }),
        )
        .status(&[201])
        .has("/id", json!("flow-mcp"))
        .has("/transport/type", json!("stdio"))
        .read("/api/v1/mcp-servers/flow-mcp", "/display_name", json!("Flow MCP")),
        post(
            "POST /api/v1/providers/{provider}/credentials/test",
            "/api/v1/providers/nope/credentials/test",
            json!({"api_key": ""}),
        )
        .status(&[400]).has("/errors/0/detail", json!("api_key is required")),
        post(
            "POST /api/v1/providers/{provider}/credentials/test",
            "/api/v1/providers/nope/credentials/test",
            json!({"api_key": "flow-test-key"}),
        )
        .status(&[404]).has("/errors/0/detail", json!("Provider not found: nope")),
    ]
}
