use super::*;

const PROJECT: &str = "e5520000-0000-4000-8000-000000000001";
const ROUTE_ITEM: &str = "e5530000-0000-4000-8000-000000000001";
const ROUTE_CARD: &str = "e5540000-0000-4000-8000-000000000001";
const ROUTE_SOURCE: &str = "e5550000-0000-4000-8000-000000000001";
const ROUTE: &str = "e5560000-0000-4000-8000-000000000001";

fn project_path(suffix: &str) -> String {
    format!("/web/factory/projects/{PROJECT}{suffix}")
}

async fn route_ids(router: &Router, board: &str) -> TestResult<Vec<String>> {
    let (status, body) = send(
        router,
        Method::GET,
        &project_path(&format!("/intake-routes?boardKey={board}")),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    Ok(body["intakeRoutes"]
        .as_array()
        .ok_or("intake route list omitted intakeRoutes")?
        .iter()
        .map(|route| {
            route["id"]
                .as_str()
                .map(str::to_owned)
                .ok_or_else(|| "intake route omitted id".into())
        })
        .collect::<TestResult<Vec<_>>>()?)
}

#[tokio::test]
async fn project_intake_route_read_does_not_prepare_registry() -> TestResult {
    let fx = fixture().await?;
    let router = router_for(&fx).await?;
    sqlx::query(
        "INSERT INTO factory_projects (id, org_id, created_by, name, created_at, updated_at) \
         VALUES ($1::uuid, 'local', 'local', 'Read only intake routes', now(), now())",
    )
    .bind(PROJECT)
    .execute(&fx.pool)
    .await?;
    crate::units::factory_intake_registry::seed_new_project(&fx.pool, "local", PROJECT).await?;
    sqlx::query(
        "DELETE FROM factory_board_definition_versions WHERE org_id='local' AND factory_project_id=$1",
    )
    .bind(PROJECT)
    .execute(&fx.pool)
    .await?;
    sqlx::query(
        "INSERT INTO factory_intake_routes
            (id, org_id, factory_project_id, name, enabled, position, when_condition,
             board_key, phase_key, on_events, join_closed_issue, opened_files_pull_requests,
             outsider_pull_requests_gated, move_to_board_key, revision, created_by, created_at, updated_by, updated_at)
         VALUES ($1::uuid, 'local', $2, 'Read only route', true, 0, NULL, 'work', 'intake',
                 '[\"work_item.opened\"]'::jsonb, false, true, false, NULL, 1,
                 'local', now(), 'local', now())",
    )
    .bind(ROUTE)
    .bind(PROJECT)
    .execute(&fx.pool)
    .await?;
    let before_routes: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM factory_intake_routes WHERE org_id='local' AND factory_project_id=$1",
    )
    .bind(PROJECT)
    .fetch_one(&fx.pool)
    .await?;
    let before_boards: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM factory_boards WHERE org_id='local' AND factory_project_id=$1",
    )
    .bind(PROJECT)
    .fetch_one(&fx.pool)
    .await?;
    let (status, body) = send(
        &router,
        Method::GET,
        &project_path(&format!("/intake-routes/{ROUTE}")),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    let versions: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM factory_board_definition_versions WHERE org_id='local' AND factory_project_id=$1",
    )
    .bind(PROJECT)
    .fetch_one(&fx.pool)
    .await?;
    assert_eq!(versions, 0);
    let after_routes: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM factory_intake_routes WHERE org_id='local' AND factory_project_id=$1",
    )
    .bind(PROJECT)
    .fetch_one(&fx.pool)
    .await?;
    assert_eq!(after_routes, before_routes);
    let after_boards: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM factory_boards WHERE org_id='local' AND factory_project_id=$1",
    )
    .bind(PROJECT)
    .fetch_one(&fx.pool)
    .await?;
    assert_eq!(after_boards, before_boards);
    Ok(())
}

