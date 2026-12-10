#![allow(
    dead_code,
    reason = "no native caller until dry-run transitions are wired"
)]

//! Legacy `work_items` commit: the transactional half of `commitTransition` (base.js:1651-1824).
//! A stale revision writes nothing; a rejection or missing card writes only the receipt.

use chrono::{DateTime, Duration, SecondsFormat, Utc};
use serde::{Deserialize, Deserializer};
use serde_json::{Value, json};
use sqlx::{PgConnection, PgPool, types::Json};

use super::factory_work_item_split_migration::legacy_read_wire;

const REVISION_CONFLICT_REASON: &str = "The work item changed before this transition committed.";
const NOT_FOUND_REASON: &str = "Work item not found.";
const UNIQUE_VIOLATION: &str = "23505";
const RECEIPT: &str = "SELECT result FROM factory_rule_ingress
    WHERE org_id = $1 AND factory_project_id = $2 AND identity = $3";
const CARD: &str = "SELECT to_jsonb(w) FROM work_items w
    WHERE w.org_id = $1 AND w.factory_project_id = $2 AND w.id = $3::uuid";
const LOCK: &str = "SELECT to_jsonb(w), w.board, w.stages, w.stage_history, w.triage_type,
    w.autonomy_armed_at, w.accepted_at, w.revision, w.updated_at FROM work_items w
    WHERE w.org_id = $1 AND w.factory_project_id = $2 AND w.id = $3::uuid FOR UPDATE";
const UPDATE: &str = "UPDATE work_items SET board = $4, stages = $5, stage_history = $6,
    triage_type = $7, autonomy_armed_at = $8, accepted_at = $9, revision = $10, updated_at = $11
    WHERE org_id = $1 AND factory_project_id = $2 AND id = $3::uuid
    RETURNING to_jsonb(work_items)";

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Transition {
    pub(super) org_id: String,
    pub(super) factory_project_id: String,
    pub(super) work_item_id: String,
    pub(super) expected_revision: i64,
    pub(super) destination_stage: String,
    /// Absent (`undefined`) keeps the board; a present key, `null` included, sets it.
    #[serde(default, deserialize_with = "present_or_null")]
    pub(super) destination_board: Option<Option<String>>,
    pub(super) actor_id: String,
    pub(super) consented_by: Option<String>,
    pub(super) autonomy: Option<Autonomy>,
    #[serde(default)]
    pub(super) accept: bool,
    pub(super) triage_type: Option<String>,
    pub(super) ingress: Ingress,
    pub(super) causal_chain: Value,
    pub(super) evaluation: Evaluation,
}

fn present_or_null<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<Option<String>>, D::Error> {
    Option::<String>::deserialize(deserializer).map(Some)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Ingress {
    pub(super) identity: String,
    pub(super) transition_id: String,
}

#[derive(Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(super) enum Autonomy {
    Arm,
    Disarm,
}

#[derive(Deserialize)]
#[serde(tag = "outcome", rename_all = "camelCase")]
pub(super) enum Evaluation {
    Accepted { decisions: Vec<Value> },
    Rejected { code: String, reason: String },
}

/// `replayed` is true when the ingress receipt already existed; the caller reports `replayed`
/// or `committed` from it.
pub(super) struct Committed {
    pub(super) replayed: bool,
    pub(super) item: Option<Value>,
    pub(super) result: Value,
}

/// Locked legacy card: the wire JSON plus the typed columns the transition reads and rewrites.
pub(super) struct Card {
    board: Option<String>,
    stages: Vec<Value>,
    stage_history: Vec<Value>,
    triage_type: Option<String>,
    autonomy_armed_at: Option<DateTime<Utc>>,
    accepted_at: Option<DateTime<Utc>>,
    revision: i32,
    updated_at: DateTime<Utc>,
}

pub(super) async fn commit(pool: &PgPool, input: &Transition) -> Result<Committed, sqlx::Error> {
    match commit_once(pool, input).await {
        // base.js retries the whole transaction once on a unique violation; the receipt it
        // then finds replays the earlier request.
        Err(error) if is_unique_violation(&error) => commit_once(pool, input).await,
        result => result,
    }
}

fn is_unique_violation(error: &sqlx::Error) -> bool {
    error
        .as_database_error()
        .and_then(sqlx::error::DatabaseError::code)
        .is_some_and(|code| code == UNIQUE_VIOLATION)
}

