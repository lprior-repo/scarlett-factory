use chrono::{SecondsFormat, SubsecRound as _, Utc};
use serde_json::{Map, Value, json};
use sqlx::{PgExecutor, PgPool, Postgres, Transaction, types::Json};
use thiserror::Error;
use tokio::sync::OwnedMutexGuard;

use super::work_item_card_update as card_update;
use super::work_item_create_source::{IDENTITY_CONSTRAINT, Issue};
use super::work_item_parent::{self, Relation};
use super::factory_work_item_wire::{CardWireError, card_wire, retained_review_card_wire};

#[cfg(test)]
#[path = "work-item-create-route-tests.rs"]
mod work_item_create_route_tests;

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

pub(super) enum Opened {
    Filing(Filing, OpenFiling),
    OutsideContract,
    InvalidParent(&'static str),
}

/// An uncommitted filing: the caller stamps, bumps, and commits on this same
/// transaction so a pre-response failure rolls the whole write back.
pub(super) struct OpenFiling {
    tx: Transaction<'static, Postgres>,
    _guard: Option<OwnedMutexGuard<()>>,
}

fn opened(
    placement: Placement,
    guard: Option<OwnedMutexGuard<()>>,
    tx: Transaction<'static, Postgres>,
) -> Opened {
    match placement {
        Placement::Written(filing) => Opened::Filing(filing, OpenFiling { tx, _guard: guard }),
        Placement::InvalidParent(message) => Opened::InvalidParent(message),
        Placement::OutsideContract => Opened::OutsideContract,
    }
}

impl OpenFiling {
    pub(super) async fn stamp_intake_route(
        &mut self,
        org: &str,
        project: &str,
        item: &str,
        route: &str,
    ) -> Result<(), sqlx::Error> {
        sqlx::query(
            "UPDATE factory_board_items SET metadata = COALESCE(metadata, '{}'::jsonb) || jsonb_build_object('intakeRouteId', $4), \
             revision = revision + 1, updated_at = GREATEST(date_trunc('milliseconds', statement_timestamp()), updated_at + interval '1 millisecond'), \
             changed_at = GREATEST(date_trunc('milliseconds', clock_timestamp()), date_trunc('milliseconds', changed_at) + interval '1 millisecond') \
             WHERE org_id = $1 AND factory_project_id = $2 AND id = $3::uuid",
        )
        .bind(org)
        .bind(project)
        .bind(item)
        .bind(route)
        .execute(&mut *self.tx)
        .await?;
        Ok(())
    }

    pub(super) async fn bump_board_version(
        &mut self,
        org: &str,
        project: &str,
    ) -> Result<(), sqlx::Error> {
        super::feed_events::bump_board_version(&mut *self.tx, org, project).await
    }

    pub(super) async fn enter_work_item(
        &mut self,
        org: &str,
        project: &str,
        id: &str,
        entry: BoardEntry<'_>,
    ) -> Result<Option<Value>, Error> {
        enter_work_item(&mut *self.tx, org, project, id, entry).await
    }

    pub(super) async fn commit(self) -> Result<(), sqlx::Error> {
        self.tx.commit().await
    }
}

#[derive(Clone, Copy)]
pub(super) struct BoardEntry<'a> {
    pub(super) key: &'a str,
    pub(super) initial: &'a str,
}

pub(super) async fn file_work_card(
    pool: &PgPool,
    org: &str,
    user: &str,
    project: &str,
    entry: BoardEntry<'_>,
    mut input: Map<String, Value>,
) -> Result<Opened, Error> {
    match file_once(pool, org, user, project, entry, &mut input).await {
        Err(Error::Database(ref error))
            if error.as_database_error().and_then(|db| db.constraint())
                == Some(IDENTITY_CONSTRAINT) =>
        {
            file_once(pool, org, user, project, entry, &mut input).await
        }
        result => result,
    }
}

