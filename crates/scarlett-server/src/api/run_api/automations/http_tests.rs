use super::*;
use axum::body::{Body, to_bytes};
use axum::http::Request;
use serde_json::Value;
use tower::ServiceExt;

#[tokio::test]
#[ignore = "requires DATABASE_URL and SCARLETT_TEST_DISPOSABLE_DB=yes"]
async fn automation_listing_history_and_deletion_are_project_scoped() -> Result<(), Box<dyn Error>> {
    let lab = Lab::open("automation_http").await?
        .ok_or("automation HTTP test requires a disposable database")?;
    let scope = ProjectScope::new("org-a", Uuid::new_v4());
    let foreign = ProjectScope::new("org-a", Uuid::new_v4());
    let environments = PgConfigurationStore::new(lab.pool.clone(), false);
    let store = AutomationStore::new(lab.pool.clone());
    let mut revision = String::new();
    for project in [&scope, &foreign] {
        environments.create(project.clone(), ConfigurationId::new(ConfigurationKind::Environment, "default")?, environment_settings()).await?;
        let saved = store.create(project, "nightly", replacement("default")).await?;
        if project == &scope {
            revision = saved.revision;
        }
    }
    let app = router::<()>(lab.pool.clone())
        .layer(Extension(scope.clone()))
        .layer(Extension(RequestId::new()));
    let response = app.clone().oneshot(Request::builder().uri("/api/v1/automations").body(Body::empty())?).await?;
    assert_eq!(response.status(), StatusCode::OK);
    let body: Value = serde_json::from_slice(&to_bytes(response.into_body(), 65536).await?)?;
    assert_eq!(body["meta"]["total"], 1);
    assert_eq!(body["data"][0]["id"], "nightly");
    assert_eq!(body["data"][0]["name"], "Nightly");
    let response = app.clone().oneshot(Request::builder().uri("/api/v1/automations/nightly/runs").body(Body::empty())?).await?;
    assert_eq!(response.status(), StatusCode::OK);
    let body: Value = serde_json::from_slice(&to_bytes(response.into_body(), 65536).await?)?;
    assert_eq!(body, json!({"data": [], "meta": {"has_more": false, "total": 0}}));
    let response = app.clone().oneshot(Request::builder().method("DELETE").uri("/api/v1/automations/nightly").header("if-match", format!("\"{revision}\"")).body(Body::empty())?).await?;
    assert_eq!(response.status(), StatusCode::NO_CONTENT);
    assert!(to_bytes(response.into_body(), 65536).await?.is_empty());
    let response = app.oneshot(Request::builder().uri("/api/v1/automations").body(Body::empty())?).await?;
    let body: Value = serde_json::from_slice(&to_bytes(response.into_body(), 65536).await?)?;
    assert_eq!(body, json!({"data": [], "meta": {"total": 0}}));
    assert_eq!(store.get(&foreign, "nightly").await?.name, "Nightly");
    lab.finish().await
}
