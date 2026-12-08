//! Runs the store against a private disposable PostgreSQL database per test.
//!
//! Needs `FACTORY_RECONCILE_PG_ADMIN_URL`, a URL whose user may `CREATE DATABASE`. Without it every
//! test fails; nothing is skipped.

use std::collections::BTreeMap;
use std::fmt::Display;
use std::str::FromStr;
use std::sync::atomic::{AtomicU64, Ordering};

use factory_reconcile::issue_reconciler::WorkItemStore;
use factory_reconcile::kept_cards::{KeptStorage, Scope};
use factory_reconcile_pg::{PgWorkItemStore, SyncCardError, SyncCardRequest, sync_card_in};
use serde_json::{Value, json};
use sqlx::Row;
use sqlx::postgres::{PgConnectOptions, PgPool, PgPoolOptions};

static COUNTER: AtomicU64 = AtomicU64::new(0);

const DDL: &str = "
CREATE TABLE factory_projects (
    id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    org_id text NOT NULL,
    created_by text NOT NULL DEFAULT 'user',
    name text NOT NULL DEFAULT 'project',
    updated_at timestamptz NOT NULL DEFAULT now()
);
CREATE TABLE factory_board_items (
    id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    org_id text NOT NULL,
    factory_project_id text NOT NULL,
    work_item_id text NOT NULL UNIQUE,
    board text,
    stages jsonb NOT NULL DEFAULT '[\"todo\"]',
    metadata jsonb,
    revision integer NOT NULL DEFAULT 0,
    created_at timestamptz NOT NULL DEFAULT now(),
    updated_at timestamptz NOT NULL DEFAULT now(),
    changed_at timestamptz
);
CREATE TABLE factory_work_items (
    id uuid PRIMARY KEY,
    org_id text NOT NULL,
    factory_project_id text NOT NULL,
    title text NOT NULL,
    revision integer NOT NULL DEFAULT 1,
    created_at timestamptz NOT NULL DEFAULT now(),
    updated_at timestamptz NOT NULL DEFAULT now()
);
CREATE TABLE factory_work_item_sources (
    id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    org_id text NOT NULL,
    factory_project_id text NOT NULL,
    work_item_id text NOT NULL,
    provider text NOT NULL,
    integration_id text NOT NULL,
    source_type text NOT NULL,
    workspace_id text,
    external_id text NOT NULL,
    url text,
    metadata jsonb,
    role text,
    created_at timestamptz NOT NULL DEFAULT now(),
    key text,
    state text,
    labels jsonb NOT NULL DEFAULT '[]',
    author text,
    revision integer NOT NULL DEFAULT 1,
    synced_at timestamptz,
    updated_at timestamptz NOT NULL DEFAULT now(),
    UNIQUE (org_id, factory_project_id, provider, external_id)
);
";

fn err(error: impl Display) -> String {
    error.to_string()
}

/// A private database created for one test and dropped at its end.
struct Fixture {
    admin: PgPool,
    name: String,
    pool: PgPool,
}

impl Fixture {
    async fn new() -> Result<Self, String> {
        let url = std::env::var("FACTORY_RECONCILE_PG_ADMIN_URL")
            .map_err(|_| "set FACTORY_RECONCILE_PG_ADMIN_URL".to_owned())?;
        let admin = PgPoolOptions::new()
            .max_connections(1)
            .connect(&url)
            .await
            .map_err(err)?;
        let n = COUNTER.fetch_add(1, Ordering::SeqCst);
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_err(err)?
            .as_nanos();
        let name = format!("rsl_{}_{n}_{nanos}", std::process::id());
        sqlx::query(&format!("CREATE DATABASE \"{name}\""))
            .execute(&admin)
            .await
            .map_err(err)?;
        let options = PgConnectOptions::from_str(&url)
            .map_err(err)?
            .database(&name);
        let pool = PgPoolOptions::new()
            .max_connections(2)
            .connect_with(options)
            .await
            .map_err(err)?;
        sqlx::raw_sql(DDL).execute(&pool).await.map_err(err)?;
        Ok(Self { admin, name, pool })
    }

    async fn close(self) -> Result<(), String> {
        self.pool.close().await;
        sqlx::query(&format!("DROP DATABASE \"{}\" WITH (FORCE)", self.name))
            .execute(&self.admin)
            .await
            .map_err(err)?;
        self.admin.close().await;
        Ok(())
    }
}

