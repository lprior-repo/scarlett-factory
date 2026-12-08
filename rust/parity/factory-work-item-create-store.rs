//! Persist a Work card, then commit its governed Intake entry.

use chrono::{SecondsFormat, SubsecRound as _, Utc};
use mastra_pg::factory_work_item_rows::{BoardItemRow, WorkItemRow, insert_board_item, insert_work_item};
use serde_json::{Map, Value, json};
use sqlx::{PgPool, types::Json};
use thiserror::Error;

use super::factory_metrics_storage::SplitWindow;
use super::factory_work_item_create_source::{IDENTITY_CONSTRAINT, Issue};
use super::factory_work_item_parent::{self, Relation};
use super::factory_work_item_split_migration::copy_legacy_card_on;
use super::factory_work_item_wire::{CardWireError, card_wire};

#[derive(Debug, Error)]
pub(super) enum Error {
    #[error(transparent)]
    Database(#[from] sqlx::Error),
    #[error(transparent)]
    Projection(#[from] CardWireError),
}

pub(super) enum Placement {
    Written(Filing),
    InvalidParent(&'static str),
    OutsideContract,
}

pub(super) enum Filing {
    New(String),
    Reused { item: Value, fields: Vec<String> },
}

/// How a Work card reaches the writer. `Manual` is the HTTP filing contract. `Rule` is the
/// factory rule dispatcher's materialization of a validated shipped decision; request input
/// can never select it.
#[derive(Clone, Copy)]
pub(super) enum Intent<'a> {
    Manual,
    Rule(&'a RuleMaterialization),
}

/// Board, entry stage and materialization key of one validated rule decision.
pub(super) struct RuleMaterialization {
    board: String,
    stage: String,
    materialization_key: String,
}

impl RuleMaterialization {
    /// Callers pass only values from a decision the rule commit has authenticated.
    pub(super) fn new(board: String, stage: String, materialization_key: String) -> Self {
        Self {
            board,
            stage,
            materialization_key,
        }
    }
}

const RULE_ACTOR: &str = "factory-rule-dispatcher";

pub(super) async fn file_work_card(
    pool: &PgPool,
    window: &SplitWindow,
    org: &str,
    user: &str,
    project: &str,
    intent: Intent<'_>,
    input: Map<String, Value>,
) -> Result<Placement, Error> {
    match file_once(pool, window, org, user, project, intent, &mut input.clone()).await {
        Err(Error::Database(ref error))
            if error.as_database_error().and_then(|db| db.constraint())
                == Some(IDENTITY_CONSTRAINT) =>
        {
            // The original retries the whole upsert when another request inserts its source first.
            // Each attempt consumes its own clone, so the retry sees the untouched input.
            file_once(pool, window, org, user, project, intent, &mut input.clone()).await
        }
        result => result,
    }
}

async fn file_once(
    pool: &PgPool,
    window: &SplitWindow,
    org: &str,
    user: &str,
    project: &str,
    intent: Intent<'_>,
    input: &mut Map<String, Value>,
) -> Result<Placement, Error> {
    let rule = match intent {
        Intent::Manual => None,
        Intent::Rule(rule) => Some(rule),
    };
    let user = if rule.is_some() { RULE_ACTOR } else { user };
    let issue = input.get("externalSource").and_then(Issue::parse);
    // Joined origin metadata wins even when the origin's value is null. Only source-less
    // cards allocate a number.
    let numbered = if issue.is_none() && rule.is_none() {
        let (id, highest): (String, f64) = sqlx::query_as(
        "SELECT gen_random_uuid()::text, COALESCE(max(CASE WHEN jsonb_typeof(n.value) = 'number' \
             THEN (n.value #>> '{}')::double precision END), 0) \
         FROM factory_board_items b \
         LEFT JOIN LATERAL (SELECT metadata FROM factory_work_item_sources \
             WHERE work_item_id = b.work_item_id \
             ORDER BY role IS NOT DISTINCT FROM 'attached', created_at, id LIMIT 1) s ON true \
         CROSS JOIN LATERAL (SELECT COALESCE(s.metadata::jsonb->'cardNumber', \
             b.metadata::jsonb->'cardNumber') AS value) n \
         WHERE b.org_id = $1 AND b.factory_project_id = $2",
    )
    .bind(org)
    .bind(project)
    .fetch_one(pool)
        .await?;
        let number = highest.max(0.0) + 1.0;
        let number = if number.fract() == 0.0 && number <= 9_007_199_254_740_991.0 {
            json!(number as u64)
        } else {
            json!(number)
        };
        Some((id, number))
    } else {
        None
    };
    let parent = input.get("parentWorkItemId").and_then(Value::as_str);
    let (_guard, mut tx) = if parent.is_some() {
        let (guard, tx) = factory_work_item_parent::begin(pool, org, project).await?;
        (Some(guard), tx)
    } else {
        (None, pool.begin().await?)
    };
    if let Some(issue) = &issue
        && let Some(placement) =
            issue.reuse(&mut tx, org, project, input, rule.is_some()).await?
    {
        if matches!(placement, Placement::Written(_)) {
            tx.commit().await?;
        }
        return Ok(placement);
    }
    let (id, number) = if let Some((id, number)) = numbered {
        (id, Some(number))
    } else {
        (
            sqlx::query_scalar("SELECT gen_random_uuid()::text")
                .fetch_one(&mut *tx)
                .await?,
            None,
        )
    };
    if let Some(parent) = parent {
        match factory_work_item_parent::validate(&mut tx, org, project, &id, parent).await? {
            Relation::Valid => {}
            Relation::Legacy => {
                // The shipped parent lookup copies lazily in the caller transaction
                // (base.js:1020-1025; cards.js:143-164; split-migration.js:263-291).
                copy_legacy_card_on(&mut tx, window, org, parent).await?;
                match factory_work_item_parent::validate(&mut tx, org, project, &id, parent).await?
                {
                    Relation::Valid => {}
                    Relation::Legacy => {
                        return Ok(Placement::InvalidParent(
                            "Related work item not found in this project.",
                        ));
                    }
                    Relation::Invalid(message) => return Ok(Placement::InvalidParent(message)),
                }
            }
            Relation::Invalid(message) => return Ok(Placement::InvalidParent(message)),
        }
    }
    let now = Utc::now().trunc_subsecs(3);
    let work_id = insert_work_item(
        &mut tx,
        &WorkItemRow {
            org_id: org,
            factory_project_id: project,
            title: input.get("title").and_then(Value::as_str),
            description: input.get("description").and_then(Value::as_str),
            created_at: now,
            updated_at: now,
        },
    )
    .await?;
    if let Some(issue) = &issue {
        let metadata = input.get("metadata").and_then(Value::as_object);
        issue
            .insert(&mut tx, org, project, &work_id, metadata, now)
            .await?;
    }
    let metadata = input.shift_remove("metadata");
    let mut sessions = take_object(input.shift_remove("sessions"));
    for session in sessions.values_mut() {
        session["startedBy"] = json!(user);
    }
    let board_metadata = if let Some(number) = number {
        let mut metadata = take_object(metadata);
        metadata.shift_remove("__proto__");
        metadata.insert("cardNumber".into(), number);
        Some(metadata)
    } else {
        metadata.and_then(|value| match value {
            Value::Object(mut fields) => {
                fields.retain(|key, _| key != "__proto__");
                if let Some(issue) = input.get("externalSource").and_then(Issue::parse) {
                    issue.split_board(&mut fields);
                }
                Some(fields)
            }
            _ => None,
        })
    };
    let board_metadata = match rule {
        Some(rule) => {
            let mut fields = board_metadata.unwrap_or_default();
            fields.insert(
                "factoryRuleMaterializationKey".into(),
                json!(rule.materialization_key),
            );
            Some(fields)
        }
        None => board_metadata,
    };
    let stage = rule.map_or("intake", |rule| rule.stage.as_str());
    insert_board_item(
        &mut tx,
        &BoardItemRow {
            id: &id,
            org_id: org,
            factory_project_id: project,
            work_item_id: &work_id,
            board: rule.map_or("work", |rule| rule.board.as_str()),
            parent_board_item_id: input.get("parentWorkItemId").and_then(Value::as_str),
            stages: json!([stage]),
            stage_history: json!([{"stage": stage, "enteredAt": now.to_rfc3339_opts(SecondsFormat::Millis, true), "by": user}]),
            sessions,
            metadata: board_metadata,
            revision: 1,
            created_by: user,
            created_at: now,
            updated_at: now,
        },
    )
    .await?;
    tx.commit().await?;
    Ok(Placement::Written(Filing::New(id)))
}

fn take_object(value: Option<Value>) -> Map<String, Value> {
    match value {
        Some(Value::Object(map)) => map,
        _ => Map::new(),
    }
}

/// Entry to the already-selected resting phase records a receipt and evaluation
/// without moving the card or creating any dispatchable decisions.
pub(super) async fn enter_work_intake(
    pool: &PgPool,
    org: &str,
    project: &str,
    id: &str,
) -> Result<Option<Value>, Error> {
    let rows: Option<(Value, Value, Json<Vec<Value>>)> = sqlx::query_as(
        "WITH card AS (\
             SELECT b.id, b.revision, to_jsonb(b) AS board, to_jsonb(w) AS work, \
                 COALESCE((SELECT jsonb_agg(to_jsonb(s) ORDER BY s.created_at,s.id) \
                     FROM factory_work_item_sources s WHERE s.org_id=b.org_id \
                         AND s.factory_project_id=b.factory_project_id \
                         AND s.work_item_id=b.work_item_id), '[]'::jsonb) AS sources \
             FROM factory_board_items b JOIN factory_work_items w ON w.id::text = b.work_item_id \
                 AND w.org_id = b.org_id AND w.factory_project_id = b.factory_project_id \
             WHERE b.org_id = $1 AND b.factory_project_id = $2 AND b.id = $4::uuid \
                 AND b.board = 'work' AND b.stages::jsonb = '[\"intake\"]'::jsonb \
             FOR UPDATE OF b\
         ), ingress AS (\
             INSERT INTO factory_rule_ingress (id, org_id, factory_project_id, identity, result, created_at) \
             SELECT gen_random_uuid(), $1, $2, $3, jsonb_build_object(\
                 'status', 'accepted', 'transitionId', gen_random_uuid()::text, \
                 'itemId', id::text, 'revision', revision, 'stage', 'intake', 'decisions', '[]'::jsonb), \
                 date_trunc('milliseconds', statement_timestamp()) FROM card RETURNING id, created_at\
         ), evaluated AS (\
             INSERT INTO factory_rule_evaluations (id, ingress_id, created_at) \
             SELECT gen_random_uuid(), id::text, created_at FROM ingress\
         ) SELECT board, work, sources FROM card",
    )
    .bind(org)
    .bind(project)
    .bind(format!("work-item:{id}:initial-entry"))
    .bind(id)
    .fetch_optional(pool)
    .await?;
    rows.map(|(board, work, Json(sources))| card_wire(&board, &work, &sources))
        .transpose()
        .map_err(Error::from)
}
