//! Port of the pure reconciliation builders in `integrations/github/rules.js`.
//!
//! The sweep replays state it reads back from GitHub as the deliveries the rules ingress would
//! have received. These builders reproduce the original `JSON.stringify` output, key order
//! included, and are replayed against `tests/fixtures/github_reconcile_events.jsonl`. Storage,
//! the reconciler, and the discovery lister are adapter responsibilities (see rust/MAP.md).

use std::collections::HashSet;

use serde_json::{Map, Value};
use sha2::{Digest, Sha256};

use crate::js::{js_number_string, json_number};

pub const FACTORY_PULL_REQUEST_RECONCILIATION_KEY: &str = "factoryPullRequestReconciliation";

/// The repository a sweep reconciles, as the webhook payload names it.
#[derive(Debug, Clone, PartialEq)]
pub struct Repository {
    pub id: f64,
    pub installation_id: f64,
    pub full_name: String,
}

/// A pull request as a version-control listing reports it, before the open-state facts are applied.
#[derive(Debug, Clone)]
pub struct ListedPullRequest {
    pub id: f64,
    pub title: String,
    pub url: String,
    pub assignees: Vec<String>,
    pub requested_reviewers: Vec<String>,
    pub labels: Vec<String>,
    pub head_branch: String,
    pub base_branch: String,
    pub author: Option<String>,
    pub created_at: Option<String>,
    pub head_sha: Option<String>,
    pub updated_at: Option<String>,
}

/// The facts of a pull request a reconciliation compares against Factory's cards.
#[derive(Debug, Clone, PartialEq)]
pub struct PullRequestState {
    pub number: f64,
    pub title: String,
    pub url: String,
    pub state: String,
    pub draft: bool,
    pub merged: bool,
    pub assignees: Vec<String>,
    pub requested_reviewers: Vec<String>,
    pub labels: Vec<String>,
    pub head_branch: String,
    pub base_branch: String,
    pub author: Option<String>,
    pub created_at: Option<String>,
    pub head_sha: Option<String>,
    pub updated_at: Option<String>,
}

/// The facts of an issue a reconciliation compares against Factory's cards.
#[derive(Debug, Clone, PartialEq)]
pub struct IssueState {
    pub title: String,
    pub url: String,
    pub state_reason: Option<String>,
    pub created_at: Option<String>,
    pub updated_at: Option<String>,
    pub author: Option<String>,
    pub assignees: Vec<String>,
    pub labels: Vec<String>,
}

/// The `externalSource` a work item carries.
#[derive(Debug, Clone, PartialEq)]
pub struct ExternalSource {
    pub source_type: String,
    pub url: Option<String>,
    pub external_id: Option<String>,
}

/// The parts of a work item the reconciliation matches on.
#[derive(Debug, Clone, PartialEq)]
pub struct ReconcileItem {
    pub external_source: Option<ExternalSource>,
    /// `workItem.metadata.githubRepositoryId`, stamped at intake.
    pub github_repository_id: Option<f64>,
}

/// The `source` a pull request attaches to a thread.
#[derive(Debug, Clone, PartialEq)]
pub struct AttachedSource {
    pub integration_id: String,
    pub url: Option<String>,
    pub external_id: Option<String>,
}

/// Whether a pull request's card is still pending or has settled to its final outcome.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reconciliation {
    Pending,
    Settled,
}

impl PullRequestState {
    /// The listed-state wire shape (`listedPullRequestState` output), in the original key order.
    pub fn to_json(&self) -> Value {
        let mut entries = vec![
            ("number", json_number(self.number)),
            ("title", Value::from(self.title.as_str())),
            ("url", Value::from(self.url.as_str())),
            ("state", Value::from(self.state.as_str())),
            ("draft", Value::Bool(self.draft)),
            ("merged", Value::Bool(self.merged)),
            ("assignees", strings(&self.assignees)),
            ("requestedReviewers", strings(&self.requested_reviewers)),
            ("labels", strings(&self.labels)),
            ("headBranch", Value::from(self.head_branch.as_str())),
            ("baseBranch", Value::from(self.base_branch.as_str())),
        ];
        push_truthy(&mut entries, "author", &self.author);
        push_present(&mut entries, "createdAt", &self.created_at);
        push_present(&mut entries, "headSha", &self.head_sha);
        push_present(&mut entries, "updatedAt", &self.updated_at);
        object(entries)
    }
}

