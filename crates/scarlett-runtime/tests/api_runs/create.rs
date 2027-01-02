use crate::support::{CONTROL_MIGRATION, MIGRATION, SOURCE, TestResult, pool, request, scope};
use scarlett_runtime::api_runs::{
    ApiRunError, Identity, MAX_SOURCE_BYTES, Parent, RunStatus, get, resolve, resolve_optional,
    start, ulid_to_uuid, uuid_to_ulid,
};
use serde_json::{Value, json};
use ulid::Ulid;

#[tokio::test]
async fn creation_pins_source_and_compiled_graph_with_start_message() -> TestResult {
    let pool = pool().await?;
    let scope = scope("demo")?;
    let body = request("pinned-creation", "Pinned creation");
    let expected_source = body.source.clone();
    let created = start(&pool, &scope, body).await?;
    let (source, compiled, messages): (String, Vec<u8>, i64) = sqlx::query_as(
        "SELECT g.source, g.body, (SELECT count(*) FROM flow.inbox i WHERE i.run_id = r.run_id AND i.dedupe_key = 'start') FROM flow.run r JOIN flow.graph g ON g.digest = r.graph_digest WHERE r.run_id = $1 AND r.project_id = $2",
    ).bind(created.id).bind("demo").fetch_one(&pool).await?;
    assert_eq!(source, expected_source);
    let expected_graph = scarlett_runtime::flow::owner::definition(&expected_source)?;
    assert_eq!(compiled, serde_json::to_vec(expected_graph.graph())?);
    assert_eq!(messages, 1);
    Ok(())
}

#[tokio::test]
async fn applying_migrations_twice_keeps_rows() -> TestResult {
    let pool = pool().await?;
    let scope = scope("demo")?;
    let created = start(&pool, &scope, request("a", "First")).await?;
    for migration in [MIGRATION, CONTROL_MIGRATION] {
        sqlx::raw_sql(migration).execute(&pool).await?;
        sqlx::raw_sql(migration).execute(&pool).await?;
    }
    assert_eq!(get(&pool, &scope, created.id).await?, created);
    Ok(())
}

#[tokio::test]
async fn create_is_idempotent_and_conflicts_are_typed() -> TestResult {
    let pool = pool().await?;
    let scope = scope("demo")?;
    let body = request("workflow-1", "First run");
    let created = start(&pool, &scope, body.clone()).await?;
    assert_eq!(created.title, "First run");
    assert_eq!(created.labels, json!({"env": "test"}));
    assert_eq!(created.settings, json!({"retries": 2}));
    assert_eq!(created.lifecycle, RunStatus::Running);
    assert_eq!(get(&pool, &scope, created.id).await?, created);
    assert_eq!(start(&pool, &scope, body.clone()).await?, created);

    let mut retitled = body.clone();
    retitled.title = "Other".to_owned();
    assert_eq!(
        start(&pool, &scope, retitled.clone()).await,
        Err(ApiRunError::Conflict)
    );

    let mut labelled = body.clone();
    labelled.labels = json!({"env": "prod"});
    assert_eq!(
        start(&pool, &scope, labelled.clone()).await,
        Err(ApiRunError::Conflict)
    );

    let mut other_source = body.clone();
    other_source.source = SOURCE.replace("done", "finish_here");
    assert_eq!(
        start(&pool, &scope, other_source.clone()).await,
        Err(ApiRunError::Conflict)
    );

    let count: i64 = sqlx::query_scalar("SELECT count(*) FROM public.scarlett_api_runs")
        .fetch_one(&pool)
        .await?;
    assert_eq!(count, 1);
    Ok(())
}