async fn file_once(
    pool: &PgPool,
    org: &str,
    user: &str,
    project: &str,
    entry: BoardEntry<'_>,
    input: &mut Map<String, Value>,
) -> Result<Opened, Error> {
    let issue = input.get("externalSource").and_then(Issue::parse);
    let parent = input.get("parentWorkItemId").and_then(Value::as_str);
    let (guard, mut tx) = if issue.is_none() || parent.is_some() {
        let (guard, tx) = work_item_parent::begin(pool, org, project).await?;
        (Some(guard), tx)
    } else {
        (None, pool.begin().await?)
    };
    if let Some(issue) = &issue
        && let Some(placement) = issue.reuse(&mut tx, org, project, entry.key, input).await?
    {
        return Ok(opened(placement, guard, tx));
    }
    let (id, number) = if issue.is_none() {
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
    .fetch_one(&mut *tx)
        .await?;
        let number = highest.max(0.0) + 1.0;
        let number = if number.fract() == 0.0 && number <= 9_007_199_254_740_991.0 {
            json!(number as u64)
        } else {
            json!(number)
        };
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
        match work_item_parent::validate(&mut tx, org, project, &id, parent).await? {
            Relation::Valid => {}
            Relation::Invalid(message) => {
                return Ok(opened(Placement::InvalidParent(message), guard, tx));
            }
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
    let issue_integration = issue.as_ref().map(|issue| issue.integration().to_owned());
    if let Some(issue) = &issue {
        let metadata = input.get("metadata").and_then(Value::as_object);
        issue
            .insert(&mut tx, org, project, &work_id, metadata, now)
            .await?;
    }
    let metadata = input.shift_remove("metadata");
    let sessions = match input.shift_remove("sessions") {
        None | Some(Value::Null) => Value::Object(Map::new()),
        Some(value) => value,
    };
    let sessions = card_update::stamp_sessions(&sessions, user).map_err(Error::Session)?;
    let mut board_metadata = if let Some(number) = number {
        let mut metadata = take_object(metadata);
        metadata.shift_remove("__proto__");
        metadata.insert("cardNumber".into(), number);
        Some(Json(metadata))
    } else {
        metadata.and_then(|value| match value {
            Value::Object(mut fields) => {
                fields.retain(|key, _| key != "__proto__");
                if let Some(integration) = &issue_integration {
                    Issue::split_board(integration, &mut fields);
                }
                Some(Json(fields))
            }
            _ => None,
        })
    };
    scarlett_runtime::adapters::work_plan_admission::classify_filing(
        &mut board_metadata.get_or_insert_with(|| Json(Map::new())).0,
        scarlett_runtime::adapters::work_plan_admission::FlowItem::Triage,
    );
    let parent = input.get("parentWorkItemId").and_then(Value::as_str);
    if let Some(parent) = parent {
        let started: bool = sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM factory_board_items b WHERE b.org_id=$1 AND b.factory_project_id=$2 AND b.id::text=$3 AND (EXISTS (SELECT 1 FROM jsonb_array_elements(b.stage_history) s WHERE s->>'stage' IN ('execute','implement','in-progress')) OR EXISTS (SELECT 1 FROM scarlett.event e WHERE e.org_id=b.org_id AND e.factory_project_id=b.factory_project_id AND e.work_item_id=b.id::text AND e.kind='run_start')))"
        ).bind(org).bind(project).bind(parent).fetch_one(&mut *tx).await?;
        let explicit = board_metadata.as_ref().and_then(|metadata| metadata.0.get("discoveredFrom")).and_then(Value::as_str) == Some(parent);
        if started || explicit {
            let metadata = board_metadata.get_or_insert_with(|| Json(Map::new()));
            metadata.0.insert("planType".into(), Value::String("unplanned".into()));
            metadata.0.insert("discoveredFrom".into(), Value::String(parent.to_owned()));
        }
    }
    sqlx::query(
        "INSERT INTO factory_board_items \
           (id, org_id, factory_project_id, work_item_id, board, parent_board_item_id, stages, \
            stage_history, sessions, metadata, revision, created_by, created_at, updated_at, changed_at) \
         VALUES ($1::uuid, $2, $3, $4, $5, $6, $7, $8, $9, $10, 1, $11, $12, $12, \
            date_trunc('milliseconds', clock_timestamp()))",
    )
    .bind(&id)
    .bind(org)
    .bind(project)
    .bind(&work_id)
    .bind(entry.key)
    .bind(parent)
    .bind(Json([entry.initial]))
    .bind(Json(card_update::initial_stage_history(&[json!(entry.initial)], user, &now.to_rfc3339_opts(SecondsFormat::Millis, true))))
    .bind(Json(Value::Object(sessions)))
    .bind(board_metadata)
    .bind(user)
    .bind(now)
    .execute(&mut *tx)
    .await?;
    Ok(opened(Placement::Written(Filing::New(id)), guard, tx))
}

