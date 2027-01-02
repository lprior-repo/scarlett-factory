use super::*;

#[tokio::test]
async fn conflicting_task_identities_are_not_aliased() -> TestResult {
    use scarlett_schedules::{ProjectScope, postgres::physical_id};

    let (db, reader, _serial) = fixture("").await?;
    let writer = PgPool::connect(&db.url()).await?;
    let project = uuid::Uuid::parse_str("11111111-1111-1111-1111-111111111111")?;
    let physical = physical_id(&ProjectScope { org: "local".into(), project }, "collision");
    for (id, status) in [("collision", "completed"), (physical.as_str(), "suspended")] {
        sqlx::query(r#"INSERT INTO public.scarlett_background_tasks
            (id,org_id,project_id,tool_call_id,tool_name,agent_id,run_id,status,args,
             retry_count,max_retries,timeout_ms,"createdAt")
            VALUES ($1,'local',$2,'call','build','agent','run',$3,'{}',0,3,7000,'2026-01-01')"#)
            .bind(id).bind(project).bind(status).execute(&writer).await?;
    }
    let (_, router) = mounted_router(&reader, Some("yes"));
    let task = get(&router, "/api/background-tasks/collision", StatusCode::CONFLICT).await?;
    assert_eq!(task["error"], "Background task identities conflict");
    let list = get(&router, "/api/background-tasks", StatusCode::CONFLICT).await?;
    assert_eq!(list["error"], "Background task identities conflict");
    sqlx::query("DELETE FROM public.scarlett_background_tasks WHERE id = $1")
        .bind("collision").execute(&writer).await?;
    let task = get(&router, "/api/background-tasks/collision", StatusCode::OK).await?;
    assert_eq!(task["id"], "collision");
    assert_eq!(task["status"], "suspended");
    let list = get(&router, "/api/background-tasks", StatusCode::OK).await?;
    assert_eq!(list["tasks"][0]["id"], "collision");
    assert_eq!(list["total"], 1);
    writer.close().await;
    Ok(())
}
