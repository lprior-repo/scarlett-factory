//! Replays the JS-captured Jira client fixtures (`api.json`): every request the
//! original `JiraApiClient` put on the wire, and every outcome it produced.

use std::cell::RefCell;
use std::collections::VecDeque;

use factory_jira::api::{JiraApiClient, JiraConfig, SearchOptions};
use factory_jira::error::JiraError;
use factory_jira::transport::{JiraTransport, RawResponse, Request};
use serde_json::{Map, Value, json};

struct Replay {
    responses: RefCell<VecDeque<RawResponse>>,
    requests: RefCell<Vec<Request>>,
}

impl JiraTransport for Replay {
    fn send(&self, request: &Request) -> Result<RawResponse, String> {
        self.requests.borrow_mut().push(request.clone());
        self.responses
            .borrow_mut()
            .pop_front()
            .ok_or_else(|| "unexpected request".to_owned())
    }
}

fn text(value: &Value) -> String {
    value.as_str().unwrap_or_default().to_owned()
}

fn opt_text(value: &Value) -> Option<String> {
    value.as_str().map(str::to_owned)
}

fn config_from(value: &Value) -> JiraConfig {
    JiraConfig {
        base_url: opt_text(&value["baseUrl"]),
        access_token: opt_text(&value["accessToken"]),
        project_id: opt_text(&value["projectId"]),
        email: opt_text(&value["email"]),
        api_token: opt_text(&value["apiToken"]),
    }
}

fn scripted(trace: &[Value]) -> Replay {
    let responses = trace
        .iter()
        .map(|entry| {
            let response = &entry["response"];
            let status =
                u16::try_from(response["status"].as_u64().unwrap_or_default()).unwrap_or_default();
            let body = if let Some(raw) = response.get("raw") {
                text(raw)
            } else if response["body"].is_null() {
                String::new()
            } else {
                response["body"].to_string()
            };
            RawResponse { status, body }
        })
        .collect();
    Replay {
        responses: RefCell::new(responses),
        requests: RefCell::new(Vec::new()),
    }
}

/// The call sequence the JS harness drove for each captured case.
fn drive(
    name: &str,
    config: JiraConfig,
    transport: &Replay,
) -> Result<(String, Vec<Value>), JiraError> {
    let client = JiraApiClient::new(config, transport)?;
    let base = client.base_url().to_owned();
    let results = match name {
        "basic_get_issue_fields_query" => vec![client.get_issue("ENG-42")?],
        "bearer_project_header_get_issue_encoded" => vec![client.get_issue("ENG 4/2")?],
        "bearer_project_header_empty_when_blank" | "ctor_http_loopback_basic_ok" => {
            vec![client.get_server_info()?]
        }
        "search_default_fields_and_token" => vec![
            client.search_issues(&SearchOptions {
                jql: "statusCategory != Done ORDER BY updated DESC".to_owned(),
                ..SearchOptions::default()
            })?,
            client.search_issues(&SearchOptions {
                jql: "x".to_owned(),
                fields: Some(vec!["summary".to_owned()]),
                max_results: Some(5),
                next_page_token: Some("tok-2".to_owned()),
            })?,
        ],
        "list_projects_and_comments_query" => vec![
            client.list_projects(None)?,
            client.list_projects(Some(50))?,
            client.list_comments("ENG-1", Some(3))?,
        ],
        "create_comment_adf_body" => vec![client.create_comment("ENG-1", "hi\nthere")?],
        "transitions_list_and_apply_204" => {
            vec![Value::Array(client.list_transitions("ENG-1")?), {
                client.apply_transition("ENG-1", "31")?;
                Value::Null
            }]
        }
        "list_transitions_missing_key_empty" => {
            vec![Value::Array(client.list_transitions("ENG-1")?)]
        }
        name if name.starts_with("error_") => vec![client.get_issue("ENG-1")?],
        name if name.starts_with("ctor_") => Vec::new(),
        other => unreachable!("no driver for fixture case {other}"),
    };
    Ok((base, results))
}

fn headers_value(request: &Request) -> Value {
    let mut map = Map::new();
    for (key, value) in &request.extra_headers {
        map.insert((*key).to_owned(), json!(value));
    }
    Value::Object(map)
}

fn assert_error_matches(err: &JiraError, expected: &Value) {
    let (name, message) = match err {
        JiraError::Api(api) => ("JiraApiError", api.message.as_str()),
        JiraError::Config(message) => ("Error", message.as_str()),
        JiraError::Transport(message) | JiraError::Malformed(message) => {
            ("transport", message.as_str())
        }
    };
    assert_eq!(
        name,
        expected["name"].as_str().unwrap_or_default(),
        "error name"
    );
    assert_eq!(message, expected["message"].as_str().unwrap_or_default());
    if let JiraError::Api(api) = err {
        assert_eq!(api.code, expected["code"].as_str().unwrap_or_default());
        assert_eq!(
            u64::from(api.status),
            expected["status"].as_u64().unwrap_or_default()
        );
    }
}

#[test]
fn api_client_matches_js_capture() {
    let raw = include_str!("fixtures/api.json");
    let cases: Vec<Value> = serde_json::from_str(raw).unwrap_or_default();
    assert_eq!(cases.len(), 23, "fixture case count");
    for case in &cases {
        let name = text(&case["name"]);
        let transport = scripted(case["trace"].as_array().map_or(&[], Vec::as_slice));
        let outcome = &case["outcome"];
        let got = drive(&name, config_from(&case["config"]), &transport);

        let recorded = transport.requests.borrow();
        let trace = case["trace"].as_array().map_or(&[][..], Vec::as_slice);
        assert_eq!(recorded.len(), trace.len(), "{name}: request count");
        for (request, expected) in recorded.iter().zip(trace) {
            assert_eq!(
                request.method,
                expected["method"].as_str().unwrap_or_default(),
                "{name}: method"
            );
            assert_eq!(request.url, text(&expected["url"]), "{name}: url");
            assert_eq!(
                request.authorization,
                text(&expected["authorization"]),
                "{name}: authorization"
            );
            assert_eq!(request.accept, text(&expected["accept"]), "{name}: accept");
            assert_eq!(
                headers_value(request),
                expected["extraHeaders"],
                "{name}: headers"
            );
            assert_eq!(
                request.body.clone().unwrap_or(Value::Null),
                expected["body"],
                "{name}: body"
            );
        }

        match got {
            Ok((base, results)) => {
                assert_eq!(outcome["ok"], json!(true), "{name}: expected success");
                assert_eq!(json!(base), outcome["baseUrl"], "{name}: baseUrl");
                assert_eq!(Value::Array(results), outcome["results"], "{name}: results");
            }
            Err(err) => {
                assert_eq!(
                    outcome["ok"],
                    json!(false),
                    "{name}: expected failure, got {err:?}"
                );
                assert_error_matches(&err, &outcome["error"]);
            }
        }
    }
}
