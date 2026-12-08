//! Replays `fixtures/integration.json` (captured from the installed JS
//! `JiraIntegration`): every request each intake method put on the wire, and its
//! outcome, including the refusal and error paths.

use std::cell::RefCell;
use std::collections::{HashMap, VecDeque};
use std::rc::Rc;

use factory_jira::error::JiraError;
use factory_jira::intake::{StateType, TransitionTarget};
use factory_jira::integration::{
    AuthSeam, IntegrationConfig, JiraIntegration, ProjectsDomain, deployment_connection,
};
use factory_jira::transport::{JiraTransport, RawResponse, Request};
use serde_json::{Value, json};
use url::Url;

const FIXTURE: &str = include_str!("fixtures/integration.json");
const BASE: &str = "https://acme.atlassian.net";
const EMAIL: &str = "ops@acme.test";
const UUID_OK: &str = "11111111-2222-3333-4444-555555555555";
const UUID_FAIL: &str = "66666666-7777-8888-9999-aaaaaaaaaaaa";
const UUID_NONE: &str = "bbbbbbbb-cccc-dddd-eeee-ffffffffffff";

/// Scripted wire: `METHOD path?decodedquery` keys; an array is a queue whose
/// last entry repeats. Every request is recorded in the shape the fixture uses.
#[derive(Default)]
struct Scripted {
    script: Value,
    queues: RefCell<HashMap<String, VecDeque<Value>>>,
    requests: Rc<RefCell<Vec<Value>>>,
}

impl Scripted {
    fn next_entry(&self, key: &str) -> Option<Value> {
        match self.script.get(key)? {
            Value::Array(list) => {
                let mut queues = self.queues.borrow_mut();
                let queue = queues
                    .entry(key.to_owned())
                    .or_insert_with(|| list.iter().cloned().collect());
                if queue.len() > 1 {
                    queue.pop_front()
                } else {
                    queue.front().cloned()
                }
            }
            other => Some(other.clone()),
        }
    }
}

impl JiraTransport for Scripted {
    fn send(&self, request: &Request) -> Result<RawResponse, String> {
        let (key, recorded) = record(request);
        self.requests.borrow_mut().push(recorded);
        let entry = self
            .next_entry(&key)
            .ok_or_else(|| format!("unscripted {key}"))?;
        let status = entry.get("status").and_then(Value::as_u64).unwrap_or(200);
        let body = entry.get("body").map(Value::to_string).unwrap_or_default();
        Ok(RawResponse {
            status: u16::try_from(status).unwrap_or_default(),
            body,
        })
    }
}

/// The routing key and the recorded request, with the query decoded as the JS
/// harness records it.
fn record(request: &Request) -> (String, Value) {
    let url = Url::parse(&request.url).ok();
    let path = url
        .as_ref()
        .map(|u| u.path().to_owned())
        .unwrap_or_default();
    let query = url
        .as_ref()
        .and_then(Url::query)
        .map(|raw| {
            url::form_urlencoded::parse(raw.as_bytes())
                .map(|(k, v)| format!("{k}={v}"))
                .collect::<Vec<_>>()
                .join("&")
        })
        .unwrap_or_default();
    let key = if query.is_empty() {
        format!("{} {path}", request.method)
    } else {
        format!("{} {path}?{query}", request.method)
    };
    let recorded = json!({
        "method": request.method,
        "path": path,
        "query": query,
        "body": request.body.clone().unwrap_or(Value::Null),
    });
    (key, recorded)
}

struct FakeProjects {
    calls: Rc<RefCell<Vec<String>>>,
}

impl ProjectsDomain for FakeProjects {
    fn ensure_ready(&self) -> Result<(), String> {
        Ok(())
    }

    fn get_org_id(&self, project_id: &str) -> Result<Option<String>, String> {
        self.calls.borrow_mut().push(project_id.to_owned());
        match project_id {
            UUID_FAIL => Err("db down".to_owned()),
            UUID_OK => Ok(Some("org-1".to_owned())),
            _ => Ok(None),
        }
    }
}

struct FakeAuth(bool);

