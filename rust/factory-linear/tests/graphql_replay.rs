//! Replays captured GraphQL scenarios from `tests/fixtures/linear-replay.json`
//! through the real `Client` operations. The scripted transport checks every
//! outbound request (URL, bearer header, query text, variables) against the
//! recording, then returns the recorded response.

use std::cell::RefCell;
use std::collections::VecDeque;

use factory_linear::error::LinearError;
use factory_linear::graphql::Client;
use factory_linear::transport::{HttpBody, HttpRequest, HttpResponse, LinearHttp};
use serde_json::{Value, json};

struct Recorded {
    url: String,
    /// `None` when the recording omitted headers; the header is then not checked.
    authorization: Option<Option<String>>,
    query: String,
    variables: Value,
    status: u16,
    retry_after: Option<String>,
    body: String,
}

struct ScriptedHttp {
    pending: RefCell<VecDeque<Recorded>>,
}

impl LinearHttp for ScriptedHttp {
    fn post(&self, request: &HttpRequest) -> Result<HttpResponse, LinearError> {
        let Some(next) = self.pending.borrow_mut().pop_front() else {
            return Err(LinearError::Transport("unrecorded request".to_owned()));
        };
        let HttpBody::Json(body) = &request.body else {
            return Err(LinearError::Transport("expected a JSON body".to_owned()));
        };
        let authorization = request
            .headers
            .iter()
            .find(|(name, _)| *name == "authorization")
            .map(|(_, value)| value.clone());
        let query_matches = normalize(body["query"].as_str().unwrap_or_default()) == normalize(&next.query);
        let auth_matches = next.authorization.as_ref().is_none_or(|want| *want == authorization);
        if request.url != next.url || !auth_matches || !query_matches || body["variables"] != next.variables {
            return Err(LinearError::Transport(format!("request mismatch: {}", next.query)));
        }
        Ok(HttpResponse { status: next.status, retry_after: next.retry_after, body: next.body })
    }
}