async fn insert_board(
    pool: &PgPool,
    org: &str,
    project: &str,
    item: &str,
    board: Option<&str>,
    metadata: Option<Value>,
    created_at_epoch: i64,
) -> Result<(), String> {
    sqlx::query(
        "INSERT INTO factory_board_items \
         (org_id, factory_project_id, work_item_id, board, metadata, created_at, updated_at) \
         VALUES ($1, $2, $3, $4, $5, to_timestamp($6), to_timestamp($6))",
    )
    .bind(org)
    .bind(project)
    .bind(item)
    .bind(board)
    .bind(metadata)
    .bind(created_at_epoch)
    .execute(pool)
    .await
    .map(|_| ())
    .map_err(err)
}

#[allow(clippy::too_many_arguments)]
async fn insert_source(
    pool: &PgPool,
    org: &str,
    project: &str,
    item: &str,
    integration: &str,
    source_type: &str,
    external_id: &str,
    metadata: Option<Value>,
    role: Option<&str>,
) -> Result<(), String> {
    sqlx::query(
        "INSERT INTO factory_work_item_sources \
         (org_id, factory_project_id, work_item_id, provider, integration_id, source_type, \
          workspace_id, external_id, url, metadata, role) \
         VALUES ($1, $2, $3, $4, $4, $5, 'acme', $6, 'https://example.test/x', $7, $8)",
    )
    .bind(org)
    .bind(project)
    .bind(item)
    .bind(integration)
    .bind(source_type)
    .bind(external_id)
    .bind(metadata)
    .bind(role)
    .execute(pool)
    .await
    .map(|_| ())
    .map_err(err)
}

fn scope(org: &str, project: &str) -> Scope {
    Scope {
        org_id: org.to_owned(),
        factory_project_id: project.to_owned(),
    }
}

fn patch(entries: &[(&str, Option<Value>)]) -> BTreeMap<String, Option<Value>> {
    entries
        .iter()
        .map(|(key, value)| ((*key).to_owned(), value.clone()))
        .collect()
}

async fn board_row(pool: &PgPool, item: &str) -> Result<(Option<Value>, i32), String> {
    let row =
        sqlx::query("SELECT metadata, revision FROM factory_board_items WHERE work_item_id = $1")
            .bind(item)
            .fetch_one(pool)
            .await
            .map_err(err)?;
    Ok((
        row.try_get("metadata").map_err(err)?,
        row.try_get("revision").map_err(err)?,
    ))
}

#[tokio::test]
async fn lists_projects_newest_first_across_orgs() -> Result<(), String> {
    let fixture = Fixture::new().await?;
    for (org, name, days_ago) in [
        ("org-a", "old", 3),
        ("org-b", "mid", 2),
        ("org-a", "new", 1),
    ] {
        sqlx::query(
            "INSERT INTO factory_projects (org_id, name, updated_at) \
             VALUES ($1, $2, now() - make_interval(days => $3))",
        )
        .bind(org)
        .bind(name)
        .bind(days_ago)
        .execute(&fixture.pool)
        .await
        .map_err(err)?;
    }
    let store = PgWorkItemStore::new(fixture.pool.clone());
    let projects = store.list_projects().await?;
    let pairs: Vec<(String, String)> = projects
        .into_iter()
        .map(|project| (project.org_id, project.id))
        .collect();
    let ids: Vec<&str> = pairs.iter().map(|(org, _)| org.as_str()).collect();
    assert_eq!(ids, ["org-a", "org-b", "org-a"]);
    fixture.close().await
}

#[tokio::test]
async fn shared_cards_stay_inside_their_org_and_project() -> Result<(), String> {
    let fixture = Fixture::new().await?;
    let pool = &fixture.pool;
    insert_board(
        pool,
        "org-a",
        "p1",
        "a-item",
        None,
        Some(json!({"note": "kept"})),
        100,
    )
    .await?;
    insert_board(pool, "org-a", "p2", "a-other", None, None, 100).await?;
    insert_board(pool, "org-b", "p1", "b-item", None, None, 100).await?;
    let store = PgWorkItemStore::new(pool.clone());

    let cards = store.list_shared_cards(&scope("org-a", "p1")).await?;
    let ids: Vec<&str> = cards.iter().map(|card| card.id.as_str()).collect();
    assert_eq!(ids, ["a-item"]);
    assert_eq!(cards[0].metadata.get("note"), Some(&json!("kept")));
    assert_eq!(cards[0].external_source, None);
    assert_eq!(cards[0].stages, ["todo"]);
    fixture.close().await
}

