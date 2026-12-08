//! Port of `integrations/gitlab/intake-lookup.js` (`gitlabIntakeLookup`): reads a GitLab issue or
//! merge request for the intake tester, only from a project linked to the Factory project on the
//! URL's host and only through that link's connection. The facts mirror what a webhook arrival
//! would carry, with author trust taken from the author's project access.

use std::sync::LazyLock;

use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use factory_board_engine::card_facts::card_rule_facts;
use factory_integration_core::Failure;
use factory_reconcile::config::js_trim;
use mastra_contracts::gitlab_reference::{encode_issue_reference, normalize_gitlab_host};
use regex::Regex;
use serde_json::{Map, Value, json};

use crate::webhook_classify::{js_number_value, js_text};

const ISSUE_HOST_MISSING: &str = "GitLab issue reference is missing its instance host.";
const NULL_ELEMENT_READ: &str = "Cannot read properties of null (reading 'username')";
const NOT_A_LIST: &str = "(intermediate value).map is not a function";
const TRUST_LEVEL: f64 = 30.0;

/// The GitLab reads the lookup needs. The adapter behind them owns the store and the API client.
pub trait GitLabIntakePorts {
    /// Connections with their repositories for the factory project; empty when the factory has no
    /// source control.
    fn connections_with_repositories(
        &self,
        org_id: &str,
        factory_project_id: &str,
    ) -> Result<Vec<Value>, Failure>;
    fn resolve_connection(&self, external_id: &Value, host: &str) -> Result<String, Failure>;
    fn read_work_item(
        &self,
        connection_id: &str,
        project_id: &Value,
        kind: &str,
        iid: f64,
    ) -> Result<Option<Value>, Failure>;
    fn member_access_level(
        &self,
        connection_id: &str,
        project_id: &Value,
        username: &Value,
    ) -> Result<Option<f64>, Failure>;
}

/// `GITLAB_ITEM_URL` from the original. The path and tail exclude the JS line terminators, and
/// digits are ASCII as `\d` is without the `u` flag.
static ITEM_URL: LazyLock<Regex> = LazyLock::new(|| {
    compile(concat!(
        r"^(?i-u:https?)://([^/]+)/([^\n\r\x{2028}\x{2029}]+?)/-/(?i-u:(issues|work_items|merge_requests))/([0-9]+)",
        r"(?:[/?#][^\n\r\x{2028}\x{2029}]*)?$",
    ))
});

static DECIMAL: LazyLock<Regex> =
    LazyLock::new(|| compile(r"^[+-]?(?:[0-9]+\.?[0-9]*|\.[0-9]+)(?:[eE][+-]?[0-9]+)?$"));

#[expect(
    clippy::expect_used,
    reason = "constant patterns, exercised by the replay tests"
)]
fn compile(pattern: &str) -> Regex {
    Regex::new(pattern).expect("constant pattern compiles")
}

/// A parsed GitLab item URL.
struct ItemUrl {
    host: String,
    path: String,
    merge_request: bool,
    iid: f64,
}

/// The linked repository the lookup resolved.
struct Link {
    installation_id: Value,
    project_id: Value,
    slug: String,
}

/// Runs the intake lookup. `Ok(None)` means the URL is not a GitLab item URL (JS `undefined`).
pub fn lookup_gitlab_intake(
    ports: &impl GitLabIntakePorts,
    org_id: &str,
    factory_project_id: &str,
    url: &str,
) -> Result<Option<Value>, Failure> {
    let Some(item) = parse_item_url(url) else {
        return Ok(None);
    };
    let Some(link) = find_link(ports, org_id, factory_project_id, &item)? else {
        return Ok(Some(json!({ "status": "not_linked" })));
    };
    let kind = if item.merge_request {
        "merge_request"
    } else {
        "issue"
    };
    let connection_id = ports.resolve_connection(&link.installation_id, &item.host)?;
    let work_item = ports
        .read_work_item(&connection_id, &link.project_id, kind, item.iid)
        .ok()
        .flatten()
        .filter(js_truthy);
    let Some(work_item) = work_item else {
        return Ok(Some(json!({ "status": "not_found" })));
    };
    found(ports, &connection_id, &item, &link, &work_item).map(Some)
}