async fn commit_once(pool: &PgPool, input: &Transition) -> Result<Committed, sqlx::Error> {
    let mut tx = pool.begin().await?;
    if let Some(Json(result)) = sqlx::query_scalar::<_, Json<Value>>(RECEIPT)
        .bind(&input.org_id)
        .bind(&input.factory_project_id)
        .bind(&input.ingress.identity)
        .fetch_optional(&mut *tx)
        .await?
    {
        let item = card(&mut tx, input).await?;
        tx.commit().await?;
        return Ok(Committed {
            replayed: true,
            item,
            result,
        });
    }
    let now = sqlx::query_scalar::<_, DateTime<Utc>>(
        "SELECT date_trunc('milliseconds', clock_timestamp())",
    )
    .fetch_one(&mut *tx)
    .await?;
    let Some((raw, current)) = lock(&mut tx, input).await? else {
        let result = match &input.evaluation {
            Evaluation::Rejected { code, reason } => rejected(input, code, reason),
            Evaluation::Accepted { .. } => rejected(input, "invalid_transition", NOT_FOUND_REASON),
        };
        finish(&mut tx, input, now, &result, None, &[]).await?;
        tx.commit().await?;
        return Ok(Committed {
            replayed: false,
            item: None,
            result,
        });
    };
    let wire = legacy_read_wire(&raw).ok_or_else(invalid_card)?;
    // Stale wins over a rule rejection and writes nothing, not even a receipt.
    if i64::from(current.revision) != input.expected_revision {
        tx.commit().await?;
        return Ok(Committed {
            replayed: false,
            item: Some(wire),
            result: rejected(input, "stale", REVISION_CONFLICT_REASON),
        });
    }
    let decisions = match &input.evaluation {
        Evaluation::Rejected { code, reason } => {
            let result = rejected(input, code, reason);
            let item_id = wire_id(&wire)?;
            finish(&mut tx, input, now, &result, Some(&item_id), &[]).await?;
            tx.commit().await?;
            return Ok(Committed {
                replayed: false,
                item: Some(wire),
                result,
            });
        }
        Evaluation::Accepted { decisions } => decisions,
    };
    let before = current.revision;
    let (item, revision) = match plan(input, current, now) {
        None => (wire, before),
        Some(card) => {
            let revision = card.revision;
            let updated = write(&mut tx, input, &card).await?;
            (
                legacy_read_wire(&updated).ok_or_else(invalid_card)?,
                revision,
            )
        }
    };
    let item_id = wire_id(&item)?;
    let result = json!({
        "status": "accepted",
        "transitionId": input.ingress.transition_id,
        "itemId": item_id,
        "revision": revision,
        "stage": input.destination_stage,
        "decisions": decisions,
    });
    finish(&mut tx, input, now, &result, Some(&item_id), decisions).await?;
    tx.commit().await?;
    Ok(Committed {
        replayed: false,
        item: Some(item),
        result,
    })
}

async fn card(conn: &mut PgConnection, input: &Transition) -> Result<Option<Value>, sqlx::Error> {
    let raw = sqlx::query_scalar::<_, Json<Value>>(CARD)
        .bind(&input.org_id)
        .bind(&input.factory_project_id)
        .bind(&input.work_item_id)
        .fetch_optional(conn)
        .await?;
    Ok(raw.and_then(|Json(raw)| legacy_read_wire(&raw)))
}

type Locked = (
    Json<Value>,
    Option<String>,
    Json<Vec<Value>>,
    Json<Vec<Value>>,
    Option<String>,
    Option<DateTime<Utc>>,
    Option<DateTime<Utc>>,
    i32,
    DateTime<Utc>,
);

async fn lock(
    conn: &mut PgConnection,
    input: &Transition,
) -> Result<Option<(Value, Card)>, sqlx::Error> {
    let row = sqlx::query_as::<_, Locked>(LOCK)
        .bind(&input.org_id)
        .bind(&input.factory_project_id)
        .bind(&input.work_item_id)
        .fetch_optional(conn)
        .await?;
    Ok(row.map(
        |(raw, board, stages, stage_history, triage_type, armed, accepted, revision, updated)| {
            (
                raw.0,
                Card {
                    board,
                    stages: stages.0,
                    stage_history: stage_history.0,
                    triage_type,
                    autonomy_armed_at: armed,
                    accepted_at: accepted,
                    revision,
                    updated_at: updated,
                },
            )
        },
    ))
}