#[tokio::test]
async fn project_intake_routes_orders_and_reroutes_round_trip() -> TestResult {
    let fx = fixture().await?;
    let router = router_for(&fx).await?;
    sqlx::query(
        "INSERT INTO factory_projects (id, org_id, created_by, name, created_at, updated_at) \
         VALUES ($1::uuid, 'local', 'local', 'Mounted intake routes', now(), now())",
    )
    .bind(PROJECT)
    .execute(&fx.pool)
    .await?;
    crate::units::factory_intake_registry::seed_new_project(&fx.pool, "local", PROJECT).await?;
    sqlx::query(
        "INSERT INTO factory_boards \
         (id, org_id, factory_project_id, board_key, name, position, revision, created_by, created_at, updated_by, updated_at) \
         VALUES (gen_random_uuid(), 'local', $1, 'triage', 'Triage', 10, 1, 'local', now(), 'local', now())",
    )
    .bind(PROJECT)
    .execute(&fx.pool)
    .await?;
    sqlx::query(
        "INSERT INTO factory_board_phases \
         (id, org_id, factory_project_id, board_key, phase_key, position, name, kind, next_phases, auto_start) \
         VALUES (gen_random_uuid(), 'local', $1, 'triage', 'inbox', 0, 'Inbox', 'resting', '[\"done\"]', false), \
                (gen_random_uuid(), 'local', $1, 'triage', 'done', 1, 'Done', 'terminal', '[]', false)",
    )
    .bind(PROJECT)
    .execute(&fx.pool)
    .await?;

    let list_path = project_path("/intake-routes");
    let (status, listed) = send(&router, Method::GET, &list_path, None).await?;
    assert_eq!(status, StatusCode::OK, "{listed}");
    assert_eq!(listed["canEdit"], true);
    assert!(
        listed["intakeRoutes"]
            .as_array()
            .is_some_and(|routes| !routes.is_empty())
    );

    let (status, rejected_create) = send(
        &router,
        Method::POST,
        &list_path,
        Some(json!({
            "name":"Invalid destination",
            "target":{"boardKey":"missing"},
            "on":["work_item.opened"]
        })),
    )
    .await?;
    assert_eq!(
        status,
        StatusCode::UNPROCESSABLE_ENTITY,
        "{rejected_create}"
    );
    let initial_route_count = listed["intakeRoutes"].as_array().unwrap().len();
    let (status, unchanged_list) = send(&router, Method::GET, &list_path, None).await?;
    assert_eq!(status, StatusCode::OK, "{unchanged_list}");
    assert_eq!(
        unchanged_list["intakeRoutes"].as_array().unwrap().len(),
        initial_route_count
    );

    let (status, created) = send(
        &router,
        Method::POST,
        &list_path,
        Some(json!({
            "name":"Send new issues to triage",
            "enabled":true,
            "target":{"boardKey":"triage","phaseKey":"inbox"},
            "on":["work_item.opened"]
        })),
    )
    .await?;
    assert_eq!(status, StatusCode::CREATED, "{created}");
    let route = created["intakeRoute"].clone();
    let route_id = route["id"]
        .as_str()
        .ok_or("create omitted route id")?
        .to_owned();
    assert_eq!(route["name"], "Send new issues to triage");
    assert_eq!(route["target"]["boardKey"], "triage");
    assert_eq!(route["target"]["phaseKey"], "inbox");
    assert_eq!(route["on"], json!(["work_item.opened"]));
    assert_eq!(route["revision"], 2);

    let route_path = project_path(&format!("/intake-routes/{route_id}"));
    let (status, fetched) = send(&router, Method::GET, &route_path, None).await?;
    assert_eq!(status, StatusCode::OK, "{fetched}");
    assert_eq!(fetched["intakeRoute"]["id"], route_id);
    assert_eq!(fetched["intakeRoute"]["target"]["boardKey"], "triage");

    let (status, patched) = send(
        &router,
        Method::PATCH,
        &route_path,
        Some(json!({"name":"Route new issues to triage","expectedRevision":2})),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{patched}");
    assert_eq!(patched["intakeRoute"]["name"], "Route new issues to triage");
    assert_eq!(patched["intakeRoute"]["revision"], 3);
    let (status, stale_patch) = send(
        &router,
        Method::PATCH,
        &route_path,
        Some(json!({"name":"Must not overwrite","expectedRevision":2})),
    )
    .await?;
    assert_eq!(status, StatusCode::CONFLICT, "{stale_patch}");
    let (status, after_stale_patch) = send(&router, Method::GET, &route_path, None).await?;
    assert_eq!(status, StatusCode::OK, "{after_stale_patch}");
    assert_eq!(
        after_stale_patch["intakeRoute"]["name"],
        "Route new issues to triage"
    );
    assert_eq!(after_stale_patch["intakeRoute"]["revision"], 3);

    let before_reorder = route_ids(&router, "work").await?;
    assert!(before_reorder.len() > 1);
    let reordered_ids: Vec<_> = before_reorder.iter().rev().cloned().collect();
    let reorder_path = project_path("/intake-routes/reorder");
    let (status, reordered) = send(
        &router,
        Method::POST,
        &reorder_path,
        Some(json!({"boardKey":"work","ids":reordered_ids})),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{reordered}");
    let observed = route_ids(&router, "work").await?;
    assert_eq!(observed, reordered_ids);
    let (status, rejected_reorder) = send(
        &router,
        Method::POST,
        &reorder_path,
        Some(json!({"boardKey":"work","ids":[observed[0],observed[0]]})),
    )
    .await?;
    assert_eq!(
        status,
        StatusCode::UNPROCESSABLE_ENTITY,
        "{rejected_reorder}"
    );
    assert_eq!(route_ids(&router, "work").await?, observed);

    let order_path = project_path("/intake-order");
    let (status, initial_order) = send(&router, Method::GET, &order_path, None).await?;
    assert_eq!(status, StatusCode::OK, "{initial_order}");
    let mut requested_order = initial_order["boards"]
        .as_array()
        .ok_or("intake order omitted boards")?
        .iter()
        .map(|board| {
            board["boardKey"]
                .as_str()
                .map(str::to_owned)
                .ok_or_else(|| "intake order board omitted boardKey".into())
        })
        .collect::<TestResult<Vec<_>>>()?;
    requested_order.retain(|board| board != "triage");
    requested_order.insert(0, "triage".to_owned());
    let (status, updated_order) = send(
        &router,
        Method::PUT,
        &order_path,
        Some(json!({"boardKeys":requested_order,"evaluator":"intake-order"})),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{updated_order}");
    assert_eq!(updated_order["evaluator"], "intake-order");
    let returned_order: Vec<_> = updated_order["boards"]
        .as_array()
        .ok_or("updated intake order omitted boards")?
        .iter()
        .map(|board| board["boardKey"].as_str().unwrap_or_default())
        .collect();
    assert_eq!(returned_order, requested_order);
    let (status, rejected_order) = send(
        &router,
        Method::PUT,
        &order_path,
        Some(json!({"boardKeys":["triage"],"evaluator":"route-list"})),
    )
    .await?;
    assert_eq!(status, StatusCode::CONFLICT, "{rejected_order}");
    let (status, order_after_rejection) = send(&router, Method::GET, &order_path, None).await?;
    assert_eq!(status, StatusCode::OK, "{order_after_rejection}");
    assert_eq!(order_after_rejection["evaluator"], "intake-order");
    let persisted_order: Vec<_> = order_after_rejection["boards"]
        .as_array()
        .ok_or("order after rejection omitted boards")?
        .iter()
        .map(|board| board["boardKey"].as_str().unwrap_or_default())
        .collect();
    assert_eq!(persisted_order, returned_order);
    assert_eq!(persisted_order, requested_order);

    let initial_phase: String = sqlx::query_scalar(
        "SELECT phase_key FROM factory_board_phases \
         WHERE org_id = 'local' AND factory_project_id = $1 AND board_key = 'work' AND kind = 'resting' \
         ORDER BY position LIMIT 1",
    )
    .bind(PROJECT)
    .fetch_one(&fx.pool)
    .await?;
    sqlx::query(
        "INSERT INTO factory_work_items (id, org_id, factory_project_id, title, created_at, updated_at) \
         VALUES ($1::uuid, 'local', $2, 'Mounted reroute candidate', now(), now())",
    )
    .bind(ROUTE_ITEM)
    .bind(PROJECT)
    .execute(&fx.pool)
    .await?;
    sqlx::query(
        "INSERT INTO factory_board_items \
         (id, org_id, factory_project_id, work_item_id, board, stages, stage_history, sessions, created_by, created_at, updated_at) \
         VALUES ($1::uuid, 'local', $2, $3, 'work', jsonb_build_array($4::text), '[]', '{}', 'local', now(), now())",
    )
    .bind(ROUTE_CARD)
    .bind(PROJECT)
    .bind(ROUTE_ITEM)
    .bind(&initial_phase)
    .execute(&fx.pool)
    .await?;
    sqlx::query(
        "INSERT INTO factory_work_item_sources \
         (id, org_id, factory_project_id, work_item_id, provider, integration_id, source_type, external_id, labels, role, metadata, created_at, updated_at) \
         VALUES ($1::uuid, 'local', $2, $3, 'github', 'mounted', 'issue', 'mounted-reroute-candidate', '[]', 'origin', '{}', now(), now())",
    )
    .bind(ROUTE_SOURCE)
    .bind(PROJECT)
    .bind(ROUTE_ITEM)
    .execute(&fx.pool)
    .await?;

    let reroute_path = project_path("/intake-routes/reroute");
    let (status, preview) = send(&router, Method::GET, &reroute_path, None).await?;
    assert_eq!(status, StatusCode::OK, "{preview}");
    assert!(
        preview["total"].as_u64().unwrap_or_default() >= 1,
        "{preview}"
    );
    assert!(
        preview["moves"]
            .as_array()
            .unwrap()
            .iter()
            .any(|move_group| {
                move_group["fromBoard"] == "work" && move_group["toBoard"] == "triage"
            }),
        "{preview}"
    );
    let (status, applied) = send(&router, Method::POST, &reroute_path, None).await?;
    assert_eq!(status, StatusCode::OK, "{applied}");
    assert_eq!(applied["moved"], 1);
    assert_eq!(applied["skipped"], 0);
    let placement: (Option<String>, sqlx::types::Json<Vec<String>>) =
        sqlx::query_as("SELECT board, stages FROM factory_board_items WHERE id = $1::uuid")
            .bind(ROUTE_CARD)
            .fetch_one(&fx.pool)
            .await?;
    assert_eq!(placement.0.as_deref(), Some("triage"));
    assert_eq!(placement.1.0, ["inbox"]);
    let (status, after_reroute) = send(&router, Method::GET, &reroute_path, None).await?;
    assert_eq!(status, StatusCode::OK, "{after_reroute}");
    assert_eq!(after_reroute["total"], 0);

    let (status, stale_delete) = send(
        &router,
        Method::DELETE,
        &project_path(&format!("/intake-routes/{route_id}?expectedRevision=2")),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::CONFLICT, "{stale_delete}");
    let (status, remains_after_stale_delete) =
        send(&router, Method::GET, &route_path, None).await?;
    assert_eq!(status, StatusCode::OK, "{remains_after_stale_delete}");
    assert_eq!(remains_after_stale_delete["intakeRoute"]["id"], route_id);
    let (status, deleted) = send(
        &router,
        Method::DELETE,
        &project_path(&format!("/intake-routes/{route_id}?expectedRevision=3")),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::NO_CONTENT);
    assert_eq!(deleted, Value::Null);
    let (status, missing_route) = send(&router, Method::GET, &route_path, None).await?;
    assert_eq!(status, StatusCode::NOT_FOUND, "{missing_route}");
    Ok(())
}