fn take_object(value: Option<Value>) -> Map<String, Value> {
    match value {
        Some(Value::Object(map)) => map,
        _ => Map::new(),
    }
}

async fn enter_work_item<'e>(
    executor: impl PgExecutor<'e>,
    org: &str,
    project: &str,
    id: &str,
    entry: BoardEntry<'_>,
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
                 AND b.board = $5 AND b.stages::jsonb = jsonb_build_array($6::text) \
             FOR UPDATE OF b\
         ), ingress AS (\
             INSERT INTO factory_rule_ingress (id, org_id, factory_project_id, identity, result, created_at) \
             SELECT gen_random_uuid(), $1, $2, $3, jsonb_build_object(\
                 'status', 'accepted', 'transitionId', gen_random_uuid()::text, \
                 'itemId', id::text, 'revision', revision, 'stage', $6, 'decisions', '[]'::jsonb), \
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
    .bind(entry.key)
    .bind(entry.initial)
    .fetch_optional(executor)
    .await?;
    rows.map(|(board, work, Json(sources))| {
        if entry.key == "review" && board["board"].as_str() == Some("review") {
            retained_review_card_wire(&board, &work, &sources)
        } else {
            card_wire(&board, &work, &sources)
        }
    })
    .transpose()
    .map_err(Error::from)
}

#[cfg(test)]
mod tests {
    use std::error::Error;

    use super::*;
    use crate::fresh_schema::tests::Lab;

    const PROJECT: &str = "fixture-project";

    fn object(value: Value) -> Result<Map<String, Value>, Box<dyn Error>> {
        match value {
            Value::Object(map) => Ok(map),
            _ => Err("fixture must be a JSON object".into()),
        }
    }

    async fn filed_sessions(pool: &PgPool, input: Value) -> Result<Value, Box<dyn Error>> {
        let Opened::Filing(Filing::New(id), filing) = file_work_card(
            pool,
            "local",
            "lewis",
            PROJECT,
            BoardEntry {
                key: "work",
                initial: "intake",
            },
            object(input)?,
        )
        .await?
        else {
            return Err("card was not filed as a new work item".into());
        };
        filing.commit().await?;
        let sessions: Json<Value> =
            sqlx::query_scalar("SELECT sessions FROM factory_board_items WHERE id = $1::uuid")
                .bind(&id)
                .fetch_one(pool)
                .await?;
        Ok(sessions.0)
    }

    #[tokio::test]
    #[ignore = "requires DATABASE_URL and SCARLETT_TEST_DISPOSABLE_DB=yes for a fresh disposable database"]
    async fn concurrent_manual_cards_get_distinct_numbers() -> Result<(), Box<dyn Error>> {
        let Some(lab) = Lab::open("manual_numbers").await? else {
            return Ok(());
        };
        tokio::try_join!(
            filed_sessions(&lab.pool, json!({"title":"One"})),
            filed_sessions(&lab.pool, json!({"title":"Two"})),
            filed_sessions(&lab.pool, json!({"title":"Three"})),
        )?;
        let numbers: Vec<i32> = sqlx::query_scalar(
            "SELECT (metadata->>'cardNumber')::int FROM factory_board_items \
             WHERE org_id = 'local' AND factory_project_id = $1 ORDER BY 1",
        )
        .bind(PROJECT)
        .fetch_all(&lab.pool)
        .await?;
        assert_eq!(numbers, [1, 2, 3]);
        lab.finish().await
    }

