//! Pure parts of the Platform Jira intake (`integrations/platform/jira/intake.js`
//! with `integrations/platform/foundation/intake.js`): source and issue-reference
//! codecs, page cursors, per-connection source grouping, site URL normalization,
//! transition resolution, and the issue/poll-row shaping. The proxy, connection
//! lookup and listing loops are I/O and are not here (see rust/MAP.md).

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

/// Node's `Buffer` `base64url` encode: no padding. Decode is lenient like Node:
/// padded or unpadded, both alphabets accepted, unused trailing bits ignored.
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

/// A Platform source: a Jira project reached through one connection.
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

/// A Jira issue reference: `issue_id` is the key or numeric id; `project_id`
/// is optional and omitted from the encoded form when absent.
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

/// `#findIssue`'s pre-lookup refusal: a reference and a source that disagree
/// about the connection, or about the project the reference pins, match nothing.
pub fn reference_conflicts_with_source(reference: &IssueRef, source: &SourceId) -> bool {
    reference.connection_id != source.connection_id
        || reference
            .project_id
            .as_deref()
            .is_some_and(|project| project != source.project_id)
}

/// The Platform connection id an intake connection names, if it names one.
/// Only `oauth` connections carry the prefixed token; an empty id is none.
pub fn connection_id_of<'a>(connection_type: &str, access_token: &'a str) -> Option<&'a str> {
    if connection_type != "oauth" {
        return None;
    }
    access_token
        .strip_prefix(CONNECTION_TOKEN_PREFIX)
        .filter(|id| !id.is_empty())
}

/// The placeholder credential that names a Platform connection.
pub fn connection_credential(connection_id: &str) -> Value {
    json!({
        "type": "oauth",
        "accessToken": format!("{CONNECTION_TOKEN_PREFIX}{connection_id}"),
    })
}

/// A background dispatch resolved from an issue reference. `source_id` is set
/// only when the reference carries a non-empty project id.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Dispatch {
    pub connection: Value,
    pub source_id: Option<String>,
    pub issue_id: String,
}

/// `resolveIntakeDispatch`: only `issue` sources with a decodable reference dispatch.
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

/// Which connection a request addresses.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConnectionChoice {
    Named(String),
    SoleActive,
}

/// `#resolveRequest`: the reference's connection, else the source's, else the
/// credential's (`??`, so an empty id is still "named" and falls through to the
/// active-connection rule). With none named, exactly one active connection is
/// used; zero or several is a 400.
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

/// Pagination across connection groups: which group the listing is in and the
/// Jira `nextPageToken` to resume that group with.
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

/// Absent or empty cursor starts at group 0. A non-integer or negative group,
/// or an undecodable payload, is a 400.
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

/// `Number.isInteger` for a non-negative JSON number.
fn integer(value: &Value) -> Option<u64> {
    if let Some(n) = value.as_u64() {
        return Some(n);
    }
    let f = value.as_f64()?;
    (f >= 0.0 && f.fract() == 0.0 && f <= u64::MAX as f64).then_some(f as u64)
}

/// The Jira token to send for `group_index`: only the cursor's own group
/// resumes, and only with a non-empty token.
pub fn resume_token(cursor: &PageCursor, group_index: u64) -> Option<&str> {
    if cursor.group == group_index {
        cursor.jira.as_deref().filter(|token| !token.is_empty())
    } else {
        None
    }
}

/// Cursor after a listed group: the same group while Jira has a next token,
/// else the next group, else none.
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

/// One connection's projects, with each scope's `project_id` decoded.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConnectionGroup {
    pub connection_id: String,
    pub scopes: Vec<JqlScope>,
}

/// The en-US collation the original's `localeCompare` resolves to: ICU 78.2 /
/// CLDR 48 defaults (tertiary strength, non-ignorable punctuation, numeric
/// off, case-first off) — the same pins and locale `mastra-agent`'s
/// `locale_order.rs` uses for the same JS comparator.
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

/// `groupSources`: group source scopes per connection. Scopes whose id doesn't
/// decode are dropped; the first scope for a project wins. Connections sort by
/// the original's `localeCompare` on the connection id, and the scopes of a
/// connection by `localeCompare` on the decoded project id; collation ties keep
/// first-appearance order, as the original's Map insertion order plus the
/// stable `Array#sort` does.
pub fn group_sources(scopes: &[JqlScope]) -> Result<Vec<ConnectionGroup>, JiraApiError> {
    let collation = collator()?;
    // First-appearance order and first-scope-wins, mirroring the JS Maps.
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
    // Stable locale sorts; ties keep insertion order, as `Array#sort` does.
    groups.sort_by(|a, b| collation.compare(&a.connection_id, &b.connection_id));
    for group in &mut groups {
        group
            .scopes
            .sort_by(|a, b| collation.compare(&a.project_id, &b.project_id));
    }
    Ok(groups)
}

/// A normalized site: its origin (`https://acme.atlassian.net`) and host.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SiteUrl {
    pub origin: String,
    pub host: String,
}

/// `normalizeSiteUrl`: a value without an http(s) scheme gets `https://`; only
/// http(s) is accepted.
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

/// `ISSUE_KEY_PATTERN`: `^[A-Za-z][A-Za-z0-9_]*-\d+$`.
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

/// `UUID_PATTERN`: 8-4-4-4-12 hex digits, case-insensitive.
pub fn is_uuid(value: &str) -> bool {
    let groups: Vec<&str> = value.split('-').collect();
    let lengths = [8usize, 4, 4, 4, 12];
    groups.len() == lengths.len()
        && groups
            .iter()
            .zip(lengths)
            .all(|(group, len)| group.len() == len && group.bytes().all(|b| b.is_ascii_hexdigit()))
}

/// Capability state types. `canceled` has no Jira category: it is matched by
/// name on `done` statuses.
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

/// Jira status-category key → capability state type (`stateTypeFromCategory`).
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

/// `currentStatusMatches`: whether the issue is already in the target state.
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

/// `resolveTransition`: the first legal transition that reaches the target state.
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

/// `value ?? fallback` over a JSON lookup (missing and null both fall back).
fn nullish_or(value: &Value, fallback: Value) -> Value {
    if value.is_null() {
        fallback
    } else {
        value.clone()
    }
}

/// `#toIntakeIssue`: the Jira issue as an intake issue for `site`.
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

/// A listed issue: the intake issue plus its source, external reference and host.
/// The project is the issue's own, else `fallback_project_id` (the group's first
/// scope), else "".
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

/// One `listItems` row built from a listed issue. `status` is omitted when the
/// issue has no state (`state ?? undefined`).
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