async fn write(
    conn: &mut PgConnection,
    input: &Transition,
    card: &Card,
) -> Result<Value, sqlx::Error> {
    let Json(raw) = sqlx::query_scalar::<_, Json<Value>>(UPDATE)
        .bind(&input.org_id)
        .bind(&input.factory_project_id)
        .bind(&input.work_item_id)
        .bind(&card.board)
        .bind(Json(&card.stages))
        .bind(Json(&card.stage_history))
        .bind(&card.triage_type)
        .bind(card.autonomy_armed_at)
        .bind(card.accepted_at)
        .bind(card.revision)
        .bind(card.updated_at)
        .fetch_one(conn)
        .await?;
    Ok(raw)
}

fn wire_id(wire: &Value) -> Result<String, sqlx::Error> {
    wire.get("id")
        .and_then(Value::as_str)
        .map(str::to_owned)
        .ok_or_else(invalid_card)
}

fn invalid_card() -> sqlx::Error {
    sqlx::Error::Decode("legacy work_items row is not a valid card".into())
}

fn rejected(input: &Transition, code: &str, reason: &str) -> Value {
    json!({
        "status": "rejected",
        "transitionId": input.ingress.transition_id,
        "itemId": input.work_item_id,
        "code": code,
        "reason": reason,
    })
}

/// Returns the card after the transition, or `None` when nothing changes (no write, no revision bump).
fn plan(input: &Transition, cur: Card, now: DateTime<Utc>) -> Option<Card> {
    let arm = input.autonomy == Some(Autonomy::Arm) && cur.autonomy_armed_at.is_none();
    let disarm = input.autonomy == Some(Autonomy::Disarm) && cur.autonomy_armed_at.is_some();
    let accept = input.accept && cur.accepted_at.is_none();
    let triage_type = cur
        .triage_type
        .clone()
        .or_else(|| input.triage_type.clone());
    let classified = triage_type != cur.triage_type;
    let changes_board = match &input.destination_board {
        Some(board) => *board != cur.board,
        None => false,
    };
    let autonomy_armed_at = if arm {
        Some(now)
    } else if disarm {
        None
    } else {
        cur.autonomy_armed_at
    };
    let accepted_at = if accept { Some(now) } else { cur.accepted_at };
    if !changes_board
        && cur.stages.len() == 1
        && cur.stages[0].as_str() == Some(input.destination_stage.as_str())
    {
        if !(arm || disarm || accept || classified) {
            return None;
        }
        let (revision, updated_at) = if classified {
            (cur.revision + 1, now)
        } else {
            (cur.revision, cur.updated_at)
        };
        return Some(Card {
            board: cur.board,
            stages: cur.stages,
            stage_history: cur.stage_history,
            triage_type,
            autonomy_armed_at,
            accepted_at,
            revision,
            updated_at,
        });
    }
    let board = match &input.destination_board {
        Some(board) if changes_board => board.clone(),
        _ => cur.board,
    };
    let mut stage_history = cur.stage_history;
    let by = input.actor_id.as_str();
    let destination = [Value::String(input.destination_stage.clone())];
    if changes_board {
        apply_stage_transition(&mut stage_history, &cur.stages, &[], by, now);
        apply_stage_transition(&mut stage_history, &[], &destination, by, now);
    } else {
        apply_stage_transition(&mut stage_history, &cur.stages, &destination, by, now);
    }
    Some(Card {
        board,
        stages: destination.into(),
        stage_history,
        triage_type,
        autonomy_armed_at,
        accepted_at,
        revision: cur.revision + 1,
        updated_at: now,
    })
}

/// Port of `applyStageTransition` (base.js:303): closes the last open entry of each stage leaving
/// `old` for `new`, then appends an entry for each stage entering. Stages are whatever the
/// `stages` column holds, so comparisons are by JSON value, as JS `includes`/`===` are.
pub(super) fn apply_stage_transition(
    history: &mut Vec<Value>,
    old: &[Value],
    new: &[Value],
    by: &str,
    now: DateTime<Utc>,
) {
    let timestamp = now.to_rfc3339_opts(SecondsFormat::Millis, true);
    for stage in old {
        if new.contains(stage) {
            continue;
        }
        let open = history
            .iter_mut()
            .rev()
            .find(|entry| entry.get("stage") == Some(stage) && entry.get("exitedAt").is_none());
        if let Some(entry) = open
            && let Some(object) = entry.as_object_mut()
        {
            object.insert("exitedAt".into(), Value::String(timestamp.clone()));
            object.insert("exitedBy".into(), Value::String(by.into()));
        }
    }
    for stage in new {
        if !old.contains(stage) {
            history.push(json!({"stage": stage, "enteredAt": timestamp, "by": by}));
        }
    }
}

