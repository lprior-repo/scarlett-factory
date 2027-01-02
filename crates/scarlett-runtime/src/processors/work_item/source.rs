use crate::integration_core::pull_request_contract::pull_request_source_number;
use serde_json::Value;

use super::branch::is_safe_branch_name;
use super::fields::{commit_sha, count, text};
use crate::processors::js::{self, Thrown};
use crate::processors::signal::escape_text;

const PROVIDERS: [&str; 4] = ["github", "gitlab", "linear", "incidentio"];

fn is_pull_request(source: &Value) -> bool {
    source.get("sourceType").and_then(Value::as_str) == Some("pull-request")
}

fn meta<'a>(source: &'a Value, key: &str) -> Option<&'a Value> {
    source.get("metadata").and_then(|m| m.get(key))
}

fn nonzero(number: Option<i64>) -> Option<i64> {
    number.filter(|n| *n != 0)
}

fn provider_of(source: &Value) -> &str {
    match source
        .get("provider")
        .and_then(Value::as_str)
        .filter(|provider| PROVIDERS.contains(provider))
    {
        Some(provider) => provider,
        None => "manual",
    }
}

fn fetch_hint(source: &Value) -> Result<Option<String>, Thrown> {
    let pull_request = is_pull_request(source);
    Ok(match provider_of(source) {
        "github" if pull_request => {
            nonzero(pull_request_source_number(source)).map(|n| format!("gh pr view {n}"))
        }
        "github" => count(meta(source, "githubIssueNumber"))
            .or_else(|| count(meta(source, "number")))
            .filter(|n| *n != 0.0)
            .map(|n| format!("gh issue view {} --comments", js::number_to_string(n))),
        "gitlab" if pull_request => Some("source_control_get_change_request".to_owned()),
        "gitlab" => Some("gitlab_get_issue".to_owned()),
        "linear" => Some("linear_get_issue".to_owned()),
        "incidentio" => Some(format!(
            "incidentio_get_issue with reference {}",
            js::to_string(source.get("externalId"))?
        )),
        _ => None,
    })
}

pub fn source_line(source: &Value, card: &Value) -> Result<String, Thrown> {
    let pull_request = is_pull_request(source);
    let provider = provider_of(source);
    let gitlab = provider == "gitlab";
    let number = nonzero(
        pull_request
            .then(|| pull_request_source_number(source))
            .flatten(),
    );
    let kind = match (pull_request, gitlab) {
        (true, true) => "merge request",
        (true, false) => "pull request",
        (false, _) => "issue",
    };
    let number_text = match number {
        Some(number) => format!(" {}{number}", if gitlab { "!" } else { "#" }),
        None => String::new(),
    };
    let mut parts = vec![format!("{provider} {kind}{number_text}")];
    if let Some(key) = source.get("key").and_then(crate::non_empty_str) {
        parts.push(format!("key {key}"));
    }
    if let Some(url) = source.get("url").and_then(crate::non_empty_str) {
        parts.push(url.to_owned());
    }
    if let Some(state) = text(source.get("state")).or_else(|| text(meta(source, "state"))) {
        parts.push(format!("state {state}"));
    }
    if meta(source, "merged") == Some(&Value::Bool(true)) {
        parts.push("merged".to_owned());
    }
    if pull_request {
        push_pull_request_facts(&mut parts, source, card, number);
    }
    if let Some(fetch) = fetch_hint(source)? {
        parts.push(format!("details: {fetch}"));
    }
    let escaped: Vec<String> = parts.iter().map(|p| escape_text(p)).collect();
    Ok(format!("- {}", escaped.join(", ")))
}

fn push_pull_request_facts(
    parts: &mut Vec<String>,
    source: &Value,
    card: &Value,
    number: Option<i64>,
) {
    if let Some(head) = text(meta(source, "headBranch")).filter(|b| is_safe_branch_name(b)) {
        parts.push(format!("head branch {head}"));
    }
    let card_meta = card.get("metadata");
    let tracked = card_meta.and_then(|m| m.get("openPullRequestNumber"));
    let head_sha = commit_sha(card_meta.and_then(|m| m.get("pullRequestHeadSha")));
    let tracks_this = match (tracked, number) {
        (None, _) => true,
        (Some(value), Some(n)) => value.as_f64() == Some(n as f64),
        (Some(_), None) => false,
    };
    if let (Some(sha), true) = (head_sha, tracks_this) {
        parts.push(format!("head {sha}"));
    }
}