impl AuthSeam for FakeAuth {
    fn enabled(&self) -> bool {
        self.0
    }
}

struct Outcome {
    out: Value,
    error: Value,
    requests: Vec<Value>,
    store_calls: Value,
}

fn pure(out: Value) -> Outcome {
    Outcome {
        out,
        error: Value::Null,
        requests: Vec::new(),
        store_calls: Value::Null,
    }
}

fn error_json(err: &JiraError) -> Value {
    match err {
        JiraError::Api(api) => {
            json!({ "name": "JiraApiError", "message": api.message, "status": api.status })
        }
        other => json!({ "name": "Error", "message": other.message() }),
    }
}

fn finish(result: Result<Value, JiraError>, requests: &Rc<RefCell<Vec<Value>>>) -> Outcome {
    let requests = requests.borrow().clone();
    match result {
        Ok(out) => Outcome {
            out,
            error: Value::Null,
            requests,
            store_calls: Value::Null,
        },
        Err(err) => Outcome {
            out: Value::Null,
            error: error_json(&err),
            requests,
            store_calls: Value::Null,
        },
    }
}

type Built = (
    Result<JiraIntegration<Scripted>, JiraError>,
    Rc<RefCell<Vec<Value>>>,
);

fn build(base_url: &str, email: &str, script: Value) -> Built {
    let requests = Rc::new(RefCell::new(Vec::new()));
    let transport = Scripted {
        script,
        queues: RefCell::default(),
        requests: Rc::clone(&requests),
    };
    let config = IntegrationConfig {
        base_url: base_url.to_owned(),
        email: email.to_owned(),
        api_token: Some("tok".to_owned()),
        ..IntegrationConfig::default()
    };
    (JiraIntegration::new(config, transport), requests)
}

fn scripted_call(
    case: &Value,
    call: impl FnOnce(&JiraIntegration<Scripted>) -> Result<Value, JiraError>,
) -> Outcome {
    let (integration, requests) = build(BASE, EMAIL, case["script"].clone());
    let result = integration.and_then(|integration| call(&integration));
    finish(result, &requests)
}

fn or_null(value: Option<Value>) -> Value {
    value.unwrap_or(Value::Null)
}

