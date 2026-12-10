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
static ITEM_URL: LazyLock<Result<Regex, regex::Error>> = LazyLock::new(|| {
    Regex::new(concat!(
        r"^(?i-u:https?)://([^/]+)/([^\n\r\x{2028}\x{2029}]+?)/-/(?i-u:(issues|work_items|merge_requests))/([0-9]+)",
        r"(?:[/?#][^\n\r\x{2028}\x{2029}]*)?$",
    ))
});

static DECIMAL: LazyLock<Result<Regex, regex::Error>> =
    LazyLock::new(|| Regex::new(r"^[+-]?(?:[0-9]+\.?[0-9]*|\.[0-9]+)(?:[eE][+-]?[0-9]+)?$"));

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
    let Some(item) = parse_item_url(url)? else {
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
    let work_item = match ports.read_work_item(&connection_id, &link.project_id, kind, item.iid) {
        Ok(work_item) => work_item.filter(js_truthy),
        // The JS lookup catches a read refusal and treats it as a missing item.
        Err(_) => None,
    };
    let Some(work_item) = work_item else {
        return Ok(Some(json!({ "status": "not_found" })));
    };
    found(ports, &connection_id, &item, &link, &work_item).map(Some)
}

fn parse_item_url(url: &str) -> Result<Option<ItemUrl>, Failure> {
    let matcher = ITEM_URL
        .as_ref()
        .map_err(|error| Failure(error.to_string()))?;
    let Some(caps) = matcher.captures(js_trim(url)) else {
        return Ok(None);
    };
    let group = |index| caps.get(index).map_or("", |m| m.as_str());
    Ok(Some(ItemUrl {
        host: normalize_gitlab_host(group(1)),
        path: group(2).to_lowercase(),
        merge_request: group(3).eq_ignore_ascii_case("merge_requests"),
        iid: string_to_number(group(4))?,
    }))
}

/// The first linked repository on `item`'s host whose slug equals its path (case-insensitively).
fn find_link(
    ports: &impl GitLabIntakePorts,
    org_id: &str,
    factory_project_id: &str,
    item: &ItemUrl,
) -> Result<Option<Link>, Failure> {
    let connections = ports.connections_with_repositories(org_id, factory_project_id)?;
    Ok(connections
        .iter()
        .filter(|connection| host_matches(connection, &item.host))
        .find_map(|connection| {
            let installation_id = path_get(connection, &["installation", "externalId"]).cloned();
            repositories(connection).find_map(|repository| {
                let slug = repository.get("slug").and_then(Value::as_str)?;
                if slug.to_lowercase() != item.path {
                    return None;
                }
                Some(Link {
                    installation_id: match installation_id.as_ref() {
                        Some(id) => id.clone(),
                        None => Value::Null,
                    },
                    project_id: match repository.get("externalId") {
                        Some(id) => id.clone(),
                        None => Value::Null,
                    },
                    slug: slug.to_owned(),
                })
            })
        }))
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
    let merge_request = is_merge_request(work_item);
    let metadata = metadata(ports, connection_id, item, link, work_item, merge_request)?;
    let source_key = source_key(item, link, merge_request)?;
    let url = work_item.get("web_url").cloned();
    let external_source = external_source_value(merge_request, &source_key, url.as_ref());
    let mut input = Map::new();
    if let Some(title) = work_item.get("title") {
        input.insert("title".to_owned(), title.clone());
    }
    input.insert("metadata".to_owned(), Value::Object(metadata));
    input.insert("externalSource".to_owned(), external_source);
    let facts = Value::Object(
        card_rule_facts(&Value::Object(input)).map_err(|error| Failure(error.to_string()))?,
    );

    let mut result = Map::new();
    result.insert("status".to_owned(), json!("found"));
    if let Some(title) = work_item.get("title") {
        result.insert("title".to_owned(), title.clone());
    }
    if let Some(url) = url {
        result.insert("url".to_owned(), url);
    }
    result.insert("facts".to_owned(), facts);
    Ok(Value::Object(result))
}

fn external_source_value(merge_request: bool, source_key: &str, url: Option<&Value>) -> Value {
    let mut source = Map::new();
    source.insert("integrationId".to_owned(), json!("gitlab"));
    source.insert(
        "type".to_owned(),
        json!(if merge_request {
            "pull-request"
        } else {
            "issue"
        }),
    );
    source.insert("externalId".to_owned(), json!(source_key));
    if let Some(url) = url.filter(|value| js_truthy(value)) {
        source.insert("url".to_owned(), url.clone());
    }
    Value::Object(source)
}

