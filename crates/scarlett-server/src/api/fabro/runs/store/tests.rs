use std::str::FromStr;

use scarlett_runtime::api_runs::{self, Identity as RuntimeIdentity, Start};
use serde_json::json;
use sqlx::PgPool;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use uuid::Uuid;

use crate::units::fabro::runs::access::Scope;
use crate::units::fabro::runs::codec::RunId;
use crate::units::fabro::runs::port::{
    ArchiveOutcome, BoardColumn, Deletion, Direction, ListQuery, Resolution, Settings, Sort,
    StoreError,
};
use crate::units::fabro::runs::shape::RunStatus;
use super::{PgRunStore, RunStore as _};

const SOURCE: &str = "finish: done\nnodes:\n  done:\n    step: noop\n    config: {}\n";
const MIGRATION: &str = include_str!("../../../../../../../migrations/0100-api-runs.sql");

async fn pool() -> Result<PgPool, Box<dyn std::error::Error>> {
    assert_eq!(
        std::env::var("SCARLETT_TEST_DISPOSABLE_DB").as_deref(),
        Ok("yes"),
        "SCARLETT_TEST_DISPOSABLE_DB must be yes"
    );
    let url = std::env::var("SCARLETT_PG_TEST_URL")?;
    let base = PgConnectOptions::from_str(&url)?;
    assert!(base.get_host().eq_ignore_ascii_case("localhost") || base.get_host() == "127.0.0.1");
    let admin = PgPoolOptions::new()
        .max_connections(1)
        .connect_with(base.clone().database("postgres"))
        .await?;
    let database = format!("scarlett_fb04_{}", Uuid::new_v4().simple());
    sqlx::query(&format!("CREATE DATABASE \"{database}\""))
        .execute(&admin)
        .await?;
    let pool = PgPoolOptions::new()
        .max_connections(8)
        .connect_with(base.database(&database))
        .await?;
    scarlett_runtime::flow::owner::install(&pool).await?;
    sqlx::raw_sql(MIGRATION).execute(&pool).await?;
    Ok(pool)
}

fn make_scope(org: &str, project: Uuid) -> Scope {
    Scope::new(org, project)
}

fn runtime_scope(scope: &Scope) -> api_runs::Scope {
    api_runs::Scope::new(scope.org(), scope.project().to_string())
        .unwrap_or_else(|error| panic!("scope: {error}"))
}

fn id(run: &api_runs::Run) -> RunId {
    RunId::from_u128(run.id.as_u128())
}

async fn start(pool: &PgPool, scope: &Scope, key: &str, title: &str) -> api_runs::Run {
    api_runs::start(
        pool,
        &runtime_scope(scope),
        Start {
            identity: RuntimeIdentity::Key(key.to_owned()),
            source: SOURCE.to_owned(),
            context: json!({
                "goal": "verify adapter",
                "repository_origin_url": "https://github.com/acme/widgets.git"
            }),
            title: title.to_owned(),
            parent: None,
            labels: json!({"env": "test"}),
            settings: json!({"retries": 2}),
            alias: None,
        },
    )
    .await
    .unwrap_or_else(|error| panic!("start: {error}"))
}

async fn succeed(pool: &PgPool, scope: &Scope, run: &api_runs::Run) {
    sqlx::query("UPDATE flow.run SET status = 'success', finished_at = now() WHERE run_id = $1 AND project_id = $2")
        .bind(run.id)
        .bind(scope.project().to_string())
        .execute(pool)
        .await
        .unwrap_or_else(|error| panic!("terminal status: {error}"));
}

