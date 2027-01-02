use std::str::FromStr;

use scarlett_runtime::api_runs::{self, Identity as RuntimeIdentity, Start};
use serde_json::json;
use sqlx::PgPool;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use uuid::Uuid;

use crate::units::run_api::runs::access::Scope;
use crate::units::run_api::runs::codec::RunId;
use crate::units::run_api::runs::port::{
    ArchiveOutcome, BoardColumn, Deletion, Direction, ListQuery, Resolution, Settings, Sort,
    StoreError,
};
use crate::units::run_api::runs::shape::RunStatus;
use super::{PgRunStore, RunStore as _};

const SOURCE: &str = "finish: done\nnodes:\n  done:\n    step: noop\n    config: {}\n";
const MIGRATIONS: &[&str] = &[
    include_str!("../../../../../../../migrations/0100-api-runs.sql"),
    include_str!("../../../../../../../migrations/0120-api-workflow-versions.sql"),
    include_str!("../../../../../../../migrations/0537-run-definition-models.sql"),
    include_str!("../../../../../../../migrations/0170-fb12-catalog.sql"),
    include_str!("../../../../../../../migrations/0456-run-admission.sql"),
    include_str!("../../../../../../../migrations/0454-fb11-automations.sql"),
    include_str!("../../../../../../../migrations/0457-fb11-automation-provenance.sql"),
];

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
    let database = format!("scarlett_run_listing_{}", Uuid::new_v4().simple());
    sqlx::query(&format!("CREATE DATABASE \"{database}\""))
        .execute(&admin)
        .await?;
    let pool = PgPoolOptions::new()
        .max_connections(8)
        .connect_with(base.database(&database))
        .await?;
    scarlett_runtime::flow::owner::install(&pool).await?;
    for migration in MIGRATIONS {
        sqlx::raw_sql(migration).execute(&pool).await?;
    }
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

async fn insert_definition(
    pool: &PgPool,
    scope: &Scope,
    run: &api_runs::Run,
    version: &[u8; 32],
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT INTO public.scarlett_api_workflow_versions
         (org, project_id, workflow_version_id, entrypoint, workflow_name, workflow_slug,
          canonical_bytes, dependencies)
         VALUES ($1, $2, $3, 'workflows/release.yaml', 'Release', 'release', $4, '{}')",
    )
    .bind(scope.org())
    .bind(scope.project())
    .bind(version.as_slice())
    .bind(b"finish: done\nnodes:\n  done:\n    step: noop\n".as_slice())
    .execute(pool)
    .await?;
    sqlx::query(
        "INSERT INTO public.scarlett_api_run_definitions
         (org, project_id, run_id, workflow_version_id, workflow_name, workflow_slug,
          entrypoint, source, graph_name, node_count, edge_count, title, goal, target,
          environment_id, labels, created_by, native_run_id)
         VALUES ($1, $2, $3, $4, 'Release', 'release', 'workflows/release.yaml', $5,
                 'release-graph', 3, 2, $6, 'ship it', '{}', 'production',
                 '{\"team\":\"release\"}', $7, $8)",
    )
    .bind(scope.org())
    .bind(scope.project())
    .bind(id(run).to_string())
    .bind(version.as_slice())
    .bind(SOURCE)
    .bind(&run.title)
    .bind(json!({"kind": "user", "login": "octocat"}))
    .bind(run.id)
    .execute(pool)
    .await?;
    Ok(())
}

