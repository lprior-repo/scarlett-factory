//! Pure mapping between stored rows and the reconciler's cards, and from a metadata patch to the
//! rows a sync writes. Mirrors `@mastra/factory` `storage/domains/work-items/cards.js`
//! (`externalSourceOf`, `primarySource`), `work-items/providers/{base,github,metadata-keys}.js`
//! (`toSource`, `githubWorkItemAdapter`, `splitCardMetadata`) and `base.js` (`applyUpdate`,
//! `#syncWorkItemSource`, `#syncCardIn`).

use std::collections::BTreeMap;

use factory_reconcile::card::Card;
use serde_json::{Map, Number, Value};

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
    pub id: String,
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

/// Whether a JSON-null pull-request marker patch may be written: the stored marker must already be
/// null, merged or closed. Anything else (including no marker at all) drops that key.
fn allows_pr_reconciliation_removal(board: Option<&Value>) -> bool {
    match board.and_then(|b| b.get(PULL_REQUEST_RECONCILIATION_KEY)) {
        Some(Value::Null) => true,
        Some(Value::String(state)) => state == "merged" || state == "closed",
        _ => false,
    }
}

/// Drops a JSON-null pull-request marker from a patch unless the stored marker allows it.
fn guard_pr_reconciliation(
    board: Option<&Value>,
    mut changes: BTreeMap<String, Option<Value>>,
) -> BTreeMap<String, Option<Value>> {
    if matches!(
        changes.get(PULL_REQUEST_RECONCILIATION_KEY),
        Some(Some(Value::Null))
    ) && !allows_pr_reconciliation_removal(board)
    {
        changes.remove(PULL_REQUEST_RECONCILIATION_KEY);
    }
    changes
}

/// Applies a patch to a JSON object: a value sets the key, `None` (an undefined patch value)
/// removes it.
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

/// The row a primary source's update writes.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct SourceWrite {
    pub source_id: String,
    pub key: Option<String>,
    pub url: Option<String>,
    pub state: Option<String>,
    pub labels: Vec<String>,
    pub author: Option<String>,
    pub metadata: Map<String, Value>,
}

/// The writes one card sync makes: the primary source row (when provider-owned keys were patched)
/// and the board row's new metadata (when a board-side key changed, or with no source at all).
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct SyncPlan {
    pub source: Option<SourceWrite>,
    pub board: Option<Map<String, Value>>,
}

/// Parses `https?://host/owner/repo/(issues|pull)/N` into `owner/repo#N`, as the GitHub adapter's
/// key pattern does (a prefix match, so trailing path or query text is ignored).
fn github_url_key(url: &str) -> Option<String> {
    let rest = url
        .strip_prefix("https://")
        .or_else(|| url.strip_prefix("http://"))?;
    let (host, path) = rest.split_once('/')?;
    if host.is_empty() {
        return None;
    }
    let mut parts = path.splitn(4, '/');
    let owner = parts.next().filter(|s| !s.is_empty())?;
    let repo = parts.next().filter(|s| !s.is_empty())?;
    let kind = parts.next()?;
    if kind != "issues" && kind != "pull" {
        return None;
    }
    let digits: String = parts
        .next()?
        .chars()
        .take_while(char::is_ascii_digit)
        .collect();
    if digits.is_empty() {
        return None;
    }
    Some(format!("{owner}/{repo}#{digits}"))
}

/// A JSON number as the decimal text a JavaScript template literal would print for it.
fn number_text(number: &Number) -> Option<String> {
    if let Some(integer) = number.as_i64() {
        return Some(integer.to_string());
    }
    if let Some(integer) = number.as_u64() {
        return Some(integer.to_string());
    }
    let float = number.as_f64()?;
    if float.is_finite() && float.fract() == 0.0 && float.abs() < 9_007_199_254_740_992.0 {
        return Some(format!("{}", float as i64));
    }
    Some(float.to_string())
}

