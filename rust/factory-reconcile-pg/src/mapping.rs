//! Pure mapping between stored rows and the reconciler's cards, and from a metadata patch to the
//! board row's new metadata. Mirrors `@mastra/factory` `storage/domains/work-items/cards.js`
//! (`externalSourceOf`, `primarySource`) and `base.js` (`applyUpdate`, `#syncCardIn`).

use std::collections::BTreeMap;

use factory_reconcile::card::Card;
use serde_json::{Map, Value};

/// Board metadata key the pull-request reconciliation marker lives under.
const PULL_REQUEST_RECONCILIATION_KEY: &str = "factoryPullRequestReconciliation";

/// Metadata keys the shared provider adapter owns.
const SHARED_PROVIDER_KEYS: &[&str] = &[
    "assignee",
    "assignees",
    "author",
    "createdAt",
    "creator",
    "externalSourceMissingAt",
    "identifier",
    "issueRef",
    "labels",
    "labelColors",
    "number",
    "priority",
    "sourceCreatedAt",
    "state",
    "stateType",
    "updatedAt",
];

/// Metadata keys the GitHub adapter owns on top of the shared keys.
const GITHUB_PROVIDER_KEYS: &[&str] = &[
    "githubRepositoryId",
    "githubIssueNumber",
    "githubPullRequestNumber",
    "githubAssigneesUpdatedAt",
    "githubLabelsUpdatedAt",
    "draft",
    "merged",
    "headBranch",
    "baseBranch",
    "requestedReviewers",
    "closesWorkItemIds",
];

pub(crate) const GAP_SYNC_PROVIDER_KEYS: &str =
    "gap: syncing provider-owned metadata needs the source adapter's toSource, which is not ported";
pub(crate) const GAP_READ_ADAPTER: &str =
    "gap: the provider adapter's metadata keys for this integration are not ported";
pub(crate) const GAP_LEGACY_REVIEW: &str =
    "gap: a legacy review board needs the review-in-use normalisation, which is not ported";

/// A board item joined with its work-item sources, in the order the reads return them.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct BoardRow {
    pub work_item_id: String,
    pub factory_project_id: String,
    pub board: Option<String>,
    pub stages: Value,
    pub metadata: Option<Value>,
    pub sources: Vec<SourceRow>,
}

/// One work-item source row.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct SourceRow {
    pub integration_id: String,
    pub source_type: String,
    pub workspace_id: Option<String>,
    pub external_id: String,
    pub url: Option<String>,
    pub metadata: Option<Value>,
    pub role: Option<String>,
}

/// The origin source, or the first attached one when no origin exists.
pub(crate) fn primary_source(sources: &[SourceRow]) -> Option<&SourceRow> {
    sources
        .iter()
        .find(|source| source.role.as_deref() != Some("attached"))
        .or_else(|| sources.first())
}

/// Maps a card's primary source to the `externalSource` the reconciler reads.
fn external_source(source: &SourceRow) -> Value {
    let workspace = source.workspace_id.as_deref().filter(|w| !w.is_empty());
    let prefix = match workspace {
        Some(w) => format!("{}:{w}:", source.source_type),
        None => format!("{}:", source.source_type),
    };
    let external_id = source
        .external_id
        .strip_prefix(prefix.as_str())
        .unwrap_or(&source.external_id);
    let mut map = Map::new();
    map.insert(
        "integrationId".into(),
        Value::String(source.integration_id.clone()),
    );
    map.insert("type".into(), Value::String(source.source_type.clone()));
    if let Some(w) = workspace {
        map.insert("workspaceId".into(), Value::String(w.to_owned()));
    }
    map.insert("externalId".into(), Value::String(external_id.to_owned()));
    if let Some(url) = source.url.as_deref().filter(|u| !u.is_empty()) {
        map.insert("url".into(), Value::String(url.to_owned()));
    }
    Value::Object(map)
}

/// A JSON object's entries; a missing or null value is an empty object.
fn object(value: Option<&Value>, what: &str) -> Result<Map<String, Value>, String> {
    match value {
        None | Some(Value::Null) => Ok(Map::new()),
        Some(Value::Object(map)) => Ok(map.clone()),
        Some(_) => Err(format!("{what} is not a JSON object")),
    }
}

