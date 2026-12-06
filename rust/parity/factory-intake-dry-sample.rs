//! Sample outside arrivals and count recent placements without filing anything.

use std::cmp::Reverse;
use std::collections::{HashMap, HashSet};

use chrono::{DateTime, Utc};
use futures_util::TryStreamExt;
use serde_json::{Map, Value, json};
use sqlx::{PgPool, Row};

use super::factory_intake_order_compare::{ArrivalBoard, PhaseKind};
use super::factory_intake_sample::{
    SOURCED_SQL, SOURCED_WITH_LEGACY_SQL, SampleError, card_rule_facts, card_wire_for_facts,
    check_scope, legacy_card_wire, legacy_table_exists,
};

const SAMPLE_LIMIT: usize = 200;

pub(super) const RECENT_DECISIONS: &str = "SELECT id::text AS id, source_key, title, url, arrival, decided_at \
    FROM factory_intake_decisions WHERE org_id = $1 AND factory_project_id = $2 \
    AND outcome = 'not_routed' AND resolved_at IS NULL ORDER BY decided_at DESC, id DESC LIMIT 200";

pub(super) struct Item {
    pub(super) key: String,
    pub(super) id: String,
    pub(super) title: String,
    pub(super) url: Option<String>,
    pub(super) kind: &'static str,
    pub(super) facts: Map<String, Value>,
}

struct Candidate {
    item: Item,
    at: DateTime<Utc>,
    closes: Option<String>,
}

pub(super) async fn filed(
    pool: &PgPool,
    org: &str,
    project: &str,
    since: DateTime<Utc>,
) -> Result<HashMap<String, i64>, sqlx::Error> {
    let rows = sqlx::query_as(
        "SELECT route_id, count(*) FROM factory_intake_decisions \
         WHERE org_id = $1 AND factory_project_id = $2 AND outcome = 'placed' \
           AND decided_at >= $3 AND route_id IS NOT NULL AND route_id <> '' GROUP BY route_id",
    )
    .bind(org)
    .bind(project)
    .bind(since)
    .fetch_all(pool)
    .await?;
    Ok(rows.into_iter().collect())
}

pub(super) async fn sample(
    pool: &PgPool,
    org: &str,
    project: &str,
    boards: &[ArrivalBoard],
    keeps_review: bool,
) -> Result<Vec<Item>, SampleError> {
    check_scope(pool, org, project).await?;
    let (mut cards, decisions) =
        tokio::try_join!(cards(pool, org, project), decisions(pool, org, project))?;
    // Stable ordering is observable when a card and decision have the same JS timestamp.
    cards.extend(decisions);
    cards.sort_by_key(|candidate| Reverse(candidate.at.timestamp_millis()));
    let mut seen = HashSet::with_capacity(cards.len());
    cards.retain(|candidate| seen.insert(candidate.item.key.clone()));
    cards.truncate(SAMPLE_LIMIT);
    let ids: HashSet<&str> = cards
        .iter()
        .filter_map(|item| item.closes.as_deref())
        .collect();
    let closed = closed_issues(
        pool,
        org,
        project,
        ids.into_iter().collect(),
        boards,
        keeps_review,
    )
    .await?;
    Ok(cards
        .into_iter()
        .map(
            |Candidate {
                 mut item, closes, ..
             }| {
                if let Some(id) = closes {
                    apply_closed_issue(&mut item.facts, closed.get(&id));
                }
                item
            },
        )
        .collect())
}

async fn cards(pool: &PgPool, org: &str, project: &str) -> Result<Vec<Candidate>, SampleError> {
    let sql = if legacy_table_exists(pool).await? {
        SOURCED_WITH_LEGACY_SQL
    } else {
        SOURCED_SQL
    };
    let mut rows = sqlx::query(sql).bind(org).bind(project).fetch(pool);
    let mut seen = HashSet::with_capacity(SAMPLE_LIMIT);
    let mut cards = Vec::new();
    // The first 200 distinct sourced cards suffice, in the order listShared exposes.
    while cards.len() < SAMPLE_LIMIT {
        let Some(row) = rows.try_next().await? else {
            break;
        };
        let board: Value = row.try_get("board")?;
        let is_legacy: bool = row.try_get("legacy")?;
        let card = if is_legacy {
            legacy_card_wire(&board)?
        } else {
            let work: Value = row.try_get("work")?;
            let sources: Value = row.try_get("sources")?;
            card_wire_for_facts(&board, &work, sources.as_array().ok_or(SampleError::Shape)?)?
        };
        let external = &card["externalSource"];
        let key = text(external, "externalId")?;
        if !seen.insert(key.to_owned()) {
            continue;
        }
        cards.push(Candidate {
            item: Item {
                key: key.to_owned(),
                id: text(&card, "id")?.to_owned(),
                title: text(&card, "title")?.to_owned(),
                url: external["url"].as_str().map(str::to_owned),
                kind: "card",
                facts: card_rule_facts(&card)?,
            },
            at: row.try_get("created_at")?,
            closes: None,
        });
    }
    Ok(cards)
}

async fn decisions(pool: &PgPool, org: &str, project: &str) -> Result<Vec<Candidate>, SampleError> {
    let rows = sqlx::query(RECENT_DECISIONS)
        .bind(org)
        .bind(project)
        .fetch_all(pool)
        .await?;
    let mut decisions = Vec::with_capacity(rows.len());
    for row in rows {
        let key: Option<String> = row.try_get("source_key")?;
        let arrival: Option<Value> = row.try_get("arrival")?;
        let (Some(key), Some(arrival)) = (
            key.filter(|key| !key.is_empty()),
            arrival.filter(|v| !v.is_null()),
        ) else {
            continue;
        };
        let facts = arrival_facts(&arrival)?;
        decisions.push(Candidate {
            item: Item {
                key,
                id: row.try_get("id")?,
                title: row.try_get("title")?,
                url: row.try_get("url")?,
                kind: "not_routed",
                facts,
            },
            at: row.try_get("decided_at")?,
            closes: closed_issue_id(&arrival).map(str::to_owned),
        });
    }
    Ok(decisions)
}