/// Writes the receipt, and when the item was found, the evaluation and its deferred decisions
/// (base.js:1795-1822). `item` is the card id; `None` means the card was missing.
async fn finish(
    conn: &mut PgConnection,
    input: &Transition,
    now: DateTime<Utc>,
    result: &Value,
    item: Option<&str>,
    decisions: &[Value],
) -> Result<(), sqlx::Error> {
    let ingress: String = sqlx::query_scalar(
        "INSERT INTO factory_rule_ingress (id, org_id, factory_project_id, identity, result, created_at)
         VALUES (gen_random_uuid(), $1, $2, $3, $4, $5) RETURNING id::text",
    )
    .bind(&input.org_id)
    .bind(&input.factory_project_id)
    .bind(&input.ingress.identity)
    .bind(Json(result))
    .bind(now)
    .fetch_one(&mut *conn)
    .await?;
    let Some(item) = item else {
        return Ok(());
    };
    let evaluation: String = sqlx::query_scalar(
        "INSERT INTO factory_rule_evaluations (id, ingress_id, created_at)
         VALUES (gen_random_uuid(), $1, $2) RETURNING id::text",
    )
    .bind(&ingress)
    .bind(now)
    .fetch_one(&mut *conn)
    .await?;
    for (index, decision) in decisions.iter().enumerate() {
        let approved_by = if decision.get("type").and_then(Value::as_str) == Some("invokeSkill") {
            input.consented_by.clone()
        } else {
            None
        };
        let approved_at = approved_by.as_ref().map(|_| now);
        let created_at = now + Duration::milliseconds(index as i64);
        sqlx::query(
            "INSERT INTO factory_deferred_decisions (id, org_id, factory_project_id, evaluation_id,
                work_item_id, source_key, idempotency_key, causal_chain, actor, decision, status,
                attempts, delivery_generation, available_at, lease_owner, lease_expires_at,
                last_error, approved_at, approved_by, completed_at, created_at, updated_at)
             VALUES (gen_random_uuid(), $1, $2, $3, $4, $5, $6, $7, NULL, $8, 'pending',
                0, 0, $9, NULL, NULL, NULL, $10, $11, NULL, $12, $9)",
        )
        .bind(&input.org_id)
        .bind(&input.factory_project_id)
        .bind(&evaluation)
        .bind(item)
        .bind(decision_source_key(decision))
        .bind(js_string(decision.get("idempotencyKey")))
        .bind(Json(&input.causal_chain))
        .bind(Json(decision))
        .bind(now)
        .bind(approved_at)
        .bind(approved_by)
        .bind(created_at)
        .execute(&mut *conn)
        .await?;
    }
    Ok(())
}

/// Port of `decisionSourceKey` (base.js:370).
fn decision_source_key(decision: &Value) -> Option<String> {
    if decision.get("type")?.as_str()? != "upsertLinkedWorkItem" {
        return None;
    }
    decision.get("sourceKey")?.as_str().map(str::to_owned)
}

/// `String(value)` for an arbitrary JSON value, as the original's `String(decision.idempotencyKey)`.
fn js_string(value: Option<&Value>) -> String {
    match value {
        None => "undefined".into(),
        Some(Value::Null) => "null".into(),
        Some(Value::String(text)) => text.clone(),
        Some(Value::Bool(flag)) => flag.to_string(),
        Some(Value::Number(number)) => number.to_string(),
        Some(Value::Array(items)) => items
            .iter()
            .map(|item| match item {
                Value::Null => String::new(),
                other => js_string(Some(other)),
            })
            .collect::<Vec<_>>()
            .join(","),
        Some(Value::Object(_)) => "[object Object]".into(),
    }
}

#[cfg(test)]
mod replay {
    use std::error::Error;
    use std::str::FromStr;

    use serde::Deserialize;
    use sqlx::{Connection, Executor, PgConnection, postgres::PgConnectOptions};

    use super::*;

    const SEED: &str = include_str!("factory-legacy-work-items-seed.json");
    const SCHEMA: &str = include_str!("factory-legacy-commit-schema.sql");
    const CASES: &str = include_str!("factory-legacy-commit-cases.json");

    #[derive(Deserialize)]
    struct Recorded {
        name: String,
        input: Transition,
        output: Value,
        snapshot: Value,
    }

    #[derive(Deserialize)]
    struct Oracle {
        cases: Vec<Recorded>,
    }

