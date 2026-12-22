use super::*;

const PROJECT: &str = "9f000000-0000-4000-8000-000000000001";
const VARIABLE: &str = "MOUNTED_SYNTHETIC_KEY";
const SECRET: &str = "mounted-only-synthetic-value-7f3a";

#[tokio::test]
async fn sandbox_environment_routes_redact_persist_and_refuse_without_mutation() -> TestResult {
    let fx = fixture().await?;
    let router = router_for(&fx).await?;
    sqlx::query(
        "INSERT INTO factory_projects (id, org_id, created_by, name, created_at, updated_at) VALUES ($1::uuid, 'local', 'local', 'Mounted sandbox variable project', now(), now())",
    )
    .bind(PROJECT)
    .execute(&fx.pool)
    .await?;

    let (status, created) = send(
        &router,
        Method::PUT,
        &format!("/web/factory/projects/{PROJECT}/sandbox-envs/{VARIABLE}"),
        Some(json!({"value": SECRET, "appliesTo": "both"})),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{created}");
    assert_eq!(created["env"]["name"], VARIABLE);
    assert_eq!(created["env"]["appliesTo"], "both");
    assert!(created["env"].get("value").is_none());
    assert!(!created.to_string().contains(SECRET));

    let (stored_value, stored_applies, stored_updated_at): (String, String, chrono::DateTime<chrono::Utc>) = sqlx::query_as(
        "SELECT value, applies_to, updated_at FROM factory_sandbox_envs WHERE org_id = 'local' AND project_id = $1 AND name = $2",
    )
    .bind(PROJECT)
    .bind(VARIABLE)
    .fetch_one(&fx.pool)
    .await?;
    assert_ne!(stored_value, SECRET);
    assert!(stored_value.starts_with("scarlett:factory-secret:v1:"));
    assert_eq!(stored_applies, "both");

    let (status, listed) = send(
        &router,
        Method::GET,
        &format!("/web/factory/projects/{PROJECT}/sandbox-envs"),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{listed}");
    assert_eq!(listed["writable"], true);
    assert_eq!(listed["envs"].as_array().map(Vec::len), Some(1));
    assert_eq!(listed["envs"][0]["name"], VARIABLE);
    assert_eq!(listed["envs"][0]["appliesTo"], "both");
    assert_eq!(listed["envs"][0]["updatedBy"], "local");
    assert!(listed["envs"][0].get("value").is_none());
    assert!(!listed.to_string().contains(SECRET));

    let (status, patched) = send(
        &router,
        Method::PATCH,
        &format!("/web/factory/projects/{PROJECT}/sandbox-envs/{VARIABLE}"),
        Some(json!({"appliesTo": "runtime"})),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{patched}");
    assert_eq!(patched["env"]["name"], VARIABLE);
    assert_eq!(patched["env"]["appliesTo"], "runtime");
    assert!(patched["env"].get("value").is_none());
    assert!(!patched.to_string().contains(SECRET));

    let after_patch: (String, String, chrono::DateTime<chrono::Utc>) = sqlx::query_as(
        "SELECT value, applies_to, updated_at FROM factory_sandbox_envs WHERE org_id = 'local' AND project_id = $1 AND name = $2",
    )
    .bind(PROJECT)
    .bind(VARIABLE)
    .fetch_one(&fx.pool)
    .await?;
    assert_eq!(after_patch.0, stored_value);
    assert!(after_patch.2 >= stored_updated_at);
    assert_eq!(after_patch.1, "runtime");

    let (status, rejected) = send(
        &router,
        Method::PUT,
        &format!("/web/factory/projects/{PROJECT}/sandbox-envs/{VARIABLE}"),
        Some(json!({"value": "another-synthetic-secret", "appliesTo": "invalid"})),
    )
    .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{rejected}");
    assert!(!rejected.to_string().contains(SECRET));
    assert!(!rejected.to_string().contains("another-synthetic-secret"));
    let after_failure: (String, String, chrono::DateTime<chrono::Utc>) = sqlx::query_as(
        "SELECT value, applies_to, updated_at FROM factory_sandbox_envs WHERE org_id = 'local' AND project_id = $1 AND name = $2",
    )
    .bind(PROJECT)
    .bind(VARIABLE)
    .fetch_one(&fx.pool)
    .await?;
    assert_eq!(after_failure.0, stored_value);
    assert_eq!(after_failure.1, "runtime");
    assert_eq!(after_failure.2, after_patch.2);

    let (status, deleted) = send(
        &router,
        Method::DELETE,
        &format!("/web/factory/projects/{PROJECT}/sandbox-envs/{VARIABLE}"),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::NO_CONTENT, "{deleted}");
    let remaining: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM factory_sandbox_envs WHERE org_id = 'local' AND project_id = $1 AND name = $2",
    )
    .bind(PROJECT)
    .bind(VARIABLE)
    .fetch_one(&fx.pool)
    .await?;
    assert_eq!(remaining, 0);

    Ok(())
}