/// The facts of an open, non-draft pull request as a version-control listing reports them.
pub fn listed_pull_request_state(pull_request: ListedPullRequest) -> PullRequestState {
    PullRequestState {
        number: pull_request.id,
        title: pull_request.title,
        url: pull_request.url,
        state: "open".to_owned(),
        draft: false,
        merged: false,
        assignees: pull_request.assignees,
        requested_reviewers: pull_request.requested_reviewers,
        labels: pull_request.labels,
        head_branch: pull_request.head_branch,
        base_branch: pull_request.base_branch,
        author: non_empty_owned(pull_request.author),
        created_at: pull_request.created_at,
        head_sha: pull_request.head_sha,
        updated_at: pull_request.updated_at,
    }
}

/// Extracts the PR number a work item tracks, but only when the item belongs to the repository.
/// A URL pins the repository; the legacy key embeds its id; a canonical key carries no
/// repository, so it is trusted only when the item has no URL.
pub fn reconcilable_pull_request_number(
    item: &ReconcileItem,
    repository: &Repository,
) -> Option<f64> {
    let source = item.external_source.as_ref()?;
    if source.source_type != "pull-request" {
        return None;
    }
    if let Some(url) = non_empty(source.url.as_deref()) {
        let (full_name, number) = parse_repo_url(url, "pull")?;
        return (full_name == repository.full_name).then_some(number);
    }
    let external_id = source.external_id.as_deref()?;
    if let Some((repository_id, number)) = parse_legacy(external_id, "github:", "pull-request:") {
        return (repository_id == repository.id).then_some(number);
    }
    parse_prefixed_digits(external_id, "github-pr:")
}

/// The number of an attached pull request source, when it belongs to the repository.
pub fn attached_pull_request_number(
    source: &AttachedSource,
    repository: &Repository,
) -> Option<f64> {
    if source.integration_id != "github" {
        return None;
    }
    if let Some(url) = non_empty(source.url.as_deref()) {
        let (full_name, number) = parse_repo_url(url, "pull")?;
        return (full_name == repository.full_name).then_some(number);
    }
    let (repository_id, number) = parse_legacy(
        source.external_id.as_deref()?,
        "pull-request:github:",
        "pull-request:",
    )?;
    (repository_id == repository.id).then_some(number)
}

/// Extracts the issue number a work item tracks, but only when the item belongs to the repository.
/// Stricter than the pull-request variant: a canonical key with no URL is trusted only when the
/// intake-stamped repository id confirms the repository, because the sweep initiates closes.
pub fn reconcilable_issue_number(item: &ReconcileItem, repository: &Repository) -> Option<f64> {
    let source = item.external_source.as_ref()?;
    if source.source_type != "issue" {
        return None;
    }
    let stamped = item.github_repository_id == Some(repository.id);
    if let Some(url) = non_empty(source.url.as_deref()) {
        let (full_name, number) = parse_repo_url(url, "issues")?;
        return (full_name == repository.full_name || stamped).then_some(number);
    }
    let external_id = source.external_id.as_deref()?;
    if let Some((repository_id, number)) = parse_legacy(external_id, "github:", "issue:") {
        return (repository_id == repository.id).then_some(number);
    }
    let number = parse_prefixed_digits(external_id, "github-issue:")?;
    stamped.then_some(number)
}

pub fn reconciled_issue_closed_event(
    repository: &Repository,
    issue_number: f64,
    state: &IssueState,
) -> Value {
    let mut issue = vec![
        ("number", json_number(issue_number)),
        ("title", Value::from(state.title.as_str())),
        ("html_url", Value::from(state.url.as_str())),
        ("state", Value::from("closed")),
    ];
    push_truthy(&mut issue, "state_reason", &state.state_reason);
    push_truthy(&mut issue, "created_at", &state.created_at);
    push_truthy(&mut issue, "updated_at", &state.updated_at);
    issue.push(("assignees", logins(&state.assignees)));
    envelope(
        "issues",
        format!(
            "reconcile:{}:issue:{}:closed",
            js_number_string(repository.id),
            js_number_string(issue_number)
        ),
        "closed",
        repository,
        state.author.as_deref().unwrap_or("github"),
        ("issue", object(issue)),
    )
}

