use super::*;
use axum::{
    body::{Body, to_bytes},
    http::{Request, header},
};
use tower::ServiceExt as _;

const PROJECT_ID: &str = "b2100000-0000-4000-8000-000000000031";
const FOREIGN_PROJECT_ID: &str = "b2100000-0000-4000-8000-000000000032";

async fn send(
    router: &Router,
    method: Method,
    path: &str,
    body: Option<Value>,
) -> TestResult<(StatusCode, Value)> {
    let mut builder = Request::builder()
        .extension(crate::connection_metadata::loopback())
        .method(method)
        .uri(path)
        .header(header::HOST, "localhost")
        .header(header::ORIGIN, "http://localhost")
        .header("x-scarlett-project", PROJECT_ID);
    let body = match body {
        Some(value) => {
            builder = builder.header(header::CONTENT_TYPE, "application/json");
            Body::from(serde_json::to_vec(&value)?)
        }
        None => Body::empty(),
    };
    let response = router.clone().oneshot(builder.body(body)?).await?;
    let status = response.status();
    let bytes = to_bytes(response.into_body(), 16 * 1024 * 1024).await?;
    let body = if bytes.is_empty() {
        Value::Null
    } else {
        serde_json::from_slice(&bytes)?
    };
    Ok((status, body))
}

async fn seed_projects(pool: &sqlx::PgPool) -> TestResult {
    for (id, name) in [
        (PROJECT_ID, "Mounted experiment edits"),
        (FOREIGN_PROJECT_ID, "Mounted experiment edits foreign"),
    ] {
        sqlx::query(
            "INSERT INTO projects (id, org_id, created_by, name, created_at, updated_at) VALUES ($1::uuid, 'local', 'local', $2, now(), now())",
        )
        .bind(id)
        .bind(name)
        .execute(pool)
        .await?;
    }
    Ok(())
}

async fn ensure_dataset_schema(pool: &sqlx::PgPool) -> TestResult {
    crate::units::datasets::ensure_schema(pool)
        .await
        .map_err(|error| -> Box<dyn std::error::Error> { error })?;
    Ok(())
}

async fn seed_dataset(pool: &sqlx::PgPool, id: &str, project_id: &str) -> TestResult {
    sqlx::query(
        r#"INSERT INTO scarlett_datasets (id,name,version,"organizationId","projectId","createdAt","updatedAt")
           VALUES ($1,$2,0,'local',$3,now(),now())"#,
    )
    .bind(id)
    .bind(format!("{id} dataset"))
    .bind(project_id)
    .execute(pool)
    .await?;
    Ok(())
}

async fn seed_item(pool: &sqlx::PgPool, dataset_id: &str, item_id: &str) -> TestResult {
    sqlx::query(
        r#"INSERT INTO scarlett_dataset_items
           (id,"datasetId","datasetVersion","isDeleted",input,"groundTruth","createdAt","updatedAt")
           VALUES ($1,$2,0,false,'{"question":"capital"}'::jsonb,'{"answer":"Paris"}'::jsonb,now(),now())"#,
    )
    .bind(item_id)
    .bind(dataset_id)
    .execute(pool)
    .await?;
    Ok(())
}

async fn seed_experiment(
    pool: &sqlx::PgPool,
    dataset_id: &str,
    experiment_id: &str,
    name: &str,
    project_id: &str,
) -> TestResult {
    sqlx::query(
        r#"INSERT INTO scarlett_experiments
           (id,name,description,metadata,status,"totalItems","succeededCount","failedCount",
            "skippedCount","datasetId","datasetVersion","organizationId","projectId","createdAt","startedAt","updatedAt")
           VALUES ($1,$2,'initial description','{"revision":1}'::jsonb,'running',1,0,0,0,$3,0,'local',$4,now(),now(),now())"#,
    )
    .bind(experiment_id)
    .bind(name)
    .bind(dataset_id)
    .bind(project_id)
    .execute(pool)
    .await?;
    Ok(())
}

