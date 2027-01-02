use serde_json::{Value, json};

use super::{Step, get, post};

fn environment(provider: &str, label: &str) -> Value {
    json!({
        "provider": provider,
        "cwd": null,
        "image": {"docker": "alpine:3.20", "dockerfile": null},
        "resources": {"cpu": 2, "memory": "2GB", "disk": "10GB"},
        "network": {"mode": "allow_all", "allow": []},
        "lifecycle": {"preserve": false, "stop_on_terminal": true, "auto_stop": null},
        "labels": {"team": label},
        "env": {"GREETING": "hello"}
    })
}

pub fn steps() -> Vec<Step> {
    let mut create = environment("docker", "a");
    create["id"] = json!("flow-env");
    let mut bad = create.clone();
    bad["id"] = json!("Bad Id");
    vec![
        post("POST /api/v1/environments", "/api/v1/environments", bad)
            .status(&[400])
            .text("invalid environment id:")
            .text("Bad Id"),
        post("POST /api/v1/environments", "/api/v1/environments", create)
            .status(&[201])
            .has("/id", json!("flow-env"))
            .has("/labels/team", json!("a"))
            .has("/resources/cpu", json!(2))
            .save("env_revision", "/revision")
            .read("/api/v1/environments/flow-env", "/labels/team", json!("a")),
        post(
            "PUT /api/v1/environments/{id}",
            "/api/v1/environments/flow-env",
            environment("docker", "b"),
        )
        .header("if-match", "{env_revision}")
        .has("/labels/team", json!("b"))
        .read("/api/v1/environments/flow-env", "/labels/team", json!("b")),
        post(
            "POST /api/v1/automations",
            "/api/v1/automations",
            json!({"id":"Bad Id","name":"x","environment_id":"flow-env",
                "target":{"kind":"none"},"workflow":"dependency-update",
                "triggers":[{"id":"manual","type":"api","enabled":true}]}),
        )
        .status(&[400])
        .text("invalid automation id:")
        .text("Bad Id"),
        post(
            "POST /api/v1/automations",
            "/api/v1/automations",
            json!({
                "id": "flow-automation",
                "name": "Flow automation",
                "description": "created by e2e",
                "environment_id": "flow-env",
                "target": {"kind": "none"},
                "workflow": "dependency-update",
                "triggers": [
                    {"id": "manual", "type": "api", "enabled": true},
                    {"id": "nightly", "type": "schedule", "enabled": false, "expression": "0 3 * * *"}
                ]
            }),
        )
        .status(&[201])
        .has("/id", json!("flow-automation"))
        .has("/triggers/1/expression", json!("0 3 * * *"))
        .read("/api/v1/automations/flow-automation", "/name", json!("Flow automation")),
        post(
            "PUT /api/v1/automations/{id}",
            "/api/v1/automations/flow-automation",
            json!({
                "name": "Flow automation renamed",
                "description": null,
                "environment_id": "flow-env",
                "target": {"kind": "none"},
                "workflow": "dependency-update",
                "triggers": [{"id": "manual", "type": "api", "enabled": true}]
            }),
        )
        .has("/name", json!("Flow automation renamed"))
        .read("/api/v1/automations/flow-automation", "/name", json!("Flow automation renamed"))
        .read("/api/v1/automations/flow-automation", "/triggers/0/id", json!("manual")),
        Step::new("POST /api/v1/automations/{id}/runs", "/api/v1/automations/flow-automation/runs", None)
            .status(&[201])
            .save("automation_run", "/id"),
        get("/api/v1/automations/flow-automation/runs"),
    ]
}
