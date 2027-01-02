use super::*;

#[tokio::test]
async fn saturated_registry_rejects_the_full_list_but_serves_a_scoped_lookup() -> Result<(), Box<dyn Error>> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let (router, pool) = fixture(&db).await?;
    sqlx::query(r#"
        INSERT INTO public.scarlett_scorer_definitions
           (id,status,"activeVersionId","authorId","organizationId","projectId","createdAt","updatedAt")
        SELECT 'budget-judge-' || n, 'published', 'budget-version-' || n, 'local', 'local', $1, now(), now()
        FROM generate_series(1,513) n
    "#).bind(LOCAL_PROJECT_ID).execute(&pool).await?;
    sqlx::query(r#"
        INSERT INTO public.scarlett_scorer_definition_versions
           (id,"scorerDefinitionId","versionNumber",name,type,model,instructions,"createdAt")
        SELECT 'budget-version-' || n, 'budget-judge-' || n, 1, 'Budget Judge', 'llm-judge',
               '{"provider":"local","name":"test"}', 'Score the answer', now()
        FROM generate_series(1,513) n
    "#).execute(&pool).await?;
    sqlx::query(r#"
        INSERT INTO public.scarlett_workflow_definitions
           (id,"inputSchema","outputSchema",graph,status,source,org_id,project_id,"createdAt","updatedAt")
        VALUES ('budget-workflow','{}','{}',
          '[{"type":"step","step":{"id":"score","scorers":{"quality":{"scorer":"budget-judge-513"}}}}]',
          'active','dynamic','local',$1::uuid,now(),now())
    "#).bind(LOCAL_PROJECT_ID).execute(&pool).await?;
    let (status, body) = send(&router, Method::GET, "/api/scores/scorers", None).await?;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{body}");
    let (status, body) = send(&router, Method::GET, "/api/scores/scorers/budget-judge-513", None).await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["scorer"]["config"]["id"], "budget-judge-513");
    assert_eq!(body["workflowIds"], json!(["budget-workflow"]));
    Ok(())
}