/// The label-drift replay: an open issue whose labels changed without a `labeled`/`unlabeled`
/// delivery arriving. Synthesized as an `opened` delivery so the deployment's `issueOpened` rule
/// decides placement, exactly as it does at arrival.
pub fn reconciled_issue_relabeled_event(
    repository: &Repository,
    issue_number: f64,
    state: &IssueState,
) -> Value {
    let mut sorted: Vec<&str> = state.labels.iter().map(String::as_str).collect();
    sorted.sort_by(|left, right| left.encode_utf16().cmp(right.encode_utf16()));
    let digest = sha256_hex16(&sorted.join("\n"));
    let version = truthy(&state.updated_at).map_or_else(String::new, |updated_at| {
        format!(":{}", sha256_hex16(updated_at))
    });
    let delivery_id = format!(
        "reconcile:{}:issue:{}:relabeled:{digest}{version}",
        js_number_string(repository.id),
        js_number_string(issue_number)
    );
    issue_opened_event(repository, issue_number, state, delivery_id)
}

/// The missed-open replay: an open issue with no Work card. Synthesized as the same `opened`
/// delivery, with a delivery id stable per issue so repeat sweeps dedupe at the ingress.
pub fn reconciled_issue_opened_event(
    repository: &Repository,
    issue_number: f64,
    state: &IssueState,
) -> Value {
    let delivery_id = format!(
        "reconcile:{}:issue:{}:opened",
        js_number_string(repository.id),
        js_number_string(issue_number)
    );
    issue_opened_event(repository, issue_number, state, delivery_id)
}

pub fn polled_pull_request_event(
    repository: &Repository,
    pull_request_number: f64,
    state: &PullRequestState,
) -> Value {
    let created_at = state.created_at.as_deref().unwrap_or("undefined");
    let delivery_id = format!(
        "poll:{}:pull-request:{}:{created_at}",
        js_number_string(repository.id),
        js_number_string(pull_request_number)
    );
    pull_request_opened_event(repository, pull_request_number, state, delivery_id)
}

/// Replays an open pull request that has no card as the `opened` delivery GitHub never sent.
pub fn reconciled_pull_request_opened_event(
    repository: &Repository,
    pull_request_number: f64,
    state: &PullRequestState,
) -> Value {
    let delivery_id = format!(
        "reconcile:{}:pull-request:{}:opened",
        js_number_string(repository.id),
        js_number_string(pull_request_number)
    );
    pull_request_opened_event(repository, pull_request_number, state, delivery_id)
}

pub fn reconciled_closed_event(
    repository: &Repository,
    pull_request_number: f64,
    state: &PullRequestState,
    merged_by: Option<&str>,
) -> Value {
    let outcome = if state.merged { "merged" } else { "closed" };
    envelope(
        "pull_request",
        format!(
            "reconcile:{}:pull-request:{}:{outcome}",
            js_number_string(repository.id),
            js_number_string(pull_request_number)
        ),
        "closed",
        repository,
        merged_by.unwrap_or("github"),
        (
            "pull_request",
            pull_request_payload_with_state(pull_request_number, state, "closed"),
        ),
    )
}

pub fn pull_request_payload(pull_request_number: f64, state: &PullRequestState) -> Value {
    pull_request_payload_with_state(pull_request_number, state, &state.state)
}

pub fn reconciled_pull_request_metadata(
    state: &PullRequestState,
    reconciliation: Option<Reconciliation>,
    author_trusted: Option<bool>,
) -> Value {
    let mut entries = vec![
        ("state", Value::from(state.state.as_str())),
        ("draft", Value::Bool(state.draft)),
        ("merged", Value::Bool(state.merged)),
    ];
    push_truthy(&mut entries, "author", &state.author);
    entries.push(("assignees", strings(&state.assignees)));
    entries.push(("requestedReviewers", strings(&state.requested_reviewers)));
    entries.push(("labels", strings(&state.labels)));
    if let Some(trusted) = author_trusted {
        entries.push(("authorTrusted", Value::Bool(trusted)));
    }
    if let Some(reconciliation) = reconciliation {
        let value = match reconciliation {
            Reconciliation::Pending => Value::Null,
            Reconciliation::Settled => Value::from(if state.merged { "merged" } else { "closed" }),
        };
        entries.push((FACTORY_PULL_REQUEST_RECONCILIATION_KEY, value));
    }
    object(entries)
}