/// Keys the primary source's adapter owns. No source is the factory adapter; GitHub is the only
/// other integration whose keys are known. Any other integration fails closed.
fn provider_keys(primary: Option<&SourceRow>) -> Result<Vec<&'static str>, String> {
    match primary {
        None => Ok(SHARED_PROVIDER_KEYS.to_vec()),
        Some(source) if source.integration_id == "github" => Ok(SHARED_PROVIDER_KEYS
            .iter()
            .chain(GITHUB_PROVIDER_KEYS)
            .copied()
            .collect()),
        Some(source) => Err(format!(
            "{GAP_READ_ADAPTER} (integration {})",
            source.integration_id
        )),
    }
}

fn check_legacy_review(board: Option<&str>, primary: Option<&SourceRow>) -> Result<(), String> {
    let legacy = board == Some("review")
        || (board.is_none() && primary.is_some_and(|s| s.source_type == "pull-request"));
    if legacy {
        Err(GAP_LEGACY_REVIEW.to_owned())
    } else {
        Ok(())
    }
}

fn stages(value: &Value) -> Result<Vec<String>, String> {
    let Value::Array(items) = value else {
        return Err("board stages is not a JSON array".to_owned());
    };
    items
        .iter()
        .map(|item| {
            item.as_str()
                .map(str::to_owned)
                .ok_or_else(|| "board stage is not a string".to_owned())
        })
        .collect()
}

/// The board-side metadata of a card: the board metadata overlaid with the primary source's, minus
/// the provider-owned keys.
pub(crate) fn card_metadata(
    board: Option<&Value>,
    primary: Option<&SourceRow>,
) -> Result<Map<String, Value>, String> {
    let keys = provider_keys(primary)?;
    let mut joined = object(board, "board metadata")?;
    if let Some(source) = primary {
        joined.extend(object(source.metadata.as_ref(), "source metadata")?);
    }
    joined.retain(|key, _| !keys.contains(&key.as_str()));
    Ok(joined)
}

/// Maps one board row and its sources to the card the reconciler reads.
pub(crate) fn card(row: &BoardRow) -> Result<Card, String> {
    let primary = primary_source(&row.sources);
    check_legacy_review(row.board.as_deref(), primary)?;
    Ok(Card {
        id: row.work_item_id.clone(),
        factory_project_id: row.factory_project_id.clone(),
        external_source: primary.map(external_source),
        metadata: card_metadata(row.metadata.as_ref(), primary)?,
        work_item_metadata: object(primary.and_then(|s| s.metadata.as_ref()), "source metadata")?,
        stages: stages(&row.stages)?,
        board: row.board.clone(),
    })
}

/// Whether a null patch may remove the stored pull-request reconciliation marker: only once the PR is merged or closed, or the marker is explicitly null.
fn allows_pr_reconciliation_removal(board: Option<&Value>) -> bool {
    match board.and_then(|b| b.get(PULL_REQUEST_RECONCILIATION_KEY)) {
        Some(Value::Null) => true,
        Some(Value::String(state)) => state == "merged" || state == "closed",
        _ => false,
    }
}

fn apply(
    mut current: Map<String, Value>,
    changes: &BTreeMap<String, Option<Value>>,
) -> Map<String, Value> {
    for (key, value) in changes {
        match value {
            Some(value) => {
                current.insert(key.clone(), value.clone());
            }
            None => {
                current.remove(key);
            }
        }
    }
    current
}