#[tokio::test]
async fn github_card_maps_its_origin_source_and_hides_provider_keys() -> Result<(), String> {
    let fixture = Fixture::new().await?;
    let pool = &fixture.pool;
    insert_board(
        pool,
        "org-a",
        "p1",
        "item",
        Some("work"),
        Some(json!({"note": "kept", "state": "board"})),
        100,
    )
    .await?;
    insert_source(
        pool,
        "org-a",
        "p1",
        "item",
        "github",
        "issue",
        "issue:acme:42",
        Some(json!({"draft": true})),
        Some("attached"),
    )
    .await?;
    insert_source(
        pool,
        "org-a",
        "p1",
        "item",
        "github",
        "issue",
        "issue:acme:7",
        Some(json!({"headBranch": "main"})),
        None,
    )
    .await?;
    let store = PgWorkItemStore::new(pool.clone());

    let cards = store.list_shared_cards(&scope("org-a", "p1")).await?;
    let card = cards.first().ok_or("no card")?;
    let source = card.external_source.as_ref().ok_or("no external source")?;
    assert_eq!(source["externalId"], json!("7"));
    assert_eq!(source["workspaceId"], json!("acme"));
    assert_eq!(card.board.as_deref(), Some("work"));
    assert_eq!(card.metadata.get("note"), Some(&json!("kept")));
    assert!(!card.metadata.contains_key("state"));
    assert_eq!(
        card.work_item_metadata.get("headBranch"),
        Some(&json!("main"))
    );
    fixture.close().await
}

#[tokio::test]
async fn get_is_scoped_to_the_org() -> Result<(), String> {
    let fixture = Fixture::new().await?;
    let pool = &fixture.pool;
    insert_board(pool, "org-a", "p1", "item", None, None, 100).await?;
    let store = PgWorkItemStore::new(pool.clone());
    assert!(store.get("org-a", "item").await?.is_some());
    assert_eq!(store.get("org-b", "item").await?, None);
    assert_eq!(store.get("org-a", "missing").await?, None);
    fixture.close().await
}

#[tokio::test]
async fn factory_sync_merges_removes_and_always_bumps_revision() -> Result<(), String> {
    let fixture = Fixture::new().await?;
    let pool = &fixture.pool;
    insert_board(
        pool,
        "org-a",
        "p1",
        "item",
        None,
        Some(json!({"a": 1, "b": 2})),
        100,
    )
    .await?;
    let store = PgWorkItemStore::new(pool.clone());

    store
        .sync_card(
            "org-a",
            "item",
            "user",
            patch(&[("a", Some(json!(9))), ("b", None), ("c", Some(json!("x")))]),
        )
        .await?;
    assert_eq!(
        board_row(pool, "item").await?,
        (Some(json!({"a": 9, "c": "x"})), 1)
    );

    store
        .sync_card("org-a", "item", "user", BTreeMap::new())
        .await?;
    assert_eq!(
        board_row(pool, "item").await?,
        (Some(json!({"a": 9, "c": "x"})), 2)
    );
    fixture.close().await
}

#[tokio::test]
async fn title_and_revision_checks_apply_to_the_work_item_and_board() -> Result<(), String> {
    let fixture = Fixture::new().await?;
    let pool = &fixture.pool;
    let id = "6f1d2c3a-0000-4000-8000-000000000001";
    sqlx::query(
        "INSERT INTO factory_work_items (id, org_id, factory_project_id, title) \
         VALUES ($1::uuid, 'org-a', 'p1', 'old')",
    )
    .bind(id)
    .execute(pool)
    .await
    .map_err(err)?;
    insert_board(pool, "org-a", "p1", id, None, Some(json!({"a": 1})), 100).await?;
    let store = PgWorkItemStore::new(pool.clone());

    let stale = store
        .sync_card_request(
            "org-a",
            id,
            SyncCardRequest {
                title: Some("new".into()),
                expected_revision: Some(7),
                ..SyncCardRequest::default()
            },
        )
        .await;
    assert!(matches!(stale, Err(SyncCardError::Conflict("revision"))));
    assert_eq!(board_row(pool, id).await?, (Some(json!({"a": 1})), 0));

    store
        .sync_card_request(
            "org-a",
            id,
            SyncCardRequest {
                title: Some("new".into()),
                expected_revision: Some(0),
                ..SyncCardRequest::default()
            },
        )
        .await
        .map_err(|error| format!("{error:?}"))?;
    assert_eq!(board_row(pool, id).await?, (Some(json!({"a": 1})), 1));
    let title: String =
        sqlx::query_scalar("SELECT title FROM factory_work_items WHERE id::text = $1")
            .bind(id)
            .fetch_one(pool)
            .await
            .map_err(err)?;
    assert_eq!(title, "new");
    fixture.close().await
}

