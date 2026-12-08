//! Disposable-PostgreSQL proof for `file_work_card`: the Work card, its issue source and its
//! board row commit together or not at all, on the shipped public schema. Opt-in only: run by
//! rust/parity/factory-work-card-file-pg.sh with SCARLETT_PG_WORK_CARD_DISPOSABLE=yes.

use serde_json::{Map, Value, json};
use sqlx::{PgPool, postgres::PgPoolOptions};

use super::factory_metrics_storage::SplitWindow;
use super::factory_work_item_create_store::{Filing, Intent, Placement, RuleMaterialization, file_work_card};
use crate::fresh_schema::{StartupSchemaOutcome, ensure_public_schema};

const ORG: &str = "org-1";
const PROJECT: &str = "project-1";
const USER: &str = "alice";
const NIL_PARENT: &str = "00000000-0000-4000-8000-000000000000";

type Failure = Box<dyn std::error::Error>;

fn gitlab_issue(external: &str, title: Option<&str>, parent: Option<&str>) -> Map<String, Value> {
    let mut input = Map::new();
    input.insert("title".into(), title.map_or(Value::Null, |t| json!(t)));
    input.insert("description".into(), json!("filed from GitLab"));
    input.insert(
        "externalSource".into(),
        json!({
            "type": "issue",
            "integrationId": "gitlab",
            "externalId": external,
            "url": format!("https://gitlab.example/g/p/-/issues/{external}"),
        }),
    );
    if let Some(parent) = parent {
        input.insert("parentWorkItemId".into(), json!(parent));
    }
    input
}

async fn file(pool: &PgPool, window: &SplitWindow, input: Map<String, Value>) -> Result<Placement, super::factory_work_item_create_store::Error> {
    file_work_card(pool, window, ORG, USER, PROJECT, Intent::Manual, input).await
}

async fn row_counts(pool: &PgPool) -> Result<(i64, i64, i64), sqlx::Error> {
    sqlx::query_as(
        "SELECT (SELECT count(*) FROM factory_work_items), \
                (SELECT count(*) FROM factory_work_item_sources), \
                (SELECT count(*) FROM factory_board_items)",
    )
    .fetch_one(pool)
    .await
}

fn new_id(placement: Placement) -> Result<String, Failure> {
    match placement {
        Placement::Written(Filing::New(id)) => Ok(id),
        _ => Err("expected a new card".into()),
    }
}

fn is_reused(placement: &Placement) -> bool {
    matches!(placement, Placement::Written(Filing::Reused { .. }))
}

