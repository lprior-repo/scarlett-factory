use crate::kit::{World, button};
use serde_json::json;
use uuid::Uuid;

pub async fn tools_catalog_navigation(world: &World) -> anyhow::Result<()> {
    let project = world.project;
    world.goto(&format!("/factories/{project}")).await?;
    world.settled().await?;
    world
        .click("//aside//nav//a[normalize-space(.)='Tools']")
        .await?;
    world
        .wait_path(&format!("/factories/{project}/tools"))
        .await?;
    world.wait_text("Read a file").await?;
    world.fill("//*[@id='tools-search']", "workspace filesystem").await?;
    world.find("//tr[td[normalize-space(.)='view']]").await?;
    world.click("//tr[td[normalize-space(.)='view']]").await?;
    world.wait_path("tool=view").await?;
    world
        .find("//*[@role='dialog' and @aria-label='Tool details']")
        .await?;
    world.wait_text("Read a file").await?;
    world
        .find("//*[@role='dialog']//button[normalize-space(.)='Overview']")
        .await?;
    world
        .click("//*[@role='dialog']//button[normalize-space(.)='Close']")
        .await?;
    world
        .gone("//*[@role='dialog' and @aria-label='Tool details']")
        .await
}

pub async fn thread_catalog_navigation(world: &World) -> anyhow::Result<()> {
    let project = world.project;
    let agent = world.seed("agent_id")?;
    let thread = Uuid::new_v4().to_string();
    let (status, body) = world.api(
        "POST", Some(project), &format!("/api/memory/threads?agentId={agent}"),
        Some(&json!({"threadId": thread, "resourceId": "catalog-resource", "title": "Catalog conversation", "metadata": {"scarlettChat": {"agentId": agent}}})),
    ).await?;
    anyhow::ensure!(status == 200, "thread creation returned {status}: {body}");
    world.goto(&format!("/agents/{agent}?project={project}")).await?;
    world.settled().await?;
    world.click("//nav[@aria-label='Agent sections']//a[normalize-space(.)='Threads']").await?;
    world.wait_path(&format!("/agents/{agent}/threads")).await?;
    world.wait_text("Catalog conversation").await?;
    world.find("//a[normalize-space(.)='New chat']").await?;
    world.find(&button("Previous")).await?;
    world.find(&button("Next")).await?;
    world.click("//a[normalize-space(.)='Catalog conversation']").await?;
    world.wait_path(&format!("/threads/{thread}")).await?;
    world.wait_text("Catalog conversation").await
}

pub async fn schedules_catalog_navigation(world: &World) -> anyhow::Result<()> {
    let project = world.project;
    let schedule = world.seed("schedule_id")?;
    world.goto(&format!("/factories/{project}")).await?;
    world.settled().await?;
    world
        .click("//aside//nav//a[normalize-space(.)='Schedules']")
        .await?;
    world
        .wait_path(&format!("/factories/{project}/schedules"))
        .await?;
    world.wait_text(&schedule).await?;
    world.fill("//*[@id='schedule-search']", &schedule).await?;
    world
        .find(&format!(
            "//tr[td/code[normalize-space(.)='{schedule}']]//a"
        ))
        .await?;
    world
        .click(&format!(
            "//tr[td/code[normalize-space(.)='{schedule}']]//a"
        ))
        .await?;
    world.wait_path(&format!("/schedules/{schedule}")).await?;
    world
        .find("//*[@data-testid='schedule-toggle-button']")
        .await?;
    Ok(())
}

pub async fn workflow_schedules_catalog_navigation(world: &World) -> anyhow::Result<()> {
    let project = world.project;
    let schedule = world.seed("schedule_id")?;
    world
        .goto(&format!(
            "/factories/{project}/workflows/code-agent-input-processor/schedules"
        ))
        .await?;
    world.settled().await?;
    world
        .find("//*[@data-testid='schedules-list-screen']")
        .await?;
    world.wait_text(&schedule).await?;
    world.fill("//*[@id='schedule-search']", &schedule).await?;
    world
        .click(&format!(
            "//tr[td/code[normalize-space(.)='{schedule}']]//a"
        ))
        .await?;
    world.wait_path(&format!("/schedules/{schedule}")).await?;
    world
        .find("//*[@data-testid='schedule-toggle-button']")
        .await?;
    Ok(())
}

pub async fn trace_catalog_navigation(world: &World) -> anyhow::Result<()> {
    let project = world.project;
    let trace = format!("catalog-{}", Uuid::new_v4());
    sqlx::query(
        r#"INSERT INTO scarlett_ai_spans
           ("traceId","spanId",name,"spanType","isEvent","startedAt","endedAt","createdAt",
            "startedAtZ","endedAtZ","createdAtZ","organizationId","userId",project_id)
           VALUES ($1,$2,$3,'agent_run',false,now(),now(),now(),now(),now(),now(),'local','local',$4)"#,
    )
    .bind(&trace)
    .bind("catalog-root")
    .bind("Catalog trace root")
    .bind(project)
    .execute(&world.pool)
    .await?;
    world
        .goto(&format!("/factories/{project}/observability/traces"))
        .await?;
    world.settled().await?;
    world.wait_text("Catalog trace root").await?;
    world.find("//*[@id='workflows-span-name']").await?;
    world.find(&button("Filter")).await?;
    world
        .click(&format!("//a[normalize-space(.)='{trace}']"))
        .await?;
    world
        .wait_path(&format!("/observability/traces/{trace}"))
        .await?;
    world.wait_text(&format!("Trace {trace}")).await?;
    world.wait_text("catalog-root").await?;
    world
        .click("//nav[@aria-label='Breadcrumb']//a[normalize-space(.)='Traces']")
        .await?;
    world.wait_path("/observability/traces").await?;
    world.wait_text("Catalog trace root").await
}
