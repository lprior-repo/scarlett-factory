use base64::Engine;
use base64::alphabet;
use base64::engine::{DecodePaddingMode, GeneralPurpose, GeneralPurposeConfig};
use icu_collator::{Collator, CollatorBorrowed};
use icu_locale::locale;
use serde_json::{Map, Value, json};
use std::sync::LazyLock;
use url::Url;

use crate::error::JiraApiError;
use crate::jql::JqlScope;

pub const CONNECTION_TOKEN_PREFIX: &str = "jira-connection:";
const ISSUE_REF_PREFIX: &str = "jira-issue:";
const SOURCE_PREFIX: &str = "jira-project:";

const CODEC: GeneralPurpose = GeneralPurpose::new(
    &alphabet::URL_SAFE,
    GeneralPurposeConfig::new()
        .with_encode_padding(false)
        .with_decode_padding_mode(DecodePaddingMode::Indifferent)
        .with_decode_allow_trailing_bits(true),
);

fn encode_json(value: &Value) -> String {
    CODEC.encode(value.to_string())
}

fn decode_json(payload: &str) -> Option<Value> {
    let normalized = payload.replace('+', "-").replace('/', "_");
    let bytes = CODEC.decode(normalized).ok()?;
    serde_json::from_slice(&bytes).ok()
}

fn invalid_cursor() -> JiraApiError {
    JiraApiError {
        message: "Jira pagination cursor is invalid.".to_owned(),
        status: 400,
        code: "jira_request_failed",
    }
}

