use std::sync::LazyLock;

use regex::Regex;
use serde_json::Value;

use crate::board_engine::board_events::{js_number, js_string};
use crate::board_engine::card_facts::{field, present, string_value, truthy};

#[expect(
    clippy::expect_used,
    reason = "the patterns are literals and always compile"
)]
fn compile(pattern: &str) -> Regex {
    Regex::new(pattern).expect("literal pattern compiles")
}

static GITHUB_URL: LazyLock<Regex> =
    LazyLock::new(|| compile(r"^https?://[^/]+/([^/]+/[^/]+)/(?:issues|pull)/([0-9]+)"));
static GITLAB_MERGE_REQUEST_URL: LazyLock<Regex> = LazyLock::new(|| {
    compile(r"^https?://[^/]+/([^\n\r\x{2028}\x{2029}]+?)/-/merge_requests/([0-9]+)")
});
static GITLAB_ISSUE_URL: LazyLock<Regex> = LazyLock::new(|| {
    compile(r"^https?://[^/]+/([^\n\r\x{2028}\x{2029}]+?)/-/(?:issues|work_items)/([0-9]+)")
});
pub(super) static GITHUB_REPOSITORY: LazyLock<Regex> =
    LazyLock::new(|| compile(r"^([^/#]+/[^/#]+)#[0-9]+$"));
pub(super) static GITLAB_REPOSITORY: LazyLock<Regex> =
    LazyLock::new(|| compile(r"^([^#!]+/[^#!]+)[#!][0-9]+$"));
static ISSUE_KEY: LazyLock<Regex> = LazyLock::new(|| compile(r"^([A-Za-z][A-Za-z0-9_]*)-[0-9]+$"));

fn groups(pattern: &Regex, text: &str) -> Option<Vec<String>> {
    let captures = pattern.captures(text)?;
    Some(
        captures
            .iter()
            .skip(1)
            .map(|group| group.map_or_else(String::new, |m| m.as_str().to_owned()))
            .collect(),
    )
}

fn url_text(source: &Value) -> Option<String> {
    field(source, "url")
        .filter(|url| truthy(url))
        .map(js_string)
}

fn number_text(value: Option<&Value>) -> Option<String> {
    value.and_then(Value::as_f64).map(js_number)
}

fn is_pull_request(source: &Value) -> bool {
    field(source, "type").and_then(Value::as_str) == Some("pull-request")
}

pub(super) fn first_string(facts: &Value, names: &[&str]) -> Option<String> {
    names
        .iter()
        .find_map(|name| string_value(field(facts, name)))
}

pub(super) fn key_group(pattern: &Regex, key: Option<&Value>) -> Option<String> {
    let text = js_string(key.filter(|key| truthy(key))?);
    groups(pattern, &text)?.into_iter().next()
}

pub(super) fn issue_key_prefix(key: Option<&Value>) -> Option<String> {
    key_group(&ISSUE_KEY, key)
}

pub(super) fn github_key(source: &Value, facts: &Value) -> Option<String> {
    if let Some([repo, number]) = url_text(source)
        .and_then(|url| groups(&GITHUB_URL, &url))
        .as_deref()
    {
        return Some(format!("{repo}#{number}"));
    }
    let name = if is_pull_request(source) {
        "githubPullRequestNumber"
    } else {
        "githubIssueNumber"
    };
    let number = present(field(facts, name)).or_else(|| field(facts, "number"));
    number_text(number).map(|number| format!("#{number}"))
}

pub(super) fn gitlab_key(source: &Value, facts: &Value) -> Option<String> {
    if is_pull_request(source) {
        if let Some([project, iid]) = url_text(source)
            .and_then(|url| groups(&GITLAB_MERGE_REQUEST_URL, &url))
            .as_deref()
        {
            return Some(format!("{project}!{iid}"));
        }
        return number_text(field(facts, "gitlabMergeRequestIid")).map(|iid| format!("!{iid}"));
    }
    if let Some(identifier) = string_value(field(facts, "identifier")) {
        return Some(identifier);
    }
    if let Some([project, iid]) = url_text(source)
        .and_then(|url| groups(&GITLAB_ISSUE_URL, &url))
        .as_deref()
    {
        return Some(format!("{project}#{iid}"));
    }
    number_text(field(facts, "gitlabIssueIid")).map(|iid| format!("#{iid}"))
}
