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
    let run_id = Uuid::new_v4();
    let digest = vec![9_u8; 32];
    sqlx::query("INSERT INTO flow.graph(digest,source,body) VALUES ($1,'finish: done',$2)")
        .bind(&digest).bind(vec![1_u8]).execute(&lab.pool).await?;
    sqlx::query("INSERT INTO flow.run(run_id,shard,project_id,start_key,graph_digest,engine_version) VALUES ($1,0,$2,'automation-test',$3,1)")
        .bind(run_id).bind(scope.project_id().to_string()).bind(&digest).execute(&lab.pool).await?;
    sqlx::query("INSERT INTO public.scarlett_api_runs(org,project_id,run_id,request_digest,title) VALUES ($1,$2,$3,$4,'Scheduled release')")
        .bind(scope.org_id()).bind(scope.project_id().to_string()).bind(run_id).bind(&digest).execute(&lab.pool).await?;
    sqlx::query("INSERT INTO public.scarlett_api_automation_runs(org,project,automation_id,run_id,trigger_id,automation_name) VALUES ($1,$2,'nightly',$3,'custom','Nightly')")
        .bind(scope.org_id()).bind(scope.project_id().to_string()).bind(run_id).execute(&lab.pool).await?;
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
    assert_eq!(body["meta"]["total"], 1);
    assert_eq!(body["meta"]["has_more"], false);
    assert_eq!(body["data"].as_array().ok_or("missing runs")?.len(), 1);
    assert_eq!(body["data"][0]["title"], "Scheduled release");
    let response = app.clone().oneshot(Request::builder().method("DELETE").uri("/api/v1/automations/nightly").header("if-match", format!("\"{revision}\"")).body(Body::empty())?).await?;
    assert_eq!(response.status(), StatusCode::NO_CONTENT);
    assert!(to_bytes(response.into_body(), 65536).await?.is_empty());
    let response = app.oneshot(Request::builder().uri("/api/v1/automations").body(Body::empty())?).await?;
    let body: Value = serde_json::from_slice(&to_bytes(response.into_body(), 65536).await?)?;
    assert_eq!(body, json!({"data": [], "meta": {"total": 0}}));
    assert_eq!(store.get(&foreign, "nightly").await?.name, "Nightly");
    lab.finish().await
}