#[tokio::test]
#[ignore = "requires SCARLETT_TEST_DISPOSABLE_DB=yes and disposable loopback SCARLETT_PG_TEST_URL"]
async fn postgres_store_reads_scoped_definition_automation_and_events()
-> Result<(), Box<dyn std::error::Error>> {
    let pool = pool().await?;
    let store = PgRunStore::new(pool.clone());
    let project = Uuid::new_v4();
    let scope = make_scope("org", project);
    let foreign = make_scope("org", Uuid::new_v4());
    let run = start(&pool, &scope, "metadata", "metadata").await;
    let legacy = start(&pool, &scope, "legacy", "legacy").await;
    let version = [7_u8; 32];
    insert_definition(&pool, &scope, &run, &version).await?;
    insert_definition(&pool, &foreign, &run, &[8_u8; 32]).await?;
    sqlx::query(
        "INSERT INTO public.scarlett_api_automation_runs
         (org, project, automation_id, run_id, trigger_id, automation_name,
          workflow_source_json, workflow_source_resolved_sha)
         VALUES ($1, $2, 'nightly', $3, 'trigger-1', 'Nightly',
                 '{\"repo\":\"acme/widgets\",\"branch\":\"main\",\"tag\":\"v1\"}', $4)",
    )
    .bind(scope.org())
    .bind(scope.project().to_string())
    .bind(run.id)
    .bind("a".repeat(40))
    .execute(&pool)
    .await?;
    sqlx::query(
        "INSERT INTO public.scarlett_api_automation_runs
         (org, project, automation_id, run_id, trigger_id, automation_name,
          workflow_source_json, workflow_source_resolved_sha)
         VALUES ($1, $2, 'incomplete', $3, 'trigger-2', 'Incomplete',
                 '{\"repo\":\"acme/widgets\"}', $4)",
    )
    .bind(scope.org())
    .bind(scope.project().to_string())
    .bind(legacy.id)
    .bind("b".repeat(40))
    .execute(&pool)
    .await?;
    sqlx::query(
        "INSERT INTO flow.record (run_id, execution, first_seq, count, body, recorded_at)
         VALUES ($1, 0, 1, 1, '\\x00', '2027-01-02T03:04:05Z')",
    )
    .bind(run.id)
    .execute(&pool)
    .await?;

    let view = store.get(&scope, id(&run)).await?;
    assert_eq!(view.run.workflow_name.as_deref(), Some("Release"));
    assert_eq!(view.run.workflow_slug.as_deref(), Some("release"));
    assert_eq!(view.run.graph_name.as_deref(), Some("release-graph"));
    assert_eq!(view.run.node_count, Some(3));
    assert_eq!(view.run.edge_count, Some(2));
    assert_eq!(view.run.goal, "ship it");
    assert_eq!(view.run.labels, json!({"team": "release"}));
    assert_eq!(
        view.run.created_by,
        Some(json!({"kind": "user", "login": "octocat"}))
    );
    assert_eq!(
        view.run.automation,
        Some(json!({
            "id": "nightly",
            "name": "Nightly",
            "trigger_id": "trigger-1",
            "workflow_source": {
                "repo": "acme/widgets",
                "branch": "main",
                "tag": "v1",
                "resolved_sha": "a".repeat(40),
            }
        }))
    );
    assert_eq!(
        view.run.last_event_at,
        Some(jiff::Timestamp::from_str("2027-01-02T03:04:05Z")?)
    );

    let legacy = store.get(&scope, id(&legacy)).await?;
    assert_eq!(legacy.run.created_by, None);
    assert_eq!(legacy.run.node_count, Some(1));
    assert_eq!(legacy.run.edge_count, Some(0));
    assert_eq!(legacy.run.graph_name, None);
    assert_eq!(legacy.run.last_event_at, None);
    assert_eq!(
        legacy
            .run
            .automation
            .and_then(|automation| { automation.get("workflow_source").cloned() }),
        Some(serde_json::Value::Null)
    );

    let page = store.list(&scope, &ListQuery::default()).await?;
    assert_eq!(page.total, 2);
    let listed = page
        .runs
        .iter()
        .find(|view| view.run.id == id(&run))
        .ok_or("missing listed run")?;
    assert_eq!(listed.run.workflow_slug.as_deref(), Some("release"));
    assert_eq!(listed.run.created_by, view.run.created_by);

    assert_eq!(
        store.get(&foreign, id(&run)).await.unwrap_err(),
        StoreError::NotFound
    );
    Ok(())
}

#[tokio::test]
#[ignore = "requires SCARLETT_TEST_DISPOSABLE_DB=yes and disposable loopback SCARLETT_PG_TEST_URL"]
async fn postgres_store_reads_direct_run_principal_and_settings()
-> Result<(), Box<dyn std::error::Error>> {
    let pool = pool().await?;
    let store = PgRunStore::new(pool.clone());
    let scope = make_scope("org", Uuid::new_v4());
    let principal = api_runs::definitions::Principal::user(
        "https://issuer.example".to_owned(),
        "subject".to_owned(),
        "octocat".to_owned(),
        api_runs::definitions::AuthMethod::Github,
    );
    let run = api_runs::start_with_principal(
        &pool,
        &runtime_scope(&scope),
        Start {
            identity: RuntimeIdentity::Key("principal".to_owned()),
            source: SOURCE.to_owned(),
            context: json!({}),
            title: "principal".to_owned(),
            parent: None,
            labels: json!({}),
            settings: json!({
                "workflow_name": "Stored name",
                "workflow_slug": "stored-slug",
                "graph_name": "stored-graph",
                "node_count": 99,
                "edge_count": 99
            }),
            alias: None,
        },
        Some(&principal),
    )
    .await?;
    let view = store.get(&scope, id(&run)).await?;
    assert_eq!(view.run.created_by, Some(serde_json::to_value(principal)?));
    assert_eq!(view.run.workflow_name.as_deref(), Some("Stored name"));
    assert_eq!(view.run.graph_name.as_deref(), Some("stored-graph"));
    assert_eq!(view.run.node_count, Some(1));
    assert_eq!(view.run.edge_count, Some(0));
    Ok(())
}
