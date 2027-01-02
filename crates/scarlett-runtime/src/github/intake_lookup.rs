use std::sync::LazyLock;

pub use crate::integration_core::Failure;
use regex::Regex;
use scarlett_core::board_engine::card_facts::card_rule_facts;
use serde_json::{Map, Value, json};

use crate::github::js::{
    js_number_of, js_to_string, js_trim, json_number, number_to_string, string_to_number,
};

const SOURCE_CONTROL_MISSING: &str = "Cannot read properties of undefined (reading 'connections')";
const NOT_A_LIST: &str = "connection.repositories.map is not a function";
const NOT_A_SLUG_STRING: &str = "repository?.slug.toLowerCase is not a function";
const TRUSTED_PERMISSIONS: [&str; 2] = ["write", "admin"];

pub trait GitHubIntakePorts: Sync {
    fn connections_with_repositories(
        &self,
        org_id: &str,
        factory_project_id: &str,
    ) -> impl Future<Output = Result<Option<Vec<Value>>, Failure>> + Send;
    fn fetch_issue_state(
        &self,
        read: &Read,
    ) -> impl Future<Output = Result<Option<Value>, Failure>> + Send;
    fn fetch_pull_request_state(
        &self,
        read: &Read,
    ) -> impl Future<Output = Result<Option<Value>, Failure>> + Send;
    fn collaborator_permission(
        &self,
        installation_id: f64,
        repository: &str,
        login: &Value,
    ) -> impl Future<Output = Result<Option<String>, Failure>> + Send;
}

pub struct Read {
    pub installation_id: f64,
    pub repository: String,
    pub number: f64,
}

static ITEM_URL: LazyLock<Result<Regex, regex::Error>> = LazyLock::new(|| {
    Regex::new(concat!(
        r"^(?i-u:https?://(?:www\.)?github\.com/)([^/]+)/([^/]+)/(?i-u:(issues|pull))/([0-9]+)",
        r"(?:[/?#][^\n\r\x{2028}\x{2029}]*)?$",
    ))
});

struct ItemUrl {
    slug: String,
    issues: bool,
    number: f64,
}

struct Link {
    installation: Option<Value>,
    repository: Value,
}

pub async fn lookup_github_intake(
    ports: &impl GitHubIntakePorts,
    org_id: &str,
    factory_project_id: &str,
    url: &str,
) -> Result<Option<Value>, Failure> {
    let Some(item) = parse_item_url(url) else {
        return Ok(None);
    };
    let Some(link) = find_link(ports, org_id, factory_project_id, &item.slug).await? else {
        return Ok(Some(json!({ "status": "not_linked" })));
    };
    let installation_id = js_number_of(read_property(link.installation.as_ref(), "externalId")?);
    let repository = slug_text(&link.repository).to_owned();
    let read = Read {
        installation_id,
        repository: repository.clone(),
        number: item.number,
    };
    let issue = if item.issues {
        ports.fetch_issue_state(&read).await?
    } else {
        None
    };
    let as_pull_request = if issue.as_ref().is_some_and(Value::is_object) {
        None
    } else {
        ports.fetch_pull_request_state(&read).await?
    };
    let (work_item, pull_request) = match issue {
        Some(value) if !value.is_null() => (Some(value), false),
        _ => (as_pull_request, true),
    };
    let Some(work_item) = work_item.filter(Value::is_object) else {
        return Ok(Some(json!({ "status": "not_found" })));
    };
    found(
        ports,
        &item,
        &link,
        &Found {
            installation_id,
            repository: &repository,
            work_item: &work_item,
            pull_request,
        },
    )
    .await
    .map(Some)
}

fn parse_item_url(url: &str) -> Option<ItemUrl> {
    let pattern = match &*ITEM_URL {
        Ok(pattern) => pattern,
        Err(_) => return None,
    };
    let captures = pattern.captures(js_trim(url))?;
    let owner = captures.get(1)?.as_str();
    let repository = captures.get(2)?.as_str();
    let kind = captures.get(3)?.as_str();
    let number = captures.get(4)?.as_str();
    Some(ItemUrl {
        slug: format!("{owner}/{repository}").to_lowercase(),
        issues: kind.eq_ignore_ascii_case("issues"),
        number: string_to_number(number),
    })
}

fn read_property<'a>(holder: Option<&'a Value>, key: &str) -> Result<Option<&'a Value>, Failure> {
    match holder {
        None => Err(Failure(format!(
            "Cannot read properties of undefined (reading '{key}')"
        ))),
        Some(Value::Null) => Err(Failure(format!(
            "Cannot read properties of null (reading '{key}')"
        ))),
        Some(value) => Ok(value.get(key)),
    }
}

fn slug_text(repository: &Value) -> &str {
    match repository.get("slug").and_then(Value::as_str) {
        Some(slug) => slug,
        None => "",
    }
}

