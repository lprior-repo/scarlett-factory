//! Port of `integrations/github/intake-lookup.js` (`githubIntakeLookup`): reads a GitHub issue or
//! pull request for the intake tester, only from a repository linked to the Factory project and
//! only through that link's installation. The facts mirror what a webhook arrival would carry,
//! with author trust taken from the author's repository access.

use std::sync::LazyLock;

use factory_board_engine::card_facts::card_rule_facts;
pub use factory_integration_core::Failure;
use regex::Regex;
use serde_json::{Map, Value, json};

use crate::js::{
    js_number_of, js_to_string, js_trim, js_truthy, json_number, number_to_string, string_to_number,
};

const SOURCE_CONTROL_MISSING: &str = "Cannot read properties of undefined (reading 'connections')";
const NOT_A_LIST: &str = "connection.repositories.map is not a function";
const NOT_A_SLUG_STRING: &str = "repository?.slug.toLowerCase is not a function";
const TRUSTED_PERMISSIONS: [&str; 2] = ["write", "admin"];

/// The GitHub reads the lookup needs. The adapter behind them owns the store and the API client.
pub trait GitHubIntakePorts: Sync {
    /// Connections with their repositories for the factory project; `None` when the factory has
    /// no source control. Prefetched once per lookup, before any provider read.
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
    /// The login's permission on the repository, `None` when GitHub reports none.
    fn collaborator_permission(
        &self,
        installation_id: f64,
        repository: &str,
        login: &Value,
    ) -> impl Future<Output = Result<Option<String>, Failure>> + Send;
}

/// The arguments of a GitHub issue or pull request read.
pub struct Read {
    pub installation_id: f64,
    pub repository: String,
    pub number: f64,
}

/// `GITHUB_ITEM_URL` from the original. The keyword and host are case-insensitive ASCII, the
/// owner and repository segments are unrestricted, and the tail excludes JS line terminators.
static ITEM_URL: LazyLock<Regex> = LazyLock::new(|| {
    compile(concat!(
        r"^(?i-u:https?://(?:www\.)?github\.com/)([^/]+)/([^/]+)/(?i-u:(issues|pull))/([0-9]+)",
        r"(?:[/?#][^\n\r\x{2028}\x{2029}]*)?$",
    ))
});

#[expect(
    clippy::expect_used,
    reason = "constant pattern, exercised by the replay tests"
)]
fn compile(pattern: &str) -> Regex {
    Regex::new(pattern).expect("constant pattern compiles")
}

/// A parsed GitHub item URL, with the lowercased slug the linked repositories are matched against.
struct ItemUrl {
    slug: String,
    issues: bool,
    number: f64,
}

/// The linked repository the lookup resolved: the connection's installation and the repository.
struct Link {
    installation: Option<Value>,
    repository: Value,
}

/// Runs the intake lookup. `Ok(None)` means the URL is not a GitHub item URL (JS `undefined`).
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
    // `issue ? undefined : await fetchPullRequestState(read)`
    let as_pull_request = if js_truthy(issue.as_ref()) {
        None
    } else {
        ports.fetch_pull_request_state(&read).await?
    };
    // `issue ?? asPullRequest`: a falsy non-nullish issue is the item and reads as not found.
    let (work_item, pull_request) = match issue {
        Some(value) if !value.is_null() => (Some(value), false),
        _ => (as_pull_request, true),
    };
    let Some(work_item) = work_item.filter(|value| js_truthy(Some(value))) else {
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
    let captures = ITEM_URL.captures(js_trim(url))?;
    Some(ItemUrl {
        slug: format!("{}/{}", &captures[1], &captures[2]).to_lowercase(),
        issues: captures[3].eq_ignore_ascii_case("issues"),
        number: string_to_number(&captures[4]),
    })
}

/// Reads a property the way JS does: an absent or `null` holder throws, naming the key.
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

/// The linked repository's slug. Only called on a link that matched, so the slug is a string.
fn slug_text(repository: &Value) -> &str {
    repository
        .get("slug")
        .and_then(Value::as_str)
        .unwrap_or_default()
}

/// The first linked repository whose slug equals `slug` (case-insensitively). Every connection's
/// repositories are read before the search, as the original flattens them first.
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
                repository: repository.cloned().unwrap_or(Value::Null),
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

/// What the lookup resolved for a found work item, before the facts are built.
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
    let author = work_item
        .get("author")
        .filter(|value| js_truthy(Some(value)));
    // `trustedCollaborator(...).catch(() => false)`: a failed permission read is untrusted.
    let trusted = match author {
        Some(login) => ports
            .collaborator_permission(resolved.installation_id, resolved.repository, login)
            .await
            .ok()
            .flatten()
            .is_some_and(|permission| TRUSTED_PERMISSIONS.contains(&permission.as_str())),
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
    if let Some(created_at) = work_item.get("createdAt").filter(|v| js_truthy(Some(v))) {
        metadata.insert("sourceCreatedAt".to_owned(), created_at.clone());
    }
    if let Some(author) = work_item.get("author").filter(|v| js_truthy(Some(v))) {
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

/// JS `item[key] ?? []`.
fn list_or_empty(work_item: &Value, key: &str) -> Value {
    work_item
        .get(key)
        .filter(|value| !value.is_null())
        .cloned()
        .unwrap_or_else(|| json!([]))
}

/// The `github:<repository id>:<pull-request|issue>:<number>` key the webhook path stores. The id
/// is the raw linked value, so an absent id reads as `undefined` and `null` as `null`.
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

/// Port of `externalSourceForWorkItem` for the GitHub issue and pull-request source kinds. The
/// URL is included only when truthy, as the original spreads it conditionally.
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
    if let Some(url) = url.filter(|url| js_truthy(Some(url))) {
        source.insert("url".to_owned(), url.clone());
    }
    Value::Object(source)
}
