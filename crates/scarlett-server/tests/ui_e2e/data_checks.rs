use crate::kit::{button, testid, until, World};

async fn typed_audit_row(
    world: &World,
    project: uuid::Uuid,
    action: &str,
    name: &str,
) -> anyhow::Result<()> {
    sqlx::query(
        "INSERT INTO audit_events (id, org_id, actor_id, actor_type, action, targets, metadata, \
         factory_project_id, context, occurred_at) \
         VALUES (gen_random_uuid(), 'local', 'e2e-audit-actor', 'human', $1, $2, '{}'::jsonb, $3, \
         '{}'::jsonb, date_trunc('milliseconds', statement_timestamp()))",
    )
    .bind(action)
    .bind(serde_json::json!([{"type":"board","id":"b1","name":name}]))
    .bind(project.to_string())
    .execute(&world.pool)
    .await?;
    Ok(())
}

async fn audit_row(
    world: &World,
    project: uuid::Uuid,
    actor: &str,
    name: &str,
) -> anyhow::Result<()> {
    sqlx::query(
        "INSERT INTO audit_events (id, org_id, actor_id, actor_type, action, targets, metadata, \
         factory_project_id, context, occurred_at) \
         VALUES (gen_random_uuid(), 'local', $1, 'human', 'e2e.audit.probe', $2, '{}'::jsonb, $3, \
         '{}'::jsonb, date_trunc('milliseconds', statement_timestamp()))",
    )
    .bind(actor)
    .bind(serde_json::json!([{"type":"board","id":"b1","name":name}]))
    .bind(project.to_string())
    .execute(&world.pool)
    .await?;
    Ok(())
}

pub async fn audit_lists_this_projects_events_only(world: &World) -> anyhow::Result<()> {
    audit_row(
        world,
        world.project,
        "e2e-alpha-actor",
        "Alpha audit target",
    )
    .await?;
    audit_row(world, world.other, "e2e-beta-actor", "Beta audit target").await?;
    world
        .goto(&format!("/factories/{}/audit", world.project))
        .await?;
    world.wait_text("Alpha audit target").await?;
    world.wait_text("e2e.audit.probe").await?;
    anyhow::ensure!(
        !world.body_text().await?.contains("Beta audit target"),
        "another project's audit event must not be listed"
    );
    Ok(())
}

pub async fn audit_filters_narrow_the_listed_events(world: &World) -> anyhow::Result<()> {
    typed_audit_row(
        world,
        world.empty,
        "factory.board.created",
        "Filtered board event",
    )
    .await?;
    typed_audit_row(
        world,
        world.empty,
        "factory.skill.created",
        "Filtered skill event",
    )
    .await?;
    let page = format!("/factories/{}/audit", world.empty);
    world.goto(&page).await?;
    world.settled().await?;
    world.find(&testid("factory-audit")).await?;
    world.wait_text("Filtered board event").await?;
    world.wait_text("Filtered skill event").await?;

    world
        .click("//select[@id='audit-namespace']/option[@value='board']")
        .await?;
    world.wait_text("Filtered board event").await?;
    world.wait_no_text("Filtered skill event").await?;
    let requests = world.requests().await?;
    anyhow::ensure!(
        requests.iter().any(|request| {
            request.url.contains("/audit?") && request.url.contains("namespaces=board")
        }),
        "the namespace filter must reach the audit request: {requests:?}"
    );
    world
        .find("//select[@id='audit-action']/option[@value='factory.board.created']")
        .await?;
    anyhow::ensure!(
        world
            .count("//select[@id='audit-action']/option[@value='factory.skill.created']")
            .await?
            == 0,
        "the action filter must only offer the selected namespace"
    );

    world
        .click("//select[@id='audit-action']/option[@value='factory.board.updated']")
        .await?;
    world
        .wait_text("No audit events match these filters.")
        .await?;
    world.wait_no_text("Filtered board event").await?;

    typed_audit_row(
        world,
        world.empty,
        "factory.board.updated",
        "Filtered board update",
    )
    .await?;
    world.reload().await?;
    world.settled().await?;
    world
        .click("//select[@id='audit-namespace']/option[@value='board']")
        .await?;
    world
        .click("//select[@id='audit-action']/option[@value='factory.board.updated']")
        .await?;
    world.wait_text("Filtered board update").await?;
    world.wait_no_text("Filtered board event").await?;

    world
        .click("//select[@id='audit-namespace']/option[@value='skill']")
        .await?;
    let stale = "//select[@id='audit-action']/option[@value='factory.board.updated']";
    until("the stale action filter to be dropped", || async {
        let offered = world.count(stale).await?;
        Ok((offered == 0).then_some(()))
    })
    .await?;
    world
        .click("//select[@id='audit-action']/option[@value='factory.skill.created']")
        .await?;
    world.wait_text("Filtered skill event").await?;
    world.wait_no_text("Filtered board event").await?;
    world.wait_no_text("Filtered board update").await?;
    Ok(())
}

