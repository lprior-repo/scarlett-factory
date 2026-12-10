//! The key readings the provider adapters take from a source and its metadata: the issue and merge
//! request URL patterns, the number fallbacks, and the repository a key names.

use std::sync::LazyLock;

use regex::Regex;
use serde_json::Value;

use crate::board_events::{js_number, js_string};
use crate::card_facts::{field, present, string_value, truthy};

/// Compiles one of this module's literal patterns; the replay tests cover each of them.
#[expect(
    clippy::expect_used,
    reason = "the patterns are literals and always compile"
)]
fn compile(pattern: &str) -> Regex {
    Regex::new(pattern).expect("literal pattern compiles")
}

/// GitHub issue and pull request URLs: `owner/repo` then the number.
static GITHUB_URL: LazyLock<Regex> =
    LazyLock::new(|| compile(r"^https?://[^/]+/([^/]+/[^/]+)/(?:issues|pull)/([0-9]+)"));
/// GitLab merge request URLs. JavaScript's `.` stops at the four line terminators, as this does.
static GITLAB_MERGE_REQUEST_URL: LazyLock<Regex> = LazyLock::new(|| {
    compile(r"^https?://[^/]+/([^\n\r\x{2028}\x{2029}]+?)/-/merge_requests/([0-9]+)")
});
/// GitLab issue and work item URLs.
static GITLAB_ISSUE_URL: LazyLock<Regex> = LazyLock::new(|| {
    compile(r"^https?://[^/]+/([^\n\r\x{2028}\x{2029}]+?)/-/(?:issues|work_items)/([0-9]+)")
});
/// The repository of a GitHub key `owner/repo#n`.
pub(super) static GITHUB_REPOSITORY: LazyLock<Regex> =
    LazyLock::new(|| compile(r"^([^/#]+/[^/#]+)#[0-9]+$"));
/// The repository of a GitLab key `group/project#n` or `group/project!n`.
pub(super) static GITLAB_REPOSITORY: LazyLock<Regex> =
    LazyLock::new(|| compile(r"^([^#!]+/[^#!]+)[#!][0-9]+$"));
/// The project or team part of a Jira or Linear key such as `ENG-42`.
static ISSUE_KEY: LazyLock<Regex> = LazyLock::new(|| compile(r"^([A-Za-z][A-Za-z0-9_]*)-[0-9]+$"));

/// The capture groups of `pattern` in `text`, when it matches.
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

/// The source URL as its string, when the source has a truthy one.
fn url_text(source: &Value) -> Option<String> {
    field(source, "url")
        .filter(|url| truthy(url))
        .map(js_string)
}

/// A provider number, as its JavaScript string when the value is a JSON number.
fn number_text(value: Option<&Value>) -> Option<String> {
    value.and_then(Value::as_f64).map(js_number)
}

/// Whether the source is a pull or merge request, by its own `type`.
fn is_pull_request(source: &Value) -> bool {
    field(source, "type").and_then(Value::as_str) == Some("pull-request")
}

/// The first string among `names` that a fact holds non-empty.
pub(super) fn first_string(facts: &Value, names: &[&str]) -> Option<String> {
    names
        .iter()
        .find_map(|name| string_value(field(facts, name)))
}

/// The first capture group of `pattern` on a truthy key, as `key.match(pattern)?.[1]`.
pub(super) fn key_group(pattern: &Regex, key: Option<&Value>) -> Option<String> {
    let text = js_string(key.filter(|key| truthy(key))?);
    groups(pattern, &text)?.into_iter().next()
}

/// The project or team prefix of a Jira or Linear key.
pub(super) fn issue_key_prefix(key: Option<&Value>) -> Option<String> {
    key_group(&ISSUE_KEY, key)
}

/// GitHub's key: `owner/repo#n` from a URL, else `#n` from the number the source type names.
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

/// GitLab's key: `group/project!n` for a merge request; else the identifier, `group/project#n`
/// from an issue URL, or `#n` from the issue iid.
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