fn invalid_site() -> JiraApiError {
    JiraApiError {
        message: "Jira site URL is invalid.".to_owned(),
        status: 502,
        code: "jira_request_failed",
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SourceId {
    pub connection_id: String,
    pub project_id: String,
}

pub fn encode_source_id(connection_id: &str, project_id: &str) -> String {
    let payload = json!({ "connectionId": connection_id, "projectId": project_id });
    format!("{SOURCE_PREFIX}{}", encode_json(&payload))
}

pub fn decode_source_id(source_id: &str) -> Option<SourceId> {
    let parsed = decode_json(source_id.strip_prefix(SOURCE_PREFIX)?)?;
    Some(SourceId {
        connection_id: parsed.get("connectionId")?.as_str()?.to_owned(),
        project_id: parsed.get("projectId")?.as_str()?.to_owned(),
    })
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IssueRef {
    pub connection_id: String,
    pub issue_id: String,
    pub project_id: Option<String>,
}

pub fn encode_issue_reference(reference: &IssueRef) -> String {
    let mut payload = Map::new();
    payload.insert("connectionId".to_owned(), json!(reference.connection_id));
    payload.insert("issueId".to_owned(), json!(reference.issue_id));
    if let Some(project_id) = &reference.project_id {
        payload.insert("projectId".to_owned(), json!(project_id));
    }
    format!("{ISSUE_REF_PREFIX}{}", encode_json(&Value::Object(payload)))
}

pub fn decode_issue_reference(value: &str) -> Option<IssueRef> {
    let parsed = decode_json(value.strip_prefix(ISSUE_REF_PREFIX)?)?;
    Some(IssueRef {
        connection_id: parsed.get("connectionId")?.as_str()?.to_owned(),
        issue_id: parsed.get("issueId")?.as_str()?.to_owned(),
        project_id: parsed
            .get("projectId")
            .and_then(Value::as_str)
            .map(str::to_owned),
    })
}

pub fn reference_conflicts_with_source(reference: &IssueRef, source: &SourceId) -> bool {
    reference.connection_id != source.connection_id
        || reference
            .project_id
            .as_deref()
            .is_some_and(|project| project != source.project_id)
}

pub fn connection_id_of<'a>(connection_type: &str, access_token: &'a str) -> Option<&'a str> {
    if connection_type != "oauth" {
        return None;
    }
    access_token
        .strip_prefix(CONNECTION_TOKEN_PREFIX)
        .filter(|id| !id.is_empty())
}

pub fn connection_credential(connection_id: &str) -> Value {
    json!({
        "type": "oauth",
        "accessToken": format!("{CONNECTION_TOKEN_PREFIX}{connection_id}"),
    })
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Dispatch {
    pub connection: Value,
    pub source_id: Option<String>,
    pub issue_id: String,
}

pub fn resolve_intake_dispatch(external_type: &str, external_id: &str) -> Option<Dispatch> {
    if external_type != "issue" {
        return None;
    }
    let reference = decode_issue_reference(external_id)?;
    let source_id = reference
        .project_id
        .as_deref()
        .filter(|project| !project.is_empty())
        .map(|project| encode_source_id(&reference.connection_id, project));
    Some(Dispatch {
        connection: connection_credential(&reference.connection_id),
        source_id,
        issue_id: reference.issue_id,
    })
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConnectionChoice {
    Named(String),
    SoleActive,
}

pub fn select_request_connection(
    issue_ref_connection: Option<&str>,
    source_connection: Option<&str>,
    credential_connection: Option<&str>,
    active_count: usize,
) -> Result<ConnectionChoice, JiraApiError> {
    let chosen = issue_ref_connection
        .or(source_connection)
        .or(credential_connection)
        .filter(|id| !id.is_empty());
    if let Some(id) = chosen {
        return Ok(ConnectionChoice::Named(id.to_owned()));
    }
    if active_count != 1 {
        return Err(JiraApiError {
            message:
                "Jira issue reference must identify a connection when multiple sites are connected."
                    .to_owned(),
            status: 400,
            code: "jira_request_failed",
        });
    }
    Ok(ConnectionChoice::SoleActive)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PageCursor {
    pub group: u64,
    pub jira: Option<String>,
}

pub fn encode_page_cursor(cursor: &PageCursor) -> String {
    let mut payload = Map::new();
    payload.insert("group".to_owned(), json!(cursor.group));
    if let Some(jira) = &cursor.jira {
        payload.insert("jira".to_owned(), json!(jira));
    }
    CODEC.encode(Value::Object(payload).to_string())
}

pub fn decode_page_cursor(cursor: Option<&str>) -> Result<PageCursor, JiraApiError> {
    let payload = match cursor {
        None | Some("") => {
            return Ok(PageCursor {
                group: 0,
                jira: None,
            });
        }
        Some(payload) => payload,
    };
    let parsed = decode_json(payload).ok_or_else(invalid_cursor)?;
    let group = parsed
        .get("group")
        .and_then(integer)
        .ok_or_else(invalid_cursor)?;
    Ok(PageCursor {
        group,
        jira: parsed
            .get("jira")
            .and_then(Value::as_str)
            .map(str::to_owned),
    })
}

fn integer(value: &Value) -> Option<u64> {
    if let Some(n) = value.as_u64() {
        return Some(n);
    }
    let f = value.as_f64()?;
    (f >= 0.0 && f.fract() == 0.0 && f <= u64::MAX as f64).then_some(f as u64)
}

pub fn resume_token(cursor: &PageCursor, group_index: u64) -> Option<&str> {
    if cursor.group == group_index {
        cursor.jira.as_deref().filter(|token| !token.is_empty())
    } else {
        None
    }
}

pub fn next_page_cursor(
    group_index: u64,
    group_count: u64,
    next_page_token: Option<&str>,
) -> Option<String> {
    match next_page_token.filter(|token| !token.is_empty()) {
        Some(token) => Some(encode_page_cursor(&PageCursor {
            group: group_index,
            jira: Some(token.to_owned()),
        })),
        None if group_index + 1 < group_count => Some(encode_page_cursor(&PageCursor {
            group: group_index + 1,
            jira: None,
        })),
        None => None,
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConnectionGroup {
    pub connection_id: String,
    pub scopes: Vec<JqlScope>,
}

static COLLATION: LazyLock<Result<CollatorBorrowed<'static>, String>> = LazyLock::new(|| {
    Collator::try_new(locale!("en-US").into(), Default::default())
        .map_err(|error| error.to_string())
});

fn collator() -> Result<&'static CollatorBorrowed<'static>, JiraApiError> {
    COLLATION.as_ref().map_err(|error| JiraApiError {
        message: format!("Jira collation data is unavailable: {error}"),
        status: 502,
        code: "jira_request_failed",
    })
}

pub fn group_sources(scopes: &[JqlScope]) -> Result<Vec<ConnectionGroup>, JiraApiError> {
    let collation = collator()?;
    let mut groups: Vec<ConnectionGroup> = Vec::new();
    for scope in scopes {
        let Some(source) = decode_source_id(&scope.project_id) else {
            continue;
        };
        let index = match groups
            .iter()
            .position(|group| group.connection_id == source.connection_id)
        {
            Some(index) => index,
            None => {
                groups.push(ConnectionGroup {
                    connection_id: source.connection_id.clone(),
                    scopes: Vec::new(),
                });
                groups.len() - 1
            }
        };
        let group = &mut groups[index];
        if group
            .scopes
            .iter()
            .any(|existing| existing.project_id == source.project_id)
        {
            continue;
        }
        group.scopes.push(JqlScope {
            project_id: source.project_id,
            include: scope.include.clone(),
            exclude: scope.exclude.clone(),
        });
    }
    groups.sort_by(|a, b| collation.compare(&a.connection_id, &b.connection_id));
    for group in &mut groups {
        group
            .scopes
            .sort_by(|a, b| collation.compare(&a.project_id, &b.project_id));
    }
    Ok(groups)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SiteUrl {
    pub origin: String,
    pub host: String,
}

pub fn normalize_site_url(value: &str) -> Result<SiteUrl, JiraApiError> {
    let has_scheme =
        starts_with_ignore_case(value, "http://") || starts_with_ignore_case(value, "https://");
    let candidate = if has_scheme {
        value.to_owned()
    } else {
        format!("https://{value}")
    };
    let url = Url::parse(&candidate).map_err(|_| invalid_site())?;
    if url.scheme() != "http" && url.scheme() != "https" {
        return Err(invalid_site());
    }
    let host = url.host_str().ok_or_else(invalid_site)?;
    let host = match url.port() {
        Some(port) => format!("{host}:{port}"),
        None => host.to_owned(),
    };
    Ok(SiteUrl {
        origin: url.origin().ascii_serialization(),
        host,
    })
}

fn starts_with_ignore_case(value: &str, prefix: &str) -> bool {
    value.len() >= prefix.len()
        && value.as_bytes()[..prefix.len()].eq_ignore_ascii_case(prefix.as_bytes())
}

pub fn is_issue_key(value: &str) -> bool {
    let bytes = value.as_bytes();
    let Some((&first, _)) = bytes.split_first() else {
        return false;
    };
    if !first.is_ascii_alphabetic() {
        return false;
    }
    let Some(dash) = bytes.iter().position(|&b| b == b'-') else {
        return false;
    };
    let (name, rest) = (&bytes[1..dash], &bytes[dash + 1..]);
    name.iter().all(|&b| b.is_ascii_alphanumeric() || b == b'_')
        && !rest.is_empty()
        && rest.iter().all(u8::is_ascii_digit)
}

pub fn is_uuid(value: &str) -> bool {
    let groups: Vec<&str> = value.split('-').collect();
    let lengths = [8usize, 4, 4, 4, 12];
    groups.len() == lengths.len()
        && groups
            .iter()
            .zip(lengths)
            .all(|(group, len)| group.len() == len && group.bytes().all(|b| b.is_ascii_hexdigit()))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StateType {
    Unstarted,
    Started,
    Completed,
    Canceled,
}

impl StateType {
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "unstarted" => Some(Self::Unstarted),
            "started" => Some(Self::Started),
            "completed" => Some(Self::Completed),
            "canceled" => Some(Self::Canceled),
            _ => None,
        }
    }

    fn category(self) -> Option<&'static str> {
        match self {
            Self::Unstarted => Some("new"),
            Self::Started => Some("indeterminate"),
            Self::Completed => Some("done"),
            Self::Canceled => None,
        }
    }
}

pub fn state_type_from_category(key: Option<&str>) -> Option<&'static str> {
    match key? {
        "new" => Some("unstarted"),
        "indeterminate" => Some("started"),
        "done" => Some("completed"),
        _ => None,
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TransitionTarget {
    ByName(String),
    ByStateType(StateType),
}

fn is_canceled_name(name: &str) -> bool {
    name.to_lowercase().contains("cancel")
}

pub fn current_status_matches(issue: &Value, target: &TransitionTarget) -> bool {
    let status = &issue["fields"]["status"];
    let Some(name) = status["name"].as_str() else {
        return false;
    };
    let category = status["statusCategory"]["key"].as_str();
    match target {
        TransitionTarget::ByName(wanted) => name.to_lowercase() == wanted.to_lowercase(),
        TransitionTarget::ByStateType(StateType::Canceled) => {
            category == Some("done") && is_canceled_name(name)
        }
        TransitionTarget::ByStateType(state) => category.is_some() && category == state.category(),
    }
}

pub fn resolve_transition<'a>(
    transitions: &'a [Value],
    target: &TransitionTarget,
) -> Option<&'a Value> {
    transitions.iter().find(|transition| {
        let to = &transition["to"];
        let category = to["statusCategory"]["key"].as_str();
        match target {
            TransitionTarget::ByName(wanted) => {
                to["name"].as_str().map(str::to_lowercase) == Some(wanted.to_lowercase())
            }
            TransitionTarget::ByStateType(StateType::Canceled) => {
                category == Some("done") && to["name"].as_str().is_some_and(is_canceled_name)
            }
            TransitionTarget::ByStateType(state) => {
                category.is_some() && category == state.category()
            }
        }
    })
}

fn nullish_or(value: &Value, fallback: Value) -> Value {
    if value.is_null() {
        fallback
    } else {
        value.clone()
    }
}

pub fn to_intake_issue(issue: &Value, site: &SiteUrl) -> Map<String, Value> {
    let fields = &issue["fields"];
    let key = issue["key"].as_str().unwrap_or_default();
    let mut out = Map::new();
    if let Some(id) = issue.get("id") {
        out.insert("id".to_owned(), id.clone());
    }
    out.insert("identifier".to_owned(), json!(key));
    out.insert(
        "title".to_owned(),
        nullish_or(&fields["summary"], json!(key)),
    );
    out.insert(
        "url".to_owned(),
        json!(format!("{}/browse/{key}", site.origin)),
    );
    out.insert(
        "author".to_owned(),
        fields["reporter"]["displayName"].clone(),
    );
    out.insert("state".to_owned(), fields["status"]["name"].clone());
    out.insert(
        "stateType".to_owned(),
        json!(state_type_from_category(
            fields["status"]["statusCategory"]["key"].as_str()
        )),
    );
    out.insert("priority".to_owned(), fields["priority"]["name"].clone());
    out.insert(
        "assignee".to_owned(),
        fields["assignee"]["displayName"].clone(),
    );
    out.insert("source".to_owned(), fields["project"]["key"].clone());
    out.insert(
        "labels".to_owned(),
        nullish_or(&fields["labels"], json!([])),
    );
    out.insert("commentCount".to_owned(), Value::Null);
    out.insert(
        "createdAt".to_owned(),
        nullish_or(&fields["created"], json!("")),
    );
    out.insert(
        "updatedAt".to_owned(),
        nullish_or(&fields["updated"], json!("")),
    );
    out
}

pub fn listed_issue(
    issue: &Value,
    connection_id: &str,
    fallback_project_id: Option<&str>,
    site: &SiteUrl,
) -> Map<String, Value> {
    let mut listed = to_intake_issue(issue, site);
    let project_id = issue
        .pointer("/fields/project/id")
        .and_then(Value::as_str)
        .or(fallback_project_id)
        .unwrap_or_default();
    let key = issue["key"].as_str().unwrap_or_default();
    listed.insert(
        "sourceId".to_owned(),
        json!(encode_source_id(connection_id, project_id)),
    );
    listed.insert(
        "externalId".to_owned(),
        json!(encode_issue_reference(&IssueRef {
            connection_id: connection_id.to_owned(),
            issue_id: key.to_owned(),
            project_id: Some(project_id.to_owned()),
        })),
    );
    listed.insert("site".to_owned(), json!(site.host));
    listed
}

pub fn poll_item(listed: &Map<String, Value>) -> Value {
    let field = |name: &str| listed.get(name).cloned().unwrap_or(Value::Null);
    let identifier = field("identifier");
    let title = field("title");
    let external_id = field("externalId");
    let state = field("state");
    let mut row = Map::new();
    row.insert(
        "source".to_owned(),
        json!({ "type": "issue", "externalId": external_id, "url": field("url") }),
    );
    row.insert("sourceId".to_owned(), field("sourceId"));
    row.insert(
        "title".to_owned(),
        json!(format!(
            "{}: {}",
            identifier.as_str().unwrap_or_default(),
            title.as_str().unwrap_or_default()
        )),
    );
    if !state.is_null() {
        row.insert("status".to_owned(), state.clone());
    }
    row.insert("labels".to_owned(), field("labels"));
    row.insert("assignee".to_owned(), field("assignee"));
    row.insert("createdAt".to_owned(), field("createdAt"));
    row.insert("updatedAt".to_owned(), field("updatedAt"));
    row.insert(
        "metadata".to_owned(),
        json!({
            "identifier": identifier,
            "issueRef": external_id,
            "state": state,
            "stateType": field("stateType"),
            "priority": field("priority"),
            "project": field("source"),
            "site": field("site"),
            "assignee": field("assignee"),
            "assignees": [],
            "creator": field("author"),
            "author": field("author"),
            "labels": field("labels"),
            "createdAt": field("createdAt"),
            "updatedAt": field("updatedAt"),
        }),
    );
    Value::Object(row)
}