pub async fn audit_load_more_and_retry_recover_the_list(world: &World) -> anyhow::Result<()> {
    sqlx::query(
        "INSERT INTO audit_events (id, org_id, actor_id, actor_type, action, targets, metadata, \
         factory_project_id, context, occurred_at) \
         SELECT gen_random_uuid(), 'local', 'e2e-audit-actor', 'human', 'factory.board.created', \
         jsonb_build_array(jsonb_build_object('type','board','id','b1','name','Paged event ' || n)), \
         '{}'::jsonb, $1, '{}'::jsonb, now() - (n || ' milliseconds')::interval \
         FROM generate_series(1, 60) AS n",
    )
    .bind(world.empty.to_string())
    .execute(&world.pool)
    .await?;
    let page = format!("/factories/{}/audit", world.empty);
    world.goto(&page).await?;
    world.settled().await?;
    world.find(&testid("factory-audit")).await?;
    world.wait_text("Paged event 1").await?;
    let first_page = world.count("//li[@class='audit-event']").await?;
    anyhow::ensure!(
        first_page == 50,
        "the first audit page must hold 50 events, got {first_page}"
    );
    world.find(&button("Load more")).await?;
    world.click(&button("Load more")).await?;
    until("the second audit page to be appended", || async {
        let rows = world.count("//li[@class='audit-event']").await?;
        Ok((rows == 60).then_some(()))
    })
    .await?;
    world.wait_text("Paged event 60").await?;
    world.gone(&button("Load more")).await?;

    world.fail("/audit?", 500).await?;
    world.reload().await?;
    world.settled().await?;
    world.wait_text("Could not load audit events:").await?;
    world.heal().await?;
    world.click(&button("Retry")).await?;
    world.wait_text("Paged event 1").await?;
    world.gone("//*[@role='alert']").await
}

pub async fn activity_redirects_to_the_factory_home(world: &World) -> anyhow::Result<()> {
    world
        .goto(&format!("/factories/{}/activity", world.project))
        .await?;
    crate::kit::until("the redirect", || async {
        Ok((!world.path().await?.ends_with("/activity")).then_some(()))
    })
    .await?;
    anyhow::ensure!(
        world
            .path()
            .await?
            .starts_with(&format!("/factories/{}", world.project)),
        "activity must land inside the same factory"
    );
    Ok(())
}

async fn stored_agent(
    world: &World,
    project: uuid::Uuid,
    id: &str,
    name: &str,
) -> anyhow::Result<()> {
    let body = serde_json::json!({
        "id": id, "name": name, "instructions": "Answer in one line.",
        "tools": {}, "agents": {}, "workflows": {}, "skills": {},
        "visibility": "private", "model": {"provider": "openai", "name": "scripted"}
    });
    let (status, reply) = world
        .api("POST", Some(project), "/api/stored/agents", Some(&body))
        .await?;
    anyhow::ensure!(
        (200..300).contains(&status),
        "create agent answered {status}: {reply}"
    );
    Ok(())
}

pub async fn library_lists_this_projects_agents_only(world: &World) -> anyhow::Result<()> {
    stored_agent(world, world.project, "lib-alpha", "Library alpha agent").await?;
    stored_agent(world, world.other, "lib-beta", "Library beta agent").await?;
    world
        .goto(&format!("/agent-builder/library?project={}", world.project))
        .await?;
    world.settled().await?;
    world.wait_text("Library alpha agent").await?;
    anyhow::ensure!(
        !world.body_text().await?.contains("Library beta agent"),
        "another project's agent must not be listed"
    );
    Ok(())
}

async fn saved_query(world: &World, project: uuid::Uuid, name: &str) -> anyhow::Result<()> {
    let body = serde_json::json!({"name": name, "sql": "select 1"});
    let (status, reply) = world
        .api(
            "POST",
            Some(project),
            &format!("/api/v1/insights/queries?projectId={project}"),
            Some(&body),
        )
        .await?;
    anyhow::ensure!(
        (200..300).contains(&status),
        "save query answered {status}: {reply}"
    );
    Ok(())
}

pub async fn insights_list_this_projects_queries_only(world: &World) -> anyhow::Result<()> {
    saved_query(world, world.project, "Alpha saved query").await?;
    saved_query(world, world.other, "Beta saved query").await?;
    world
        .goto(&format!("/factories/{}/insights", world.project))
        .await?;
    world.settled().await?;
    world.wait_text("Alpha saved query").await?;
    anyhow::ensure!(
        !world.body_text().await?.contains("Beta saved query"),
        "another project's saved query must not be listed"
    );
    Ok(())
}

