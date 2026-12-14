use std::collections::HashSet;

use chrono::{DateTime, SecondsFormat, Utc};
use serde_json::{Value, json};
use sqlx::PgPool;

const DECISIONS: &str = "SELECT d.id::text, d.idempotency_key, d.decision, COALESCE(r.status,d.status) AS status, d.created_at \
    FROM factory_deferred_decisions d LEFT JOIN factory_gitlab_authoring_retries r ON r.decision_id=d.id \
      AND r.org_id=d.org_id AND r.factory_project_id=d.factory_project_id AND r.evaluation_id=d.evaluation_id \
      AND r.work_item_id=d.work_item_id AND r.idempotency_key=d.idempotency_key AND r.decision=d.decision \
    WHERE d.org_id = $1 AND d.factory_project_id = $2 AND d.work_item_id = $3 \
    ORDER BY d.created_at DESC, d.id DESC LIMIT 201";
const FOLDABLE: [&str; 4] = ["pending", "retry", "leased", "superseded"];
const MANAGED_LABELS: [&str; 2] = ["status: needs approval", "status: auto-triaged"];

#[derive(Clone)]
struct Record {
    id: String,
    idempotency_key: String,
    decision: Value,
    status: String,
    created_at: DateTime<Utc>,
}

#[derive(Clone)]
pub(super) struct ReplayEvent {
    pub(super) decision_id: String,
    pub(super) at: String,
    pub(super) event: Value,
    pub(super) fallback: Option<String>,
    pub(super) outcome: ReplayOutcome,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ReplayOutcome {
    Plan,
    Unknown,
    NetsOut,
}

fn event(decision: &Value) -> Option<&Value> {
    decision.get("event").filter(|value| value.is_object())
}

fn update(value: &Value) -> bool {
    matches!(
        value.get("type").and_then(Value::as_str),
        Some("work_item.updated" | "pull_request.updated")
    )
}

fn folds_with(left: &Value, right: &Value) -> bool {
    left.get("type").and_then(Value::as_str) == Some("routeEvent")
        && event(left).zip(event(right)).is_some_and(|(a, b)| {
            a.get("type") == b.get("type") && a.get("pullRequest") == b.get("pullRequest")
        })
        && (left.get("fromCardSession").and_then(Value::as_bool) == Some(true))
            == (right.get("fromCardSession").and_then(Value::as_bool) == Some(true))
}

fn update_group(records: &[Record], decision: &Value) -> Vec<usize> {
    let mut indices: Vec<_> = records
        .iter()
        .enumerate()
        .filter(|(_, record)| folds_with(&record.decision, decision))
        .map(|(index, _)| index)
        .collect();
    indices.sort_by(|a, b| {
        records[*a]
            .created_at
            .timestamp_millis()
            .cmp(&records[*b].created_at.timestamp_millis())
            .then_with(|| records[*a].id.cmp(&records[*b].id))
    });
    indices
}

fn superseded(group: &[usize], records: &[Record], index: usize) -> bool {
    group
        .iter()
        .position(|member| *member == index)
        .is_some_and(|position| {
            group[position + 1..]
                .iter()
                .any(|member| !matches!(records[*member].status.as_str(), "failed" | "dismissed"))
        })
}

fn combine_updates(events: &[&Value]) -> Option<Value> {
    let first = *events.first()?;
    if !update(first) {
        return None;
    }
    let labels = combine_change(events, "labels");
    let assignees = combine_change(events, "assignees");
    if labels.as_ref().is_none_or(|value| !changed(value))
        && assignees.as_ref().is_none_or(|value| !changed(value))
    {
        return None;
    }
    let mut combined = json!({"type": first.get("type")?});
    if let Some(labels) = labels.filter(changed) {
        combined["labels"] = labels;
    }
    if let Some(assignees) = assignees.filter(changed) {
        combined["assignees"] = assignees;
    }
    if let Some(pull_request) = first.get("pullRequest") {
        combined["pullRequest"] = pull_request.clone();
    }
    trust_field(events, &mut combined, "actorTrusted");
    trust_field(events, &mut combined, "pullRequestTrusted");
    Some(combined)
}

fn trust_field(events: &[&Value], output: &mut Value, key: &str) {
    if events.iter().all(|event| event.get(key).is_some()) {
        output[key] = Value::Bool(
            events
                .iter()
                .all(|event| event.get(key).and_then(Value::as_bool) == Some(true)),
        );
    }
}

fn changed(change: &Value) -> bool {
    ["added", "removed"].iter().any(|key| {
        change
            .get(key)
            .and_then(Value::as_array)
            .is_some_and(|values| !values.is_empty())
    })
}

fn combine_change(events: &[&Value], field: &str) -> Option<Value> {
    let entries: Vec<(String, String, bool)> = events
        .iter()
        .filter_map(|event| event.get(field))
        .flat_map(|change| {
            [("removed", false), ("added", true)]
                .into_iter()
                .flat_map(move |(side, added)| {
                    change
                        .get(side)
                        .and_then(Value::as_array)
                        .into_iter()
                        .flatten()
                        .filter_map(move |name| {
                            name.as_str()
                                .map(|name| (name.to_owned(), name.to_lowercase(), added))
                        })
                })
        })
        .filter(|(name, _, _)| {
            field != "labels" || !MANAGED_LABELS.contains(&name.to_lowercase().as_str())
        })
        .collect();
    let net = entries.into_iter().fold(
        Vec::<(String, String, bool)>::new(),
        |mut net, (name, key, added)| {
            match net.iter().position(|entry| entry.1 == key) {
                Some(index) if net[index].2 != added => {
                    net.remove(index);
                }
                Some(index) => net[index].0 = name,
                None => net.push((name, key, added)),
            }
            net
        },
    );
    let added: Vec<_> = net
        .iter()
        .filter(|entry| entry.2)
        .map(|entry| Value::String(entry.0.clone()))
        .collect();
    let removed: Vec<_> = net
        .iter()
        .filter(|entry| !entry.2)
        .map(|entry| Value::String(entry.0.clone()))
        .collect();
    events
        .iter()
        .any(|event| event.get(field).is_some())
        .then(|| json!({"added": added, "removed": removed}))
}

pub(super) async fn events(
    pool: &PgPool,
    org: &str,
    project: &str,
    card: &str,
) -> Result<Vec<ReplayEvent>, sqlx::Error> {
    let fetched = sqlx::query_as::<_, (String, String, Value, String, DateTime<Utc>)>(DECISIONS)
        .bind(org)
        .bind(project)
        .bind(card)
        .fetch_all(pool)
        .await?;
    let truncated = fetched.len() > 200;
    let records: Vec<_> = fetched
        .into_iter()
        .take(200)
        .map(
            |(id, idempotency_key, decision, status, created_at)| Record {
                id,
                idempotency_key,
                decision,
                status,
                created_at,
            },
        )
        .collect();
    let identities: Vec<_> = records
        .iter()
        .filter(|record| record.decision.get("type").and_then(Value::as_str) == Some("routeEvent"))
        .map(|record| format!("event-route:{}", record.idempotency_key))
        .collect();
    let committed: HashSet<String> = if identities.is_empty() {
        HashSet::new()
    } else {
        sqlx::query_scalar("SELECT identity FROM factory_rule_ingress WHERE org_id = $1 AND factory_project_id = $2 AND identity = ANY($3::text[])")
            .bind(org)
            .bind(project)
            .bind(&identities)
            .fetch_all(pool)
            .await?
            .into_iter()
            .collect()
    };
    let mut shown: Vec<usize> = records
        .iter()
        .enumerate()
        .filter_map(|(index, record)| {
            let decision = &record.decision;
            let kind = decision.get("type").and_then(Value::as_str);
            if kind == Some("transition") && event(decision).is_some() {
                return Some(index);
            }
            if kind != Some("routeEvent") {
                return None;
            }
            let value = event(decision)?;
            if !update(value) {
                return Some(index);
            }
            if record.status == "superseded" {
                return None;
            }
            let group = update_group(&records, decision);
            if FOLDABLE.contains(&record.status.as_str()) && superseded(&group, &records, index) {
                return None;
            }
            Some(index)
        })
        .collect();
    shown.truncate(10);
    let rows = shown
        .into_iter()
        .map(|index| {
            let record = &records[index];
            let decision = &record.decision;
            let kind = decision.get("type").and_then(Value::as_str);
            let value = event(decision);
            let (replayed, fallback, outcome) = if kind == Some("transition") {
                (
                    value.cloned(),
                    decision
                        .get("stage")
                        .and_then(Value::as_str)
                        .map(str::to_owned),
                    ReplayOutcome::Plan,
                )
            } else if value.is_some_and(update) {
                fold_event(&records, index, value, truncated, &committed)
            } else {
                (value.cloned(), None, ReplayOutcome::Plan)
            };
            ReplayEvent {
                decision_id: record.id.clone(),
                at: record
                    .created_at
                    .to_rfc3339_opts(SecondsFormat::Millis, true),
                event: replayed.or_else(|| value.cloned()).unwrap_or(Value::Null),
                fallback,
                outcome,
            }
        })
        .collect();
    Ok(rows)
}

fn fold_event(
    records: &[Record],
    index: usize,
    own_event: Option<&Value>,
    truncated: bool,
    committed: &HashSet<String>,
) -> (Option<Value>, Option<String>, ReplayOutcome) {
    let group = update_group(records, &records[index].decision);
    if superseded(&group, records, index) {
        return (None, None, ReplayOutcome::NetsOut);
    }
    let Some(position) = group.iter().position(|member| *member == index) else {
        return (None, None, ReplayOutcome::Unknown);
    };
    let earlier = &group[..position];
    let last_succeeded = earlier
        .iter()
        .rposition(|member| records[*member].status == "succeeded");
    let mut since = &earlier[last_succeeded.map_or(0, |at| at + 1)..];
    if let Some(found) = since.iter().rposition(|member| {
        committed.contains(&format!("event-route:{}", records[*member].idempotency_key))
    }) {
        since = &since[found + 1..];
    }
    let mut folded: Vec<&Value> = since
        .iter()
        .filter(|member| FOLDABLE.contains(&records[**member].status.as_str()))
        .filter_map(|member| event(&records[*member].decision))
        .collect();
    if let Some(own_event) = own_event {
        folded.push(own_event);
    }
    if truncated && since.len() == earlier.len() {
        return (None, None, ReplayOutcome::Unknown);
    }
    match combine_updates(&folded) {
        Some(event) => (Some(event), None, ReplayOutcome::Plan),
        None => (None, None, ReplayOutcome::NetsOut),
    }
}