/// The GitHub adapter's key: from the source URL when it matches, else `#N` from the facts'
/// issue or pull-request number (falling back to `number`); `None` when neither exists.
fn github_key(url: Option<&str>, facts: &Map<String, Value>, pull_request: bool) -> Option<String> {
    if let Some(key) = url.and_then(github_url_key) {
        return Some(key);
    }
    let own = if pull_request {
        "githubPullRequestNumber"
    } else {
        "githubIssueNumber"
    };
    let number = match facts.get(own) {
        Some(value) if !value.is_null() => Some(value),
        _ => facts.get("number"),
    };
    match number {
        Some(Value::Number(number)) => number_text(number).map(|text| format!("#{text}")),
        _ => None,
    }
}

/// A non-empty JSON string, else `None`.
fn string_value(value: Option<&Value>) -> Option<String> {
    match value {
        Some(Value::String(text)) if !text.is_empty() => Some(text.clone()),
        _ => None,
    }
}

/// The strings of a label list, where an object entry contributes its string `name`; anything else
/// is ignored, and a non-array is empty.
fn string_list(value: Option<&Value>) -> Vec<String> {
    let Some(Value::Array(items)) = value else {
        return Vec::new();
    };
    items
        .iter()
        .filter_map(|entry| match entry {
            Value::String(text) => Some(text.clone()),
            Value::Object(map) => match map.get("name") {
                Some(Value::String(name)) => Some(name.clone()),
                _ => None,
            },
            _ => None,
        })
        .collect()
}

/// The primary source's row update for a patch of its provider-owned keys.
///
/// The facts come from the source's metadata with the patch applied. The stored metadata keeps every
/// existing key and takes the patch (a `None` removes); the facts are written as metadata keys
/// only where the patch and the stored metadata do not already name them.
fn source_write(
    source: &SourceRow,
    owned: &BTreeMap<String, Option<Value>>,
) -> Result<SourceWrite, String> {
    let stored = object(source.metadata.as_ref(), "source metadata")?;
    let mut metadata = apply(stored.clone(), owned);
    let url = source.url.clone().filter(|url| !url.is_empty());
    let key = github_key(
        url.as_deref(),
        &metadata,
        source.source_type == "pull-request",
    );
    let state = if metadata.get("merged") == Some(&Value::Bool(true)) {
        Some("merged".to_owned())
    } else {
        string_value(metadata.get("state"))
    };
    let labels = string_list(metadata.get("labels"));
    let author = string_value(metadata.get("author"));
    let overlays = [
        (
            "labels",
            Value::Array(labels.iter().cloned().map(Value::String).collect()),
        ),
        ("state", state.clone().map_or(Value::Null, Value::String)),
        ("author", author.clone().map_or(Value::Null, Value::String)),
        ("identifier", key.clone().map_or(Value::Null, Value::String)),
    ];
    for (name, value) in overlays {
        if !stored.contains_key(name) && !owned.contains_key(name) {
            metadata.insert(name.to_owned(), value);
        }
    }
    Ok(SourceWrite {
        source_id: source.id.clone(),
        key,
        url,
        state,
        labels,
        author,
        metadata,
    })
}

