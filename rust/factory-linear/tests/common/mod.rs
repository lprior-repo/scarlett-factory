//! Shared replay harness: a scripted transport that checks each outbound request
//! against a recording in `tests/fixtures/linear-replay.json`, and the scenario
//! runner that asserts the recorded outcome.

use std::cell::RefCell;
use std::collections::VecDeque;

use factory_linear::error::LinearError;
use factory_linear::graphql::Client;
use factory_linear::transport::{HttpBody, HttpRequest, HttpResponse, LinearHttp};
use serde_json::{Value, json};

pub struct Recorded {
    pub url: String,
    /// `None` when the recording omitted headers; the header is then not checked.
    pub authorization: Option<Option<String>>,
    pub query: String,
    pub variables: Value,
    pub status: u16,
    pub retry_after: Option<String>,
    pub body: String,
}

pub struct ScriptedHttp {
    pub pending: RefCell<VecDeque<Recorded>>,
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
        let query_matches =
            normalize(body["query"].as_str().unwrap_or_default()) == normalize(&next.query);
        let auth_matches = next
            .authorization
            .as_ref()
            .is_none_or(|want| *want == authorization);
        if request.url != next.url
            || !auth_matches
            || !query_matches
            || body["variables"] != next.variables
        {
            return Err(LinearError::Transport(format!(
                "request mismatch: {}",
                next.query
            )));
        }
        Ok(HttpResponse {
            status: next.status,
            retry_after: next.retry_after,
            body: next.body,
        })
    }
}

/// Collapses whitespace so query text is compared by tokens, not indentation.
pub fn normalize(query: &str) -> String {
    query.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Loads a scenario's recorded requests and expected result.
/// Every recorded fixture file; scenario names are unique across them.
const FIXTURES: [&str; 2] = [
    include_str!("../fixtures/linear-replay.json"),
    include_str!("../fixtures/linear-intake-ops.json"),
];

pub fn load(name: &str) -> (VecDeque<Recorded>, Value) {
    let fixture: Value =
        serde_json::from_str(include_str!("../fixtures/linear-replay.json")).unwrap_or(Value::Null);
    let scenario = fixture["scenarios"]
        .as_array()
        .and_then(|list| list.iter().find(|s| s["name"] == name))
        .cloned()

    let scenario = FIXTURES
        .iter()
        .filter_map(|text| serde_json::from_str::<Value>(text).ok())
        .find_map(|fixture| {
            fixture["scenarios"]
                .as_array()?
                .iter()
                .find(|s| s["name"] == name)
                .cloned()
        })
        .unwrap_or(Value::Null);
    assert!(!scenario.is_null(), "scenario {name} missing from fixture");
    let requests = scenario["requests"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default()
        .iter()
        .map(|r| Recorded {
            url: r["url"].as_str().unwrap_or_default().to_owned(),
            authorization: r
                .get("headers")
                .map(|h| h["authorization"].as_str().map(str::to_owned)),
            query: r["query"].as_str().unwrap_or_default().to_owned(),
            variables: r["variables"].clone(),
            status: r["responseStatus"].as_u64().unwrap_or(200) as u16,
            retry_after: r["responseHeaders"]["retry-after"]
                .as_str()
                .map(str::to_owned),
            body: match &r["responseBody"] {
                Value::String(s) => s.clone(),
                other => other.to_string(),
            },
        })
        .collect();
    (requests, scenario["result"].clone())
}

/// The fixture records whole seconds as integers; serde_json would compare `7.0` against `7` as unequal.
pub fn whole_if_integral(seconds: f64) -> Value {
    if seconds.fract() == 0.0 {
        json!(seconds as i64)
    } else {
        json!(seconds)
    }
}

/// The fixture's error shape, built from a `LinearError`.
pub fn error_json(error: &LinearError) -> Value {
    match error {
        LinearError::Graphql {
            message,
            status,
            code,
            retry_after_seconds,
            path,
        } => json!({
            "message": message,
            "status": status,
            "code": code,
            "retryAfterSeconds": retry_after_seconds.map(whole_if_integral),
            "path": path,
        }),
        LinearError::InvalidCursor => {
            json!({ "message": error.to_string(), "status": null, "code": "invalid_cursor", "retryAfterSeconds": null, "path": null })
        }
        other => {
            json!({ "message": other.to_string(), "status": null, "code": null, "retryAfterSeconds": null, "path": null })
        }
    }
}

/// Runs `op` against the scenario's recording and asserts the recorded outcome.
pub fn replay(name: &str, op: impl FnOnce(&Client<'_>) -> Result<Value, LinearError>) {
    let (requests, expected) = load(name);
    let http = ScriptedHttp {
        pending: RefCell::new(requests),
    };
    let client = Client {
        http: &http,
        access_token: "tok-a",
    };
    let outcome = op(&client);
    assert!(
        http.pending.borrow().is_empty(),
        "{name}: recorded requests left unused"
    );
    match outcome {
        Ok(value) => {
            assert_eq!(expected["ok"], json!(true), "{name}: expected an error");
            assert_eq!(
                value,
                expected.get("value").cloned().unwrap_or(Value::Null),
                "{name}: value"
            );
        }
        Err(error) => {
            assert_eq!(
                expected["ok"],
                json!(false),
                "{name}: unexpected error {error}"
            );
            let got = error_json(&error);
            let want = &expected["error"];
            for key in ["message", "status", "code", "retryAfterSeconds", "path"] {
                assert_eq!(got[key], want[key], "{name}: {key}");
            }
        }
    }
}