#[tokio::test]
async fn sync_card_in_writes_nothing_when_the_callers_transaction_rolls_back() -> Result<(), String>
{
    let fixture = Fixture::new().await?;
    let pool = &fixture.pool;
    let id = "6f1d2c3a-0000-4000-8000-000000000002";
    sqlx::query(
        "INSERT INTO factory_work_items (id, org_id, factory_project_id, title) \
         VALUES ($1::uuid, 'org-a', 'p1', 'old')",
    )
    .bind(id)
    .execute(pool)
    .await
    .map_err(err)?;
    insert_board(pool, "org-a", "p1", id, None, Some(json!({"a": 1})), 100).await?;
    let mut tx = pool.begin().await.map_err(err)?;
    sync_card_in(
        &mut tx,
        "org-a",
        id,
        SyncCardRequest {
            metadata: patch(&[("note", Some(json!("x")))]),
            title: Some("new".into()),
            ..SyncCardRequest::default()
        },
    )
    .await
    .map_err(|error| format!("{error:?}"))?;
    tx.rollback().await.map_err(err)?;
    assert_eq!(board_row(pool, id).await?, (Some(json!({"a": 1})), 0));
    let title: String =
        sqlx::query_scalar("SELECT title FROM factory_work_items WHERE id::text = $1")
            .bind(id)
            .fetch_one(pool)
            .await
            .map_err(err)?;
    assert_eq!(title, "old");
    fixture.close().await
}

#[tokio::test]
async fn provider_sync_writes_only_board_keys_that_change() -> Result<(), String> {
    let fixture = Fixture::new().await?;
    let pool = &fixture.pool;
    insert_board(
        pool,
        "org-a",
        "p1",
        "item",
        None,
        Some(json!({"note": "kept"})),
        100,
    )
    .await?;
    insert_source(
        pool,
        "org-a",
        "p1",
        "item",
        "github",
        "issue",
        "issue:acme:1",
        None,
        None,
    )
    .await?;
    let store = PgWorkItemStore::new(pool.clone());

    store
        .sync_card(
            "org-a",
            "item",
            "user",
            patch(&[("note", Some(json!("kept")))]),
        )
        .await?;
    assert_eq!(
        board_row(pool, "item").await?,
        (Some(json!({"note": "kept"})), 0)
    );

    store
        .sync_card(
            "org-a",
            "item",
            "user",
            patch(&[("note", Some(json!("new")))]),
        )
        .await?;
    assert_eq!(
        board_row(pool, "item").await?,
        (Some(json!({"note": "new"})), 1)
    );

    store
        .sync_card("org-a", "item", "user", patch(&[("note", None)]))
        .await?;
    assert_eq!(board_row(pool, "item").await?, (Some(json!({})), 2));
    fixture.close().await
}