#[tokio::test]
async fn concurrent_identical_creates_make_one_run() -> TestResult {
    let pool = pool().await?;
    let scope = scope("demo")?;
    let mut body = request("race", "Raced");
    body.alias = Some("race-alias".to_owned());
    let mut tasks = Vec::new();
    for _ in 0..12 {
        let pool = pool.clone();
        let scope = scope.clone();
        let body = body.clone();
        tasks.push(tokio::spawn(
            async move { start(&pool, &scope, body).await },
        ));
    }
    let mut runs = Vec::new();
    for task in tasks {
        runs.push(task.await??);
    }
    assert!(runs.windows(2).all(|pair| pair[0] == pair[1]));
    let flow_rows: i64 = sqlx::query_scalar("SELECT count(*) FROM flow.run")
        .fetch_one(&pool)
        .await?;
    let meta_rows: i64 = sqlx::query_scalar("SELECT count(*) FROM public.scarlett_api_runs")
        .fetch_one(&pool)
        .await?;
    let alias_rows: i64 = sqlx::query_scalar("SELECT count(*) FROM public.scarlett_api_run_alias")
        .fetch_one(&pool)
        .await?;
    assert_eq!((flow_rows, meta_rows, alias_rows), (1, 1, 1));
    Ok(())
}

#[tokio::test]
async fn concurrent_conflicting_creates_yield_one_winner() -> TestResult {
    let pool = pool().await?;
    let scope = scope("demo")?;
    let mut tasks = Vec::new();
    for index in 0..8 {
        let pool = pool.clone();
        let scope = scope.clone();
        let body = request("race", &format!("Title {index}"));
        tasks.push(tokio::spawn(
            async move { start(&pool, &scope, body).await },
        ));
    }
    let mut created = 0;
    for task in tasks {
        match task.await? {
            Ok(_) => created += 1,
            Err(ApiRunError::Conflict) => {}
            Err(other) => return Err(other.into()),
        }
    }
    assert_eq!(created, 1);
    let rows: i64 = sqlx::query_scalar("SELECT count(*) FROM public.scarlett_api_runs")
        .fetch_one(&pool)
        .await?;
    assert_eq!(rows, 1);
    Ok(())
}

#[tokio::test]
async fn ulid_and_alias_round_trip_and_conflict() -> TestResult {
    let pool = pool().await?;
    let scope = scope("demo")?;
    let ulid = Ulid::new();
    let mut body = request("ignored", "ULID run");
    body.identity = Identity::Ulid(ulid);
    body.alias = Some("friendly".to_owned());
    let created = start(&pool, &scope, body.clone()).await?;
    assert_eq!(created.id, ulid_to_uuid(ulid));
    assert_eq!(created.ulid(), ulid);
    assert_eq!(uuid_to_ulid(created.id), ulid);
    assert_eq!(created.alias.as_deref(), Some("friendly"));
    assert_eq!(resolve(&pool, &scope, "friendly").await?, created.id);
    assert_eq!(resolve_optional(&pool, &scope, "nothing").await?, None);
    assert_eq!(
        resolve(&pool, &scope, "nothing").await,
        Err(ApiRunError::NotFound)
    );
    assert_eq!(start(&pool, &scope, body.clone()).await?, created);

    let mut thief = request("second", "Second");
    thief.alias = Some("friendly".to_owned());
    assert_eq!(
        start(&pool, &scope, thief.clone()).await,
        Err(ApiRunError::Conflict)
    );
    assert_eq!(resolve(&pool, &scope, "friendly").await?, created.id);

    let mut clash = request("third", "Third");
    clash.identity = Identity::Ulid(ulid);
    assert_eq!(
        start(&pool, &scope, clash.clone()).await,
        Err(ApiRunError::Conflict)
    );
    Ok(())
}

