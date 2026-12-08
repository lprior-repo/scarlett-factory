#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    reason = "test helpers fail loudly on malformed fixtures"
)]
//! Replays `tests/fixtures/github_rest_capture.jsonl`, captured from the shipped
//! `@mastra/factory` GitHub integration. Each row's responses are served in order by a
//! queue transport; the row's requests (authorization redacted), result, error, and
//! unconsumed-response count must match.

use std::collections::VecDeque;
use std::pin::pin;
use std::task::{Context, Poll, Waker};

use factory_github::github_rest::{
    Auth, Connection, GithubError, GithubRequest, GithubResponse, GithubRest, GithubTransport,
    TransportError,
};
use serde_json::{Value, json};

const FIXTURE: &str = include_str!("fixtures/github_rest_capture.jsonl");
const TOKEN: &str = "test-installation-token";

#[derive(Default)]
struct Replay {
    queue: VecDeque<Result<GithubResponse, TransportError>>,
    seen: Vec<GithubRequest>,
}

impl GithubTransport for Replay {
    async fn get(&mut self, request: &GithubRequest) -> Result<GithubResponse, TransportError> {
        self.seen.push(request.clone());
        self.queue.pop_front().unwrap_or_else(|| {
            Err(TransportError {
                message: "no response queued".to_owned(),
            })
        })
    }
}

fn to_response(value: &Value) -> Result<GithubResponse, TransportError> {
    if let Some(message) = value.get("transportError").and_then(Value::as_str) {
        return Err(TransportError {
            message: message.to_owned(),
        });
    }
    Ok(GithubResponse {
        status: u16::try_from(value["status"].as_u64().unwrap_or_default()).unwrap_or_default(),
        content_type: value["contentType"].as_str().map(str::to_owned),
        body: value["body"].as_str().unwrap_or_default().to_owned(),
    })
}

fn request_json(request: &GithubRequest) -> Value {
    let headers: serde_json::Map<String, Value> = request
        .headers
        .iter()
        .map(|(name, value)| {
            let value = if *name == "authorization" {
                "<token>".to_owned()
            } else {
                value.clone()
            };
            ((*name).to_owned(), Value::String(value))
        })
        .collect();
    json!({"method": "GET", "url": request.url, "headers": headers, "body": null})
}

fn error_json(error: &GithubError) -> Value {
    json!({
        "name": error.name,
        "message": error.message,
        "status": error.status,
        "hasCause": error.has_cause,
    })
}

fn expected_error_json(error: &Value) -> Value {
    json!({
        "name": error["name"],
        "message": error["message"],
        "status": error.get("status").cloned().unwrap_or(Value::Null),
        "hasCause": error.get("hasCause").cloned().unwrap_or(Value::Bool(false)),
    })
}

fn connection_of(input: &Value) -> Connection<'static> {
    match input.get("connection") {
        Some(connection) if connection["type"] == "app-installation" => {
            Connection::AppInstallation(Auth {
                installation_id: connection["installationId"].as_u64().unwrap_or_default(),
                token: TOKEN,
            })
        }
        _ => Connection::Other,
    }
}

fn str_field<'a>(input: &'a Value, key: &str) -> &'a str {
    input[key].as_str().unwrap_or_default()
}

