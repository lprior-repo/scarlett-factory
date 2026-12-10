//! Persist a Work card, then commit its governed Intake entry.

use chrono::{SecondsFormat, SubsecRound as _, Utc};
use serde_json::{Map, Value, json};
use sqlx::{PgPool, types::Json};
use thiserror::Error;

use super::factory_metrics_storage::SplitWindow;
use super::factory_work_item_card_update as card_update;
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
    #[error("work-item sessions cannot be stamped: {0:?}")]
    Session(card_update::SpreadError),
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

pub(super) async fn file_work_card(
    pool: &PgPool,
    window: &SplitWindow,
    org: &str,
    user: &str,
    project: &str,
    mut input: Map<String, Value>,
) -> Result<Placement, Error> {
    match file_once(pool, window, org, user, project, &mut input).await {
        Err(Error::Database(ref error))
            if error.as_database_error().and_then(|db| db.constraint())
                == Some(IDENTITY_CONSTRAINT) =>
        {
            // The original retries the whole upsert when another request inserts its source first.
            file_once(pool, window, org, user, project, &mut input).await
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
    input: &mut Map<String, Value>,
) -> Result<Placement, Error> {
    let issue = input.get("externalSource").and_then(Issue::parse);
    // Joined origin metadata wins even when the origin's value is null. Only source-less
    // cards allocate a number.
    let numbered = if issue.is_none() {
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
        && let Some(placement) = issue.reuse(&mut tx, org, project, input).await?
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
                copy_legacy_card_on(&mut tx, window, org, Some(project), parent).await?;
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
    let work_id: String = sqlx::query_scalar(
        "INSERT INTO factory_work_items \
           (id, org_id, factory_project_id, title, description, revision, created_at, updated_at) \
         VALUES (gen_random_uuid(), $1, $2, $3, $4, 1, $5, $5) RETURNING id::text",
    )
    .bind(org)
    .bind(project)
    .bind(input.get("title").and_then(Value::as_str))
    .bind(input.get("description").and_then(Value::as_str))
    .bind(now)
    .fetch_one(&mut *tx)
    .await?;
    if let Some(issue) = &issue {
        let metadata = input.get("metadata").and_then(Value::as_object);
        issue
            .insert(&mut tx, org, project, &work_id, metadata, now)
            .await?;
    }
    let metadata = input.shift_remove("metadata");
    // base.js:2980 `stampSessions(input.sessions ?? {}, userId)`: any JSON value spreads, nullish is empty.
    let sessions = match input.shift_remove("sessions") {
        None | Some(Value::Null) => Value::Object(Map::new()),
        Some(value) => value,
    };
    let sessions = card_update::stamp_sessions(&sessions, user).map_err(Error::Session)?;
    let board_metadata = if let Some(number) = number {
        let mut metadata = take_object(metadata);
        metadata.shift_remove("__proto__");
        metadata.insert("cardNumber".into(), number);
        Some(Json(metadata))
    } else {
        metadata.and_then(|value| match value {
            Value::Object(mut fields) => {
                fields.retain(|key, _| key != "__proto__");
                if let Some(issue) = input.get("externalSource").and_then(Issue::parse) {
                    issue.split_board(&mut fields);
                }
                Some(Json(fields))
            }
            _ => None,
        })
    };
    sqlx::query(
        "INSERT INTO factory_board_items \
           (id, org_id, factory_project_id, work_item_id, board, parent_board_item_id, stages, \
            stage_history, sessions, metadata, revision, created_by, created_at, updated_at, changed_at) \
         VALUES ($1::uuid, $2, $3, $4, 'work', $5, '[\"intake\"]', $6, $7, $8, 1, $9, $10, $10, \
            date_trunc('milliseconds', clock_timestamp()))",
    )
    .bind(&id)
    .bind(org)
    .bind(project)
    .bind(&work_id)
    .bind(input.get("parentWorkItemId").and_then(Value::as_str))
    .bind(Json(card_update::initial_stage_history(&[json!("intake")], user, &now.to_rfc3339_opts(SecondsFormat::Millis, true))))
    .bind(Json(Value::Object(sessions)))
    .bind(board_metadata)
    .bind(user)
    .bind(now)
    .execute(&mut *tx)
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

#[cfg(test)]
mod tests {
    use std::error::Error;

    use super::*;
    use crate::fresh_schema::ensure_public_schema;
    use crate::fresh_schema::tests::scratch_database;
    use sqlx::{Connection, PgConnection};

    const PROJECT: &str = "fixture-project";

    /// A fresh disposable database; `None` when the opt-in environment is absent.
    async fn open(tag: &str) -> Result<Option<(PgPool, PgConnection, String)>, Box<dyn Error>> {
        let Ok(database_url) = std::env::var("DATABASE_URL") else {
            eprintln!(
                "ignored: DATABASE_URL is absent; set it to a fresh disposable PostgreSQL database"
            );
            return Ok(None);
        };
        if std::env::var("SCARLETT_PARITY_DISPOSABLE_DB").as_deref() != Ok("yes") {
            eprintln!(
                "ignored: set SCARLETT_PARITY_DISPOSABLE_DB=yes to opt in to the disposable database test"
            );
            return Ok(None);
        }
        let (admin, options, name) = scratch_database(&database_url, tag).await?;
        let mut connection = PgConnection::connect_with(&options).await?;
        ensure_public_schema(&mut connection).await?;
        connection.close().await?;
        let pool = PgPool::connect_with(options).await?;
        Ok(Some((pool, admin, name)))
    }

    async fn finish(
        pool: PgPool,
        mut admin: PgConnection,
        name: String,
    ) -> Result<(), Box<dyn Error>> {
        pool.close().await;
        sqlx::query(&format!("DROP DATABASE {name}"))
            .execute(&mut admin)
            .await?;
        Ok(())
    }

    fn object(value: Value) -> Result<Map<String, Value>, Box<dyn Error>> {
        match value {
            Value::Object(map) => Ok(map),
            _ => Err("fixture must be a JSON object".into()),
        }
    }

    /// Files one card from `input` and returns the stored `sessions` value.
    async fn filed_sessions(pool: &PgPool, input: Value) -> Result<Value, Box<dyn Error>> {
        let Placement::Written(Filing::New(id)) = file_work_card(
            pool,
            &SplitWindow::default(),
            "local",
            "lewis",
            PROJECT,
            object(input)?,
        )
        .await?
        else {
            return Err("card was not filed as a new work item".into());
        };
        let sessions: Json<Value> =
            sqlx::query_scalar("SELECT sessions FROM factory_board_items WHERE id = $1::uuid")
                .bind(&id)
                .fetch_one(pool)
                .await?;
        Ok(sessions.0)
    }

    #[tokio::test]
    #[ignore = "requires DATABASE_URL and SCARLETT_PARITY_DISPOSABLE_DB=yes for a fresh disposable database"]
    async fn sessions_absent_are_stored_as_an_empty_object() -> Result<(), Box<dyn Error>> {
        // base.js:2980 `stampSessions(input.sessions ?? {}, userId)`.
        let Some((pool, admin, name)) = open("create_sessions_absent").await? else {
            return Ok(());
        };
        let stored = filed_sessions(&pool, json!({"title": "Fixture"})).await?;
        assert_eq!(stored, json!({}));
        finish(pool, admin, name).await
    }

    #[tokio::test]
    #[ignore = "requires DATABASE_URL and SCARLETT_PARITY_DISPOSABLE_DB=yes for a fresh disposable database"]
    async fn sessions_null_and_non_object_scalars_are_stored_as_empty() -> Result<(), Box<dyn Error>>
    {
        // Object.entries(null ?? {}) and Object.entries(5) both yield no entries.
        let Some((pool, admin, name)) = open("create_sessions_scalars").await? else {
            return Ok(());
        };
        for sessions in [json!(null), json!(5), json!(true)] {
            let stored =
                filed_sessions(&pool, json!({"title": "Fixture", "sessions": sessions})).await?;
            assert_eq!(stored, json!({}));
        }
        finish(pool, admin, name).await
    }

    #[tokio::test]
    #[ignore = "requires DATABASE_URL and SCARLETT_PARITY_DISPOSABLE_DB=yes for a fresh disposable database"]
    async fn sessions_object_entries_are_stamped_with_the_filer() -> Result<(), Box<dyn Error>> {
        // base.js:324 `[r, {...s, startedBy}]` for each entry.
        let Some((pool, admin, name)) = open("create_sessions_object").await? else {
            return Ok(());
        };
        let stored = filed_sessions(
            &pool,
            json!({"title": "Fixture", "sessions": {"dev": {"status": "ok"}}}),
        )
        .await?;
        assert_eq!(
            stored,
            json!({"dev": {"status": "ok", "startedBy": "lewis"}})
        );
        finish(pool, admin, name).await
    }

    #[tokio::test]
    #[ignore = "requires DATABASE_URL and SCARLETT_PARITY_DISPOSABLE_DB=yes for a fresh disposable database"]
    async fn sessions_string_spreads_its_characters_as_entries() -> Result<(), Box<dyn Error>> {
        // Object.entries("ab") is [["0","a"],["1","b"]]; each character spreads to {"0": char}.
        let Some((pool, admin, name)) = open("create_sessions_string").await? else {
            return Ok(());
        };
        let stored = filed_sessions(&pool, json!({"title": "Fixture", "sessions": "ab"})).await?;
        assert_eq!(
            stored,
            json!({
                "0": {"0": "a", "startedBy": "lewis"},
                "1": {"0": "b", "startedBy": "lewis"}
            })
        );
        finish(pool, admin, name).await
    }

    #[tokio::test]
    #[ignore = "requires DATABASE_URL and SCARLETT_PARITY_DISPOSABLE_DB=yes for a fresh disposable database"]
    async fn sessions_with_non_bmp_text_fail_and_write_no_card() -> Result<(), Box<dyn Error>> {
        // The emoji spreads into lone surrogates that jsonb rejects, so the whole filing rolls back.
        let Some((pool, admin, name)) = open("create_sessions_surrogate").await? else {
            return Ok(());
        };
        let result = file_work_card(
            &pool,
            &SplitWindow::default(),
            "local",
            "lewis",
            PROJECT,
            object(json!({"title": "Fixture", "sessions": {"dev": "😀"}}))?,
        )
        .await;
        assert!(matches!(result, Err(super::Error::Session(_))));
        for table in [
            "factory_work_items",
            "factory_board_items",
            "factory_rule_ingress",
            "factory_rule_evaluations",
        ] {
            let rows: i64 = sqlx::query_scalar(&format!("SELECT count(*) FROM {table}"))
                .fetch_one(&pool)
                .await?;
            assert_eq!(rows, 0, "{table} kept a row from the rolled-back filing");
        }
        finish(pool, admin, name).await
    }
}
