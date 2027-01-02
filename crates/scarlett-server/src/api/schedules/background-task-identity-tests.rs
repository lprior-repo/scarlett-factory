use super::*;

#[tokio::test]
async fn scoped_task_takes_precedence_over_legacy_identity() -> TestResult {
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
    let task = get(&router, "/api/background-tasks/collision", StatusCode::OK).await?;
    assert_eq!(task["id"], "collision");
    assert_eq!(task["status"], "suspended");
    writer.close().await;
    Ok(())
}
