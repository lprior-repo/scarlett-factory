//! Replays the captured Linear OAuth scenarios in `tests/fixtures/linear-oauth.json`
//! through `factory_linear::oauth`. The scripted transport checks each token request
//! (URL, content type, form fields) against the recording, then returns the recorded response.

use std::cell::RefCell;
use std::collections::VecDeque;

use factory_linear::error::LinearError;
use factory_linear::oauth::{self, Connection, ConnectionStore, OAuthApp};
use factory_linear::transport::{HttpBody, HttpRequest, HttpResponse, LinearHttp};
use serde_json::{Map, Value, json};

struct Recorded {
    url: String,
    content_type: String,
    form: Value,
    status: u16,
    body: String,
}

struct ScriptedToken {
    pending: RefCell<VecDeque<Recorded>>,
}

impl LinearHttp for ScriptedToken {
    fn post(&self, request: &HttpRequest) -> Result<HttpResponse, LinearError> {
        let Some(next) = self.pending.borrow_mut().pop_front() else {
            return Err(LinearError::Transport("unrecorded request".to_owned()));
        };
        let HttpBody::Form(pairs) = &request.body else {
            return Err(LinearError::Transport("expected a form body".to_owned()));
        };
        let form: Map<String, Value> = pairs.iter().map(|(k, v)| (k.clone(), json!(v))).collect();
        let content_type = request
            .headers
            .iter()
            .find(|(name, _)| *name == "content-type")
            .map(|(_, value)| value.clone())
            .unwrap_or_default();
        if request.url != next.url
            || content_type != next.content_type
            || Value::Object(form) != next.form
        {
            return Err(LinearError::Transport("token request mismatch".to_owned()));
        }
        Ok(HttpResponse {
            status: next.status,
            retry_after: None,
            body: next.body,
        })
    }
}

/// An in-memory connection row. `update` applies its closure to the row as it is at write time.
struct MemStore {
    row: RefCell<Option<Connection>>,
    writes: RefCell<Vec<String>>,
}

impl ConnectionStore for MemStore {
    fn load(&self, _org_id: &str) -> Result<Option<Connection>, LinearError> {
        Ok(self.row.borrow().clone())
    }

    fn update(
        &self,
        org_id: &str,
        apply: &dyn Fn(Connection) -> Connection,
    ) -> Result<(), LinearError> {
        let current = self
            .row
            .borrow_mut()
            .take()
            .ok_or_else(|| LinearError::NoConnection {
                org_id: org_id.to_owned(),
            })?;
        *self.row.borrow_mut() = Some(apply(current));
        self.writes.borrow_mut().push(org_id.to_owned());
        Ok(())
    }
}

const ORG: &str = "org1";
const CLIENT_ID: &str = "cid";
const CLIENT_SECRET: &str = "csec";

/// Loads a scenario: its input, the recorded token requests, and the expected result.
fn load(name: &str) -> (Value, VecDeque<Recorded>, Value) {
    let fixture: Value =
        serde_json::from_str(include_str!("fixtures/linear-oauth.json")).unwrap_or(Value::Null);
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
            content_type: r["headers"]["content-type"]
                .as_str()
                .unwrap_or_default()
                .to_owned(),
            form: r["form"].clone(),
            status: r["responseStatus"].as_u64().unwrap_or(200) as u16,
            body: r["responseBody"].to_string(),
        })
        .collect();
    (
        scenario["input"].clone(),
        requests,
        scenario["result"].clone(),
    )
}

fn connection_from(value: &Value) -> Option<Connection> {
    if value.is_null() {
        return None;
    }
    Some(Connection {
        access_token: value["accessToken"].as_str().unwrap_or_default().to_owned(),
        refresh_token: value["refreshToken"].as_str().map(str::to_owned),
        expires_at_ms: value["expiresAtMs"].as_i64(),
        scope: value["scope"].as_str().map(str::to_owned),
    })
}

fn row_json(row: &Option<Connection>) -> Value {
    match row {
        None => Value::Null,
        Some(c) => json!({
            "accessToken": c.access_token,
            "refreshToken": c.refresh_token,
            "expiresAtMs": c.expires_at_ms,
            "scope": c.scope,
        }),
    }
}