pub async fn templates_list_shows_the_builtin_template(world: &World) -> anyhow::Result<()> {
    world
        .goto(&format!("/templates?project={}", world.project))
        .await?;
    world.settled().await?;
    world.wait_text("Weather Agent").await
}

pub async fn fleet_shows_what_the_server_reports(world: &World) -> anyhow::Result<()> {
    world
        .goto(&format!("/factories/{}/fleet", world.project))
        .await?;
    world.settled().await?;
    world.find("//*[@data-testid='fleet-page']").await?;
    let (status, state) = world
        .api(
            "GET",
            Some(world.project),
            "/api/factory/fleet/status",
            None,
        )
        .await?;
    let shown = [
        ("fleet-scope", 200),
        ("fleet-off", 200),
        ("fleet-unavailable", 0),
    ];
    let mut matches = 0;
    for (id, _) in shown {
        matches += world.count(&format!("//*[@data-testid='{id}']")).await?;
    }
    anyhow::ensure!(
        matches == 1,
        "fleet must show exactly one of scope, off, unavailable; status {status}: {state}"
    );
    Ok(())
}

pub async fn metrics_show_this_projects_work_in_progress(world: &World) -> anyhow::Result<()> {
    let read = |project: uuid::Uuid| async move {
        let (status, body) = world
            .api(
                "GET",
                Some(project),
                &format!("/web/factory/projects/{project}/metrics"),
                None,
            )
            .await?;
        anyhow::ensure!(status == 200, "metrics answered {status}: {body}");
        body["metrics"]["wipTotal"]
            .as_u64()
            .ok_or_else(|| anyhow::anyhow!("metrics without wipTotal: {body}"))
    };
    let mine = read(world.project).await?;
    let theirs = read(world.other).await?;
    anyhow::ensure!(
        mine >= 1,
        "the seeded flow card must count as work in progress"
    );
    anyhow::ensure!(theirs == 0, "the other project has no work, got {theirs}");
    world
        .goto(&format!("/factories/{}/metrics", world.project))
        .await?;
    world.settled().await?;
    world.wait_text("Work in progress").await?;
    let shown = world
        .text_of("//dt[normalize-space(.)='Work in progress']/following-sibling::dd")
        .await?;
    anyhow::ensure!(
        shown.trim() == mine.to_string(),
        "the screen shows {shown}, the server reports {mine}"
    );
    Ok(())
}

pub async fn fleet_configured_and_idle_shows_its_capacity(world: &World) -> anyhow::Result<()> {
    let (status, state) = world
        .api(
            "GET",
            Some(world.project),
            "/api/factory/fleet/status",
            None,
        )
        .await?;
    anyhow::ensure!(status == 200, "fleet status answered {status}: {state}");
    anyhow::ensure!(
        state["configured"] == true,
        "the fleet must be configured: {state}"
    );
    let capacity = state["capacity"]
        .as_u64()
        .ok_or_else(|| anyhow::anyhow!("no capacity in {state}"))?;
    anyhow::ensure!(
        capacity == 4,
        "capacity must follow globalCap 4, got {capacity}"
    );
    world
        .goto(&format!("/factories/{}/fleet", world.project))
        .await?;
    world.settled().await?;
    world.find("//*[@data-testid='fleet-scope']").await?;
    world.wait_text("Intake active").await?;
    world.wait_text("Policy generation").await?;
    let reserved = world
        .text_of("//dt[normalize-space(.)='Reserved slots']/following-sibling::dd")
        .await?;
    anyhow::ensure!(
        reserved.trim() == state["reservedSlots"].to_string(),
        "reserved slots on screen {reserved}, server {}",
        state["reservedSlots"]
    );
    let shown = world
        .text_of("//dt[normalize-space(.)='Available slots']/following-sibling::dd")
        .await?;
    anyhow::ensure!(
        shown.trim() == state["availableSlots"].to_string(),
        "available slots on screen {shown}, server {}",
        state["availableSlots"]
    );
    anyhow::ensure!(
        world.count("//*[@data-testid='fleet-off']").await? == 0,
        "a configured fleet must not say it is off"
    );
    Ok(())
}

pub async fn fleet_unconfigured_says_it_is_off(world: &World) -> anyhow::Result<()> {
    world
        .goto(&format!("/factories/{}/fleet", world.project))
        .await?;
    world.settled().await?;
    world.find("//*[@data-testid='fleet-off']").await?;
    world.wait_text("Fleet is off").await
}