fn parse_item_url(url: &str) -> Option<ItemUrl> {
    let caps = ITEM_URL.captures(js_trim(url))?;
    let group = |index| caps.get(index).map_or("", |m| m.as_str());
    Some(ItemUrl {
        host: normalize_gitlab_host(group(1)),
        path: group(2).to_lowercase(),
        merge_request: group(3).eq_ignore_ascii_case("merge_requests"),
        iid: string_to_number(group(4)),
    })
}

/// The first linked repository on `item`'s host whose slug equals its path (case-insensitively).
fn find_link(
    ports: &impl GitLabIntakePorts,
    org_id: &str,
    factory_project_id: &str,
    item: &ItemUrl,
) -> Result<Option<Link>, Failure> {
    let connections = ports.connections_with_repositories(org_id, factory_project_id)?;
    for connection in connections.iter().filter(|c| host_matches(c, &item.host)) {
        let installation_id = path_get(connection, &["installation", "externalId"]);
        for repository in repositories(connection) {
            let slug = repository.get("slug").and_then(Value::as_str);
            if slug.map(str::to_lowercase).as_deref() != Some(item.path.as_str()) {
                continue;
            }
            return Ok(Some(Link {
                installation_id: installation_id.cloned().unwrap_or(Value::Null),
                project_id: repository.get("externalId").cloned().unwrap_or(Value::Null),
                slug: slug.unwrap_or_default().to_owned(),
            }));
        }
    }
    Ok(None)
}

/// `typeof installation.providerMetadata.host === "string"` and normalizes to `host`.
fn host_matches(connection: &Value, host: &str) -> bool {
    path_get(connection, &["installation", "providerMetadata", "host"])
        .and_then(Value::as_str)
        .is_some_and(|linked| normalize_gitlab_host(linked) == host)
}

/// Each linked repository of a connection; a missing list yields none.
fn repositories(connection: &Value) -> impl Iterator<Item = &Value> {
    connection
        .get("repositories")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|link| link.get("repository"))
        .filter(|repository| repository.is_object())
}

fn found(
    ports: &impl GitLabIntakePorts,
    connection_id: &str,
    item: &ItemUrl,
    link: &Link,
    work_item: &Value,
) -> Result<Value, Failure> {
    let metadata = metadata(ports, connection_id, item, link, work_item)?;
    let source_key = source_key(item, link)?;
    let url = work_item.get("web_url").cloned();
    let external_source = external_source(item.merge_request, &source_key, url.as_ref());
    let mut input = Map::new();
    if let Some(title) = work_item.get("title") {
        input.insert("title".to_owned(), title.clone());
    }
    input.insert("metadata".to_owned(), Value::Object(metadata));
    input.insert("externalSource".to_owned(), external_source);
    let facts =
        card_rule_facts(&Value::Object(input)).map_err(|error| Failure(error.to_string()))?;
    let mut result = Map::new();
    result.insert("status".to_owned(), json!("found"));
    if let Some(title) = work_item.get("title") {
        result.insert("title".to_owned(), title.clone());
    }
    if let Some(url) = url {
        result.insert("url".to_owned(), url);
    }
    result.insert("facts".to_owned(), Value::Object(facts));
    Ok(Value::Object(result))
}

fn metadata(
    ports: &impl GitLabIntakePorts,
    connection_id: &str,
    item: &ItemUrl,
    link: &Link,
    work_item: &Value,
) -> Result<Map<String, Value>, Failure> {
    let mut metadata = shared_metadata(ports, connection_id, item, link, work_item)?;
    if is_merge_request(work_item) {
        merge_request_metadata(&mut metadata, item, work_item)?;
    } else {
        metadata.insert("gitlabIssueIid".to_owned(), js_number_value(item.iid));
        metadata.insert(
            "identifier".to_owned(),
            json!(format!("{}#{}", link.slug, identifier_number(item.iid))),
        );
        let closed = work_item.get("state").and_then(Value::as_str) == Some("closed");
        metadata.insert(
            "state".to_owned(),
            json!(if closed { "closed" } else { "open" }),
        );
    }
    Ok(metadata)
}