/// The fixture's error shape, built from a `LinearError`.
fn assert_error(name: &str, error: &LinearError, expected: &Value) {
    assert_eq!(
        expected["ok"],
        json!(false),
        "{name}: unexpected error {error}"
    );
    assert_eq!(
        error.to_string(),
        expected["error"]["message"].as_str().unwrap_or_default(),
        "{name}: message"
    );
    assert_eq!(
        error.is_reauth(),
        expected["error"]["isReauth"] == json!(true),
        "{name}: isReauth"
    );
}

/// Runs a freshness scenario and compares the token, the stored row and the writes.
fn replay_fresh(name: &str) {
    let (input, requests, expected) = load(name);
    let http = ScriptedToken {
        pending: RefCell::new(requests),
    };
    let app = OAuthApp {
        http: &http,
        client_id: CLIENT_ID,
        client_secret: CLIENT_SECRET,
    };
    let store = MemStore {
        row: RefCell::new(connection_from(&input["store"])),
        writes: RefCell::new(Vec::new()),
    };
    let now = input["nowMs"].as_i64().unwrap_or_default();
    let outcome = match connection_from(&input["connection"]) {
        Some(connection) => oauth::fresh_access_token(&app, &store, ORG, &connection, now),
        None => Err(LinearError::ReauthRequired),
    };
    assert!(
        http.pending.borrow().is_empty(),
        "{name}: recorded requests left unused"
    );
    match outcome {
        Ok(token) => {
            assert_eq!(expected["ok"], json!(true), "{name}: expected an error");
            assert_eq!(json!(token), expected["value"]["token"], "{name}: token");
            let stored = row_json(&store.row.borrow());
            let want = &expected["value"]["stored"];
            for key in ["accessToken", "refreshToken", "expiresAtMs", "scope"] {
                assert_eq!(stored[key], want[key], "{name}: stored {key}");
            }
            let writes: Vec<Value> = store
                .writes
                .borrow()
                .iter()
                .map(|org| json!(["update", org]))
                .collect();
            assert_eq!(
                Value::Array(writes),
                expected["value"]["writes"],
                "{name}: writes"
            );
        }
        Err(error) => assert_error(name, &error, &expected),
    }
}

fn replay_exchange(name: &str) {
    let (input, requests, expected) = load(name);
    let http = ScriptedToken {
        pending: RefCell::new(requests),
    };
    let app = OAuthApp {
        http: &http,
        client_id: CLIENT_ID,
        client_secret: CLIENT_SECRET,
    };
    let now = input["nowMs"].as_i64().unwrap_or_default();
    let code = input["code"].as_str().unwrap_or_default();
    let redirect = input["redirectUri"].as_str().unwrap_or_default();
    let outcome = app.exchange_code(code, redirect, now);
    assert!(
        http.pending.borrow().is_empty(),
        "{name}: recorded requests left unused"
    );
    match outcome {
        Ok(tokens) => {
            assert_eq!(expected["ok"], json!(true), "{name}: expected an error");
            let want = &expected["value"]["tokens"];
            assert_eq!(
                json!(tokens.access_token),
                want["accessToken"],
                "{name}: access token"
            );
            assert_eq!(
                json!(tokens.refresh_token),
                want["refreshToken"],
                "{name}: refresh token"
            );
            assert_eq!(
                json!(tokens.expires_at_ms.map(|e| e - now)),
                want["expiresInMs"],
                "{name}: expiry"
            );
            assert_eq!(json!(tokens.scope), want["scope"], "{name}: scope");
        }
        Err(error) => assert_error(name, &error, &expected),
    }
}

#[test]
fn authorize_url_matches_capture() {
    let (input, _requests, expected) = load("authorize_url");
    let url = oauth::build_authorize_url(
        input["clientId"].as_str().unwrap_or_default(),
        input["redirectUri"].as_str().unwrap_or_default(),
        input["state"].as_str().unwrap_or_default(),
    );
    assert_eq!(json!(url), expected["value"]);
}

