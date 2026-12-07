#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    reason = "test helpers fail loudly on malformed fixtures"
)]
//! Replays `fixtures/session_tools.json`, captured from the original JS
//! (`tools/session-tools.js` via its installed dist; `titleFrom` and
//! `unrunnableModelError` are module-private and were evaluated from their verbatim
//! source). Capture method: rust/MAP.md ("mastra-agent tools (slice 3)").

use std::collections::BTreeSet;

use mastra_agent::session_tools::{
    ModelCatalog, SessionRow, ToolScope, parse_start_input, parse_switch_input, requested_model,
    start_preflight_error, switch_preflight_error, title_from, unrunnable_model_error,
};
use serde_json::Value;

const FIXTURES: &str = include_str!("fixtures/session_tools.json");

fn text(value: &Value, key: &str) -> String {
    value[key].as_str().unwrap().to_owned()
}

fn scope_of(value: &Value) -> ToolScope {
    ToolScope {
        org_id: text(value, "orgId"),
        factory_project_id: text(value, "factoryProjectId"),
        user_id: text(value, "userId"),
        session_id: text(value, "sessionId"),
        interactive: value["interactive"].as_bool().unwrap(),
    }
}

fn row_of(value: &Value) -> Option<SessionRow> {
    value.as_object()?;
    Some(SessionRow {
        org_id: text(value, "orgId"),
        factory_project_id: value["factoryProjectId"].as_str().map(str::to_owned),
        user_id: text(value, "userId"),
        origin_session_id: value["originSessionId"].as_str().map(str::to_owned),
    })
}

#[test]
fn session_tool_fixtures_replay_against_original_js() {
    let fixtures: Value = serde_json::from_str(FIXTURES).unwrap();
    replay_titles(&fixtures);
    replay_model_errors(&fixtures);
    replay_schemas(&fixtures);
    replay_refusals(&fixtures);
}

fn replay_titles(fixtures: &Value) {
    let titles = fixtures["titleFrom"].as_array().unwrap();
    assert_eq!(titles.len(), 13);
    for case in titles {
        let prompt = case["input"]["prompt"].as_str().unwrap();
        assert_eq!(
            title_from(prompt),
            case["expected"].as_str().unwrap(),
            "titleFrom: {}",
            case["name"]
        );
    }
}

fn replay_model_errors(fixtures: &Value) {
    let errors = fixtures["unrunnableModelError"].as_array().unwrap();
    assert_eq!(errors.len(), 5);
    for case in errors {
        let catalog = &case["input"]["catalog"];
        let known: BTreeSet<String> = catalog["known"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v.as_str().unwrap().to_owned())
            .collect();
        let usable: Vec<String> = catalog["usable"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v.as_str().unwrap().to_owned())
            .collect();
        let model = ModelCatalog {
            usable,
            known,
            scope_label: match catalog["scopeLabel"].as_str().unwrap() {
                "server" => "server",
                "Factory" => "Factory",
                "session owner" => "session owner",
                other => panic!("unexpected scope label {other}"),
            },
        };
        assert_eq!(
            unrunnable_model_error(case["input"]["modelId"].as_str().unwrap(), &model),
            case["expected"].as_str().unwrap(),
            "unrunnableModelError: {}",
            case["name"]
        );
    }
}

fn replay_schemas(fixtures: &Value) {
    let schemas = fixtures["schemas"].as_array().unwrap();
    assert_eq!(schemas.len(), 23);
    for case in schemas {
        let args = &case["input"]["args"];
        let got = match case["input"]["tool"].as_str().unwrap() {
            "switch" => parse_switch_input(args),
            "start" => parse_start_input(args),
            other => panic!("unexpected tool {other}"),
        };
        let expected = &case["expected"];
        if expected["ok"].as_bool().unwrap() {
            assert_eq!(
                got.as_ref(),
                Some(&expected["value"]),
                "schema: {}",
                case["name"]
            );
        } else {
            assert!(got.is_none(), "schema should refuse: {}", case["name"]);
        }
    }
}

fn replay_refusals(fixtures: &Value) {
    let refusals = fixtures["refusals"].as_array().unwrap();
    assert_eq!(refusals.len(), 10);
    for case in refusals {
        let input = &case["input"];
        let scope = scope_of(&input["scope"]);
        let row = row_of(&input["row"]);
        let messaging = input["messaging"].as_bool().unwrap();
        let session_id = input["args"]["sessionId"].as_str().unwrap_or("");
        let got = match input["tool"].as_str().unwrap() {
            "factory_switch_session_model" => {
                switch_preflight_error(&scope, session_id, row.as_ref(), || messaging)
            }
            "factory_start_session" => start_preflight_error(
                row.is_some(),
                input["sourceControl"].as_bool().unwrap(),
                messaging,
            ),
            other => panic!("unexpected tool {other}"),
        };
        assert_eq!(
            got,
            Some(case["expected"]["error"].as_str().unwrap()),
            "refusal: {}",
            case["name"]
        );
    }
}

#[test]
fn requested_model_refuses_explicit_and_drops_inherited_unrunnable() {
    let catalog = ModelCatalog {
        usable: vec!["a/1".to_owned()],
        known: BTreeSet::from(["a/1".to_owned(), "b/2".to_owned()]),
        scope_label: "session owner",
    };
    assert_eq!(requested_model(None, Some("b/2"), &catalog), Ok(None));
    assert_eq!(
        requested_model(None, Some("a/1"), &catalog),
        Ok(Some("a/1".to_owned()))
    );
    assert_eq!(
        requested_model(Some("b/2"), None, &catalog),
        Err(unrunnable_model_error("b/2", &catalog))
    );
}

#[test]
fn scope_label_and_resource_ids_follow_original_branches() {
    use mastra_agent::session_tools::{
        kickoff_resource_id, parent_resource_id, tenant_scope_label,
    };
    assert_eq!(tenant_scope_label(None), "session owner");
    assert_eq!(tenant_scope_label(Some("factory")), "Factory");
    assert_eq!(kickoff_resource_id(true, "u1", "p1"), "u1");
    assert_eq!(kickoff_resource_id(false, "u1", "p1"), "p1");
    assert_eq!(parent_resource_id(None, Some("r"), "s"), "s");
    assert_eq!(parent_resource_id(Some("t"), None, "s"), "s");
    assert_eq!(parent_resource_id(Some("t"), Some("r"), "s"), "r");
}