/// Runs one fixture row. Returns `(resultIsUndefined, result, error)`.
async fn run(row: &Value, rest: &mut GithubRest<Replay>) -> (bool, Value, Option<GithubError>) {
    let input = &row["input"];
    let auth = Auth {
        installation_id: input["installationId"].as_u64().unwrap_or_default(),
        token: TOKEN,
    };
    match row["op"].as_str().unwrap_or_default() {
        "fetchIssueState" => match rest
            .fetch_issue_state(
                auth,
                str_field(input, "repository"),
                input["number"].as_u64().unwrap_or_default(),
            )
            .await
        {
            None => (true, Value::Null, None),
            Some(value) => (false, value, None),
        },
        "listOpenIssueStates" => {
            match rest
                .list_open_issue_states(auth, str_field(input, "repository"))
                .await
            {
                Ok(issues) => (false, Value::Array(issues), None),
                Err(error) => (true, Value::Null, Some(error)),
            }
        }
        "listPullRequests" => match rest
            .list_pull_requests(
                connection_of(input),
                str_field(input, "sourceId"),
                input.get("cursor").and_then(Value::as_str),
                input.get("state").and_then(Value::as_str),
                input.get("includeDrafts").and_then(Value::as_bool),
            )
            .await
        {
            Ok(page) => (
                false,
                json!({"pullRequests": page.pull_requests, "nextCursor": page.next_cursor}),
                None,
            ),
            Err(error) => (true, Value::Null, Some(error)),
        },
        "getPullRequest" => match rest
            .get_pull_request(
                connection_of(input),
                str_field(input, "sourceId"),
                str_field(input, "pullRequestId"),
            )
            .await
        {
            Ok(None) => (false, Value::Null, None),
            Ok(Some(value)) => (false, value, None),
            Err(error) => (true, Value::Null, Some(error)),
        },
        other => panic!("unknown op {other}"),
    }
}

async fn replay(row: &Value) -> Result<(), String> {
    let mut queue: VecDeque<_> = row["responses"]
        .as_array()
        .into_iter()
        .flatten()
        .map(to_response)
        .collect();
    // `remaining` counts responses the shipped run queued but never requested (the page cap).
    // Queue as many unreachable sentinels: a request that reaches one fails the replay.
    for _ in 0..row["remaining"].as_u64().unwrap_or_default() {
        queue.push_back(Err(TransportError {
            message: "unreached sentinel".to_owned(),
        }));
    }
    let mut rest = GithubRest::new(Replay {
        queue,
        seen: Vec::new(),
    });
    let (undefined, actual, error) = run(row, &mut rest).await;
    let mut problems = Vec::new();

    let expected_undefined = row["resultIsUndefined"].as_bool().unwrap_or(false);
    if expected_undefined != undefined {
        problems.push(format!(
            "resultIsUndefined expected {expected_undefined} got {undefined}"
        ));
    }
    match (&row["error"], &error) {
        (Value::Null, None) => {
            if !undefined && actual != row["result"] {
                problems.push(format!("result {actual} != {}", row["result"]));
            }
        }
        (expected, Some(error)) => {
            let actual_error = error_json(error);
            if expected_error_json(expected) != actual_error {
                problems.push(format!("error {actual_error} != {expected}"));
            }
        }
        (expected, None) => problems.push(format!("expected error {expected}, got success")),
    }

    let transport = rest.into_transport();
    let actual_requests = Value::Array(transport.seen.iter().map(request_json).collect());
    if actual_requests != row["requests"] {
        problems.push(format!("requests {actual_requests} != {}", row["requests"]));
    }
    let remaining = transport.queue.len() as u64;
    if remaining != row["remaining"].as_u64().unwrap_or_default() {
        problems.push(format!("remaining {remaining} != {}", row["remaining"]));
    }

    if problems.is_empty() {
        Ok(())
    } else {
        Err(problems.join("; "))
    }
}

/// The replay transport never suspends, so a single poll completes every request.
fn block_on<F: Future>(future: F) -> F::Output {
    let mut future = pin!(future);
    let mut context = Context::from_waker(Waker::noop());
    match future.as_mut().poll(&mut context) {
        Poll::Ready(output) => output,
        Poll::Pending => panic!("replay transport suspended"),
    }
}

#[test]
fn replays_github_rest_capture() {
    let mut failures = Vec::new();
    for line in FIXTURE.lines().filter(|line| !line.trim().is_empty()) {
        let row: Value = serde_json::from_str(line).unwrap();
        if let Err(problem) = block_on(replay(&row)) {
            failures.push(format!("{}: {problem}", row["name"]));
        }
    }
    assert!(
        failures.is_empty(),
        "{} failing rows:\n{}",
        failures.len(),
        failures.join("\n")
    );
}