#[test]
fn can_post_comments_replays_captured_scopes_generically() -> Result<(), String> {
    let fixture: Value = serde_json::from_str(include_str!("fixtures/linear-oauth.json"))
        .map_err(|error| error.to_string())?;
    let scenarios = fixture
        .get("scenarios")
        .and_then(Value::as_array)
        .ok_or_else(|| "OAuth scenarios are not an array".to_owned())?;
    let declared_count = fixture
        .get("scenarioCount")
        .and_then(Value::as_u64)
        .and_then(|count| usize::try_from(count).ok())
        .ok_or_else(|| "OAuth scenarioCount is invalid".to_owned())?;
    if declared_count != scenarios.len() || declared_count != 30 {
        return Err(format!(
            "OAuth fixture declares {declared_count} scenarios, contains {}, expected 30",
            scenarios.len()
        ));
    }
    let capture = fixture
        .get("capturedFrom")
        .and_then(|value| value.get("driver"))
        .and_then(Value::as_str);
    if capture != Some("tests/capture_linear.mjs") {
        return Err("OAuth fixture does not name the capture driver".to_owned());
    }
    let scope_cases = scenarios
        .iter()
        .filter(|scenario| {
            scenario
                .get("input")
                .and_then(|input| input.get("scope"))
                .is_some()
        })
        .collect::<Vec<_>>();
    let tab_cases = scope_cases
        .iter()
        .filter(|scenario| {
            scenario
                .get("input")
                .and_then(|input| input.get("scope"))
                .and_then(Value::as_str)
                .is_some_and(|scope| scope.contains('\t'))
        })
        .count();
    if scope_cases.len() != 14 || tab_cases != 6 {
        return Err(format!(
            "OAuth fixture has {} scope cases and {tab_cases} tab cases, expected 14 and 6",
            scope_cases.len()
        ));
    }
    scope_cases.iter().try_for_each(|scenario| {
        let name = scenario
            .get("name")
            .and_then(Value::as_str)
            .ok_or_else(|| "OAuth scope case has no name".to_owned())?;
        let scope_value = scenario
            .get("input")
            .and_then(|input| input.get("scope"))
            .ok_or_else(|| format!("{name}: scope input is missing"))?;
        let scope = match scope_value {
            Value::Null => None,
            Value::String(value) => Some(value.as_str()),
            _ => return Err(format!("{name}: scope input is not a string or null")),
        };
        let result = scenario
            .get("result")
            .ok_or_else(|| format!("{name}: result is missing"))?;
        if result.get("ok").and_then(Value::as_bool) != Some(true) {
            return Err(format!("{name}: captured scope result is not successful"));
        }
        let requests = scenario
            .get("requests")
            .and_then(Value::as_array)
            .ok_or_else(|| format!("{name}: captured requests are not an array"))?;
        if !requests.is_empty() {
            return Err(format!("{name}: scope check unexpectedly issued requests"));
        }
        let expected = result
            .get("value")
            .and_then(Value::as_bool)
            .ok_or_else(|| format!("{name}: expected result is not a boolean"))?;
        let actual = oauth::can_post_comments(scope);
        if actual == expected {
            Ok(())
        } else {
            Err(format!(
                "{name}: can_post_comments returned {actual}, expected {expected}"
            ))
        }
    })
}

#[test]
fn exchange_code_success_normalizes_tokens() {
    replay_exchange("exchange_code_success");
}
#[test]
fn exchange_code_rejected_is_a_token_error() {
    replay_exchange("exchange_code_rejected_400");
}
#[test]
fn exchange_code_without_access_token_is_an_error() {
    replay_exchange("exchange_code_no_access_token");
}

#[test]
fn fresh_token_is_returned_without_refresh() {
    replay_fresh("fresh_token_no_refresh");
}
#[test]
fn token_without_expiry_never_refreshes() {
    replay_fresh("fresh_token_no_expiry");
}
#[test]
fn token_inside_skew_window_refreshes() {
    replay_fresh("expiring_within_skew_refreshes");
}
#[test]
fn expired_token_refreshes_and_stores_rotation() {
    replay_fresh("expired_token_refreshes");
}
#[test]
fn refresh_without_rotated_refresh_token_clears_it() {
    replay_fresh("refresh_without_rotation_clears_refresh_token");
}
#[test]
fn expired_without_refresh_token_needs_reauth() {
    replay_fresh("expired_no_refresh_token_reauth");
}
#[test]
fn expired_with_removed_row_needs_reauth() {
    replay_fresh("expired_connection_removed_reauth");
}
#[test]
fn expired_but_already_refreshed_by_another_caller_uses_stored_token() {
    replay_fresh("expired_stored_already_refreshed_by_other");
}
#[test]
fn refresh_rejected_400_needs_reauth() {
    replay_fresh("refresh_rejected_400");
}
#[test]
fn refresh_rejected_401_needs_reauth() {
    replay_fresh("refresh_rejected_401");
}
#[test]
fn refresh_server_error_is_not_reauth() {
    replay_fresh("refresh_rejected_500");
}
#[test]
fn refresh_without_access_token_is_an_error() {
    replay_fresh("refresh_no_access_token");
}
