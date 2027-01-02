use super::*;
use super::native_tests::{PROJECT, fixture, workflow};

const OTHER: &str = "22222222-2222-2222-2222-222222222222";

#[tokio::test]
async fn classifier_step_cannot_resolve_a_classifier_from_another_project() {
    let id = "classifier-scope";
    let run_id = "classifier-scope-run";
    let definition = workflow(id, json!({}), json!([
        {"id":"triage","type":"classifier","classifierId":"Triage"}
    ]));
    let (_db, storage, definition) = fixture(id, definition, run_id).await;
    crate::fresh_schema::ensure_public_schema(&mut *storage.pool.acquire().await.expect("connection"))
        .await
        .expect("schema");
    let project = uuid::Uuid::parse_str(PROJECT).expect("project");
    let other = uuid::Uuid::parse_str(OTHER).expect("other project");
    for project_id in [project, other] {
        sqlx::query("INSERT INTO projects (id, org_id, created_by, name) VALUES ($1, 'local', 'test', $2) ON CONFLICT (id) DO NOTHING")
            .bind(project_id).bind(project_id.to_string()).execute(&storage.pool).await.expect("project");
    }
    sqlx::query("INSERT INTO public.scarlett_project_classifiers (org_id, project_id, id, name, provider, model, instructions, labels) VALUES ('local', $1, $2, 'Triage', 'openai', 'gpt-4o-mini', 'Classify urgency', '[\"urgent\",\"routine\"]'::jsonb)")
        .bind(other).bind(uuid::Uuid::new_v4()).execute(&storage.pool).await.expect("classifier");
    let mut headers = HeaderMap::new();
    headers.insert("host", axum::http::HeaderValue::from_static("localhost"));
    let mut extensions = axum::http::Extensions::new();
    extensions.insert(StoredScope::new("local", project, "local"));
    let services = Services { storage: &storage, extensions: &extensions, headers: &headers };
    let result = start(&services, MountedRun {
        pool: &storage.pool, workflow_id: id, workflow: &definition,
        run_id, project_id: Some(PROJECT),
    }, &json!({"inputData":{"text":"server is down"}}), false).await.expect("run");
    assert_eq!(result["status"], "failed", "{result}");
    assert!(
        result["steps"]["triage"]["error"].to_string().contains("Classifier not found"),
        "{result}"
    );
}