#[tokio::test]
async fn provider_owned_key_writes_the_source_and_leaves_the_board() -> Result<(), String> {
    let fixture = Fixture::new().await?;
    let pool = &fixture.pool;
    insert_board(
        pool,
        "org-a",
        "p1",
        "item",
        None,
        Some(json!({"note": "kept"})),
        100,
    )
    .await?;
    insert_source(
        pool,
        "org-a",
        "p1",
        "item",
        "github",
        "issue",
        "issue:acme:1",
        None,
        None,
    )
    .await?;
    let store = PgWorkItemStore::new(pool.clone());

    store
        .sync_card(
            "org-a",
            "item",
            "user",
            patch(&[("draft", Some(json!(true)))]),
        )
        .await?;

    assert_eq!(
        board_row(pool, "item").await?,
        (Some(json!({"note": "kept"})), 0)
    );
    let row = sqlx::query(
        "SELECT metadata, revision, synced_at IS NOT NULL AS synced, \
                (SELECT changed_at IS NOT NULL FROM factory_board_items \
                 WHERE work_item_id = 'item') AS changed \
         FROM factory_work_item_sources WHERE work_item_id = 'item'",
    )
    .fetch_one(pool)
    .await
    .map_err(err)?;
    let metadata: Option<Value> = row.try_get("metadata").map_err(err)?;
    assert_eq!(
        metadata.as_ref().and_then(|m| m.get("draft")),
        Some(&json!(true))
    );
    assert_eq!(row.try_get::<i32, _>("revision").map_err(err)?, 2);
    assert!(row.try_get::<bool, _>("synced").map_err(err)?);
    assert!(row.try_get::<bool, _>("changed").map_err(err)?);
    fixture.close().await
}

#[tokio::test]
async fn non_github_source_fails_closed_on_read_and_write() -> Result<(), String> {
    let fixture = Fixture::new().await?;
    let pool = &fixture.pool;
    insert_board(
        pool,
        "org-a",
        "p1",
        "item",
        None,
        Some(json!({"note": "kept"})),
        100,
    )
    .await?;
    insert_source(
        pool,
        "org-a",
        "p1",
        "item",
        "linear",
        "issue",
        "issue:acme:1",
        None,
        None,
    )
    .await?;
    let store = PgWorkItemStore::new(pool.clone());

    assert!(
        store
            .list_shared_cards(&scope("org-a", "p1"))
            .await
            .is_err_and(|m| m.starts_with("gap:"))
    );
    let result = store
        .sync_card(
            "org-a",
            "item",
            "user",
            patch(&[("note", Some(json!("new")))]),
        )
        .await;
    assert!(result.is_err_and(|m| m.starts_with("gap:")));
    assert_eq!(
        board_row(pool, "item").await?,
        (Some(json!({"note": "kept"})), 0)
    );
    fixture.close().await
}

#[tokio::test]
async fn legacy_review_board_fails_closed() -> Result<(), String> {
    let fixture = Fixture::new().await?;
    let pool = &fixture.pool;
    insert_board(pool, "org-a", "p1", "item", Some("review"), None, 100).await?;
    let store = PgWorkItemStore::new(pool.clone());
    assert!(
        store
            .list_shared_cards(&scope("org-a", "p1"))
            .await
            .is_err_and(|m| m.starts_with("gap:"))
    );
    fixture.close().await
}

#[tokio::test]
async fn sync_of_a_missing_card_is_a_no_op() -> Result<(), String> {
    let fixture = Fixture::new().await?;
    let store = PgWorkItemStore::new(fixture.pool.clone());
    store
        .sync_card("org-a", "missing", "user", patch(&[("a", Some(json!(1)))]))
        .await?;
    let rows = sqlx::query("SELECT count(*) AS n FROM factory_board_items")
        .fetch_one(&fixture.pool)
        .await
        .map_err(err)?;
    assert_eq!(rows.try_get::<i64, _>("n").map_err(err)?, 0);
    fixture.close().await
}

#[tokio::test]
async fn database_fault_during_write_changes_nothing() -> Result<(), String> {
    let fixture = Fixture::new().await?;
    let pool = &fixture.pool;
    insert_board(
        pool,
        "org-a",
        "p1",
        "item",
        None,
        Some(json!({"a": 1})),
        100,
    )
    .await?;
    sqlx::raw_sql(
        "CREATE FUNCTION fail_update() RETURNS trigger LANGUAGE plpgsql AS \
         $$ BEGIN RAISE EXCEPTION 'injected fault'; END $$; \
         CREATE TRIGGER fail_board_update BEFORE UPDATE ON factory_board_items \
         FOR EACH ROW EXECUTE FUNCTION fail_update();",
    )
    .execute(pool)
    .await
    .map_err(err)?;
    let store = PgWorkItemStore::new(pool.clone());

    let result = store
        .sync_card("org-a", "item", "user", patch(&[("a", Some(json!(2)))]))
        .await;
    assert!(result.is_err_and(|m| m.contains("injected fault")));
    assert_eq!(board_row(pool, "item").await?, (Some(json!({"a": 1})), 0));
    fixture.close().await
}
