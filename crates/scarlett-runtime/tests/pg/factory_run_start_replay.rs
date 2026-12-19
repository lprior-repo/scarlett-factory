#[path = "support/mod.rs"]
mod support;

use std::error::Error;

use scarlett_runtime::pg::factory_run_start::{
    CardStore, NewWorkItem, RunStartContext, RunStartInput, WorkItemSession, prepare_run_start,
};
use serde_json::{Value, json};
use sqlx::{PgConnection, PgPool, Row};

type TestResult = Result<(), Box<dyn Error>>;

const FIXTURE: &str = include_str!("../../../../rust/parity/run-start-prepare.json");
const DDL: &str = "
CREATE TABLE factory_run_bindings (
    id uuid NOT NULL PRIMARY KEY,
    org_id text NOT NULL,
    factory_project_id text NOT NULL,
    work_item_id text NOT NULL,
    role text NOT NULL,
    thread_id text NOT NULL,
    resource_id text NOT NULL,
    session_id text NOT NULL,
    branch text NOT NULL,
    status text NOT NULL,
    created_at timestamptz NOT NULL,
    revoked_at timestamptz,
    stop_requested_at timestamptz
);
CREATE TABLE work_items (
    id text PRIMARY KEY,
    org_id text NOT NULL,
    factory_project_id text NOT NULL,
    title text NOT NULL,
    stages jsonb NOT NULL,
    board text
);
";

#[derive(Clone, Debug)]
struct TestCard {
    id: String,
    title: String,
    stages: Vec<String>,
    board: Option<String>,
}

struct TestCardStore;

impl CardStore for TestCardStore {
    type Card = TestCard;
    type Error = sqlx::Error;

    fn card_id(card: &Self::Card) -> &str {
        &card.id
    }

    fn is_unique_violation(error: &Self::Error) -> bool {
        error
            .as_database_error()
            .is_some_and(|error| error.code().as_deref() == Some("23505"))
    }

    async fn find_by_id(
        &self,
        conn: &mut PgConnection,
        ctx: &RunStartContext<'_>,
        id: &str,
    ) -> Result<Option<Self::Card>, Self::Error> {
        let row = sqlx::query(
            "SELECT id, title, stages, board FROM work_items
             WHERE id = $1 AND org_id = $2 AND factory_project_id = $3",
        )
        .bind(id)
        .bind(ctx.org_id)
        .bind(ctx.factory_project_id)
        .fetch_optional(conn)
        .await?;
        row.map(card_from_row).transpose()
    }

    async fn find_by_source_key(
        &self,
        _conn: &mut PgConnection,
        _ctx: &RunStartContext<'_>,
        _source_key: &str,
    ) -> Result<Option<Self::Card>, Self::Error> {
        Ok(None)
    }

    async fn update_sessions(
        &self,
        conn: &mut PgConnection,
        ctx: &RunStartContext<'_>,
        card_id: &str,
    ) -> Result<Self::Card, Self::Error> {
        self.find_by_id(conn, ctx, card_id)
            .await?
            .ok_or_else(|| sqlx::Error::RowNotFound)
    }

    async fn ensure_legacy_parent(
        &self,
        _conn: &mut PgConnection,
        _ctx: &RunStartContext<'_>,
        _parent_id: &str,
    ) -> Result<(), Self::Error> {
        Ok(())
    }

    async fn validate_parent(
        &self,
        _conn: &mut PgConnection,
        _ctx: &RunStartContext<'_>,
        _parent_id: &str,
    ) -> Result<(), Self::Error> {
        Ok(())
    }

    async fn insert(
        &self,
        conn: &mut PgConnection,
        ctx: &RunStartContext<'_>,
        item: &NewWorkItem,
        _source_key: Option<&str>,
    ) -> Result<Self::Card, Self::Error> {
        let id = "work-item-a";
        let stages = item.stages.clone().unwrap_or_default();
        sqlx::query(
            "INSERT INTO work_items (id, org_id, factory_project_id, title, stages, board)
             VALUES ($1, $2, $3, $4, $5, $6)",
        )
        .bind(id)
        .bind(ctx.org_id)
        .bind(ctx.factory_project_id)
        .bind(&item.title)
        .bind(json!(stages))
        .bind(&item.board)
        .execute(conn)
        .await?;
        Ok(TestCard {
            id: id.to_owned(),
            title: item.title.clone(),
            stages,
            board: item.board.clone(),
        })
    }
}

fn card_from_row(row: sqlx::postgres::PgRow) -> Result<TestCard, sqlx::Error> {
    let stages: Value = row.try_get("stages")?;
    Ok(TestCard {
        id: row.try_get("id")?,
        title: row.try_get("title")?,
        stages: stages
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .map(str::to_owned)
            .collect(),
        board: row.try_get("board")?,
    })
}