async fn card_snapshot(pool: &PgPool, card: &str) -> Result<(String, i64, String), sqlx::Error> {
    sqlx::query_as(
        "SELECT w.title, b.revision::bigint, b.updated_at::text FROM factory_board_items b \
         JOIN factory_work_items w ON w.id::text = b.work_item_id WHERE b.id::text = $1",
    )
    .bind(card)
    .fetch_one(pool)
    .await
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORK_CARD_DISPOSABLE=yes and SCARLETT_PG_WORK_CARD_TEST_URL on a fresh database"]
async fn file_work_card_is_one_transaction_on_the_shipped_schema() -> Result<(), Failure> {
    if std::env::var("SCARLETT_PG_WORK_CARD_DISPOSABLE").as_deref() != Ok("yes") {
        return Err("set SCARLETT_PG_WORK_CARD_DISPOSABLE=yes to opt in".into());
    }
    let url = std::env::var("SCARLETT_PG_WORK_CARD_TEST_URL")?;
    let pool = PgPoolOptions::new().max_connections(4).connect(&url).await?;
    {
        let mut conn = pool.acquire().await?;
        let outcome = ensure_public_schema(&mut conn).await?;
        assert!(matches!(outcome, StartupSchemaOutcome::Created { .. }), "database must start empty");
    }
    let window = SplitWindow::default();

    // Success: one card, one origin source, one work-board row, all durable.
    let first = new_id(file(&pool, &window, gitlab_issue("42", Some("Fix login"), None)).await?)?;
    let (title, project, source_key, role, board, created_by, stages, work_item_id): (
        String, String, String, String, String, String, String, String,
    ) = sqlx::query_as(
        "SELECT w.title, w.factory_project_id, s.source_key, s.role, b.board, b.created_by, \
                b.stages::text, b.work_item_id \
         FROM factory_board_items b \
         JOIN factory_work_items w ON w.id::text = b.work_item_id \
         JOIN factory_work_item_sources s ON s.work_item_id::text = w.id::text \
         WHERE b.id::text = $1",
    )
    .bind(&first)
    .fetch_one(&pool)
    .await?;
    assert_eq!(
        (title.as_str(), project.as_str(), source_key.as_str(), role.as_str(), board.as_str(), created_by.as_str(), stages.as_str()),
        ("Fix login", PROJECT, "gitlab:issue:42", "origin", "work", USER, r#"["intake"]"#),
    );
    assert!(!work_item_id.is_empty());
    assert_eq!(row_counts(&pool).await?, (1, 1, 1));

    // Repeat delivery of the same GitLab issue reuses the card and writes nothing.
    assert!(is_reused(&file(&pool, &window, gitlab_issue("42", Some("Fix login"), None)).await?));
    assert_eq!(row_counts(&pool).await?, (1, 1, 1));

    // A valid parent links the new card's board row to the existing card.
    let child = new_id(file(&pool, &window, gitlab_issue("60", Some("Child"), Some(&first))).await?)?;
    let parent_of_child: String = sqlx::query_scalar(
        "SELECT parent_board_item_id FROM factory_board_items WHERE id::text = $1",
    )
    .bind(&child)
    .fetch_one(&pool)
    .await?;
    assert_eq!(parent_of_child, first);
    assert_eq!(row_counts(&pool).await?, (2, 2, 2));

    // Concurrent delivery of the same issue: exactly one New and one Reused, one row set.
    let mut expected = (2, 2, 2);
    for (round, external) in ["43", "44", "45", "46", "47", "48", "49", "50"].into_iter().enumerate() {
        let title = format!("Concurrent {round}");
        let (a, b) = tokio::join!(
            file(&pool, &window, gitlab_issue(external, Some(&title), None)),
            file(&pool, &window, gitlab_issue(external, Some(&title), None)),
        );
        let (a, b) = (a?, b?);
        let news = [&a, &b].into_iter().filter(|p| matches!(p, Placement::Written(Filing::New(_)))).count();
        let reused = [&a, &b].into_iter().filter(|p| is_reused(p)).count();
        assert_eq!((news, reused), (1, 1), "round {round}");
        expected = (expected.0 + 1, expected.1 + 1, expected.2 + 1);
        assert_eq!(row_counts(&pool).await?, expected, "round {round}");
    }

    // Invalid parent: nothing is written and the transaction rolls back.
    let placement = file(&pool, &window, gitlab_issue("51", Some("Orphan"), Some(NIL_PARENT))).await?;
    assert!(matches!(placement, Placement::InvalidParent(_)));
    assert_eq!(row_counts(&pool).await?, expected);

    // NOT NULL violation on the work card (missing title) rolls back everything.
    let error = file(&pool, &window, gitlab_issue("52", None, None)).await.err().map(|e| e.to_string());
    assert!(error.as_deref().is_some_and(|m| m.contains("title")), "{error:?}");
    assert_eq!(row_counts(&pool).await?, expected);

    // Forced board-write failure after the work card and source are inserted: both roll back.
    sqlx::raw_sql(
        "CREATE FUNCTION fail_board_insert() RETURNS trigger LANGUAGE plpgsql AS \
         $$ BEGIN RAISE EXCEPTION 'forced board write failure'; END $$; \
         CREATE TRIGGER fail_board_insert BEFORE INSERT ON factory_board_items \
         FOR EACH ROW EXECUTE FUNCTION fail_board_insert();",
    )
    .execute(&pool)
    .await?;
    let error = file(&pool, &window, gitlab_issue("53", Some("Board fails"), None)).await.err().map(|e| e.to_string());
    assert!(error.as_deref().is_some_and(|m| m.contains("forced board write failure")), "{error:?}");
    assert_eq!(row_counts(&pool).await?, expected);
    sqlx::raw_sql(
        "DROP TRIGGER fail_board_insert ON factory_board_items; DROP FUNCTION fail_board_insert();",
    )
    .execute(&pool)
    .await?;

    // With the trigger gone, the same delivery files normally: the rollback left no partial card.
    let recovered = new_id(file(&pool, &window, gitlab_issue("53", Some("Board fails"), None)).await?)?;
    assert!(!recovered.is_empty());
    assert_eq!(row_counts(&pool).await?, (expected.0 + 1, expected.1 + 1, expected.2 + 1));

    // Rule materialization of a validated decision: board, stage, actor and key come from the
    // decision; no card number; a repeat delivery with preserve reuse changes nothing.
    let rule = RuleMaterialization::new("work".into(), "intake".into(), "gitlab:740:rt-open:issue-intake".into());
    let before = row_counts(&pool).await?;
    let ruled = new_id(
        file_work_card(&pool, &window, ORG, USER, PROJECT, Intent::Rule(&rule), gitlab_issue("54", Some("Rule card"), None))
            .await?,
    )?;
    let (created_by, stages, key, number): (String, String, Option<String>, Option<String>) = sqlx::query_as(
        "SELECT created_by, stages::text, metadata::jsonb ->> 'factoryRuleMaterializationKey', \
                metadata::jsonb ->> 'cardNumber' FROM factory_board_items WHERE id::text = $1",
    )
    .bind(&ruled)
    .fetch_one(&pool)
    .await?;
    assert_eq!(
        (created_by.as_str(), stages.as_str(), key.as_deref(), number.as_deref()),
        ("factory-rule-dispatcher", r#"["intake"]"#, Some("gitlab:740:rt-open:issue-intake"), None),
    );
    assert_eq!(row_counts(&pool).await?, (before.0 + 1, before.1 + 1, before.2 + 1));
    let snapshot = card_snapshot(&pool, &ruled).await?;
    let repeat = file_work_card(
        &pool,
        &window,
        ORG,
        USER,
        PROJECT,
        Intent::Rule(&rule),
        gitlab_issue("54", Some("Retitled by a later delivery"), None),
    )
    .await?;
    let Placement::Written(Filing::Reused { item: _, fields }) = &repeat else {
        return Err("expected a preserve reuse".into());
    };
    assert!(fields.is_empty());
    assert_eq!(card_snapshot(&pool, &ruled).await?, snapshot);
    assert_eq!(row_counts(&pool).await?, (before.0 + 1, before.1 + 1, before.2 + 1));
    Ok(())
}