    /// Same placeholders as the recorder: timestamps and generated ids become `<ts>`/`<uuid>`.
    fn normalize(value: Value) -> Value {
        match value {
            Value::String(text) if DateTime::parse_from_rfc3339(&text).is_ok() => {
                Value::String("<ts>".into())
            }
            Value::String(text)
                if is_uuid(&text) && !text.starts_with("00000000-0000-4000-8000-") =>
            {
                Value::String("<uuid>".into())
            }
            Value::Array(items) => Value::Array(items.into_iter().map(normalize).collect()),
            Value::Object(map) => Value::Object(
                map.into_iter()
                    .map(|(key, value)| (key, normalize(value)))
                    .collect(),
            ),
            other => other,
        }
    }

    fn is_uuid(text: &str) -> bool {
        text.len() == 36
            && text.bytes().enumerate().all(|(index, byte)| match index {
                8 | 13 | 18 | 23 => byte == b'-',
                _ => byte.is_ascii_hexdigit(),
            })
    }

    async fn table(pool: &PgPool, sql: &str) -> Result<Value, sqlx::Error> {
        let rows = sqlx::query_scalar::<_, Json<Value>>(sql)
            .fetch_all(pool)
            .await?;
        Ok(Value::Array(
            rows.into_iter().map(|Json(row)| normalize(row)).collect(),
        ))
    }

    async fn snapshot(pool: &PgPool) -> Result<Value, sqlx::Error> {
        Ok(json!({
            "work_items": table(pool, "SELECT to_jsonb(t) FROM work_items t ORDER BY id").await?,
            "factory_rule_ingress": table(pool, "SELECT to_jsonb(t) FROM factory_rule_ingress t ORDER BY identity").await?,
            "factory_rule_evaluations": table(pool, "SELECT to_jsonb(t) FROM factory_rule_evaluations t JOIN factory_rule_ingress i ON i.id::text = t.ingress_id ORDER BY i.identity").await?,
            "factory_deferred_decisions": table(pool, "SELECT to_jsonb(t) FROM factory_deferred_decisions t ORDER BY idempotency_key").await?,
        }))
    }

    #[tokio::test]
    #[ignore = "requires DATABASE_URL and SCARLETT_PARITY_DISPOSABLE_DB=yes for a fresh disposable database"]
    async fn replays_recorded_legacy_commits_against_a_disposable_database()
    -> Result<(), Box<dyn Error>> {
        let Ok(database_url) = std::env::var("DATABASE_URL") else {
            eprintln!("ignored: DATABASE_URL is absent; set it to a PostgreSQL server");
            return Ok(());
        };
        if std::env::var("SCARLETT_PARITY_DISPOSABLE_DB").as_deref() != Ok("yes") {
            eprintln!("ignored: set SCARLETT_PARITY_DISPOSABLE_DB=yes to opt in");
            return Ok(());
        }

        let name = format!("scarlett_legacy_commit_{}", std::process::id());
        let mut admin = PgConnection::connect(&database_url).await?;
        admin
            .execute(format!("DROP DATABASE IF EXISTS {name}").as_str())
            .await?;
        admin
            .execute(format!("CREATE DATABASE {name}").as_str())
            .await?;
        let target = PgConnectOptions::from_str(&database_url)?.database(&name);
        // The dump sets search_path to '' for its session, so it gets a connection of its own.
        let mut schema = PgConnection::connect_with(&target).await?;
        sqlx::raw_sql(SCHEMA).execute(&mut schema).await?;
        schema.close().await?;
        let pool = PgPool::connect_with(target).await?;
        let seed: Value = serde_json::from_str(SEED)?;
        sqlx::query(
            "INSERT INTO work_items SELECT * FROM jsonb_populate_recordset(NULL::work_items, $1::jsonb)",
        )
        .bind(Json(&seed["rows"]))
        .execute(&pool)
        .await?;

        let oracle: Oracle = serde_json::from_str(CASES)?;
        assert!(!oracle.cases.is_empty(), "no recorded legacy commit cases");
        for case in &oracle.cases {
            let committed = commit(&pool, &case.input).await?;
            let status = if committed.replayed {
                "replayed"
            } else {
                "committed"
            };
            let actual = normalize(json!({
                "status": status,
                "item": committed.item.unwrap_or(Value::Null),
                "result": committed.result,
            }));
            assert_eq!(actual, case.output, "case {}", case.name);
            assert_eq!(
                snapshot(&pool).await?,
                case.snapshot,
                "case {} row snapshot",
                case.name
            );
        }

        pool.close().await;
        admin
            .execute(format!("DROP DATABASE {name}").as_str())
            .await?;
        Ok(())
    }
}