/// `None` when the patch changes nothing; otherwise the board row's new metadata.
///
/// Without a primary source the patch is applied to the board metadata as is, and is always
/// written. With one, provider-owned keys fail closed and the board-side keys are written only
/// where they differ from the card's current values.
pub(crate) fn sync_plan(
    board: Option<&Value>,
    sources: &[SourceRow],
    patch: &BTreeMap<String, Option<Value>>,
) -> Result<Option<Map<String, Value>>, String> {
    let primary = primary_source(sources);
    let mut patch = patch.clone();
    if matches!(patch.get(PULL_REQUEST_RECONCILIATION_KEY), Some(None))
        && !allows_pr_reconciliation_removal(board)
    {
        patch.remove(PULL_REQUEST_RECONCILIATION_KEY);
    }
    let current = object(board, "board metadata")?;
    let Some(source) = primary else {
        return Ok(Some(apply(current, &patch)));
    };
    if patch.is_empty() {
        return Ok(None);
    }
    let keys = provider_keys(Some(source))?;
    if patch.keys().any(|key| keys.contains(&key.as_str())) {
        return Err(GAP_SYNC_PROVIDER_KEYS.to_owned());
    }
    let card = card_metadata(board, Some(source))?;
    let changes: BTreeMap<String, Option<Value>> = patch
        .into_iter()
        .filter(|(key, value)| match value {
            Some(value) => card.get(key) != Some(value),
            None => card.contains_key(key),
        })
        .collect();
    if changes.is_empty() {
        return Ok(None);
    }
    Ok(Some(apply(current, &changes)))
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn github(external_id: &str, metadata: Option<Value>, role: Option<&str>) -> SourceRow {
        SourceRow {
            integration_id: "github".into(),
            source_type: "issue".into(),
            workspace_id: Some("acme".into()),
            external_id: external_id.into(),
            url: Some("https://example.test/1".into()),
            metadata,
            role: role.map(str::to_owned),
        }
    }

    fn patch(entries: &[(&str, Option<Value>)]) -> BTreeMap<String, Option<Value>> {
        entries
            .iter()
            .map(|(key, value)| ((*key).to_owned(), value.clone()))
            .collect()
    }

    #[test]
    fn external_source_strips_the_workspace_prefix() {
        let source = github("issue:acme:42", None, None);
        let value = external_source(&source);
        assert_eq!(value["externalId"], json!("42"));
        assert_eq!(value["workspaceId"], json!("acme"));
        assert_eq!(value["url"], json!("https://example.test/1"));
    }

    #[test]
    fn origin_source_wins_over_attached_ones() {
        let sources = [
            github("issue:acme:1", None, Some("attached")),
            github("issue:acme:2", None, None),
        ];
        assert_eq!(
            primary_source(&sources).map(|s| s.external_id.as_str()),
            Some("issue:acme:2")
        );
    }

    #[test]
    fn card_metadata_splits_provider_keys_and_overlays_source_metadata() -> Result<(), String> {
        let board = json!({"note": "kept", "state": "board-state"});
        let source = github(
            "issue:acme:1",
            Some(json!({"draft": true, "headBranch": "x"})),
            None,
        );
        let card = card_metadata(Some(&board), Some(&source))?;
        assert_eq!(card.get("note"), Some(&json!("kept")));
        assert!(!card.contains_key("state"));
        assert!(!card.contains_key("draft"));
        Ok(())
    }

    #[test]
    fn factory_sync_always_writes_and_removes_null_keys() -> Result<(), String> {
        let board = json!({"a": 1, "b": 2});
        let written = sync_plan(Some(&board), &[], &patch(&[("b", None)]))?;
        let Some(map) = written else {
            return Err("factory sync must write".into());
        };
        assert_eq!(Value::Object(map), json!({"a": 1}));
        assert!(sync_plan(Some(&board), &[], &BTreeMap::new())?.is_some());
        Ok(())
    }

    #[test]
    fn provider_sync_writes_only_changed_board_keys() -> Result<(), String> {
        let board = json!({"note": "kept"});
        let sources = [github("issue:acme:1", None, None)];
        assert!(
            sync_plan(
                Some(&board),
                &sources,
                &patch(&[("note", Some(json!("kept")))])
            )?
            .is_none()
        );
        let changed = sync_plan(
            Some(&board),
            &sources,
            &patch(&[("note", Some(json!("new")))]),
        )?;
        assert_eq!(changed.map(Value::Object), Some(json!({"note": "new"})));
        Ok(())
    }

    #[test]
    fn provider_key_patch_fails_closed() {
        let sources = [github("issue:acme:1", None, None)];
        let result = sync_plan(None, &sources, &patch(&[("draft", Some(json!(true)))]));
        assert_eq!(result, Err(GAP_SYNC_PROVIDER_KEYS.to_owned()));
    }

    #[test]
    fn null_pull_request_marker_is_kept_while_the_pr_is_open() -> Result<(), String> {
        let board = json!({"factoryPullRequestReconciliation": "open", "n": 1});
        let written = sync_plan(
            Some(&board),
            &[],
            &patch(&[("factoryPullRequestReconciliation", None)]),
        )?;
        assert_eq!(
            written.map(Value::Object),
            Some(json!({"factoryPullRequestReconciliation": "open", "n": 1}))
        );
        Ok(())
    }
}
