//! `boardEvent`, `itemChange`, `closedIssueFacts`, `linkedItemReference` and the
//! `upsertLinkedWorkItem` decision shape.

use serde_json::{Map, Value};

use super::fields::{
    Result, board_identifier, bounded, enum_value, exact_keys, fail, idempotency_key, object,
    optional_bool, put, put_opt, required_bool, with_type,
};
use super::js::utf16_len;
use super::metadata::sanitize_metadata;
use super::patterns::{is_identifier, starts_with_http_url};
use super::vocab::{
    CLOSE_REASONS, MAX_CHANGED_NAME_LENGTH, MAX_CHANGED_NAMES, STATUS_EVENTS, UPDATE_EVENTS,
    WORK_ITEM_SOURCES,
};

const BOARD_EVENT_KEYS: &[&str] = &[
    "type",
    "reason",
    "labels",
    "assignees",
    "pullRequest",
    "pullRequestTrusted",
    "actorTrusted",
    "closedIssue",
];

pub(super) fn board_event(value: &Value, label: &str) -> Result<Value> {
    let map = object(value, &format!("{label} event must be an object."))?;
    exact_keys(map, BOARD_EVENT_KEYS, &format!("{label} event"))?;
    let kind = enum_value(
        map.get("type"),
        STATUS_EVENTS,
        &format!("{label} event type"),
    )?;
    let reason = map
        .get("reason")
        .map(|r| enum_value(Some(r), CLOSE_REASONS, &format!("{label} event reason")))
        .transpose()?;
    let is_update = UPDATE_EVENTS.contains(&kind.as_str());
    if (map.contains_key("labels") || map.contains_key("assignees")) && !is_update {
        return fail(format!("{label} event only carries changes on an update."));
    }
    let labels = map
        .get("labels")
        .map(|v| item_change(v, &format!("{label} event labels")))
        .transpose()?;
    let assignees = map
        .get("assignees")
        .map(|v| item_change(v, &format!("{label} event assignees")))
        .transpose()?;
    let pr_trusted = optional_bool(
        map.get("pullRequestTrusted"),
        &format!("{label} event pullRequestTrusted must be a boolean."),
    )?;
    let actor_trusted = optional_bool(
        map.get("actorTrusted"),
        &format!("{label} event actorTrusted must be a boolean."),
    )?;
    let pull_request = event_pull_request(map.get("pullRequest"), label)?;
    let closed = map
        .get("closedIssue")
        .map(|c| closed_issue(c, label))
        .transpose()?;
    let mut out = with_type(&kind);
    put_opt(&mut out, "reason", reason);
    put_opt(&mut out, "labels", labels);
    put_opt(&mut out, "assignees", assignees);
    put_opt(&mut out, "pullRequest", pull_request);
    put_opt(&mut out, "pullRequestTrusted", pr_trusted);
    put_opt(&mut out, "actorTrusted", actor_trusted);
    put_opt(&mut out, "closedIssue", closed);
    Ok(Value::Object(out))
}

fn event_pull_request(value: Option<&Value>, label: &str) -> Result<Option<String>> {
    match value {
        None => Ok(None),
        Some(Value::String(s)) if !s.is_empty() => Ok(Some(s.clone())),
        Some(_) => fail(format!(
            "{label} event pullRequest must be a non-empty string."
        )),
    }
}

fn item_change(value: &Value, label: &str) -> Result<Value> {
    let map = object(value, &format!("{label} must be an object."))?;
    exact_keys(map, &["added", "removed"], label)?;
    let added = change_names(map.get("added"), label, "added")?;
    let removed = change_names(map.get("removed"), label, "removed")?;
    let mut out = Map::new();
    put(&mut out, "added", added);
    put(&mut out, "removed", removed);
    Ok(Value::Object(out))
}

fn change_names(list: Option<&Value>, label: &str, side: &str) -> Result<Vec<Value>> {
    let too_many = format!("{label} {side} must be a list of at most {MAX_CHANGED_NAMES} names.");
    let Some(Value::Array(items)) = list else {
        return fail(too_many);
    };
    if items.len() > MAX_CHANGED_NAMES {
        return fail(too_many);
    }
    items
        .iter()
        .map(|name| {
            bounded(
                Some(name),
                &format!("{label} {side}"),
                MAX_CHANGED_NAME_LENGTH,
                None,
            )
            .map(Value::from)
        })
        .collect()
}