async fn snapshot(pool: &PgPool) -> Result<Value, sqlx::Error> {
    let bindings = sqlx::query(
        "SELECT role, thread_id, session_id, branch, status FROM factory_run_bindings
         WHERE org_id = 'org-run-start' AND factory_project_id = 'project-run-start'
         ORDER BY created_at, id",
    )
    .fetch_all(pool)
    .await?
    .into_iter()
    .map(|row| {
        Ok(json!({
            "role": row.try_get::<String, _>("role")?,
            "thread_id": row.try_get::<String, _>("thread_id")?,
            "session_id": row.try_get::<String, _>("session_id")?,
            "branch": row.try_get::<String, _>("branch")?,
            "status": row.try_get::<String, _>("status")?,
        }))
    })
    .collect::<Result<Vec<_>, sqlx::Error>>()?;
    let pending_starts = sqlx::query(
        "SELECT kickoff_key, message, status, attempts FROM factory_pending_starts
         WHERE org_id = 'org-run-start' AND factory_project_id = 'project-run-start'
         ORDER BY created_at, id",
    )
    .fetch_all(pool)
    .await?
    .into_iter()
    .map(|row| {
        Ok(json!({
            "kickoff_key": row.try_get::<String, _>("kickoff_key")?,
            "message": row.try_get::<Option<String>, _>("message")?,
            "status": row.try_get::<String, _>("status")?,
            "attempts": row.try_get::<i32, _>("attempts")?,
        }))
    })
    .collect::<Result<Vec<_>, sqlx::Error>>()?;
    Ok(json!({"bindings": bindings, "pendingStarts": pending_starts}))
}

fn captured_result(
    card: &TestCard,
    result: &scarlett_runtime::pg::factory_run_start::PreparedRunStart<TestCard>,
) -> Value {
    json!({
        "replayed": result.replayed,
        "item": {"title": card.title, "stages": card.stages, "board": card.board},
        "binding": {
            "role": result.binding.role,
            "status": "active",
            "branch": result.binding.branch,
            "sessionId": result.binding.session_id,
        },
        "pendingStart": {
            "kickoffKey": result.pending_start.kickoff_key,
            "status": result.pending_start.status,
            "attempts": result.pending_start.attempts,
        },
    })
}

#[tokio::test]
async fn prepare_run_start_matches_the_original_capture() -> TestResult {
    if std::env::var("SCARLETT_PARITY_DISPOSABLE_DB").as_deref() != Ok("yes") {
        return Err("SCARLETT_PARITY_DISPOSABLE_DB must be set to yes before this replay can use a database".into());
    }
    if std::env::var_os("SCARLETT_PG_TEST_URL").is_none() {
        return Err("SCARLETT_PG_TEST_URL must point to a disposable PostgreSQL database; this replay creates and drops a dedicated schema".into());
    }
    let (pool, schema) = support::factory_schema::fresh_factory_pool("start-prepare")
        .await?
        .ok_or("SCARLETT_PG_TEST_URL must point to a disposable PostgreSQL database")?;
    sqlx::raw_sql(DDL).execute(&pool).await?;
    let fixture: Value = serde_json::from_str(FIXTURE)?;
    assert_eq!(fixture["cases"].as_array().map(Vec::len), Some(3));
    let base_item = NewWorkItem {
        board: None,
        external_source: None,
        parent_work_item_id: None,
        title: "First card".into(),
        description: None,
        stages: Some(vec!["Plan".into(), "Build".into()]),
        metadata: None,
    };
    let session = WorkItemSession {
        session_id: "session-a".into(),
        branch: "branch-a".into(),
        thread_id: "thread-a".into(),
    };
    let base = RunStartInput {
        org_id: "org-run-start",
        factory_project_id: "project-run-start",
        user_id: "user-a",
        role: "build",
        session: &session,
        resource_id: "resource-a",
        kickoff_key: "kickoff-1",
        kickoff_message: Some("start"),
        expected_binding_id: None,
        work_item_id: None,
        work_item: &base_item,
        now_ms: 1_800_000_000_000,
    };

    for (index, name) in ["fresh-create", "replay-same-kickoff"]
        .into_iter()
        .enumerate()
    {
        let result = prepare_run_start(&pool, &TestCardStore, &base).await?;
        let expected = &fixture["cases"][index];
        assert_eq!(expected["name"], name);
        assert_eq!(captured_result(&result.card, &result), expected["result"]);
        assert_eq!(snapshot(&pool).await?, expected["db"]);
    }

    let superseded = RunStartInput {
        kickoff_key: "kickoff-2",
        expected_binding_id: Some("00000000-0000-4000-8000-0000000000b1"),
        work_item_id: Some("00000000-0000-4000-8000-0000000000c1"),
        ..base
    };
    let error = prepare_run_start(&pool, &TestCardStore, &superseded).await;
    assert!(matches!(
        error,
        Err(scarlett_runtime::pg::factory_run_start::PrepareRunStartError::Superseded)
    ));
    let expected = &fixture["cases"][2];
    assert_eq!(expected["name"], "superseded-expected-binding");
    assert_eq!(expected["error"], "superseded");
    assert_eq!(snapshot(&pool).await?, expected["db"]);

    support::factory_schema::drop_factory_schema(pool, &schema).await?;
    Ok(())
}