/// Port of `externalSourceForWorkItem` for the GitLab issue and merge-request source types. The
/// URL is omitted when the JS would find it falsy, which for a GitLab `web_url` means empty.
fn external_source(merge_request: bool, source_key: &str, url: Option<&Value>) -> Value {
    let kind = if merge_request {
        "pull-request"
    } else {
        "issue"
    };
    let mut source = Map::new();
    source.insert("integrationId".to_owned(), json!("gitlab"));
    source.insert("type".to_owned(), json!(kind));
    source.insert("externalId".to_owned(), json!(source_key));
    if let Some(url) = url.filter(|url| url.as_str().is_some_and(|text| !text.is_empty())) {
        source.insert("url".to_owned(), url.clone());
    }
    Value::Object(source)
}

/// `"source_branch" in item`: key presence, not value.
fn is_merge_request(work_item: &Value) -> bool {
    work_item
        .as_object()
        .is_some_and(|fields| fields.contains_key("source_branch"))
}

fn shared_metadata(
    ports: &impl GitLabIntakePorts,
    connection_id: &str,
    item: &ItemUrl,
    link: &Link,
    work_item: &Value,
) -> Result<Map<String, Value>, Failure> {
    let author = work_item
        .get("author")
        .and_then(|a| a.get("username"))
        .filter(|v| js_truthy(v));
    let trusted = match author {
        Some(name) => {
            let level = ports
                .member_access_level(connection_id, &link.project_id, name)
                .ok()
                .flatten()
                .unwrap_or(0.0);
            level >= TRUST_LEVEL
        }
        None => false,
    };
    let mut metadata = Map::new();
    metadata.insert("gitlabHost".to_owned(), json!(item.host));
    metadata.insert(
        "gitlabProjectId".to_owned(),
        js_number_value(js_number_of(&link.project_id)),
    );
    if let Some(name) = author {
        metadata.insert("author".to_owned(), name.clone());
    }
    metadata.insert("authorTrusted".to_owned(), json!(trusted));
    metadata.insert(
        "assignees".to_owned(),
        Value::Array(usernames(work_item.get("assignees"))?),
    );
    let labels = work_item.get("labels").filter(|v| !v.is_null()).cloned();
    metadata.insert("labels".to_owned(), labels.unwrap_or_else(|| json!([])));
    Ok(metadata)
}

fn merge_request_metadata(
    metadata: &mut Map<String, Value>,
    item: &ItemUrl,
    merge_request: &Value,
) -> Result<(), Failure> {
    let state = merge_request.get("state").and_then(Value::as_str);
    let draft = non_null(merge_request.get("draft"))
        .or_else(|| non_null(merge_request.get("work_in_progress")))
        .cloned()
        .unwrap_or(json!(false));
    metadata.insert(
        "gitlabMergeRequestIid".to_owned(),
        js_number_value(item.iid),
    );
    metadata.insert(
        "state".to_owned(),
        json!(if matches!(state, Some("opened" | "locked")) {
            "open"
        } else {
            "closed"
        }),
    );
    metadata.insert("draft".to_owned(), draft);
    metadata.insert("merged".to_owned(), json!(state == Some("merged")));
    metadata.insert(
        "requestedReviewers".to_owned(),
        Value::Array(usernames(merge_request.get("reviewers"))?),
    );
    metadata.insert(
        "headBranch".to_owned(),
        merge_request
            .get("source_branch")
            .cloned()
            .unwrap_or(Value::Null),
    );
    if let Some(target) = merge_request.get("target_branch") {
        metadata.insert("baseBranch".to_owned(), target.clone());
    }
    Ok(())
}

/// The source key the webhook path would store for this item: `mergeRequestSourceKey` for merge
/// requests (projectId already `Number(...)`), `encodeIssueReference` otherwise (raw projectId).
fn source_key(item: &ItemUrl, link: &Link) -> Result<String, Failure> {
    if item.merge_request {
        let payload = json!({
            "version": 1,
            "host": item.host,
            "projectId": js_number_value(js_number_of(&link.project_id)),
            "mergeRequestIid": js_number_value(item.iid),
        });
        return Ok(format!(
            "gitlab-pr:{}",
            URL_SAFE_NO_PAD.encode(payload.to_string())
        ));
    }
    let reference = json!({
        "host": item.host,
        "projectId": link.project_id,
        "issueIid": js_number_value(item.iid),
    });
    encode_issue_reference(&reference).map_err(|_| Failure(ISSUE_HOST_MISSING.to_owned()))
}