#[tokio::test]
#[ignore = "requires SCARLETT_TEST_DISPOSABLE_DB=yes and disposable loopback SCARLETT_PG_TEST_URL"]
async fn postgres_store_enforces_scope_and_run_lifecycle() -> Result<(), Box<dyn std::error::Error>>
{
    let pool = pool().await?;
    let store = PgRunStore::new(pool.clone());
    let project = Uuid::new_v4();
    let other_project = Uuid::new_v4();
    let scope = make_scope("org", project);
    let foreign = make_scope("org", other_project);
    let first = start(&pool, &scope, "first", "beta").await;
    let second = start(&pool, &scope, "second", "Alpha").await;
    succeed(&pool, &scope, &second).await;

    assert_eq!(
        store.get(&foreign, id(&first)).await.unwrap_err(),
        StoreError::NotFound
    );
    assert_eq!(
        store
            .get(&make_scope("other", project), id(&first))
            .await
            .unwrap_err(),
        StoreError::NotFound
    );
    assert_eq!(
        store.settings(&scope, id(&first)).await?,
        Settings::Stored(json!({"retries": 2}))
    );
    let renamed = store.set_title(&scope, id(&first), "Beta renamed").await?;
    assert_eq!(renamed.run.title, "Beta renamed");
    assert_eq!(renamed.run.goal, "verify adapter");
    assert_eq!(
        renamed.run.repository_origin_url.as_deref(),
        Some("https://github.com/acme/widgets.git")
    );

    let query = ListQuery {
        limit: 1,
        sort: Sort::Title,
        direction: Direction::Asc,
        ..ListQuery::default()
    };
    let page = store.list(&scope, &query).await?;
    assert_eq!(page.total, 2);
    assert_eq!(page.runs.len(), 1);
    assert_eq!(page.runs[0].run.id, id(&second));
    let page = store
        .list(&scope, &ListQuery { offset: 1, ..query })
        .await?;
    assert_eq!(page.runs[0].run.id, id(&first));

    match store.resolve(&scope, "FINISH").await? {
        Resolution::Found(view) => assert_eq!(view.run.id, id(&second)),
        other => panic!("unexpected resolution: {other:?}"),
    }
    match store.resolve(&scope, &id(&first).to_string()[..12]).await? {
        Resolution::Found(view) => assert_eq!(view.run.id, id(&first)),
        other => panic!("unexpected resolution: {other:?}"),
    }
    assert!(matches!(
        store
            .resolve(&scope, &id(&first).to_string().to_lowercase())
            .await?,
        Resolution::Missing
    ));

    assert_eq!(
        store
            .link_parent(&scope, id(&first), id(&first))
            .await
            .unwrap_err(),
        StoreError::SelfParent
    );
    let missing = RunId::from_u128(u128::MAX);
    assert_eq!(
        store
            .link_parent(&scope, id(&first), missing)
            .await
            .unwrap_err(),
        StoreError::ParentNotFound
    );
    store.link_parent(&scope, id(&first), id(&second)).await?;
    assert_eq!(
        store
            .link_parent(&scope, id(&second), id(&first))
            .await
            .unwrap_err(),
        StoreError::Cycle
    );
    assert_eq!(store.get(&scope, id(&second)).await?.children, 1);
    store.unlink_parent(&scope, id(&first)).await?;

    assert_eq!(
        store.archive(&scope, id(&first)).await.unwrap_err(),
        StoreError::Active(RunStatus::Running)
    );
    assert_eq!(
        store.delete(&scope, id(&first), false).await.unwrap_err(),
        StoreError::Active(RunStatus::Running)
    );
    succeed(&pool, &scope, &first).await;
    let (outcome, _) = store.archive(&scope, id(&first)).await?;
    assert_eq!(outcome, ArchiveOutcome::Archived);
    let (outcome, _) = store.archive(&scope, id(&first)).await?;
    assert_eq!(outcome, ArchiveOutcome::AlreadyArchived);
    let archived = store
        .list(
            &scope,
            &ListQuery {
                columns: vec![BoardColumn::Archived],
                ..ListQuery::default()
            },
        )
        .await?;
    assert_eq!(archived.total, 1);
    let (outcome, _) = store.unarchive(&scope, id(&first)).await?;
    assert_eq!(outcome, ArchiveOutcome::Unarchived);
    let (outcome, _) = store.unarchive(&scope, id(&first)).await?;
    assert_eq!(outcome, ArchiveOutcome::NotArchived);

    assert_eq!(
        store.delete(&scope, id(&first), false).await?,
        Deletion::Deleted
    );
    assert_eq!(
        store.delete(&scope, id(&first), false).await?,
        Deletion::AlreadyAbsent
    );
    assert_eq!(
        store.settings(&scope, id(&first)).await.unwrap_err(),
        StoreError::NotFound
    );
    Ok(())
}