    #[tokio::test]
    #[ignore = "requires DATABASE_URL and SCARLETT_TEST_DISPOSABLE_DB=yes for a fresh disposable database"]
    async fn manual_card_numbers_are_independent_per_project() -> Result<(), Box<dyn Error>> {
        let Some(lab) = Lab::open("manual_numbers_projects").await? else {
            return Ok(());
        };
        for project in [PROJECT, "other-project"] {
            let Opened::Filing(Filing::New(_), filing) = file_work_card(
                &lab.pool,
                "local",
                "lewis",
                project,
                BoardEntry {
                    key: "work",
                    initial: "intake",
                },
                object(json!({"title":"Fixture"}))?,
            )
            .await?
            else {
                return Err("card was not filed as a new work item".into());
            };
            filing.commit().await?;
        }
        let numbers: Vec<(String, i32)> = sqlx::query_as(
            "SELECT factory_project_id, (metadata->>'cardNumber')::int \
             FROM factory_board_items ORDER BY factory_project_id",
        )
        .fetch_all(&lab.pool)
        .await?;
        assert_eq!(
            numbers,
            [
                ("fixture-project".to_owned(), 1),
                ("other-project".to_owned(), 1)
            ]
        );
        lab.finish().await
    }

    #[tokio::test]
    #[ignore = "requires fresh disposable PostgreSQL"]
    async fn sessions_absent_are_stored_as_an_empty_object() -> Result<(), Box<dyn Error>> {
        let Some(lab) = Lab::open("create_sessions_absent").await? else {
            return Ok(());
        };
        let stored = filed_sessions(&lab.pool, json!({"title": "Fixture"})).await?;
        assert_eq!(stored, json!({}));
        lab.finish().await
    }

    #[tokio::test]
    #[ignore = "requires DATABASE_URL and SCARLETT_TEST_DISPOSABLE_DB=yes for a fresh disposable database"]
    async fn sessions_null_and_non_object_scalars_are_stored_as_empty() -> Result<(), Box<dyn Error>>
    {
        let Some(lab) = Lab::open("create_sessions_scalars").await? else {
            return Ok(());
        };
        for sessions in [json!(null), json!(5), json!(true)] {
            let stored =
                filed_sessions(&lab.pool, json!({"title": "Fixture", "sessions": sessions}))
                    .await?;
            assert_eq!(stored, json!({}));
        }
        lab.finish().await
    }

    #[tokio::test]
    #[ignore = "requires DATABASE_URL and SCARLETT_TEST_DISPOSABLE_DB=yes for a fresh disposable database"]
    async fn sessions_object_entries_are_stamped_with_the_filer() -> Result<(), Box<dyn Error>> {
        let Some(lab) = Lab::open("create_sessions_object").await? else {
            return Ok(());
        };
        let stored = filed_sessions(
            &lab.pool,
            json!({"title": "Fixture", "sessions": {"dev": {"status": "ok"}}}),
        )
        .await?;
        assert_eq!(
            stored,
            json!({"dev": {"status": "ok", "startedBy": "lewis"}})
        );
        lab.finish().await
    }

    #[tokio::test]
    #[ignore = "requires DATABASE_URL and SCARLETT_TEST_DISPOSABLE_DB=yes for a fresh disposable database"]
    async fn sessions_string_spreads_its_characters_as_entries() -> Result<(), Box<dyn Error>> {
        let Some(lab) = Lab::open("create_sessions_string").await? else {
            return Ok(());
        };
        let stored =
            filed_sessions(&lab.pool, json!({"title": "Fixture", "sessions": "ab"})).await?;
        assert_eq!(
            stored,
            json!({
                "0": {"0": "a", "startedBy": "lewis"},
                "1": {"0": "b", "startedBy": "lewis"}
            })
        );
        lab.finish().await
    }

    #[tokio::test]
    #[ignore = "requires DATABASE_URL and SCARLETT_TEST_DISPOSABLE_DB=yes for a fresh disposable database"]
    async fn sessions_with_non_bmp_text_fail_and_write_no_card() -> Result<(), Box<dyn Error>> {
        let Some(lab) = Lab::open("create_sessions_surrogate").await? else {
            return Ok(());
        };
        let result = file_work_card(
            &lab.pool,
            "local",
            "lewis",
            PROJECT,
            BoardEntry {
                key: "work",
                initial: "intake",
            },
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
                .fetch_one(&lab.pool)
                .await?;
            assert_eq!(rows, 0, "{table} kept a row from the rolled-back filing");
        }
        lab.finish().await
    }
}
