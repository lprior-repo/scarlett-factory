use super::*;

#[tokio::test]
async fn mounted_board_lifecycle_persists_reads_and_scopes_project_changes() -> TestResult<()> {
    let fx = fixture().await?;
    let router = router_for(&fx).await?;
    let project = uuid::Uuid::new_v4().to_string();
    let peer_project = uuid::Uuid::new_v4().to_string();
    for (id, name) in [
        (&project, "Board lifecycle target"),
        (&peer_project, "Board lifecycle peer"),
    ] {
        sqlx::query(
            "INSERT INTO factory_projects (id, org_id, created_by, name, created_at, updated_at) \
             VALUES ($1::uuid, 'local', 'local', $2, now(), now())",
        )
        .bind(id)
        .bind(name)
        .execute(&fx.pool)
        .await?;
    }
    let project_path = format!("/web/factory/projects/{project}/boards");
    let peer_path = format!("/web/factory/projects/{peer_project}/boards");
    let detail_path = format!("{project_path}/launch");
    let peer_detail_path = format!("{peer_path}/launch");

    let (status, catalog_before) = send(&router, Method::GET, &project_path, None).await?;
    assert_eq!(status, StatusCode::OK, "{catalog_before}");
    assert!(
        catalog_before["boards"]
            .as_array()
            .is_some_and(|boards| boards.iter().all(|board| board["id"] != "launch"))
    );
    let (status, initial_work) =
        send(&router, Method::GET, &format!("{project_path}/work"), None).await?;
    assert_eq!(status, StatusCode::OK, "{initial_work}");
    assert_eq!(initial_work["board"]["key"], "work");

    let definition = json!({
        "key":"launch",
        "name":"Launch board",
        "description":"Tracks release readiness",
        "phases":[
            {"key":"ready","name":"Ready","kind":"resting","nextPhases":["shipped"]},
            {"key":"shipped","name":"Shipped","kind":"terminal"}
        ]
    });
    let (status, created) = send(
        &router,
        Method::POST,
        &project_path,
        Some(definition.clone()),
    )
    .await?;
    assert_eq!(status, StatusCode::CREATED, "{created}");
    assert_eq!(created["board"]["key"], "launch");
    assert_eq!(created["board"]["name"], "Launch board");
    assert_eq!(created["board"]["description"], "Tracks release readiness");
    assert_eq!(created["board"]["phases"][0]["key"], "ready");
    let first_revision = created["board"]["revision"]
        .as_i64()
        .ok_or("created board has no revision")?;

    let mut peer_definition = definition.clone();
    peer_definition["name"] = json!("Peer launch board");
    let (status, peer_created) =
        send(&router, Method::POST, &peer_path, Some(peer_definition)).await?;
    assert_eq!(status, StatusCode::CREATED, "{peer_created}");
    assert_eq!(peer_created["board"]["name"], "Peer launch board");
    let (status, peer_catalog) = send(&router, Method::GET, &peer_path, None).await?;
    assert_eq!(status, StatusCode::OK, "{peer_catalog}");
    assert!(
        peer_catalog["boards"]
            .as_array()
            .is_some_and(|boards| { boards.iter().any(|board| board["id"] == "launch") }),
        "peer project is missing its separately created board: {peer_catalog}"
    );
    let (status, peer_detail) = send(&router, Method::GET, &peer_detail_path, None).await?;
    assert_eq!(status, StatusCode::OK, "{peer_detail}");
    assert_eq!(peer_detail["board"]["name"], "Peer launch board");

    let item_id = uuid::Uuid::new_v4().to_string();
    let board_item_id = uuid::Uuid::new_v4().to_string();
    sqlx::query(
        "INSERT INTO factory_work_items (id, org_id, factory_project_id, title, created_at, updated_at) \
         VALUES ($1::uuid, 'local', $2::uuid, 'Release readiness card', now(), now())",
    )
    .bind(&item_id)
    .bind(&project)
    .execute(&fx.pool)
    .await?;
    sqlx::query(
        "INSERT INTO factory_board_items \
         (id, org_id, factory_project_id, work_item_id, board, stages, stage_history, sessions, created_by, created_at, updated_at) \
         VALUES ($1::uuid, 'local', $2::uuid, $3, 'launch', '[\"ready\"]', '[]', '{}', 'local', now(), now())",
    )
    .bind(&board_item_id)
    .bind(&project)
    .bind(&item_id)
    .execute(&fx.pool)
    .await?;
    let phases_path = format!("{detail_path}/phases?cards=true");
    let (status, phases) = send(&router, Method::GET, &phases_path, None).await?;
    assert_eq!(status, StatusCode::OK, "{phases}");
    assert_eq!(phases["boardTotal"], 1);
    assert_eq!(phases["matchingTotal"], 1);
    assert_eq!(phases["phases"][0]["phase"], "ready");
    assert_eq!(phases["phases"][0]["total"], 1);
    assert_eq!(phases["workItems"][0]["id"], board_item_id);
    assert_eq!(
        phases["workItems"][0]["workItem"]["title"],
        "Release readiness card"
    );

    let (status, detail) = send(&router, Method::GET, &detail_path, None).await?;
    assert_eq!(status, StatusCode::OK, "{detail}");
    assert_eq!(detail["board"]["revision"], first_revision);
    assert_eq!(detail["board"]["phases"][0]["name"], "Ready");
    let (status, peer_catalog_after_create) = send(&router, Method::GET, &peer_path, None).await?;
    assert_eq!(status, StatusCode::OK, "{peer_catalog_after_create}");
    assert!(
        peer_catalog_after_create["boards"]
            .as_array()
            .is_some_and(|boards| { boards.iter().any(|board| board["id"] == "launch") })
    );

    let replacement = json!({
        "name":"Release train",
        "description":"Updated release readiness",
        "expectedRevision":first_revision,
        "phases":[
            {"key":"ready","name":"Ready for launch","kind":"resting","nextPhases":["shipped"]},
            {"key":"shipped","name":"Shipped","kind":"terminal"}
        ]
    });
    let (status, updated) = send(&router, Method::PATCH, &detail_path, Some(replacement)).await?;
    assert_eq!(status, StatusCode::OK, "{updated}");
    assert_eq!(updated["board"]["name"], "Release train");
    assert_eq!(updated["board"]["description"], "Updated release readiness");
    assert_eq!(updated["board"]["phases"][0]["name"], "Ready for launch");
    let updated_revision = updated["board"]["revision"]
        .as_i64()
        .ok_or("updated board has no revision")?;
    assert!(updated_revision > first_revision);
    let (status, stale_update) = send(
        &router,
        Method::PATCH,
        &detail_path,
        Some(json!({
            "name":"Stale release train",
            "description":"Stale description",
            "expectedRevision":first_revision,
            "phases":[
                {"key":"ready","name":"Stale ready","kind":"resting","nextPhases":["shipped"]},
                {"key":"shipped","name":"Shipped","kind":"terminal"}
            ]
        })),
    )
    .await?;
    assert_eq!(status, StatusCode::CONFLICT, "{stale_update}");
    assert_eq!(stale_update["error"], "revision_mismatch");

    let (status, read_after_update) = send(&router, Method::GET, &detail_path, None).await?;
    assert_eq!(status, StatusCode::OK, "{read_after_update}");
    assert_eq!(read_after_update["board"]["name"], "Release train");
    assert_eq!(read_after_update["board"]["revision"], updated_revision);
    assert_eq!(
        read_after_update["board"]["phases"][0]["name"],
        "Ready for launch"
    );
    let (status, phases_after_update) = send(&router, Method::GET, &phases_path, None).await?;
    assert_eq!(status, StatusCode::OK, "{phases_after_update}");
    assert_eq!(phases_after_update["phases"][0]["phase"], "ready");
    assert_eq!(phases_after_update["phases"][0]["total"], 1);
    assert_eq!(phases_after_update["workItems"][0]["id"], board_item_id);
    let (status, peer_after_update) = send(&router, Method::GET, &peer_detail_path, None).await?;
    assert_eq!(status, StatusCode::OK, "{peer_after_update}");
    assert_eq!(peer_after_update["board"]["name"], "Peer launch board");

    let (status, custom_reset) = send(
        &router,
        Method::POST,
        &format!("{detail_path}/reset"),
        Some(json!({"expectedRevision":updated_revision})),
    )
    .await?;
    assert_eq!(status, StatusCode::CONFLICT, "{custom_reset}");
    assert_eq!(custom_reset["error"], "not_code_board");

    let work_path = format!("{project_path}/work");
    let (status, work_before_edit) = send(&router, Method::GET, &work_path, None).await?;
    assert_eq!(status, StatusCode::OK, "{work_before_edit}");
    let work_revision = work_before_edit["board"]["revision"]
        .as_i64()
        .ok_or("Work board has no revision")?;
    let work_phases = work_before_edit["board"]["phases"].clone();
    let (status, changed_work) = send(
        &router,
        Method::PATCH,
        &work_path,
        Some(json!({"name":"Temporary Work Name","description":null,"expectedRevision":work_revision,"phases":work_phases})),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{changed_work}");
    assert_eq!(changed_work["board"]["name"], "Temporary Work Name");
    let changed_work_revision = changed_work["board"]["revision"]
        .as_i64()
        .ok_or("changed Work board has no revision")?;
    let (status, reset_work) = send(
        &router,
        Method::POST,
        &format!("{work_path}/reset"),
        Some(json!({"expectedRevision":changed_work_revision})),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{reset_work}");
    assert_eq!(reset_work["board"]["key"], "work");
    assert_eq!(reset_work["board"]["name"], "Work");
    assert_eq!(reset_work["board"]["phases"][0]["key"], "intake");
    let (status, read_after_reset) = send(&router, Method::GET, &work_path, None).await?;
    assert_eq!(status, StatusCode::OK, "{read_after_reset}");
    assert_eq!(read_after_reset["board"]["name"], "Work");
    assert_eq!(
        read_after_reset["board"]["revision"],
        reset_work["board"]["revision"]
    );
    let reset_revision = reset_work["board"]["revision"]
        .as_i64()
        .ok_or("reset Work board has no revision")?;
    assert!(reset_revision > changed_work_revision);
    assert_ne!(read_after_reset["board"]["name"], "Temporary Work Name");
    let (status, stale_reset) = send(
        &router,
        Method::POST,
        &format!("{work_path}/reset"),
        Some(json!({"expectedRevision":changed_work_revision})),
    )
    .await?;
    assert_eq!(status, StatusCode::CONFLICT, "{stale_reset}");
    assert_eq!(stale_reset["error"], "revision_mismatch");
    let (status, after_stale_reset) = send(&router, Method::GET, &work_path, None).await?;
    assert_eq!(status, StatusCode::OK, "{after_stale_reset}");
    assert_eq!(after_stale_reset["board"]["name"], "Work");
    assert_eq!(after_stale_reset["board"]["revision"], reset_revision);

    sqlx::query("DELETE FROM factory_board_items WHERE id = $1::uuid")
        .bind(&board_item_id)
        .execute(&fx.pool)
        .await?;
    sqlx::query("DELETE FROM factory_work_items WHERE id = $1::uuid")
        .bind(&item_id)
        .execute(&fx.pool)
        .await?;
    let delete_path = format!("{detail_path}?expectedRevision={updated_revision}");
    let (status, _, body) = raw(&router, Method::DELETE, &delete_path, None).await?;
    assert_eq!(
        status,
        StatusCode::NO_CONTENT,
        "{}",
        String::from_utf8_lossy(&body)
    );
    let (status, deleted_read) = send(&router, Method::GET, &detail_path, None).await?;
    assert_eq!(status, StatusCode::NOT_FOUND, "{deleted_read}");
    assert_eq!(deleted_read["error"], "board_not_found");
    let (status, peer_deleted_read) = send(&router, Method::GET, &peer_detail_path, None).await?;
    assert_eq!(status, StatusCode::OK, "{peer_deleted_read}");
    assert_eq!(peer_deleted_read["board"]["name"], "Peer launch board");
    let (status, catalog_after_delete) = send(&router, Method::GET, &project_path, None).await?;
    assert_eq!(status, StatusCode::OK, "{catalog_after_delete}");
    assert!(
        catalog_after_delete["boards"]
            .as_array()
            .is_some_and(|boards| { boards.iter().all(|board| board["id"] != "launch") })
    );
    let (status, peer_catalog_after_delete) = send(&router, Method::GET, &peer_path, None).await?;
    assert_eq!(status, StatusCode::OK, "{peer_catalog_after_delete}");
    assert!(
        peer_catalog_after_delete["boards"]
            .as_array()
            .is_some_and(|boards| { boards.iter().any(|board| board["id"] == "launch") })
    );
    Ok(())
}