#[tokio::test]
async fn mounted_experiment_patch_updates_the_owned_experiment() -> TestResult {
    let fx = fixture().await?;
    ensure_dataset_schema(&fx.pool).await?;
    seed_projects(&fx.pool).await?;
    let router = router_for(&fx).await?;
    seed_dataset(&fx.pool, "mounted-experiment-patch", PROJECT_ID).await?;
    seed_experiment(
        &fx.pool,
        "mounted-experiment-patch",
        "experiment-patch",
        "Before patch",
        PROJECT_ID,
    )
    .await?;

    let path = "/api/datasets/mounted-experiment-patch/experiments/experiment-patch";
    let (status, updated) = send(
        &router,
        Method::PATCH,
        path,
        Some(json!({
            "name":"After patch",
            "description":"Updated by the mounted route",
            "metadata":{"revision":2,"source":"mounted"}
        })),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{updated}");
    assert_eq!(updated["id"], "experiment-patch");
    assert_eq!(updated["name"], "After patch");
    assert_eq!(updated["description"], "Updated by the mounted route");
    assert_eq!(
        updated["metadata"],
        json!({"revision":2,"source":"mounted"})
    );

    let persisted: (String, Option<String>, Value) = sqlx::query_as(
        r#"SELECT name,description,metadata FROM scarlett_experiments
           WHERE id='experiment-patch' AND "datasetId"='mounted-experiment-patch'"#,
    )
    .fetch_one(&fx.pool)
    .await?;
    assert_eq!(persisted.0, "After patch");
    assert_eq!(persisted.1.as_deref(), Some("Updated by the mounted route"));
    assert_eq!(persisted.2, json!({"revision":2,"source":"mounted"}));

    let (status, reread) = send(&router, Method::GET, path, None).await?;
    assert_eq!(status, StatusCode::OK, "{reread}");
    assert_eq!(reread["name"], "After patch");
    assert_eq!(reread["description"], "Updated by the mounted route");
    assert_eq!(reread["metadata"], json!({"revision":2,"source":"mounted"}));

    let (status, rejected) = send(
        &router,
        Method::PATCH,
        path,
        Some(json!({"description":null})),
    )
    .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{rejected}");
    assert_eq!(rejected["error"], "Invalid request body");
    assert_eq!(rejected["issues"][0]["field"], "description");
    let persisted: Option<String> = sqlx::query_scalar(
        "SELECT description FROM scarlett_experiments WHERE id='experiment-patch'",
    )
    .fetch_one(&fx.pool)
    .await?;
    assert_eq!(persisted.as_deref(), Some("Updated by the mounted route"));

    let (status, preserved) = send(
        &router,
        Method::PATCH,
        path,
        Some(json!({"name":"Description remains intact"})),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{preserved}");
    assert_eq!(preserved["description"], "Updated by the mounted route");
    Ok(())
}

#[tokio::test]
async fn mounted_experiment_results_submit_and_review_round_trip() -> TestResult {
    let fx = fixture().await?;
    ensure_dataset_schema(&fx.pool).await?;
    seed_projects(&fx.pool).await?;
    let router = router_for(&fx).await?;
    seed_dataset(&fx.pool, "mounted-experiment-results", PROJECT_ID).await?;
    seed_item(&fx.pool, "mounted-experiment-results", "item-result").await?;
    seed_experiment(
        &fx.pool,
        "mounted-experiment-results",
        "experiment-results",
        "Result experiment",
        PROJECT_ID,
    )
    .await?;

    let results_path =
        "/api/datasets/mounted-experiment-results/experiments/experiment-results/results";
    let (status, submitted) = send(
        &router,
        Method::POST,
        results_path,
        Some(json!({
            "itemId":"item-result",
            "output":{"answer":"Paris"},
            "attempt":2,
            "traceId":"trace-mounted-result"
        })),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{submitted}");
    assert_eq!(submitted["experimentId"], "experiment-results");
    assert_eq!(submitted["itemId"], "item-result");
    assert_eq!(submitted["input"], json!({"question":"capital"}));
    assert_eq!(submitted["groundTruth"], json!({"answer":"Paris"}));
    assert_eq!(submitted["output"], json!({"answer":"Paris"}));
    assert_eq!(submitted["attempt"], 2);
    assert_eq!(submitted["traceId"], "trace-mounted-result");
    let result_id = submitted["id"]
        .as_str()
        .ok_or("POST result response has no id")?
        .to_owned();

    let review_path = format!("{results_path}/{result_id}");
    let (status, reviewed) = send(
        &router,
        Method::PATCH,
        &review_path,
        Some(json!({
            "status":"needs-review",
            "tags":["mounted","quality"],
            "comment":"Check the grounded answer"
        })),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{reviewed}");
    assert_eq!(reviewed["id"], result_id);
    assert_eq!(reviewed["status"], "needs-review");
    assert_eq!(reviewed["tags"], json!(["mounted", "quality"]));
    assert_eq!(reviewed["comment"], "Check the grounded answer");
    assert_eq!(reviewed["output"], json!({"answer":"Paris"}));

    let (status, listing) = send(&router, Method::GET, results_path, None).await?;
    assert_eq!(status, StatusCode::OK, "{listing}");
    assert_eq!(listing["pagination"]["total"], 1);
    assert_eq!(listing["results"][0]["id"], result_id);
    assert_eq!(listing["results"][0]["status"], "needs-review");
    assert_eq!(listing["results"][0]["tags"], json!(["mounted", "quality"]));
    assert_eq!(
        listing["results"][0]["comment"],
        "Check the grounded answer"
    );

    let persisted: (Option<String>, Option<Value>, Option<String>, Option<Value>) = sqlx::query_as(
        r#"SELECT status,tags,comment,output FROM scarlett_experiment_results WHERE id=$1"#,
    )
    .bind(&result_id)
    .fetch_one(&fx.pool)
    .await?;
    assert_eq!(persisted.0.as_deref(), Some("needs-review"));
    assert_eq!(persisted.1, Some(json!(["mounted", "quality"])));
    assert_eq!(persisted.2.as_deref(), Some("Check the grounded answer"));
    assert_eq!(persisted.3, Some(json!({"answer":"Paris"})));

    let (status, absent) = send(
        &router,
        Method::PATCH,
        &format!("{results_path}/missing-result"),
        Some(json!({"status":"reviewed"})),
    )
    .await?;
    assert_eq!(status, StatusCode::NOT_FOUND, "{absent}");
    assert_eq!(
        absent["error"],
        "Experiment result not found: missing-result"
    );

    let foreign_experiment = "foreign-experiment-results";
    seed_dataset(
        &fx.pool,
        "mounted-experiment-results-foreign",
        FOREIGN_PROJECT_ID,
    )
    .await?;
    seed_experiment(
        &fx.pool,
        "mounted-experiment-results-foreign",
        foreign_experiment,
        "Foreign result experiment",
        FOREIGN_PROJECT_ID,
    )
    .await?;
    sqlx::query(
        r#"INSERT INTO scarlett_experiment_results
           (id,"experimentId","itemId",input,output,"startedAt","completedAt","retryCount",attempt,"organizationId","projectId","createdAt")
           VALUES ('foreign-result','foreign-experiment-results','item-result','{"question":"private"}'::jsonb,
                   '{"answer":"secret"}'::jsonb,now(),now(),0,0,'local',$1,now())"#,
    )
    .bind(FOREIGN_PROJECT_ID)
    .execute(&fx.pool)
    .await?;
    let (status, foreign) = send(
        &router,
        Method::PATCH,
        &format!("{results_path}/foreign-result"),
        Some(json!({"status":"reviewed","comment":"must not change"})),
    )
    .await?;
    assert_eq!(status, StatusCode::NOT_FOUND, "{foreign}");
    assert_eq!(
        foreign["error"],
        "Experiment result not found: foreign-result"
    );
    let persisted_foreign: (Option<String>, Option<String>, Option<Value>) = sqlx::query_as(
        "SELECT status,comment,output FROM scarlett_experiment_results WHERE id='foreign-result'",
    )
    .fetch_one(&fx.pool)
    .await?;
    assert_eq!(
        persisted_foreign,
        (None, None, Some(json!({"answer":"secret"})))
    );

    sqlx::query(
        r#"UPDATE scarlett_experiment_results SET "organizationId"='foreign-org'
           WHERE id=$1"#,
    )
    .bind(&result_id)
    .execute(&fx.pool)
    .await?;
    let (status, foreign_scope) = send(
        &router,
        Method::PATCH,
        &review_path,
        Some(json!({"status":"reviewed","comment":"must stay unchanged"})),
    )
    .await?;
    assert_eq!(status, StatusCode::NOT_FOUND, "{foreign_scope}");
    let persisted_scope: (Option<String>, Option<String>, Option<String>) = sqlx::query_as(
        "SELECT status,comment,\"organizationId\" FROM scarlett_experiment_results WHERE id=$1",
    )
    .bind(&result_id)
    .fetch_one(&fx.pool)
    .await?;
    assert_eq!(
        persisted_scope,
        (
            Some("needs-review".into()),
            Some("Check the grounded answer".into()),
            Some("foreign-org".into())
        )
    );

    sqlx::query(
        r#"UPDATE scarlett_datasets SET "organizationId"='foreign-org'
           WHERE id='mounted-experiment-results'"#,
    )
    .execute(&fx.pool)
    .await?;
    sqlx::query(
        r#"UPDATE scarlett_experiments SET "organizationId"='foreign-org'
           WHERE id='experiment-results'"#,
    )
    .execute(&fx.pool)
    .await?;
    let (status, foreign_parent_scope) = send(
        &router,
        Method::PATCH,
        &review_path,
        Some(json!({"status":"complete","comment":"must remain unchanged"})),
    )
    .await?;
    assert_eq!(status, StatusCode::NOT_FOUND, "{foreign_parent_scope}");
    let persisted_parent_scope: (Option<String>, Option<String>, Option<String>) = sqlx::query_as(
        "SELECT status,comment,\"organizationId\" FROM scarlett_experiment_results WHERE id=$1",
    )
    .bind(&result_id)
    .fetch_one(&fx.pool)
    .await?;
    assert_eq!(persisted_parent_scope, persisted_scope);
    Ok(())
}

#[tokio::test]
async fn mounted_experiment_delete_removes_results_but_keeps_dataset_items() -> TestResult {
    let fx = fixture().await?;
    ensure_dataset_schema(&fx.pool).await?;
    seed_projects(&fx.pool).await?;
    let router = router_for(&fx).await?;
    seed_dataset(&fx.pool, "mounted-experiment-delete", PROJECT_ID).await?;
    seed_item(&fx.pool, "mounted-experiment-delete", "item-delete").await?;
    seed_experiment(
        &fx.pool,
        "mounted-experiment-delete",
        "experiment-delete",
        "Delete me",
        PROJECT_ID,
    )
    .await?;
    sqlx::query(
        r#"INSERT INTO scarlett_experiment_results
           (id,"experimentId","itemId",input,output,"startedAt","completedAt","retryCount",attempt,"organizationId","projectId","createdAt")
           VALUES ('result-delete','experiment-delete','item-delete','{"question":"capital"}'::jsonb,
                   '{"answer":"Paris"}'::jsonb,now(),now(),0,0,'local',$1,now())"#,
    )
    .bind(PROJECT_ID)
    .execute(&fx.pool)
    .await?;

    let (status, deleted) = send(
        &router,
        Method::DELETE,
        "/api/datasets/mounted-experiment-delete/experiments/experiment-delete",
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{deleted}");
    assert_eq!(deleted, json!({"success":true}));

    let experiment_count: i64 = sqlx::query_scalar(
        r#"SELECT count(*) FROM scarlett_experiments WHERE id='experiment-delete'"#,
    )
    .fetch_one(&fx.pool)
    .await?;
    let result_count: i64 = sqlx::query_scalar(
        r#"SELECT count(*) FROM scarlett_experiment_results WHERE id='result-delete'"#,
    )
    .fetch_one(&fx.pool)
    .await?;
    let item: Option<Value> = sqlx::query_scalar(
        r#"SELECT input FROM scarlett_dataset_items WHERE id='item-delete' AND "datasetId"='mounted-experiment-delete'"#,
    )
    .fetch_optional(&fx.pool)
    .await?;
    assert_eq!(experiment_count, 0);
    assert_eq!(result_count, 0);
    assert_eq!(item, Some(json!({"question":"capital"})));
    Ok(())
}
