//! Replays `tests/fixtures/platform_source_id.json`, captured from the installed
//! `integrations/platform/linear/source-id.js` under Node 20.20.2. Each scenario
//! compares the exact output: the encoded id, or the decoded fields, or the error text.

use factory_linear::error::LinearError;
use factory_linear::platform_source_id::{
    PlatformLinearSource, decode_team, encode_project, encode_team, parse_source_id,
};
use serde_json::{Value, json};

const FIXTURE: &str = include_str!("fixtures/platform_source_id.json");

fn str_field<'a>(input: &'a Value, key: &str) -> &'a str {
    input[key].as_str().unwrap_or_default()
}

fn ok(value: Value) -> Value {
    json!({ "ok": true, "value": value })
}

fn err(message: &str) -> Value {
    json!({ "ok": false, "error": message })
}

fn run(input: &Value) -> Value {
    let source_id = str_field(input, "sourceId");
    match input["op"].as_str().unwrap_or_default() {
        "encodeProject" => ok(json!(encode_project(
            str_field(input, "workspaceId"),
            str_field(input, "projectId")
        ))),
        "encodeTeam" => ok(json!(encode_team(
            str_field(input, "workspaceId"),
            str_field(input, "teamId")
        ))),
        "decodeTeam" => match decode_team(source_id) {
            Ok(team) => ok(json!({ "workspaceId": team.workspace_id, "teamId": team.team_id })),
            Err(e) => err(&e.to_string()),
        },
        "parse" => match parse_source_id(source_id) {
            Ok(PlatformLinearSource::Project(p)) => ok(json!({
                "kind": "project", "workspaceId": p.workspace_id, "projectId": p.project_id
            })),
            Ok(PlatformLinearSource::Team(t)) => ok(json!({
                "kind": "team", "workspaceId": t.workspace_id, "teamId": t.team_id
            })),
            Err(e) => err(&e.to_string()),
        },
        _ => json!(null),
    }
}

#[test]
fn platform_source_id_fixture_replays_exactly() -> Result<(), LinearError> {
    let fixture: Value =
        serde_json::from_str(FIXTURE).map_err(|e| LinearError::Transport(e.to_string()))?;
    let scenarios = fixture["scenarios"].as_array().ok_or(LinearError::NoData)?;
    assert!(!scenarios.is_empty());
    for scenario in scenarios {
        let name = scenario["name"].as_str().unwrap_or_default();
        assert_eq!(
            run(&scenario["input"]),
            scenario["output"],
            "scenario {name}"
        );
    }
    Ok(())
}