/// JS `(users ?? []).map(user => user.username).filter(Boolean)`.
fn usernames(users: Option<&Value>) -> Result<Vec<Value>, Failure> {
    let items = match users {
        None | Some(Value::Null) => return Ok(Vec::new()),
        Some(Value::Array(items)) => items,
        Some(_) => return Err(Failure(NOT_A_LIST.to_owned())),
    };
    let mut names = Vec::new();
    for user in items {
        if user.is_null() {
            return Err(Failure(NULL_ELEMENT_READ.to_owned()));
        }
        if let Some(name) = user.get("username").filter(|v| js_truthy(v)) {
            names.push(name.clone());
        }
    }
    Ok(names)
}

/// JS `??`: the value unless it is absent or `null`.
fn non_null(value: Option<&Value>) -> Option<&Value> {
    value.filter(|v| !v.is_null())
}

/// Walks object keys; `None` when any step is absent.
fn path_get<'a>(value: &'a Value, path: &[&str]) -> Option<&'a Value> {
    path.iter()
        .try_fold(value, |current, key| current.get(*key))
}

/// JS truthiness for a JSON value.
fn js_truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(flag) => *flag,
        Value::Number(number) => number.as_f64().is_some_and(|n| n != 0.0 && !n.is_nan()),
        Value::String(text) => !text.is_empty(),
        Value::Array(_) | Value::Object(_) => true,
    }
}

/// JS `String(number)` for the identifier, which keeps `Infinity` (from a very long IID).
fn identifier_number(value: f64) -> String {
    if value.is_infinite() {
        "Infinity".to_owned()
    } else {
        js_text(value)
    }
}

/// JS `Number(value)` for a JSON value that came from the store.
fn js_number_of(value: &Value) -> f64 {
    match value {
        Value::Null => 0.0,
        Value::Bool(flag) => f64::from(u8::from(*flag)),
        Value::Number(number) => number.as_f64().unwrap_or(f64::NAN),
        Value::String(text) => string_to_number(text),
        Value::Array(items) => string_to_number(&array_text(items)),
        Value::Object(_) => f64::NAN,
    }
}

/// JS `String(array)`: elements joined with `,`, with `null` and `undefined` as empty.
fn array_text(items: &[Value]) -> String {
    items
        .iter()
        .map(|item| match item {
            Value::Null => String::new(),
            Value::Bool(flag) => flag.to_string(),
            Value::Number(number) => js_text(number.as_f64().unwrap_or(f64::NAN)),
            Value::String(text) => text.clone(),
            Value::Array(inner) => array_text(inner),
            Value::Object(_) => "[object Object]".to_owned(),
        })
        .collect::<Vec<_>>()
        .join(",")
}

/// JS `Number(text)` for a string: whitespace-trimmed, `0x`/`0o`/`0b` radix forms, decimal and
/// `Infinity`; anything else is NaN and the empty string is 0.
fn string_to_number(text: &str) -> f64 {
    let trimmed = js_trim(text);
    if trimmed.is_empty() {
        return 0.0;
    }
    let radix_forms = [
        ("0x", 16),
        ("0X", 16),
        ("0o", 8),
        ("0O", 8),
        ("0b", 2),
        ("0B", 2),
    ];
    for (prefix, radix) in radix_forms {
        if let Some(digits) = trimmed.strip_prefix(prefix) {
            return radix_number(digits, radix);
        }
    }
    match trimmed {
        "Infinity" | "+Infinity" => f64::INFINITY,
        "-Infinity" => f64::NEG_INFINITY,
        _ if DECIMAL.is_match(trimmed) => trimmed.parse().unwrap_or(f64::NAN),
        _ => f64::NAN,
    }
}

fn radix_number(digits: &str, radix: u32) -> f64 {
    if digits.is_empty() {
        return f64::NAN;
    }
    digits
        .chars()
        .try_fold(0.0_f64, |acc, c| {
            c.to_digit(radix)
                .map(|d| acc * f64::from(radix) + f64::from(d))
        })
        .unwrap_or(f64::NAN)
}
