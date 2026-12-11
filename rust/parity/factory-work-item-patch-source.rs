//! Split joined card metadata, writing only provider facts the PATCH changed.

use mastra_contracts::js_json::write_js_value;
use serde_json::{Map, Value};
use sqlx::PgConnection;

use super::factory_work_item_wire::owns_provider_key;

#[derive(Default)]
struct SourcePatch {
    url: Option<Option<String>>,
    key: Option<Option<String>>,
    state: Option<Option<String>>,
    labels: Option<Vec<String>>,
    author: Option<Option<String>>,
    // An object adds or replaces provider keys on the raw row; null clears it.
    metadata: Option<Value>,
    identity: Option<Identity>,
}

pub(super) struct Identity {
    pub(super) provider: &'static str,
    pub(super) integration_id: &'static str,
    pub(super) source_type: &'static str,
    pub(super) external_id: String,
}

impl Identity {
    // The request's identity replaces the matched origin row's identity columns (cards.js updateAtomic).
    pub(super) fn apply(&self, source: &mut Value) {
        source["provider"] = self.provider.into();
        source["integration_id"] = self.integration_id.into();
        source["source_type"] = self.source_type.into();
        source["external_id"] = self.external_id.as_str().into();
        source["workspace_id"] = Value::Null;
    }
}

pub(super) struct MetadataPatch {
    pub(super) board: Value,
    source: SourcePatch,
}

impl MetadataPatch {
    pub(super) fn with_identity(mut self, identity: Option<Identity>) -> Self {
        self.source.identity = identity;
        self
    }

    pub(super) async fn update_source(
        self,
        conn: &mut PgConnection,
        source: &mut Value,
    ) -> Result<bool, sqlx::Error> {
        let patch = self.source;
        if patch.key.is_none()
            && patch.url.is_none()
            && patch.state.is_none()
            && patch.labels.is_none()
            && patch.author.is_none()
            && patch.metadata.is_none()
            && patch.identity.is_none()
        {
            return Ok(false);
        }
        *source = sqlx::query_scalar(
            "UPDATE factory_work_item_sources s SET \
             key = CASE WHEN $2 THEN $3 ELSE key END, \
             state = CASE WHEN $4 THEN $5 ELSE state END, \
             labels = COALESCE($6, labels), \
             author = CASE WHEN $7 THEN $8 ELSE author END, \
             url = CASE WHEN $11 THEN $12 ELSE url END, \
             metadata = CASE WHEN NOT $9 THEN metadata WHEN $10::jsonb IS NULL THEN NULL \
                 ELSE COALESCE(metadata, '{}'::jsonb) || $10::jsonb END, \
             revision = revision + 1, \
             provider = CASE WHEN $13 THEN $14 ELSE provider END, \
             integration_id = CASE WHEN $13 THEN $15 ELSE integration_id END, \
             source_type = CASE WHEN $13 THEN $16 ELSE source_type END, \
             external_id = CASE WHEN $13 THEN $17 ELSE external_id END, \
             workspace_id = CASE WHEN $13 THEN NULL ELSE workspace_id END, \
             updated_at = date_trunc('milliseconds', statement_timestamp()), \
             synced_at = date_trunc('milliseconds', statement_timestamp()) \
             WHERE s.id = $1::uuid RETURNING to_jsonb(s)",
        )
        .bind(source["id"].as_str())
        .bind(patch.key.is_some())
        .bind(patch.key.flatten())
        .bind(patch.state.is_some())
        .bind(patch.state.flatten())
        .bind(patch.labels.map(sqlx::types::Json))
        .bind(patch.author.is_some())
        .bind(patch.author.flatten())
        .bind(patch.metadata.is_some())
        .bind(patch.metadata.filter(|value| !value.is_null()))
        .bind(patch.url.is_some())
        .bind(patch.url.flatten())
        .bind(patch.identity.is_some())
        .bind(patch.identity.as_ref().map(|id| id.provider))
        .bind(patch.identity.as_ref().map(|id| id.integration_id))
        .bind(patch.identity.as_ref().map(|id| id.source_type))
        .bind(patch.identity.as_ref().map(|id| id.external_id.as_str()))
        .fetch_one(conn)
        .await?;
        Ok(true)
    }
}

#[derive(Clone, Copy)]
enum Provider {
    GitHub,
    GitLab,
    Jira,
    Linear,
    IncidentIo,
    Slack,
    Custom,
}

pub(super) fn plan(board: &Value, source: &Value, incoming: &Value) -> Option<MetadataPatch> {
    let url = source["url"].as_str();
    plan_edit(board, source, Some(incoming), url, url)
}

pub(super) fn plan_reuse(
    board: &Value,
    source: &Value,
    incoming: Option<&Value>,
    url: Option<&str>,
) -> Option<MetadataPatch> {
    plan_edit(board, source, incoming, text(source.get("url")), url)
}

