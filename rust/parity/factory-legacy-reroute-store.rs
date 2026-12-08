//! Reroute in dry-run writes the legacy `work_items` row, as `moveCardToBoard` does through the
//! shipped work-items storage (`boards/relocate.js:15-55`, `work-items/base.js:335-342`).

use chrono::{SubsecRound, Utc};
use serde_json::{Value, json};
use sqlx::{PgPool, types::Json};

use super::factory_feed_events::{Feed, bump_board_version};
use super::factory_intake_reroute_store::{PlannedMove, supersede};
use super::factory_legacy_commit::apply_stage_transition;

#[derive(sqlx::FromRow)]
struct LegacyCard {
    factory_project_id: String,
    board: Option<String>,
    revision: i32,
    stages: Json<Vec<Value>>,
    stage_history: Json<Vec<Value>>,
}

/// A reroute the planner has already decided: the card as read, and where it goes.
pub(super) struct LegacyMove<'a> {
    pub(super) id: &'a str,
    pub(super) revision: i64,
    pub(super) raw_board: Option<&'a str>,
    pub(super) to: &'a str,
    pub(super) to_phase: &'a str,
}

pub(super) async fn move_card(
    pool: &PgPool,
    org: &str,
    actor: &str,
    planned: &PlannedMove,
    feed: &Feed,
) -> Result<bool, sqlx::Error> {
    let planned = LegacyMove {
        id: planned.id(),
        revision: planned.revision(),
        raw_board: planned.raw_board(),
        to: planned.to(),
        to_phase: planned.to_phase(),
    };
    apply_move(pool, org, actor, &planned, feed).await
}

/// `expectedRevision` and `expectedBoard` are both checked by the conditional update; a
/// mismatch is `skipped` (relocate.js:44-48), reported here as `Ok(false)`.
/// The card is matched by org and id only, as `update()` does (work-items/base.js:3014-3024);
/// its project is the row's own `factory_project_id`.
pub(super) async fn apply_move(
    pool: &PgPool,
    org: &str,
    actor: &str,
    planned: &LegacyMove<'_>,
    feed: &Feed,
) -> Result<bool, sqlx::Error> {
    let mut tx = pool.begin().await?;
    let current: Option<LegacyCard> = sqlx::query_as(
        "SELECT board, revision, stages, stage_history, factory_project_id FROM work_items \
         WHERE org_id = $1 AND id = $2::uuid FOR UPDATE",
    )
    .bind(org)
    .bind(planned.id)
    .fetch_optional(&mut *tx)
    .await?;
    let Some(current) = current else {
        return Ok(false);
    };
    if i64::from(current.revision) != planned.revision
        || current.board.as_deref() != planned.raw_board
    {
        return Ok(false);
    }

    let project = current.factory_project_id;
    let now = Utc::now().trunc_subsecs(3);
    let mut history = current.stage_history.0;
    let new = [json!(planned.to_phase)];
    apply_stage_transition(&mut history, &current.stages.0, &new, actor, now);
    sqlx::query(
        "UPDATE work_items SET board = $3, stages = $4, stage_history = $5, \
           revision = revision + 1, updated_at = $6 \
         WHERE org_id = $1 AND id = $2::uuid",
    )
    .bind(org)
    .bind(planned.id)
    .bind(planned.to)
    .bind(Json(new))
    .bind(Json(history))
    .bind(now)
    .execute(&mut *tx)
    .await?;
    bump_board_version(&mut *tx, org, &project).await?;
    tx.commit().await?;

    feed.touch(&project);
    supersede(pool, org, &project, planned.id, feed).await?;
    Ok(true)
}

#[cfg(test)]
mod replay {
    use std::error::Error;
    use std::str::FromStr;

    use serde::Deserialize;
    use sqlx::{Connection, Executor, PgConnection, postgres::PgConnectOptions};

    use super::*;

    const SCHEMA: &str = include_str!("factory-legacy-reroute-schema.sql");
    const CASES: &str = include_str!("factory-legacy-reroute-cases.json");
    /// The generator's `userId` and org; each card's project is its row's `factory_project_id`.
    const ORG: &str = "org-a";
    const ACTOR: &str = "user-1";
    const INITIAL_PHASE: &str = "todo";

    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Input {
        id: String,
        expected_revision: i64,
        expected_board: Option<String>,
        target_board: String,
        target_stage: Option<String>,
    }

    #[derive(Deserialize)]
    struct Snapshot {
        work_items: Vec<Value>,
    }