/// The writes a metadata patch makes to a card.
///
/// Without a primary source the patch is applied to the board metadata as is and is always
/// written. With one, the provider-owned keys of the patch are written to that source, and the
/// board-side keys are written to the board only where they differ from the card's current values.
pub(crate) fn sync_plan(
    board: Option<&Value>,
    sources: &[SourceRow],
    patch: &BTreeMap<String, Option<Value>>,
) -> Result<SyncPlan, String> {
    let primary = primary_source(sources);
    let current = object(board, "board metadata")?;
    let Some(source) = primary else {
        let changes = guard_pr_reconciliation(board, patch.clone());
        return Ok(SyncPlan {
            source: None,
            board: Some(apply(current, &changes)),
        });
    };
    if patch.is_empty() {
        return Ok(SyncPlan {
            source: None,
            board: None,
        });
    }
    let keys = provider_keys(Some(source))?;
    let (owned, rest): (
        BTreeMap<String, Option<Value>>,
        BTreeMap<String, Option<Value>>,
    ) = patch
        .iter()
        .map(|(key, value)| (key.clone(), value.clone()))
        .partition(|(key, _)| keys.contains(&key.as_str()));
    let source_write = if owned.is_empty() {
        None
    } else {
        Some(source_write(source, &owned)?)
    };
    let card: Map<String, Value> = current
        .iter()
        .filter(|(key, _)| !keys.contains(&key.as_str()))
        .map(|(key, value)| (key.clone(), value.clone()))
        .collect();
    let board_changes: BTreeMap<String, Option<Value>> = rest
        .into_iter()
        .filter(|(key, value)| match value {
            Some(value) => card.get(key) != Some(value),
            None => card.contains_key(key),
        })
        .collect();
    if board_changes.is_empty() {
        return Ok(SyncPlan {
            source: source_write,
            board: None,
        });
    }
    let board_changes = guard_pr_reconciliation(board, board_changes);
    Ok(SyncPlan {
        source: source_write,
        board: Some(apply(current, &board_changes)),
    })
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn github(external_id: &str, metadata: Option<Value>, role: Option<&str>) -> SourceRow {
        SourceRow {
            id: "source-1".into(),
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
    fn github_url_key_matches_the_adapter_pattern() {
        assert_eq!(
            github_url_key("https://github.com/acme/app/issues/12"),
            Some("acme/app#12".to_owned())
        );
        assert_eq!(
            github_url_key("http://ghe.test/acme/app/pull/7/files?x=1"),
            Some("acme/app#7".to_owned())
        );
        assert_eq!(github_url_key("https://github.com/acme/app/issues/"), None);
        assert_eq!(github_url_key("https://github.com/acme/app/tree/12"), None);
        assert_eq!(github_url_key("ftp://github.com/acme/app/issues/12"), None);
    }

    #[test]
    fn github_key_falls_back_to_the_number_for_the_source_type() {
        let facts = json!({"githubPullRequestNumber": 9, "githubIssueNumber": 3})
            .as_object()
            .cloned()
            .unwrap_or_default();
        assert_eq!(github_key(None, &facts, true), Some("#9".to_owned()));
        assert_eq!(github_key(None, &facts, false), Some("#3".to_owned()));
        let by_number = json!({"number": 4})
            .as_object()
            .cloned()
            .unwrap_or_default();
        assert_eq!(github_key(None, &by_number, true), Some("#4".to_owned()));
        let text = json!({"githubIssueNumber": "5"})
            .as_object()
            .cloned()
            .unwrap_or_default();
        assert_eq!(github_key(None, &text, false), None);
    }

    #[test]
    fn source_write_derives_facts_and_writes_overlays_for_missing_keys() -> Result<(), String> {
        let source = SourceRow {
            url: Some("https://github.com/acme/app/issues/12".into()),
            ..github("issue:acme:12", Some(json!({"draft": false})), None)
        };
        let write = source_write(&source, &patch(&[("merged", Some(Value::Bool(true)))]))?;
        assert_eq!(write.key.as_deref(), Some("acme/app#12"));
        assert_eq!(write.state.as_deref(), Some("merged"));
        assert!(write.labels.is_empty());
        assert_eq!(write.author, None);
        assert_eq!(
            write.metadata.get("identifier"),
            Some(&json!("acme/app#12"))
        );
        assert_eq!(write.metadata.get("state"), Some(&json!("merged")));
        assert_eq!(write.metadata.get("labels"), Some(&json!([])));
        assert_eq!(write.metadata.get("draft"), Some(&Value::Bool(false)));
        Ok(())
    }

    #[test]
    fn source_write_keeps_an_existing_labels_key_and_removes_a_removed_one() -> Result<(), String> {
        let source = github(
            "issue:acme:1",
            Some(json!({"labels": ["old"], "author": "me"})),
            None,
        );
        let write = source_write(&source, &patch(&[("author", None)]))?;
        assert_eq!(write.metadata.get("labels"), Some(&json!(["old"])));
        assert_eq!(write.metadata.get("author"), None);
        assert_eq!(write.author, None);
        Ok(())
    }

    #[test]
    fn labels_take_strings_and_named_objects_and_keep_empty_names() {
        let value = json!(["a", {"name": "b"}, {"name": 3}, 4, ""]);
        assert_eq!(
            string_list(Some(&value)),
            vec!["a".to_owned(), "b".to_owned(), "".to_owned()]
        );
    }

    #[test]
    fn factory_sync_always_writes_and_removes_undefined_keys() -> Result<(), String> {
        let board = json!({"a": 1, "b": 2});
        let plan = sync_plan(Some(&board), &[], &patch(&[("b", None)]))?;
        assert!(plan.source.is_none());
        let Some(map) = plan.board else {
            return Err("factory sync must write".into());
        };
        assert_eq!(Value::Object(map), json!({"a": 1}));
        assert!(
            sync_plan(Some(&board), &[], &BTreeMap::new())?
                .board
                .is_some()
        );
        Ok(())
    }

    #[test]
    fn provider_sync_writes_the_source_and_only_changed_board_keys() -> Result<(), String> {
        let board = json!({"note": "kept"});
        let sources = [github("issue:acme:1", None, None)];
        let unchanged = sync_plan(
            Some(&board),
            &sources,
            &patch(&[("note", Some(json!("kept")))]),
        )?;
        assert_eq!(unchanged.board, None);
        assert_eq!(unchanged.source, None);
        let changed = sync_plan(
            Some(&board),
            &sources,
            &patch(&[("note", Some(json!("new"))), ("draft", Some(json!(true)))]),
        )?;
        assert_eq!(
            changed.board.map(Value::Object),
            Some(json!({"note": "new"}))
        );
        let Some(source) = changed.source else {
            return Err("an owned key must write the source".into());
        };
        assert_eq!(source.metadata.get("draft"), Some(&json!(true)));
        Ok(())
    }

    #[test]
    fn provider_key_only_patch_leaves_the_board_untouched() -> Result<(), String> {
        let board = json!({"note": "kept"});
        let sources = [github("issue:acme:1", None, None)];
        let plan = sync_plan(
            Some(&board),
            &sources,
            &patch(&[("draft", Some(json!(true)))]),
        )?;
        assert!(plan.source.is_some());
        assert_eq!(plan.board, None);
        Ok(())
    }

    #[test]
    fn non_github_provider_keys_fail_closed() {
        let mut source = github("issue:acme:1", None, None);
        source.integration_id = "gitlab".into();
        let result = sync_plan(None, &[source], &patch(&[("draft", Some(json!(true)))]));
        assert!(result.is_err());
    }

    #[test]
    fn null_pull_request_marker_is_kept_while_the_pr_is_open() -> Result<(), String> {
        let board = json!({"factoryPullRequestReconciliation": "open", "n": 1});
        let plan = sync_plan(
            Some(&board),
            &[],
            &patch(&[(PULL_REQUEST_RECONCILIATION_KEY, Some(Value::Null))]),
        )?;
        assert_eq!(
            plan.board.map(Value::Object),
            Some(json!({"factoryPullRequestReconciliation": "open", "n": 1}))
        );
        Ok(())
    }

    #[test]
    fn null_pull_request_marker_is_written_once_the_pr_is_merged() -> Result<(), String> {
        let board = json!({"factoryPullRequestReconciliation": "merged", "n": 1});
        let plan = sync_plan(
            Some(&board),
            &[],
            &patch(&[(PULL_REQUEST_RECONCILIATION_KEY, Some(Value::Null))]),
        )?;
        assert_eq!(
            plan.board.map(Value::Object),
            Some(json!({"factoryPullRequestReconciliation": null, "n": 1}))
        );
        Ok(())
    }

    #[test]
    fn undefined_pull_request_marker_is_always_removed() -> Result<(), String> {
        let board = json!({"factoryPullRequestReconciliation": "open", "n": 1});
        let plan = sync_plan(
            Some(&board),
            &[],
            &patch(&[(PULL_REQUEST_RECONCILIATION_KEY, None)]),
        )?;
        assert_eq!(plan.board.map(Value::Object), Some(json!({"n": 1})));
        Ok(())
    }
}