fn run(name: &str, case: &Value) -> Outcome {
    match name {
        "list_sources_two_pages" | "list_sources_empty_page_stops" => {
            scripted_call(case, |i| i.list_sources().map(Value::Array))
        }
        "list_items_no_sources" => scripted_call(case, |i| i.list_items(&[], None)),
        "list_items_scoped_with_cursor" => {
            scripted_call(case, |i| i.list_items(&["10001".to_owned()], Some("tok1")))
        }
        "list_issues_unfiltered" => scripted_call(case, |i| i.list_issues(None, None, None)),
        "get_issue_with_comments" => scripted_call(case, |i| i.get_issue("ENG-1").map(or_null)),
        "get_issue_comments_without_total" => {
            scripted_call(case, |i| i.get_issue("ENG-1").map(or_null))
        }
        "get_issue_not_found_is_null" => {
            scripted_call(case, |i| i.get_issue("ENG-404").map(or_null))
        }
        "get_issue_server_error_propagates" => {
            scripted_call(case, |i| i.get_issue("ENG-5").map(or_null))
        }
        "create_comment_by_key" => scripted_call(case, |i| {
            i.create_comment("ENG-1", "hello\n\nworld").map(or_null)
        }),
        "create_comment_by_id_resolves_key" => {
            scripted_call(case, |i| i.create_comment("10100", "x").map(or_null))
        }
        "create_comment_missing_issue_null" => {
            scripted_call(case, |i| i.create_comment("10999", "x").map(or_null))
        }
        "update_issue_already_in_state" => scripted_call(case, |i| {
            i.update_issue(
                "ENG-1",
                &TransitionTarget::ByStateType(StateType::Completed),
            )
            .map(or_null)
        }),
        "update_issue_applies_transition" => scripted_call(case, |i| {
            i.update_issue("ENG-1", &TransitionTarget::ByStateType(StateType::Started))
                .map(or_null)
        }),
        "update_issue_by_name_no_transition_null" => scripted_call(case, |i| {
            i.update_issue("ENG-1", &TransitionTarget::ByName("Shipped".to_owned()))
                .map(or_null)
        }),
        "dispatch_issue" => pure(
            JiraIntegration::<Scripted>::dispatch_for_source("issue", "ENG-9")
                .unwrap_or(Value::Null),
        ),
        "dispatch_non_issue_null" => pure(
            JiraIntegration::<Scripted>::dispatch_for_source("project", "P").unwrap_or(Value::Null),
        ),
        "deployment_connection" => pure(deployment_connection()),
        "mask_normal" => mask("ops@acme.test"),
        "mask_no_local_part" => mask("@acme.test"),
        "mask_no_at" => mask("noat"),
        "base_url_keeps_path_strips_slashes" => {
            let (integration, requests) =
                build("http://localhost:8080/jira///", "a@b.test", Value::Null);
            finish(
                integration
                    .map(|i| json!({ "baseUrl": i.base_url(), "diagnostics": i.diagnostics() })),
                &requests,
            )
        }
        "refuse_base_url_not_a_url" => refuse("not a url"),
        "refuse_base_url_ftp_acme_atlassian_net" => refuse("ftp://acme.atlassian.net"),
        "resolve_org_id_cache" => resolve_org_id_cache(),
        "auth_enabled_follows_host" => {
            let (integration, requests) = build(BASE, EMAIL, Value::Null);
            finish(
                integration.map(|mut i| {
                    let calls = Rc::new(RefCell::new(Vec::new()));
                    i.initialize(
                        Box::new(FakeProjects { calls }),
                        Some(Box::new(FakeAuth(true))),
                    );
                    Value::Bool(i.auth_enabled())
                }),
                &requests,
            )
        }
        _ => finish(
            Err(JiraError::Config(format!("no replay for {name}"))),
            &Rc::default(),
        ),
    }
}

fn mask(email: &str) -> Outcome {
    let (integration, requests) = build("https://acme.atlassian.net/jira/", email, Value::Null);
    finish(integration.map(|i| i.diagnostics()), &requests)
}

fn refuse(base_url: &str) -> Outcome {
    let (integration, requests) = build(base_url, "a@b.test", Value::Null);
    finish(integration.map(|_| Value::Null), &requests)
}

fn resolve_org_id_cache() -> Outcome {
    let calls = Rc::new(RefCell::new(Vec::<String>::new()));
    let (integration, requests) = build(BASE, EMAIL, Value::Null);
    let result = integration.map(|mut i| {
        i.initialize(
            Box::new(FakeProjects {
                calls: Rc::clone(&calls),
            }),
            None,
        );
        let steps: Vec<Value> = [
            "not-a-uuid",
            UUID_OK,
            UUID_OK,
            UUID_FAIL,
            UUID_FAIL,
            UUID_NONE,
            UUID_NONE,
        ]
        .into_iter()
        .map(|id| {
            let org_id = i.resolve_org_id(id);
            json!({ "id": id, "orgId": org_id, "storeCalls": calls.borrow().len() })
        })
        .collect();
        Value::Array(steps)
    });
    let mut outcome = finish(result, &requests);
    outcome.store_calls = json!(calls.borrow().clone());
    outcome
}

#[test]
fn replays_every_captured_case() {
    let cases: Vec<Value> = serde_json::from_str(FIXTURE).unwrap_or_default();
    assert!(!cases.is_empty(), "fixture has no cases");
    for case in &cases {
        let name = case["name"].as_str().unwrap_or_default();
        let outcome = run(name, case);
        assert_eq!(outcome.out, case["out"], "out mismatch in {name}");
        assert_eq!(outcome.error, case["error"], "error mismatch in {name}");
        assert_eq!(
            Value::Array(outcome.requests),
            case["requests"],
            "requests mismatch in {name}"
        );
        if !case["storeCalls"].is_null() {
            assert_eq!(
                outcome.store_calls, case["storeCalls"],
                "store calls in {name}"
            );
        }
    }
}