/// The settled outcome a metadata record records, or `None` when it is not a closed pull request
/// with a boolean `merged` flag.
pub fn reconciled_pull_request_outcome(
    state: Option<&str>,
    merged: Option<bool>,
) -> Option<&'static str> {
    if state != Some("closed") {
        return None;
    }
    match merged? {
        true => Some("merged"),
        false => Some("closed"),
    }
}

/// Whether two string lists hold the same set of strings. A missing `right` matches anything;
/// a missing `left` matches nothing; non-string `left` entries are ignored.
pub fn same_strings(left: Option<&[Option<&str>]>, right: Option<&[&str]>) -> bool {
    let Some(right) = right else {
        return true;
    };
    let Some(left) = left else {
        return false;
    };
    let left_values: HashSet<&str> = left.iter().flatten().copied().collect();
    let right_values: HashSet<&str> = right.iter().copied().collect();
    left_values.len() == right_values.len()
        && left_values.iter().all(|value| right_values.contains(value))
}

fn issue_opened_event(
    repository: &Repository,
    issue_number: f64,
    state: &IssueState,
    delivery_id: String,
) -> Value {
    let mut issue = vec![
        ("number", json_number(issue_number)),
        ("title", Value::from(state.title.as_str())),
        ("html_url", Value::from(state.url.as_str())),
        ("state", Value::from("open")),
    ];
    push_truthy(&mut issue, "created_at", &state.created_at);
    push_truthy(&mut issue, "updated_at", &state.updated_at);
    issue.push(("assignees", logins(&state.assignees)));
    issue.push(("labels", names(&state.labels)));
    envelope(
        "issues",
        delivery_id,
        "opened",
        repository,
        state.author.as_deref().unwrap_or("github"),
        ("issue", object(issue)),
    )
}

fn pull_request_opened_event(
    repository: &Repository,
    pull_request_number: f64,
    state: &PullRequestState,
    delivery_id: String,
) -> Value {
    envelope(
        "pull_request",
        delivery_id,
        "opened",
        repository,
        state.author.as_deref().unwrap_or("__unknown__"),
        (
            "pull_request",
            pull_request_payload(pull_request_number, state),
        ),
    )
}

fn pull_request_payload_with_state(
    pull_request_number: f64,
    state: &PullRequestState,
    state_label: &str,
) -> Value {
    let mut entries = vec![
        ("number", json_number(pull_request_number)),
        ("title", Value::from(state.title.as_str())),
        ("html_url", Value::from(state.url.as_str())),
        ("state", Value::from(state_label)),
        ("draft", Value::Bool(state.draft)),
        ("merged", Value::Bool(state.merged)),
        ("assignees", logins(&state.assignees)),
        ("requested_reviewers", logins(&state.requested_reviewers)),
        ("labels", names(&state.labels)),
    ];
    let mut head = vec![("ref", Value::from(state.head_branch.as_str()))];
    push_truthy(&mut head, "sha", &state.head_sha);
    entries.push(("head", object(head)));
    entries.push((
        "base",
        object(vec![("ref", Value::from(state.base_branch.as_str()))]),
    ));
    push_truthy(&mut entries, "created_at", &state.created_at);
    push_truthy(&mut entries, "updated_at", &state.updated_at);
    if let Some(author) = truthy(&state.author) {
        entries.push(("user", object(vec![("login", Value::from(author))])));
    }
    object(entries)
}