async fn find_link(
    ports: &impl GitHubIntakePorts,
    org_id: &str,
    factory_project_id: &str,
    slug: &str,
) -> Result<Option<Link>, Failure> {
    let connections = ports
        .connections_with_repositories(org_id, factory_project_id)
        .await?
        .ok_or_else(|| Failure(SOURCE_CONTROL_MISSING.to_owned()))?;
    let mut linked: Vec<Link> = Vec::new();
    for connection in &connections {
        let links = match read_property(Some(connection), "repositories")? {
            None => return Err(Failure(missing_map("undefined"))),
            Some(Value::Null) => return Err(Failure(missing_map("null"))),
            Some(Value::Array(items)) => items,
            Some(_) => return Err(Failure(NOT_A_LIST.to_owned())),
        };
        for link in links {
            let repository = read_property(Some(link), "repository")?;
            linked.push(Link {
                installation: connection.get("installation").cloned(),
                repository: match repository {
                    Some(repository) => repository.clone(),
                    None => Value::Null,
                },
            });
        }
    }
    for link in linked {
        if link.repository.is_null() {
            continue;
        }
        let matches = match read_property(Some(&link.repository), "slug")? {
            None => {
                return Err(Failure(
                    "Cannot read properties of undefined (reading 'toLowerCase')".to_owned(),
                ));
            }
            Some(Value::Null) => {
                return Err(Failure(
                    "Cannot read properties of null (reading 'toLowerCase')".to_owned(),
                ));
            }
            Some(Value::String(text)) => text.to_lowercase() == slug,
            Some(_) => return Err(Failure(NOT_A_SLUG_STRING.to_owned())),
        };
        if matches {
            return Ok(Some(link));
        }
    }
    Ok(None)
}

fn missing_map(state: &str) -> String {
    format!("Cannot read properties of {state} (reading 'map')")
}

struct Found<'a> {
    installation_id: f64,
    repository: &'a str,
    work_item: &'a Value,
    pull_request: bool,
}

async fn found(
    ports: &impl GitHubIntakePorts,
    item: &ItemUrl,
    link: &Link,
    resolved: &Found<'_>,
) -> Result<Value, Failure> {
    let work_item = resolved.work_item;
    let author = work_item.get("author").filter(|value| value.is_object());
    let trusted = match author {
        Some(login) => {
            let permission = match ports
                .collaborator_permission(resolved.installation_id, resolved.repository, login)
                .await
            {
                Ok(permission) => permission,
                Err(_) => None,
            };
            permission.is_some_and(|permission| TRUSTED_PERMISSIONS.contains(&permission.as_str()))
        }
        None => false,
    };
    let metadata = metadata(item, link, work_item, resolved.pull_request, trusted);
    let source_key = source_key(item, link, resolved.pull_request);
    let url = work_item.get("url").cloned();
    let mut input = Map::new();
    if let Some(title) = work_item.get("title") {
        input.insert("title".to_owned(), title.clone());
    }
    input.insert("metadata".to_owned(), Value::Object(metadata));
    input.insert(
        "externalSource".to_owned(),
        external_source(resolved.pull_request, &source_key, url.as_ref()),
    );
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
    item: &ItemUrl,
    link: &Link,
    work_item: &Value,
    pull_request: bool,
    trusted: bool,
) -> Map<String, Value> {
    let mut metadata = Map::new();
    metadata.insert(
        "githubRepositoryId".to_owned(),
        json_number(js_number_of(link.repository.get("externalId"))),
    );
    let number_key = if pull_request {
        "githubPullRequestNumber"
    } else {
        "githubIssueNumber"
    };
    metadata.insert(number_key.to_owned(), json_number(item.number));
    if let Some(created_at) = work_item
        .get("createdAt")
        .filter(|v| crate::non_empty_str(v).is_some())
    {
        metadata.insert("sourceCreatedAt".to_owned(), created_at.clone());
    }
    if let Some(author) = work_item.get("author").filter(|v| v.is_object()) {
        metadata.insert("author".to_owned(), author.clone());
    }
    if let Some(state) = work_item.get("state") {
        metadata.insert("state".to_owned(), state.clone());
    }
    metadata.insert("authorTrusted".to_owned(), json!(trusted));
    metadata.insert(
        "assignees".to_owned(),
        list_or_empty(work_item, "assignees"),
    );
    metadata.insert("labels".to_owned(), list_or_empty(work_item, "labels"));
    if pull_request {
        for key in ["draft", "merged"] {
            if let Some(value) = work_item.get(key) {
                metadata.insert(key.to_owned(), value.clone());
            }
        }
        metadata.insert(
            "requestedReviewers".to_owned(),
            list_or_empty(work_item, "requestedReviewers"),
        );
        for key in ["headBranch", "baseBranch"] {
            if let Some(value) = work_item.get(key) {
                metadata.insert(key.to_owned(), value.clone());
            }
        }
    }
    metadata
}

fn list_or_empty(work_item: &Value, key: &str) -> Value {
    match work_item.get(key).filter(|value| !value.is_null()) {
        Some(value) => value.clone(),
        None => json!([]),
    }
}

fn source_key(item: &ItemUrl, link: &Link, pull_request: bool) -> String {
    let kind = if pull_request {
        "pull-request"
    } else {
        "issue"
    };
    format!(
        "github:{}:{kind}:{}",
        js_to_string(link.repository.get("externalId")),
        number_to_string(item.number)
    )
}

fn external_source(pull_request: bool, source_key: &str, url: Option<&Value>) -> Value {
    let kind = if pull_request {
        "pull-request"
    } else {
        "issue"
    };
    let mut source = Map::new();
    source.insert("integrationId".to_owned(), json!("github"));
    source.insert("type".to_owned(), json!(kind));
    source.insert("externalId".to_owned(), json!(source_key));
    if let Some(url) = url.filter(|url| crate::non_empty_str(url).is_some()) {
        source.insert("url".to_owned(), url.clone());
    }
    Value::Object(source)
}