fn arrival_facts(arrival: &Value) -> Result<Map<String, Value>, SampleError> {
    let (integration, source_type) = provider(text(arrival, "source")?);
    let mut external =
        json!({"integrationId":integration,"type":source_type,"externalId":arrival["sourceKey"]});
    if let Some(url) = arrival["url"].as_str().filter(|url| !url.is_empty()) {
        external["url"] = json!(url);
    }
    card_rule_facts(&json!({
        "title":text(arrival, "title")?,
        "metadata":arrival["metadata"],
        "externalSource":external,
    }))
}

fn closed_issue_id(arrival: &Value) -> Option<&str> {
    arrival["closesIssue"]["workItemId"].as_str()
}

pub(super) async fn decision_facts(
    pool: &PgPool,
    org: &str,
    project: &str,
    arrival: &Value,
    boards: &[ArrivalBoard],
    keeps_review: bool,
) -> Result<Map<String, Value>, SampleError> {
    let mut facts = arrival_facts(arrival)?;
    if let Some(id) = closed_issue_id(arrival) {
        let closed = closed_issues(pool, org, project, vec![id], boards, keeps_review).await?;
        apply_closed_issue(&mut facts, closed.get(id));
    }
    Ok(facts)
}

fn apply_closed_issue(facts: &mut Map<String, Value>, issue: Option<&OpenIssue>) {
    facts.insert(
        "pullRequest.closesIssue".into(),
        Value::Bool(issue.is_some()),
    );
    if let Some(issue) = issue {
        facts.insert("item.hasIssue".into(), Value::Bool(true));
        if let Some(phase) = &issue.phase {
            facts.insert("closedIssue.phase".into(), Value::String(phase.clone()));
        }
        facts.insert(
            "closedIssue.hasPullRequest".into(),
            Value::Bool(issue.has_pull_request),
        );
    }
}

struct OpenIssue {
    phase: Option<String>,
    has_pull_request: bool,
}

async fn closed_issues(
    pool: &PgPool,
    org: &str,
    project: &str,
    ids: Vec<&str>,
    boards: &[ArrivalBoard],
    keeps_review: bool,
) -> Result<HashMap<String, OpenIssue>, SampleError> {
    if ids.is_empty() {
        return Ok(HashMap::new());
    }
    let mut rows = sqlx::query(
        "SELECT requested.id, b.board, b.stages, \
            (SELECT s.source_type FROM factory_work_item_sources s WHERE s.work_item_id = b.work_item_id \
             ORDER BY (s.role = 'attached'), s.created_at, s.id LIMIT 1) AS primary_source_type, \
            EXISTS (SELECT 1 FROM factory_work_item_sources s WHERE s.work_item_id = b.work_item_id \
                    AND s.source_type = 'pull-request') AS has_pull_request \
         FROM unnest($3::text[]) requested(id) JOIN factory_board_items b ON b.id = requested.id::uuid \
         WHERE b.org_id = $1 AND b.factory_project_id = $2",
    )
    .bind(org)
    .bind(project)
    .bind(ids)
    .fetch(pool);
    let mut issues = HashMap::new();
    while let Some(row) = rows.try_next().await? {
        let mut phase = match row
            .try_get::<sqlx::types::Json<Vec<String>>, _>("stages")?
            .0
            .as_slice()
        {
            [phase] => Some(phase.clone()),
            _ => None,
        };
        let stored: Option<String> = row.try_get("board")?;
        let source: Option<String> = row.try_get("primary_source_type")?;
        let aliases_review = (stored.as_deref() == Some("review") && !keeps_review)
            || (stored.is_none() && source.as_deref() == Some("pull-request"));
        let board = if aliases_review {
            if phase.as_deref() == Some("review") {
                phase = Some("pr-review".into());
            }
            "work"
        } else {
            stored.as_deref().unwrap_or("work")
        };
        let terminal = phase.as_deref().is_some_and(|phase| {
            boards.iter().find(|entry| entry.id == board).map_or_else(
                || matches!(board, "work" | "review") && matches!(phase, "done" | "canceled"),
                |entry| entry.phase_kinds.get(phase) == Some(&PhaseKind::Terminal),
            )
        });
        if !terminal {
            issues.insert(
                row.try_get("id")?,
                OpenIssue {
                    phase,
                    has_pull_request: row.try_get("has_pull_request")?,
                },
            );
        }
    }
    Ok(issues)
}

fn text<'a>(object: &'a Value, field: &str) -> Result<&'a str, SampleError> {
    object[field].as_str().ok_or(SampleError::Shape)
}

fn provider(source: &str) -> (&'static str, &'static str) {
    match source {
        "github-pr" => ("github", "pull-request"),
        "github-issue" => ("github", "issue"),
        "gitlab-pr" => ("gitlab", "pull-request"),
        "gitlab-issue" => ("gitlab", "issue"),
        "linear-issue" => ("linear", "issue"),
        "jira-issue" => ("jira", "issue"),
        "incidentio-follow-up" => ("incidentio", "issue"),
        "github-dependabot-alert" => ("github", "dependabot-alert"),
        "vanta-vulnerability" => ("vanta", "vulnerability"),
        "detail-finding" => ("detail", "finding"),
        _ => ("factory", "manual"),
    }
}