    #[derive(Deserialize)]
    struct Recorded {
        name: String,
        input: Input,
        pre: Vec<Value>,
        concurrent: Option<String>,
        output: String,
        snapshot: Snapshot,
    }

    #[derive(Deserialize)]
    struct Oracle {
        cases: Vec<Recorded>,
    }

    /// `enteredAt` is wall-clock at recording; only that key is masked, so timestamps preserved in
    /// `stage_history` and `sessions` still compare exactly.
    fn normalize(value: Value) -> Value {
        match value {
            Value::Array(items) => Value::Array(items.into_iter().map(normalize).collect()),
            Value::Object(map) => Value::Object(
                map.into_iter()
                    .map(|(key, value)| {
                        let value = if key == "enteredAt" && value.is_string() {
                            Value::String("<ts>".into())
                        } else {
                            normalize(value)
                        };
                        (key, value)
                    })
                    .collect(),
            ),
            other => other,
        }
    }

    /// The columns the recorder snapshots; `work_items` timestamps are not part of the oracle.
    async fn work_items(pool: &PgPool) -> Result<Value, sqlx::Error> {
        let rows = sqlx::query_scalar::<_, Json<Value>>(
            "SELECT jsonb_build_object('id', id, 'org_id', org_id, \
               'factory_project_id', factory_project_id, 'board', board, 'stages', stages, \
               'stage_history', stage_history, 'sessions', sessions, 'revision', revision, \
               'parent_work_item_id', parent_work_item_id, 'title', title) \
             FROM work_items ORDER BY id",
        )
        .fetch_all(pool)
        .await?;
        Ok(normalize(Value::Array(
            rows.into_iter().map(|Json(row)| row).collect(),
        )))
    }

    /// Restores the recorded starting rows, every column included, so the replay matches the recording.
    async fn reset(pool: &PgPool, rows: &[Value]) -> Result<(), sqlx::Error> {
        sqlx::query("DELETE FROM work_items").execute(pool).await?;
        sqlx::query(
            "INSERT INTO work_items SELECT * FROM jsonb_populate_recordset(NULL::work_items, $1::jsonb)",
        )
        .bind(Json(rows))
        .execute(pool)
        .await?;
        Ok(())
    }

    #[tokio::test]
    #[ignore = "requires DATABASE_URL and SCARLETT_PARITY_DISPOSABLE_DB=yes for a fresh disposable database"]
    async fn replays_recorded_legacy_reroutes_against_a_disposable_database()
    -> Result<(), Box<dyn Error>> {
        let Ok(database_url) = std::env::var("DATABASE_URL") else {
            eprintln!("ignored: DATABASE_URL is absent; set it to a PostgreSQL server");
            return Ok(());
        };
        if std::env::var("SCARLETT_PARITY_DISPOSABLE_DB").as_deref() != Ok("yes") {
            eprintln!("ignored: set SCARLETT_PARITY_DISPOSABLE_DB=yes to opt in");
            return Ok(());
        }

        let name = format!("scarlett_legacy_reroute_{}", std::process::id());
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

        let oracle: Oracle = serde_json::from_str(CASES)?;
        assert!(!oracle.cases.is_empty(), "no recorded legacy reroute cases");
        let feed = Feed::default();
        for case in oracle.cases {
            reset(&pool, &case.pre).await?;
            if let Some(sql) = &case.concurrent {
                // The recorded SQL binds the card id as its only parameter; the id is a fixture
                // uuid, so it is inlined as a literal instead of binding text to a uuid column.
                let literal = format!("'{}'", case.input.id);
                sqlx::raw_sql(&sql.replace("$1", &literal))
                    .execute(&pool)
                    .await?;
            }
            match case.output.as_str() {
                // The planner refuses an uninstalled target before any write; no move happens.
                "unchanged" => {}
                "moved" | "skipped" => {
                    let planned = LegacyMove {
                        id: &case.input.id,
                        revision: case.input.expected_revision,
                        raw_board: case.input.expected_board.as_deref(),
                        to: &case.input.target_board,
                        to_phase: case.input.target_stage.as_deref().unwrap_or(INITIAL_PHASE),
                    };
                    let wrote = apply_move(&pool, ORG, ACTOR, &planned, &feed).await?;
                    assert_eq!(wrote, case.output == "moved", "case {}", case.name);
                }
                other => return Err(format!("case {}: unknown output {other}", case.name).into()),
            }
            assert_eq!(
                work_items(&pool).await?,
                normalize(Value::Array(case.snapshot.work_items)),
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
