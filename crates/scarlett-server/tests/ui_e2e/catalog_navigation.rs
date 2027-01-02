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
    let matching = "//tr[td[normalize-space(.)='view']]";
    let excluded = "//tr[td[normalize-space(.)='file_stat']]";
    world.find(matching).await?;
    world.find(excluded).await?;
    world.fill("//*[@id='tools-search']", "workspace filesystem").await?;
    world.find(matching).await?;
    world.gone(excluded).await?;
    world.fill("//*[@id='tools-search']", "").await?;
    world.find(excluded).await?;
    world.click(matching).await?;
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

async fn seed_catalog_thread(world: &World, agent: &str, title: &str) -> anyhow::Result<String> {
    let thread = Uuid::new_v4().to_string();
    let (status, _) = world.api(
        "POST", Some(world.project), &format!("/api/memory/threads?agentId={agent}"),
        Some(&json!({"threadId": thread, "resourceId": "catalog-resource", "title": title, "metadata": {"scarlettChat": {"agentId": agent}}})),
    ).await?;
    anyhow::ensure!(status == 200, "thread creation returned {status}");
    Ok(thread)
}

pub async fn thread_catalog_navigation(world: &World) -> anyhow::Result<()> {
    let project = world.project;
    let agent = world.seed("agent_id")?;
    let thread = seed_catalog_thread(world, &agent, "Oldest catalog conversation").await?;
    let (status, _) = world.api(
        "POST", Some(project), &format!("/api/memory/save-messages?agentId={agent}"),
        Some(&json!({"messages": [{"id": Uuid::new_v4().to_string(), "threadId": thread,
            "resourceId": "catalog-resource", "role": "user", "content": "Catalog transcript only"}]})),
    ).await?;
    anyhow::ensure!(status == 200, "message creation returned {status}");
    for index in 0..25 {
        seed_catalog_thread(world, &agent, &format!("Newer catalog conversation {index}")).await?;
    }
    sqlx::query(r#"UPDATE scarlett_threads SET "updatedAt" = now() - interval '1 day', "updatedAtZ" = now() - interval '1 day' WHERE id = $1 AND project_id = $2"#)
        .bind(&thread).bind(project).execute(&world.pool).await?;
    world.goto(&format!("/agents/{agent}?project={project}")).await?;
    world.settled().await?;
    world.click("//nav[@aria-label='Agent sections']//a[normalize-space(.)='Threads']").await?;
    world.wait_path(&format!("/agents/{agent}/threads")).await?;
    let oldest = "//a[normalize-space(.)='Oldest catalog conversation']";
    let newest = "//a[normalize-space(.)='Newer catalog conversation 24']";
    world.find(newest).await?;
    world.gone(oldest).await?;
    world.find("//a[normalize-space(.)='New chat']").await?;
    world.click(&button("Next")).await?;
    world.find(oldest).await?;
    world.gone(newest).await?;
    world.click(&button("Previous")).await?;
    world.find(newest).await?;
    world.click(&button("Next")).await?;
    world.click(oldest).await?;
    world.wait_path(&format!("/agents/{agent}/threads/{thread}")).await?;
    world.find("//*[@aria-label='Conversation messages']//*[text()='Catalog transcript only']").await?;
    world.find("//textarea[@id='live-chat-prompt']").await?;
    Ok(())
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

async fn seed_catalog_schedule(world: &World, id: &str, workflow: &str) -> anyhow::Result<String> {
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH)?;
    let run_at = u64::try_from(now.as_millis())?.checked_add(86_400_000)
        .ok_or_else(|| anyhow::anyhow!("schedule time overflow"))?;
    let (status, schedule) = world.api("POST", Some(world.project), "/api/schedules", Some(&json!({
        "id": id, "workflowId": workflow, "runAt": run_at, "inputData": {}
    }))).await?;
    anyhow::ensure!((200..300).contains(&status), "schedule creation returned {status}");
    schedule["id"].as_str().map(str::to_owned).ok_or_else(|| anyhow::anyhow!("schedule response has no ID"))
}

pub async fn workflow_schedules_catalog_navigation(world: &World) -> anyhow::Result<()> {
    let project = world.project;
    let workflow = "code-agent-input-processor";
    let schedule = world.seed("schedule_id")?;
    let sibling = seed_catalog_schedule(world, "catalog-sibling", workflow).await?;
    let foreign = seed_catalog_schedule(world, "catalog-unrelated", "code-agent-output-processor").await?;
    let row = |id: &str| format!("//tr[td/code[normalize-space(.)='{id}']]//a");
    let selected = row(&schedule);
    let sibling = row(&sibling);
    let foreign = row(&foreign);
    world.goto(&format!("/factories/{project}/schedules")).await?;
    world.find(&foreign).await?;
    world.goto(&format!("/factories/{project}/workflows/{workflow}/schedules")).await?;
    world.find(&selected).await?;
    world.find(&sibling).await?;
    world.gone(&foreign).await?;
    world.fill("//*[@id='schedule-search']", &schedule).await?;
    world.find(&selected).await?;
    world.gone(&sibling).await?;
    world.fill("//*[@id='schedule-search']", "").await?;
    world.find(&sibling).await?;
    world.click(&selected).await?;
    world.wait_path(&format!("/schedules/{schedule}")).await?;
    let toggle = "//*[@data-testid='schedule-toggle-button']";
    world.find(&format!("{toggle}[normalize-space(.)='Pause']")).await?;
    world.click(toggle).await?;
    world.find(&format!("{toggle}[normalize-space(.)='Resume']")).await?;
    world.reload().await?;
    world.find(&format!("{toggle}[normalize-space(.)='Resume']")).await?;
    world.click(toggle).await?;
    world.find(&format!("{toggle}[normalize-space(.)='Pause']")).await?;
    Ok(())
}

async fn seed_catalog_trace(world: &World, span: &str, name: &str) -> anyhow::Result<String> {
    let trace = format!("catalog-{}", Uuid::new_v4());
    sqlx::query(
        r#"INSERT INTO scarlett_ai_spans
           ("traceId","spanId",name,"spanType","isEvent","startedAt","endedAt","createdAt",
            "startedAtZ","endedAtZ","createdAtZ","organizationId","userId",project_id)
           VALUES ($1,$2,$3,'agent_run',false,now(),now(),now(),now(),now(),now(),'local','local',$4)"#,
    )
    .bind(&trace).bind(span).bind(name).bind(world.project).execute(&world.pool).await?;
    Ok(trace)
}

pub async fn trace_catalog_navigation(world: &World) -> anyhow::Result<()> {
    let project = world.project;
    let trace = seed_catalog_trace(world, "catalog-root", "Catalog trace root").await?;
    let other = seed_catalog_trace(world, "other-root", "Unrelated trace root").await?;
    let trace_row = format!("//table//a[normalize-space(.)='{trace}']");
    let other_row = format!("//table//a[normalize-space(.)='{other}']");
    world.goto(&format!("/factories/{project}/observability/traces")).await?;
    world.settled().await?;
    world.wait_text("Catalog trace root").await?;
    world.find(&trace_row).await?;
    world.find(&other_row).await?;
    world.fill("//*[@id='workflows-span-name']", "Catalog trace root").await?;
    world.click(&button("Filter")).await?;
    world.wait_path("spanName=").await?;
    world.find(&trace_row).await?;
    world.gone(&other_row).await?;
    world.click(&trace_row).await?;
    world.wait_path(&format!("/observability/traces/{trace}")).await?;
    world.wait_text(&format!("Trace {trace}")).await?;
    world.find("//main[@class='workflows-trace-detail']//pre[contains(.,'catalog-root')]").await?;
    world.click("//nav[@aria-label='Breadcrumb']//a[normalize-space(.)='Traces']").await?;
    world.find(&trace_row).await?;
    world.gone(&other_row).await?;
    world.fill("//*[@id='workflows-span-name']", "").await?;
    world.click(&button("Filter")).await?;
    world.find(&other_row).await?;
    Ok(())
}


pub async fn processors_catalog_opens_loaded_processor(world: &World) -> anyhow::Result<()> {
    let project = world.project;
    let path = format!("/factories/{project}/processors");
    let processor = "//table//a[contains(@href,'/processors/personal-data-filter')]";
    world.goto(&path).await?;
    world.settled().await?;
    world.find(processor).await?;
    world.fill("//*[@id='processors-search']", "not a registered processor").await?;
    world.wait_text("No Processors match your search").await?;
    world.gone(processor).await?;
    world.fill("//*[@id='processors-search']", "personal-data-filter").await?;
    world.click(processor).await?;
    world.wait_path(&format!("{path}/personal-data-filter")).await?;
    world.find("//*[@id='processor-phase']/option[@value='inputStep' and not(@disabled)]").await?;
    Ok(())
}

pub async fn agent_workflow_catalog_filters_and_starts_run(world: &World) -> anyhow::Result<()> {
    let root = format!("/factories/{}/workflows", world.project);
    let row = "//table//a[normalize-space(.)='e2e-quick']";
    let other = "//table//a[normalize-space(.)='e2e-slow']";
    let search = "//*[@id='workflows-workflow-search']";
    world.goto(&format!("{root}?source=agent_api")).await?;
    world.settled().await?;
    world.find(row).await?;
    world.find(other).await?;
    world.fill(search, "e2e-quick").await?;
    world.gone(other).await?;
    world.find(row).await?;
    world.fill(search, "").await?;
    world.find(other).await?;
    world.click(row).await?;
    world.wait_path(&format!("{root}/agent/e2e-quick")).await?;
    world.find("//section[@aria-label='Workflow graph']//pre[contains(.,'pause')]").await?;
    world.fill("//*[@id='workflows-run-input']", "{}").await?;
    let mark = world.mark().await?;
    world.click(&button("Run")).await?;
    let run = crate::kit::until("the workflow run route", || async {
        let path = world.path().await?;
        Ok(path.split_once("run_id=").and_then(|(_, tail)| tail.split('&').next())
            .filter(|id| !id.is_empty()).map(str::to_owned))
    }).await?;
    anyhow::ensure!(run != world.seed("run_id")?, "a newly created run must not reuse the seeded run");
    world.find("//section[@class='workflows-run-detail']//button[normalize-space(.)='Data inspector']").await?;
    let api = format!("/api/workflows/e2e-quick/runs/{run}");
    let (status, result) = world.api("GET", Some(world.project), &api, None).await?;
    anyhow::ensure!(status == 200 && result["runId"] == run.as_str(), "run must exist under the selected workflow");
    anyhow::ensure!(world.sent(mark, "POST", "/api/workflows/e2e-quick/create-run").await? == 1, "expected one create-run request");
    anyhow::ensure!(world.sent(mark, "POST", &format!("/api/workflows/e2e-quick/start?runId={run}")).await? == 1, "expected the selected run to be started");
    Ok(())
}

pub async fn agent_workflow_schedule_tab_opens_scoped_schedule(world: &World) -> anyhow::Result<()> {
    let project = world.project;
    let schedule = world.seed("schedule_id")?;
    let other_id = "e2e-out-of-workflow-schedule";
    let run_at = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH)?.as_millis() + 86_400_000;
    let (status, other) = world.api("POST", Some(project), "/api/schedules", Some(&json!({
        "id": other_id, "workflowId": "code-agent-output-processor", "runAt": run_at, "inputData": {}
    }))).await?;
    anyhow::ensure!((200..300).contains(&status), "other workflow schedule creation returned {status}");
    let other = other["id"].as_str().ok_or_else(|| anyhow::anyhow!("other workflow schedule has no ID"))?;
    world.goto(&format!("/factories/{project}/workflows/agent/code-agent-input-processor")).await?;
    world.settled().await?;
    world.click("//*[@id='workflows-tab-schedules']").await?;
    world.wait_path("tab=schedules").await?;
    let panel = "//section[@role='tabpanel' and @aria-label='Workflow schedules']";
    let scheduled = format!("{panel}//a[normalize-space(.)='{schedule}']");
    world.find(&format!("{scheduled}/following-sibling::span[normalize-space(.)='active']")).await?;
    world.gone(&format!("{panel}//a[normalize-space(.)='{other}']")).await?;
    world.click(&scheduled).await?;
    world.wait_path(&format!("/factories/{project}/schedules/{schedule}")).await?;
    world.click("//*[@data-testid='schedule-toggle-button' and normalize-space(.)='Pause']").await?;
    world.wait_text("Schedule paused").await?;
    let (status, saved) = world.api("GET", Some(project), &format!("/api/schedules/{schedule}"), None).await?;
    anyhow::ensure!(status == 200 && saved["status"] == "paused", "the opened schedule must be paused in storage");
    Ok(())
}