#[tokio::test]
async fn parents_resolve_by_alias_and_ulid() -> TestResult {
    let pool = pool().await?;
    let scope = scope("demo")?;
    let mut root = request("root", "Root");
    root.alias = Some("root-alias".to_owned());
    let root = start(&pool, &scope, root).await?;

    let mut by_alias = request("c1", "Child one");
    by_alias.parent = Some(Parent::Alias("root-alias".to_owned()));
    assert_eq!(
        start(&pool, &scope, by_alias.clone()).await?.parent,
        Some(root.id)
    );

    let mut by_ulid = request("c2", "Child two");
    by_ulid.parent = Some(Parent::Ulid(root.ulid()));
    assert_eq!(
        start(&pool, &scope, by_ulid.clone()).await?.parent,
        Some(root.id)
    );

    let mut missing = request("c3", "Orphan");
    missing.parent = Some(Parent::Alias("none".to_owned()));
    assert_eq!(
        start(&pool, &scope, missing.clone()).await,
        Err(ApiRunError::NotFound)
    );
    missing.parent = Some(Parent::Ulid(Ulid::new()));
    assert_eq!(
        start(&pool, &scope, missing.clone()).await,
        Err(ApiRunError::NotFound)
    );
    Ok(())
}

#[tokio::test]
async fn size_limits_and_invalid_input_are_typed() -> TestResult {
    let pool = pool().await?;
    let scope = scope("demo")?;

    let mut body = request("t", "x");
    body.title = "x".repeat(513);
    assert_eq!(
        start(&pool, &scope, body.clone()).await,
        Err(ApiRunError::TooLarge("title"))
    );
    body.title = String::new();
    assert_eq!(
        start(&pool, &scope, body.clone()).await,
        Err(ApiRunError::Invalid("title"))
    );

    let mut body = request("t", "ok");
    body.source = "#".repeat(MAX_SOURCE_BYTES + 1);
    assert_eq!(
        start(&pool, &scope, body.clone()).await,
        Err(ApiRunError::TooLarge("source"))
    );
    body.source = "not: [valid".to_owned();
    assert_eq!(
        start(&pool, &scope, body.clone()).await,
        Err(ApiRunError::Invalid("source"))
    );

    let mut body = request("t", "ok");
    let map: serde_json::Map<String, Value> = (0..65)
        .map(|index| (format!("k{index}"), Value::from(index)))
        .collect();
    body.labels = Value::Object(map.clone());
    assert_eq!(
        start(&pool, &scope, body.clone()).await,
        Err(ApiRunError::TooLarge("labels"))
    );
    body.labels = json!([]);
    assert_eq!(
        start(&pool, &scope, body.clone()).await,
        Err(ApiRunError::Invalid("labels"))
    );
    body.labels = json!({});
    body.settings = Value::Object(map);
    assert_eq!(
        start(&pool, &scope, body.clone()).await,
        Err(ApiRunError::TooLarge("settings"))
    );

    let mut body = request("t", "ok");
    body.alias = Some("a".repeat(257));
    assert_eq!(
        start(&pool, &scope, body.clone()).await,
        Err(ApiRunError::TooLarge("alias"))
    );
    let mut body = request("k".repeat(257).as_str(), "ok");
    body.alias = None;
    assert_eq!(
        start(&pool, &scope, body.clone()).await,
        Err(ApiRunError::TooLarge("key"))
    );

    let count: i64 = sqlx::query_scalar("SELECT count(*) FROM flow.run")
        .fetch_one(&pool)
        .await?;
    assert_eq!(count, 0);
    Ok(())
}

#[tokio::test]
async fn database_failure_is_never_reported_as_missing() -> TestResult {
    let pool = pool().await?;
    let scope = scope("demo")?;
    let created = start(&pool, &scope, request("a", "A")).await?;
    sqlx::query("DROP TABLE public.scarlett_api_runs CASCADE")
        .execute(&pool)
        .await?;
    assert!(matches!(
        get(&pool, &scope, created.id).await,
        Err(ApiRunError::Database(_))
    ));
    assert!(matches!(
        scarlett_runtime::api_runs::list(&pool, &scope, &crate::support::first_page(5)).await,
        Err(ApiRunError::Database(_))
    ));
    assert!(matches!(
        scarlett_runtime::api_runs::run_exists(&pool, &scope, created.id).await,
        Err(ApiRunError::Database(_))
    ));
    assert!(matches!(
        resolve(&pool, &scope, "x").await,
        Err(ApiRunError::Database(_))
    ));
    Ok(())
}