/// Collapses whitespace so query text is compared by tokens, not indentation.
fn normalize(query: &str) -> String {
    query.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Loads a scenario's recorded requests and expected result.
fn load(name: &str) -> (VecDeque<Recorded>, Value) {
    let fixture: Value = serde_json::from_str(include_str!("fixtures/linear-replay.json")).unwrap_or(Value::Null);
    let scenario = fixture["scenarios"]
        .as_array()
        .and_then(|list| list.iter().find(|s| s["name"] == name))
        .cloned()
        .unwrap_or(Value::Null);
    assert!(!scenario.is_null(), "scenario {name} missing from fixture");
    let requests = scenario["requests"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default()
        .iter()
        .map(|r| Recorded {
            url: r["url"].as_str().unwrap_or_default().to_owned(),
            authorization: r.get("headers").map(|h| h["authorization"].as_str().map(str::to_owned)),
            query: r["query"].as_str().unwrap_or_default().to_owned(),
            variables: r["variables"].clone(),
            status: r["responseStatus"].as_u64().unwrap_or(200) as u16,
            retry_after: r["responseHeaders"]["retry-after"].as_str().map(str::to_owned),
            body: match &r["responseBody"] {
                Value::String(s) => s.clone(),
                other => other.to_string(),
            },
        })
        .collect();
    (requests, scenario["result"].clone())
}

/// The fixture records whole seconds as integers; serde_json would compare `7.0` against `7` as unequal.
fn whole_if_integral(seconds: f64) -> Value {
    if seconds.fract() == 0.0 { json!(seconds as i64) } else { json!(seconds) }
}

/// The fixture's error shape, built from a `LinearError`.
fn error_json(error: &LinearError) -> Value {
    match error {
        LinearError::Graphql { message, status, code, retry_after_seconds, path } => json!({
            "message": message,
            "status": status,
            "code": code,
            "retryAfterSeconds": retry_after_seconds.map(whole_if_integral),
            "path": path,
        }),
        other => json!({ "message": other.to_string(), "status": null, "code": null, "retryAfterSeconds": null, "path": null }),
    }
}

/// Runs `op` against the scenario's recording and asserts the recorded outcome.
fn replay(name: &str, op: impl FnOnce(&Client<'_>) -> Result<Value, LinearError>) {
    let (requests, expected) = load(name);
    let http = ScriptedHttp { pending: RefCell::new(requests) };
    let client = Client { http: &http, access_token: "tok-a" };
    let outcome = op(&client);
    assert!(http.pending.borrow().is_empty(), "{name}: recorded requests left unused");
    match outcome {
        Ok(value) => {
            assert_eq!(expected["ok"], json!(true), "{name}: expected an error");
            assert_eq!(value, expected.get("value").cloned().unwrap_or(Value::Null), "{name}: value");
        }
        Err(error) => {
            assert_eq!(expected["ok"], json!(false), "{name}: unexpected error {error}");
            let got = error_json(&error);
            let want = &expected["error"];
            for key in ["message", "status", "code", "retryAfterSeconds", "path"] {
                assert_eq!(got[key], want[key], "{name}: {key}");
            }
        }
    }
}

/// Like [`replay`] for operations whose recorded value is `null` on absence.
fn replay_optional(name: &str, op: impl FnOnce(&Client<'_>) -> Result<Option<Value>, LinearError>) {
    replay(name, |client| op(client).map(|value| value.unwrap_or(Value::Null)));
}

#[test]
fn gql_viewer_replays() {
    replay("gql_viewer", |c| c.viewer());
}

#[test]
fn gql_resolve_issue_found_replays() {
    replay_optional("gql_resolve_issue_found", |c| Ok(c.resolve_issue_id("ENG-1")?.map(Value::from)));
}

#[test]
fn gql_resolve_issue_not_found_replays() {
    replay_optional("gql_resolve_issue_not_found", |c| Ok(c.resolve_issue_id("ENG-999")?.map(Value::from)));
}

#[test]
fn gql_create_comment_success_replays() {
    replay("gql_create_comment_success", |c| c.create_comment("uuid-1", "hello"));
}

#[test]
fn gql_create_comment_refused_replays() {
    replay("gql_create_comment_refused", |c| c.create_comment("uuid-1", "hello"));
}

#[test]
fn gql_update_state_success_replays() {
    replay("gql_update_state_success", |c| c.update_issue_state("uuid-1", "s-done").map(|()| Value::Null));
}

#[test]
fn gql_update_state_refused_replays() {
    replay("gql_update_state_refused", |c| c.update_issue_state("uuid-1", "s-done").map(|()| Value::Null));
}

#[test]
fn gql_workflow_states_replays() {
    replay("gql_workflow_states", |c| c.list_workflow_states("ENG").map(Value::Array));
}

#[test]
fn gql_workflow_states_team_missing_replays() {
    replay("gql_workflow_states_team_missing", |c| c.list_workflow_states("NOPE").map(Value::Array));
}

#[test]
fn get_issue_found_replays() {
    replay_optional("get_issue_found", |c| c.get_issue("ENG-1", 50));
}

#[test]
fn get_issue_root_not_found_is_null_replays() {
    replay_optional("get_issue_root_not_found_is_null", |c| c.get_issue("ENG-404", 50));
}

#[test]
fn get_issue_nested_not_found_throws_replays() {
    replay_optional("get_issue_nested_not_found_throws", |c| c.get_issue("ENG-1", 50));
}

#[test]
fn get_issue_ratelimit_http_429_replays() {
    replay_optional("get_issue_ratelimit_http_429", |c| c.get_issue("ENG-1", 50));
}

#[test]
fn get_issue_body_ratelimited_replays() {
    replay_optional("get_issue_body_ratelimited", |c| c.get_issue("ENG-1", 50));
}

#[test]
fn get_issue_http_500_with_message_replays() {
    replay_optional("get_issue_http_500_with_message", |c| c.get_issue("ENG-1", 50));
}

#[test]
fn get_issue_no_data_replays() {
    replay_optional("get_issue_no_data", |c| c.get_issue("ENG-1", 50));
}