/// The delivery envelope the rules ingress consumes: `event`, `deliveryId`, and a `payload`.
fn envelope(
    event_name: &str,
    delivery_id: String,
    action: &str,
    repository: &Repository,
    sender: &str,
    subject: (&'static str, Value),
) -> Value {
    let payload = object(vec![
        ("action", Value::from(action)),
        (
            "installation",
            object(vec![("id", json_number(repository.installation_id))]),
        ),
        (
            "repository",
            object(vec![
                ("id", json_number(repository.id)),
                ("full_name", Value::from(repository.full_name.as_str())),
            ]),
        ),
        ("sender", object(vec![("login", Value::from(sender))])),
        subject,
    ]);
    object(vec![
        ("event", Value::from(event_name)),
        ("deliveryId", Value::from(delivery_id)),
        ("payload", payload),
    ])
}

fn object(entries: Vec<(&'static str, Value)>) -> Value {
    let mut map = Map::new();
    for (key, value) in entries {
        map.insert(key.to_owned(), value);
    }
    Value::Object(map)
}

/// A JavaScript truthy string: present and non-empty.
fn truthy(value: &Option<String>) -> Option<&str> {
    value.as_deref().filter(|text| !text.is_empty())
}

fn non_empty(value: Option<&str>) -> Option<&str> {
    value.filter(|text| !text.is_empty())
}

fn non_empty_owned(value: Option<String>) -> Option<String> {
    value.filter(|text| !text.is_empty())
}

/// Appends `key` when the value is a JavaScript-truthy string.
fn push_truthy(
    entries: &mut Vec<(&'static str, Value)>,
    key: &'static str,
    value: &Option<String>,
) {
    if let Some(text) = truthy(value) {
        entries.push((key, Value::from(text)));
    }
}

/// Appends `key` when the value is present, empty or not (the JavaScript `!== undefined` check).
fn push_present(
    entries: &mut Vec<(&'static str, Value)>,
    key: &'static str,
    value: &Option<String>,
) {
    if let Some(text) = value {
        entries.push((key, Value::from(text.as_str())));
    }
}

fn strings(values: &[String]) -> Value {
    Value::Array(
        values
            .iter()
            .map(|value| Value::from(value.as_str()))
            .collect(),
    )
}

fn logins(values: &[String]) -> Value {
    Value::Array(
        values
            .iter()
            .map(|login| object(vec![("login", Value::from(login.as_str()))]))
            .collect(),
    )
}

fn names(values: &[String]) -> Value {
    Value::Array(
        values
            .iter()
            .map(|name| object(vec![("name", Value::from(name.as_str()))]))
            .collect(),
    )
}

/// The first 16 hex digits of a SHA-256 digest.
fn sha256_hex16(input: &str) -> String {
    Sha256::digest(input.as_bytes())
        .iter()
        .take(8)
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

/// `^https?:\/\/[^/]+\/(.+)\/{segment}\/(\d+)(?:[/?#]|$)`, with the greedy `(.+)` taking the
/// last `/{segment}/` whose number ends the URL or is followed by `/`, `?` or `#`.
fn parse_repo_url<'a>(url: &'a str, segment: &str) -> Option<(&'a str, f64)> {
    let rest = url
        .strip_prefix("https://")
        .or_else(|| url.strip_prefix("http://"))?;
    let (host, path) = rest.split_once('/')?;
    if host.is_empty() {
        return None;
    }
    let marker = format!("/{segment}/");
    let mut search_end = path.len();
    while let Some(index) = path.get(..search_end)?.rfind(&marker) {
        if let Some(found) = repo_url_match(path, index, &marker) {
            return Some(found);
        }
        // A marker may start one byte before the previous match ends ("/pull/pull/").
        search_end = index + marker.len() - 1;
    }
    None
}

fn repo_url_match<'a>(path: &'a str, index: usize, marker: &str) -> Option<(&'a str, f64)> {
    let full_name = path.get(..index)?;
    if full_name.is_empty() || full_name.chars().any(is_line_terminator) {
        return None;
    }
    let tail = path.get(index + marker.len()..)?;
    let digits = tail.bytes().take_while(u8::is_ascii_digit).count();
    let terminator = tail.get(digits..)?;
    if digits == 0 || !(terminator.is_empty() || terminator.starts_with(['/', '?', '#'])) {
        return None;
    }
    Some((full_name, parse_digits(tail.get(..digits)?)?))
}

fn is_line_terminator(character: char) -> bool {
    matches!(character, '\n' | '\r' | '\u{2028}' | '\u{2029}')
}

/// `^{prefix}(\d+){middle}(\d+)$`, returning both numbers.
fn parse_legacy(text: &str, prefix: &str, middle: &str) -> Option<(f64, f64)> {
    let rest = text.strip_prefix(prefix)?;
    let (first, rest) = rest.split_once(':')?;
    let last = rest.strip_prefix(middle)?;
    Some((parse_digits(first)?, parse_digits(last)?))
}

/// `^{prefix}(\d+)$`.
fn parse_prefixed_digits(text: &str, prefix: &str) -> Option<f64> {
    parse_digits(text.strip_prefix(prefix)?)
}

/// A non-empty run of ASCII digits, as the JavaScript `Number` conversion reads it.
fn parse_digits(text: &str) -> Option<f64> {
    if text.is_empty() || !text.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    text.parse::<f64>().ok()
}