fn metadata(
    ports: &impl GitLabIntakePorts,
    connection_id: &str,
    item: &ItemUrl,
    link: &Link,
    work_item: &Value,
    merge_request: bool,
) -> Result<Map<String, Value>, Failure> {
    let mut metadata = shared_metadata(ports, connection_id, item, link, work_item)?;
    if merge_request {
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
        .and_then(|author| author.get("username"))
        .filter(|value| js_truthy(value));
    let trusted = match author {
        Some(name) => {
            let level = match ports.member_access_level(connection_id, &link.project_id, name) {
                Ok(Some(level)) => level,
                // The JS lookup catches a membership refusal and treats the author as untrusted.
                Ok(None) | Err(_) => 0.0,
            };
            level >= TRUST_LEVEL
        }
        None => false,
    };
    let mut metadata = Map::new();
    metadata.insert("gitlabHost".to_owned(), json!(item.host));
    metadata.insert(
        "gitlabProjectId".to_owned(),
        js_number_value(js_number_of(&link.project_id)?),
    );
    if let Some(name) = author {
        metadata.insert("author".to_owned(), name.clone());
    }
    metadata.insert("authorTrusted".to_owned(), json!(trusted));
    metadata.insert(
        "assignees".to_owned(),
        Value::Array(usernames(work_item.get("assignees"))?),
    );
    let labels = match work_item.get("labels") {
        Some(Value::Null) | None => json!([]),
        Some(labels) => labels.clone(),
    };
    metadata.insert("labels".to_owned(), labels);
    Ok(metadata)
}

fn merge_request_metadata(
    metadata: &mut Map<String, Value>,
    item: &ItemUrl,
    merge_request: &Value,
) -> Result<(), Failure> {
    let state = merge_request.get("state").and_then(Value::as_str);
    let draft = match non_null(merge_request.get("draft")) {
        Some(value) => value.clone(),
        None => match non_null(merge_request.get("work_in_progress")) {
            Some(value) => value.clone(),
            None => json!(false),
        },
    };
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
    if let Some(branch) = merge_request.get("source_branch") {
        metadata.insert("headBranch".to_owned(), branch.clone());
    }
    if let Some(target) = merge_request.get("target_branch") {
        metadata.insert("baseBranch".to_owned(), target.clone());
    }
    Ok(())
}

/// The source key the webhook path would store for this item: `mergeRequestSourceKey` for merge
/// requests (projectId already `Number(...)`), `encodeIssueReference` otherwise (raw projectId).
fn source_key(item: &ItemUrl, link: &Link, merge_request: bool) -> Result<String, Failure> {
    if merge_request {
        let payload = json!({
            "version": 1,
            "host": item.host,
            "projectId": js_number_value(js_number_of(&link.project_id)?),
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
    items
        .iter()
        .map(|user| match user {
            Value::Null => Err(Failure(NULL_ELEMENT_READ.to_owned())),
            _ => Ok(user
                .get("username")
                .filter(|value| js_truthy(value))
                .cloned()),
        })
        .collect::<Result<Vec<_>, _>>()
        .map(|names| names.into_iter().flatten().collect())
}

/// JS `??`: the value unless it is absent or `null`.
fn non_null(value: Option<&Value>) -> Option<&Value> {
    value.filter(|value| !value.is_null())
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
        Value::Number(number) => number
            .as_f64()
            .is_some_and(|number| number != 0.0 && !number.is_nan()),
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
fn js_number_of(value: &Value) -> Result<f64, Failure> {
    match value {
        Value::Null => Ok(0.0),
        Value::Bool(flag) => Ok(f64::from(u8::from(*flag))),
        Value::Number(number) => Ok(number.as_f64().map_or(f64::NAN, |number| number)),
        Value::String(text) => string_to_number(text),
        Value::Array(items) => string_to_number(&array_text(items)),
        Value::Object(_) => Ok(f64::NAN),
    }
}

/// JS `String(array)`: elements joined with `,`, with `null` and `undefined` as empty.
fn array_text(items: &[Value]) -> String {
    items
        .iter()
        .map(|item| match item {
            Value::Null => String::new(),
            Value::Bool(flag) => flag.to_string(),
            Value::Number(number) => js_text(number.as_f64().map_or(f64::NAN, |number| number)),
            Value::String(text) => text.clone(),
            Value::Array(inner) => array_text(inner),
            Value::Object(_) => "[object Object]".to_owned(),
        })
        .collect::<Vec<_>>()
        .join(",")
}

/// JS `Number(text)` for a string: whitespace-trimmed, `0x`/`0o`/`0b` radix forms, decimal and
/// `Infinity`; anything else is NaN and the empty string is 0.
fn string_to_number(text: &str) -> Result<f64, Failure> {
    let trimmed = js_trim(text);
    if trimmed.is_empty() {
        return Ok(0.0);
    }
    let radix_forms = [
        ("0x", 16),
        ("0X", 16),
        ("0o", 8),
        ("0O", 8),
        ("0b", 2),
        ("0B", 2),
    ];
    if let Some(value) = radix_forms.iter().find_map(|(prefix, radix)| {
        trimmed
            .strip_prefix(prefix)
            .map(|digits| radix_number(digits, *radix))
    }) {
        return Ok(value);
    }
    match trimmed {
        "Infinity" | "+Infinity" => Ok(f64::INFINITY),
        "-Infinity" => Ok(f64::NEG_INFINITY),
        _ => {
            let decimal = DECIMAL
                .as_ref()
                .map_err(|error| Failure(error.to_string()))?;
            Ok(if decimal.is_match(trimmed) {
                trimmed.parse().map_or(f64::NAN, |number| number)
            } else {
                f64::NAN
            })
        }
    }
}

fn radix_number(digits: &str, radix: u32) -> f64 {
    if digits.is_empty() {
        return f64::NAN;
    }
    digits
        .chars()
        .try_fold(0.0_f64, |acc, character| {
            character
                .to_digit(radix)
                .map(|digit| acc * f64::from(radix) + f64::from(digit))
        })
        .map_or(f64::NAN, |number| number)
}
