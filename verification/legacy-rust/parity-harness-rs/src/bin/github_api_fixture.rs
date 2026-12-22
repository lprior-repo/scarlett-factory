use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde_json::{Value, json};

fn item(path: &str) -> Option<Value> {
    let (kind, number) = path.strip_prefix("/repos/octo/repo/")?.split_once('/')?;
    let number = number.parse::<u8>().ok()?;
    let user = json!({"login":"octocat"});
    Some(match (kind, number) {
        ("issues", 3) => {
            json!({"title":"Open issue","html_url":"https://github.com/octo/repo/issues/3","state":"open","state_reason":null,"updated_at":"2026-01-02T00:00:00Z","assignees":[],"labels":[{"name":"bug"}],"user":user,"created_at":"2026-01-01T00:00:00Z"})
        }
        ("issues", 4) => {
            json!({"title":"Closed issue","html_url":"https://github.com/octo/repo/issues/4","state":"closed","state_reason":"completed","assignees":[],"labels":[],"user":user,"created_at":"2026-01-01T00:00:00Z","updated_at":"2026-01-02T00:00:00Z"})
        }
        ("issues", 7) => {
            json!({"title":"Pull 7 as issue","html_url":"https://github.com/octo/repo/pull/7","state":"closed","state_reason":null,"assignees":[],"labels":[],"user":user,"created_at":"2026-01-01T00:00:00Z","updated_at":"2026-01-03T00:00:00Z","pull_request":{"url":"https://api.github.com/repos/octo/repo/pulls/7"}})
        }
        ("pulls", 7) => {
            json!({"title":"Merged pull","html_url":"https://github.com/octo/repo/pull/7","state":"closed","draft":false,"merged":true,"merged_at":"2026-01-03T00:00:00Z","assignees":[],"requested_reviewers":[],"labels":[],"user":user,"head":{"name":"feature"},"base":{"name":"main"},"created_at":"2026-01-01T00:00:00Z"})
        }
        ("pulls", 8) => {
            json!({"title":"Draft pull","html_url":"https://github.com/octo/repo/pull/8","state":"open","draft":true,"merged":false,"merged_at":null,"assignees":[],"requested_reviewers":[],"labels":[],"user":user,"head":{"name":"draft"},"base":{"name":"main"},"created_at":"2026-01-01T00:00:00Z"})
        }
        ("pulls", 9) => {
            json!({"title":"Closed unmerged pull","html_url":"https://github.com/octo/repo/pull/9","state":"closed","draft":false,"merged":false,"merged_at":null,"assignees":[],"requested_reviewers":[],"labels":[],"user":user,"head":{"name":"dropped"},"base":{"name":"main"},"created_at":"2026-01-01T00:00:00Z"})
        }
        _ => return None,
    })
}

fn response(method: &str, path: &str) -> (u16, &'static str, Value) {
    let parts: Vec<_> = path.split('/').collect();
    match (method, parts.as_slice()) {
        ("POST", ["", "app", "installations", "43", "access_tokens"]) => {
            (401, "Unauthorized", json!({"message":"Bad credentials"}))
        }
        ("POST", ["", "app", "installations", id, "access_tokens"])
            if !id.is_empty() && id.bytes().all(|c| c.is_ascii_digit()) =>
        {
            (
                201,
                "Created",
                json!({"token":"ghs_oracle","expires_at":"2099-01-01T00:00:00Z"}),
            )
        }
        (
            "GET",
            [
                "",
                "repos",
                _,
                _,
                "collaborators",
                login @ ("octocat" | "slowmember"),
                "permission",
            ],
        ) => {
            if *login == "slowmember" {
                thread::sleep(Duration::from_secs(6));
            }
            (
                200,
                "OK",
                json!({"permission":"write","user":{"login":login}}),
            )
        }
        _ if method == "GET"
            && let Some(value) = item(path) =>
        {
            (200, "OK", value)
        }
        _ => (404, "Not Found", json!({"message":"Not Found"})),
    }
}

fn main() -> anyhow::Result<()> {
    parity_harness::serve_json(|method, path, _| {
        let now = SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs_f64();
        eprintln!("{now:.3} fixture {method} {path}");
        let (status, reason, value) = response(method, path);
        Ok((status, reason, value.to_string()))
    })
}