fn closed_issue(value: &Value, label: &str) -> Result<Value> {
    let map = object(
        value,
        &format!("{label} event closedIssue must be an object."),
    )?;
    exact_keys(
        map,
        &["phase", "hasPullRequest"],
        &format!("{label} event closedIssue"),
    )?;
    let phase = match map.get("phase") {
        Some(Value::Null) => Value::Null,
        Some(Value::String(s)) if utf16_len(s) <= 128 && is_identifier(s) => {
            Value::from(s.as_str())
        }
        _ => return fail(format!("{label} event closedIssue.phase is invalid.")),
    };
    let has_pr = required_bool(
        map.get("hasPullRequest"),
        &format!("{label} event closedIssue.hasPullRequest must be a boolean."),
    )?;
    let mut out = Map::new();
    put(&mut out, "phase", phase);
    put(&mut out, "hasPullRequest", has_pr);
    Ok(Value::Object(out))
}

fn linked_item_reference(value: Option<&Value>, field: &str) -> Result<Option<Value>> {
    let Some(value) = value else {
        return Ok(None);
    };
    let map = object(
        value,
        &format!("Factory linked work item {field} must be an object."),
    )?;
    exact_keys(
        map,
        &["workItemId"],
        &format!("Factory linked work item {field}"),
    )?;
    let id = bounded(
        map.get("workItemId"),
        &format!("Factory linked work item {field}.workItemId"),
        128,
        None,
    )?;
    let mut out = Map::new();
    put(&mut out, "workItemId", id);
    Ok(Some(Value::Object(out)))
}

const UPSERT_LINKED_KEYS: &[&str] = &[
    "type",
    "idempotencyKey",
    "board",
    "source",
    "sourceKey",
    "claimKey",
    "title",
    "description",
    "url",
    "stage",
    "skipRules",
    "attachTo",
    "closesIssue",
    "metadata",
];

pub(super) fn upsert_linked_work_item(map: &Map<String, Value>) -> Result<Value> {
    exact_keys(map, UPSERT_LINKED_KEYS, "Factory linked work item decision")?;
    let skip_rules = optional_bool(
        map.get("skipRules"),
        "Factory linked work item skipRules must be a boolean.",
    )?;
    let url = match map.get("url") {
        Some(Value::Null) => Value::Null,
        Some(Value::String(u)) if utf16_len(u) <= 2048 && starts_with_http_url(u) => {
            Value::from(u.as_str())
        }
        _ => return fail("Factory linked work item URL is invalid."),
    };
    let metadata = sanitize_metadata(map.get("metadata"))?;
    let attach_to = linked_item_reference(map.get("attachTo"), "attachTo")?;
    let closes_issue = linked_item_reference(map.get("closesIssue"), "closesIssue")?;
    let mut out = with_type("upsertLinkedWorkItem");
    put_linked_identity(&mut out, map)?;
    put(&mut out, "url", url);
    put(
        &mut out,
        "stage",
        board_identifier(map.get("stage"), "Factory linked work item stage")?,
    );
    if skip_rules == Some(true) {
        put(&mut out, "skipRules", true);
    }
    put_opt(&mut out, "attachTo", attach_to);
    put_opt(&mut out, "closesIssue", closes_issue);
    put_opt(&mut out, "metadata", metadata);
    Ok(Value::Object(out))
}

/// The idempotency key, board, source, source key, title and optional description.
fn put_linked_identity(out: &mut Map<String, Value>, map: &Map<String, Value>) -> Result<()> {
    put(out, "idempotencyKey", idempotency_key(map)?);
    put(
        out,
        "board",
        board_identifier(map.get("board"), "Factory linked work item board")?,
    );
    put(
        out,
        "source",
        enum_value(
            map.get("source"),
            WORK_ITEM_SOURCES,
            "Factory linked work item source",
        )?,
    );
    put(
        out,
        "sourceKey",
        bounded(
            map.get("sourceKey"),
            "Factory linked work item sourceKey",
            256,
            None,
        )?,
    );
    put(
        out,
        "title",
        bounded(
            map.get("title"),
            "Factory linked work item title",
            512,
            None,
        )?,
    );
    if let Some(description) = map.get("description") {
        put(
            out,
            "description",
            bounded(
                Some(description),
                "Factory linked work item description",
                8000,
                None,
            )?,
        );
    }
    Ok(())
}