fn plan_edit(
    board: &Value,
    source: &Value,
    incoming: Option<&Value>,
    before_url: Option<&str>,
    after_url: Option<&str>,
) -> Option<MetadataPatch> {
    let integration = source["integration_id"].as_str()?;
    let kind = source["source_type"].as_str()?;
    let provider = match (integration, kind) {
        (_, "slack-thread") | ("slack", _) => Provider::Slack,
        ("github", _) => Provider::GitHub,
        ("gitlab", _) => Provider::GitLab,
        ("jira", _) => Provider::Jira,
        ("linear", _) => Provider::Linear,
        ("incidentio", _) => Provider::IncidentIo,
        _ => Provider::Custom,
    };
    let mut joined = board["metadata"].as_object().cloned().unwrap_or_default();
    if let Some(raw) = source["metadata"].as_object() {
        joined.extend(raw.iter().map(|(key, value)| (key.clone(), value.clone())));
    }
    let owns = |key: &str| owns_provider_key(integration, kind, key);
    let mut patch = SourcePatch {
        url: (before_url != after_url).then(|| after_url.map(str::to_owned)),
        ..SourcePatch::default()
    };
    let next = match incoming {
        Some(Value::Null) => {
            if joined.keys().any(|key| owns(key)) {
                patch.metadata = Some(Value::Null);
            }
            None
        }
        Some(Value::Object(incoming)) => {
            let raw_changes: Map<_, _> = incoming
                .iter()
                .filter(|(key, value)| owns(key) && json_changed(joined.get(*key), Some(*value)))
                .map(|(key, value)| (key.clone(), value.clone()))
                .collect();
            if !raw_changes.is_empty() {
                patch.metadata = Some(Value::Object(raw_changes));
            }
            let mut next = joined.clone();
            next.extend(
                incoming
                    .iter()
                    .map(|(key, value)| (key.clone(), value.clone())),
            );
            Some(next)
        }
        None => None,
        _ => return None,
    };
    let empty = Map::new();
    let after = if incoming.is_none() {
        &joined
    } else {
        next.as_ref().unwrap_or(&empty)
    };
    let before_key = provider.key(kind, before_url, &joined);
    let after_key = provider.key(kind, after_url, after);
    if before_key != after_key {
        patch.key = Some(after_key);
    }
    let after_state = provider.state(after);
    if provider.state(&joined) != after_state {
        patch.state = Some(after_state.map(str::to_owned));
    }
    if !labels(&joined).eq(labels(after)) {
        patch.labels = Some(labels(after).map(str::to_owned).collect());
    }
    let author = provider.author(after);
    if provider.author(&joined) != author {
        patch.author = Some(author.map(str::to_owned));
    }
    let board = if incoming.is_none() {
        board["metadata"].clone()
    } else {
        next.map_or(Value::Null, |mut metadata| {
            // `splitCardMetadata` assigns into ordinary JS objects; __proto__ is not an own key.
            metadata.retain(|key, _| key != "__proto__" && !owns(key));
            Value::Object(metadata)
        })
    };
    Some(MetadataPatch {
        board,
        source: patch,
    })
}

pub(super) struct IssueFacts<'a> {
    pub(super) key: Option<String>,
    pub(super) state: Option<&'a str>,
    pub(super) labels: Vec<&'a str>,
    pub(super) author: Option<&'a str>,
}

#[derive(Clone, Copy)]
pub(super) enum IssueProvider {
    GitHub,
    GitLab,
}

impl IssueProvider {
    pub(super) fn parse(integration: &str) -> Option<Self> {
        match integration {
            "github" => Some(Self::GitHub),
            "gitlab" => Some(Self::GitLab),
            _ => None,
        }
    }

    pub(super) fn integration(self) -> &'static str {
        match self {
            Self::GitHub => "github",
            Self::GitLab => "gitlab",
        }
    }

    pub(super) fn facts<'a>(
        self,
        url: Option<&str>,
        metadata: Option<&'a Map<String, Value>>,
    ) -> IssueFacts<'a> {
        let provider = match self {
            Self::GitHub => Provider::GitHub,
            Self::GitLab => Provider::GitLab,
        };
        IssueFacts {
            key: provider.key("issue", url, metadata.unwrap_or(&Map::new())),
            state: metadata.and_then(|map| provider.state(map)),
            labels: metadata.into_iter().flat_map(labels).collect(),
            author: metadata.and_then(|map| provider.author(map)),
        }
    }
}

fn labels(metadata: &Map<String, Value>) -> impl Iterator<Item = &str> {
    metadata
        .get("labels")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|item| {
            item.as_str()
                .or_else(|| item.get("name").and_then(Value::as_str))
        })
}

fn text(value: Option<&Value>) -> Option<&str> {
    value
        .and_then(Value::as_str)
        .filter(|value| !value.is_empty())
}

impl Provider {
    fn key(self, kind: &str, url: Option<&str>, metadata: &Map<String, Value>) -> Option<String> {
        let pull = kind == "pull-request";
        match self {
            Self::GitHub => {
                if let Some((project, number)) = url.and_then(github_reference) {
                    return Some(format!("{project}#{number}"));
                }
                let field = if pull {
                    "githubPullRequestNumber"
                } else {
                    "githubIssueNumber"
                };
                let number = metadata
                    .get(field)
                    .filter(|value| !value.is_null())
                    .or_else(|| metadata.get("number"));
                number_key('#', number)
            }
            Self::GitLab => {
                if !pull && let Some(identifier) = text(metadata.get("identifier")) {
                    return Some(identifier.to_owned());
                }
                let (separator, field) = if pull {
                    ('!', "gitlabMergeRequestIid")
                } else {
                    ('#', "gitlabIssueIid")
                };
                if let Some((project, number)) = url.and_then(|url| gitlab_reference(url, pull)) {
                    return Some(format!("{project}{separator}{number}"));
                }
                number_key(separator, metadata.get(field))
            }
            Self::Jira => text(metadata.get("identifier"))
                .or_else(|| text(metadata.get("key")))
                .map(str::to_owned),
            Self::Linear | Self::IncidentIo | Self::Custom => {
                text(metadata.get("identifier")).map(str::to_owned)
            }
            Self::Slack => None,
        }
    }

    fn state(self, metadata: &Map<String, Value>) -> Option<&str> {
        let shared = || text(metadata.get("state"));
        match self {
            Self::GitHub | Self::GitLab
                if metadata.get("merged").and_then(Value::as_bool) == Some(true) =>
            {
                Some("merged")
            }
            Self::Linear => text(metadata.get("linearState")).or_else(shared),
            Self::IncidentIo => text(metadata.get("incidentioState")).or_else(shared),
            Self::Slack => None,
            _ => shared(),
        }
    }

    fn author(self, metadata: &Map<String, Value>) -> Option<&str> {
        let author = text(metadata.get("author"));
        let creator = || text(metadata.get("creator"));
        match self {
            Self::Jira | Self::IncidentIo => author.or_else(creator),
            Self::Linear => author
                .or_else(creator)
                .or_else(|| text(metadata.get("linearCreator"))),
            _ => author,
        }
    }
}

fn number_key(separator: char, number: Option<&Value>) -> Option<String> {
    let number = number?.as_f64()?;
    Some(format!(
        "{separator}{}",
        ryu_js::Buffer::new().format_finite(number)
    ))
}

fn url_path(url: &str) -> Option<&str> {
    let rest = url
        .strip_prefix("https://")
        .or_else(|| url.strip_prefix("http://"))?;
    let (host, path) = rest.split_once('/')?;
    (!host.is_empty()).then_some(path)
}

fn digits(text: &str) -> Option<&str> {
    let end = text.bytes().take_while(u8::is_ascii_digit).count();
    (end > 0).then(|| &text[..end])
}

fn github_reference(url: &str) -> Option<(&str, &str)> {
    let path = url_path(url)?;
    let (owner, rest) = path.split_once('/')?;
    let (repo, rest) = rest.split_once('/')?;
    if owner.is_empty() || repo.is_empty() {
        return None;
    }
    let number = rest
        .strip_prefix("issues/")
        .or_else(|| rest.strip_prefix("pull/"))?;
    Some((&path[..owner.len() + 1 + repo.len()], digits(number)?))
}

fn gitlab_reference(url: &str, pull: bool) -> Option<(&str, &str)> {
    let path = url_path(url)?;
    for (end, _) in path.match_indices('/') {
        let Some(rest) = path[end..].strip_prefix("/-/") else {
            continue;
        };
        let project = &path[..end];
        if project.is_empty() {
            continue;
        }
        if project.contains(['\n', '\r', '\u{2028}', '\u{2029}']) {
            return None;
        }
        let number = if pull {
            rest.strip_prefix("merge_requests/")
        } else {
            rest.strip_prefix("issues/")
                .or_else(|| rest.strip_prefix("work_items/"))
        };
        if let Some(number) = number.and_then(digits) {
            return Some((project, number));
        }
    }
    None
}

pub(super) fn json_changed(prior: Option<&Value>, next: Option<&Value>) -> bool {
    match (prior, next) {
        (None, None) => false,
        (Some(prior), Some(next)) => {
            // JS numbers compare by string form and objects by order, including nested ones.
            if !matches!(prior, Value::Object(_) | Value::Array(_)) && prior == next {
                return false;
            }
            let mut before = String::new();
            let mut after = String::new();
            write_js_value(prior, &mut before);
            write_js_value(next, &mut after);
            before != after
        }
        _ => true,
    }
}
