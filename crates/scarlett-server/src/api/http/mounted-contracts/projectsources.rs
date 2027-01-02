use super::*;
use axum::{body::to_bytes, http::header};

const PROJECT: &str = "9a100000-0000-4000-8000-000000000001";
const INSTALLATION: &str = "9a100000-0000-4000-8000-000000000002";
const OTHER_PROJECT: &str = "9a100000-0000-4000-8000-000000000007";
const MISSING_PROJECT: &str = "9a100000-0000-4000-8000-000000000009";
const FOREIGN_PROJECT: &str = "9a100000-0000-4000-8000-000000000008";
const SECOND_INSTALLATION: &str = "9a100000-0000-4000-8000-000000000003";
const REPOSITORY: &str = "9a100000-0000-4000-8000-000000000004";
const CONNECTION: &str = "9a100000-0000-4000-8000-000000000005";
const LINK: &str = "9a100000-0000-4000-8000-000000000006";

async fn send_with_origin(
    router: &Router,
    method: Method,
    path: &str,
    body: Option<Value>,
    origin: &str,
) -> TestResult<(StatusCode, Value)> {
    let mut request = axum::http::Request::builder()
        .extension(crate::connection_metadata::loopback())
        .method(method)
        .uri(path)
        .header(header::HOST, "localhost")
        .header(header::ORIGIN, origin);
    let request_body = match body {
        Some(value) => {
            request = request.header(header::CONTENT_TYPE, "application/json");
            axum::body::Body::from(serde_json::to_vec(&value)?)
        }
        None => axum::body::Body::empty(),
    };
    let response = router.clone().oneshot(request.body(request_body)?).await?;
    let status = response.status();
    let bytes = to_bytes(response.into_body(), 1024 * 1024).await?;
    let body = if bytes.is_empty() {
        Value::Null
    } else {
        serde_json::from_slice(&bytes)?
    };
    Ok((status, body))
}

async fn seed_source_control(fx: &Fixture) -> TestResult<()> {
    sqlx::query(
        "INSERT INTO projects (id, org_id, created_by, name, created_at, updated_at) \
         VALUES ($1::uuid, 'local', 'local', 'Source control route fixture', now(), now())",
    )
    .bind(PROJECT)
    .execute(&fx.pool)
    .await?;
    sqlx::query(
        "INSERT INTO projects (id, org_id, created_by, name, created_at, updated_at) \
         VALUES ($1::uuid, 'local', 'local', 'Other route project', now(), now())",
    )
    .bind(OTHER_PROJECT)
    .execute(&fx.pool)
    .await?;
    sqlx::query(
        "INSERT INTO projects (id, org_id, created_by, name, created_at, updated_at) \
         VALUES ($1::uuid, 'other-org', 'foreign-user', 'Foreign route project', now(), now())",
    )
    .bind(FOREIGN_PROJECT)
    .execute(&fx.pool)
    .await?;
    sqlx::query(
        "INSERT INTO source_control_installations \
         (id, integration_id, org_id, connected_by_user_id, external_id, account_name, account_type, provider_metadata, created_at) \
         VALUES ($1::uuid, 'github', 'local', 'local', '7101', 'local-fixture', 'Organization', '{}', now()), \
                ($2::uuid, 'github', 'local', 'local', '7102', 'second-fixture', 'Organization', '{}', now())",
    )
    .bind(INSTALLATION)
    .bind(SECOND_INSTALLATION)
    .execute(&fx.pool)
    .await?;
    sqlx::query(
        "INSERT INTO source_control_repositories \
         (id, installation_id, external_id, slug, default_branch, provider_metadata, created_at, updated_at) \
         VALUES ($1::uuid, $2::text, 'repository-7101', 'local-fixture/project-sources', 'main', '{}', now(), now())",
    )
    .bind(REPOSITORY)
    .bind(INSTALLATION)
    .execute(&fx.pool)
    .await?;
    sqlx::query(
        "INSERT INTO factory_project_source_control_connections \
         (id, factory_project_id, integration_id, installation_id, created_by_user_id, created_at) \
         VALUES ($1::uuid, $2::uuid, 'github', $3::text, 'local', now())",
    )
    .bind(CONNECTION)
    .bind(PROJECT)
    .bind(INSTALLATION)
    .execute(&fx.pool)
    .await?;
    Ok(())
}

#[tokio::test]
async fn github_repository_link_subscribes_only_the_authenticated_tenant_project() -> TestResult {
    use crate::units::contract::{ApiPrincipal, PrincipalKind};

    let fx = fixture().await?;
    crate::units::intake_init::ensure_schema(&fx.pool).await.map_err(|error| error.to_string())?;
    seed_source_control(&fx).await?;
    sqlx::query("UPDATE source_control_installations SET org_id='other-org' WHERE id::text=$1")
        .bind(INSTALLATION).execute(&fx.pool).await?;
    sqlx::query("UPDATE factory_project_source_control_connections SET factory_project_id=$1 WHERE id::text=$2")
        .bind(FOREIGN_PROJECT).bind(CONNECTION).execute(&fx.pool).await?;

    let router = integration_router(&fx, &["github"]);
    let path = format!("/web/factory/projects/{FOREIGN_PROJECT}/source-control-connections/{CONNECTION}/repositories");
    let select = json!({"repositoryId": REPOSITORY, "selectIntake": true});
    let (status, body) = send(&router, Method::POST, &path, Some(select.clone())).await?;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
    let wrong_project = uuid::Uuid::parse_str(OTHER_PROJECT)?;
    let project = uuid::Uuid::parse_str(FOREIGN_PROJECT)?;
    let member = |id| ApiPrincipal::new("other-org", "alice", vec![id], Some(id),
        PrincipalKind::Session { credential_id: uuid::Uuid::new_v4() });
    let denied = router.clone().layer(axum::Extension(member(wrong_project)));
    let (status, body) = send(&denied, Method::POST, &path, Some(select.clone())).await?;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
    let owner = router.layer(axum::Extension(member(project)));
    for _ in 0..2 {
        let (status, body) = send(&owner, Method::POST, &path, Some(select.clone())).await?;
        assert_eq!(status, StatusCode::CREATED, "{body}");
        assert_eq!(body["projectRepository"]["repository"]["id"], REPOSITORY);
    }
    let config: Vec<(String, Value)> = sqlx::query_as(
        "SELECT org_id, config FROM intake_org_settings WHERE config->'github'->'enabled' = 'true'::jsonb",
    ).fetch_all(&fx.pool).await?;
    assert_eq!(config, vec![("other-org".to_owned(), json!({"github":{"enabled":true,"sourceIds":["local-fixture/project-sources"]}}))]);
    let subscriptions: Vec<(String, String, String, String)> = sqlx::query_as(
        "SELECT org_id, factory_project_id, source_id, created_by_user_id FROM intake_source_subscriptions WHERE integration_id='github' AND source_id='local-fixture/project-sources'",
    ).fetch_all(&fx.pool).await?;
    assert_eq!(subscriptions, vec![("other-org".to_owned(), FOREIGN_PROJECT.to_owned(), "local-fixture/project-sources".to_owned(), "alice".to_owned())]);
    Ok(())
}

#[tokio::test]
async fn source_control_catalog_connections_and_repository_routes_use_local_persisted_state()
-> TestResult {
    let fx = fixture().await?;
    seed_source_control(&fx).await?;
    let router = integration_router(&fx, &["github"]);
    let connections_path = format!("/web/factory/projects/{PROJECT}/source-control-connections");
    let catalog_path = format!("/web/factory/projects/{PROJECT}/source-control-catalog");

    let (status, catalog) = send(&router, Method::GET, &catalog_path, None).await?;
    for project_id in [MISSING_PROJECT, FOREIGN_PROJECT] {
        let path = format!("/web/factory/projects/{project_id}/source-control-connections");
        let (status, response) = send(&router, Method::GET, &path, None).await?;
        assert_eq!(status, StatusCode::NOT_FOUND, "{path}: {response}");
        assert_eq!(response["error"], "Project not found", "{path}");
        let (status, response) = send(
            &router,
            Method::POST,
            &path,
            Some(json!({"integrationId":"github", "installationId":INSTALLATION})),
        )
        .await?;
        assert_eq!(status, StatusCode::NOT_FOUND, "{path}: {response}");
        assert_eq!(response["error"], "Project not found", "{path}");
    }
    assert_eq!(status, StatusCode::OK, "{catalog}");
    let installations = catalog["installations"]
        .as_array()
        .ok_or("catalog omitted installations")?;
    assert_eq!(installations.len(), 2, "{catalog}");
    let installation = installations
        .iter()
        .find(|installation| installation["id"] == INSTALLATION)
        .ok_or("catalog omitted the seeded installation")?;
    assert_eq!(installation["connectionId"], CONNECTION);
    assert_eq!(
        installation["repositories"][0]["slug"],
        "local-fixture/project-sources"
    );
    assert!(installation["repositories"][0]["linkId"].is_null());

    let (status, initial_list) = send(&router, Method::GET, &connections_path, None).await?;
    assert_eq!(status, StatusCode::OK, "{initial_list}");
    assert_eq!(
        initial_list["connections"].as_array().map(Vec::len),
        Some(1)
    );
    assert_eq!(
        initial_list["connections"][0]["installation"]["accountName"],
        "local-fixture"
    );
    assert!(
        initial_list["connections"][0]["repositories"]
            .as_array()
            .is_some_and(Vec::is_empty)
    );

    let link_path = format!("{connections_path}/{CONNECTION}/repositories");
    let (status, created_link) = send(
        &router,
        Method::POST,
        &link_path,
        Some(json!({
            "repositoryId": REPOSITORY,
            "branch": " feature/local-only ",
            "setupCommand": "printf local",
            "teardownCommand": "printf teardown",
            "selectIntake": false
        })),
    )
    .await?;
    assert_eq!(status, StatusCode::CREATED, "{created_link}");
    let link = &created_link["projectRepository"];
    assert_eq!(link["branch"], "feature/local-only");
    assert_eq!(link["setupCommand"], "printf local");
    assert_eq!(link["teardownCommand"], "printf teardown");
    assert_eq!(link["repository"]["slug"], "local-fixture/project-sources");
    let link_id = link["id"].as_str().ok_or("link response omitted id")?;
    assert_eq!(
        sqlx::query_scalar::<_, Option<String>>(
            "SELECT setup_command FROM factory_project_repositories WHERE id = $1::uuid"
        )
        .bind(link_id)
        .fetch_one(&fx.pool)
        .await?,
        Some("printf local".to_owned())
    );
    assert_eq!(
        sqlx::query_scalar::<_, Option<String>>(
            "SELECT teardown_command FROM factory_project_repositories WHERE id = $1::uuid"
        )
        .bind(link_id)
        .fetch_one(&fx.pool)
        .await?,
        Some("printf teardown".to_owned())
    );

    let (status, linked_list) = send(&router, Method::GET, &connections_path, None).await?;
    assert_eq!(status, StatusCode::OK, "{linked_list}");
    assert_eq!(
        linked_list["connections"][0]["repositories"]
            .as_array()
            .map(Vec::len),
        Some(1)
    );
    assert_eq!(
        linked_list["connections"][0]["repositories"][0]["repository"]["slug"],
        "local-fixture/project-sources"
    );
    assert_eq!(
        linked_list["connections"][0]["repositories"][0]["branch"],
        "feature/local-only"
    );

    let (status, created_connection) = send(
        &router,
        Method::POST,
        &connections_path,
        Some(json!({"integrationId":"github", "installationId":SECOND_INSTALLATION})),
    )
    .await?;
    assert_eq!(status, StatusCode::CREATED, "{created_connection}");
    let added_connection_id = created_connection["connection"]["id"]
        .as_str()
        .ok_or("connection response omitted id")?
        .to_owned();
    assert_eq!(created_connection["connection"]["integrationId"], "github");
    assert_ne!(added_connection_id, CONNECTION);
    let (status, unsupported_link) = send(
        &router,
        Method::POST,
        &format!("{connections_path}/{added_connection_id}/repositories"),
        Some(json!({"repositoryId":REPOSITORY})),
    )
    .await?;
    assert_eq!(status, StatusCode::NOT_FOUND, "{unsupported_link}");
    assert_eq!(
        unsupported_link["error"],
        "Source-control repository not found"
    );
    let (status, duplicated_connection) = send(
        &router,
        Method::POST,
        &connections_path,
        Some(json!({"integrationId":"github", "installationId":SECOND_INSTALLATION})),
    )
    .await?;
    assert_eq!(status, StatusCode::CREATED, "{duplicated_connection}");
    assert_eq!(
        duplicated_connection["connection"]["id"],
        added_connection_id
    );

    let repository_path = format!("/web/factory/projects/{PROJECT}/repositories/{link_id}");
    let (status, patched) = send(
        &router,
        Method::PATCH,
        &repository_path,
        Some(json!({"branch":" release/local ", "setupCommand":"make local", "teardownCommand":null})),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{patched}");
    assert_eq!(patched["projectRepository"]["branch"], "release/local");
    assert_eq!(patched["projectRepository"]["setupCommand"], "make local");
    assert!(patched["projectRepository"]["teardownCommand"].is_null());
    assert_eq!(
        sqlx::query_scalar::<_, String>(
            "SELECT branch FROM factory_project_repositories WHERE id = $1::uuid"
        )
        .bind(link_id)
        .fetch_one(&fx.pool)
        .await?,
        "release/local"
    );
    assert_eq!(
        sqlx::query_scalar::<_, Option<String>>(
            "SELECT teardown_command FROM factory_project_repositories WHERE id = $1::uuid"
        )
        .bind(link_id)
        .fetch_one(&fx.pool)
        .await?,
        None
    );
    assert_eq!(
        sqlx::query_scalar::<_, String>(
            "SELECT setup_command FROM factory_project_repositories WHERE id = $1::uuid"
        )
        .bind(link_id)
        .fetch_one(&fx.pool)
        .await?,
        "make local"
    );
    let (status, malformed_patch) =
        send(&router, Method::PATCH, &repository_path, Some(json!({}))).await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{malformed_patch}");
    for project_id in [OTHER_PROJECT, FOREIGN_PROJECT] {
        let (status, foreign_project_patch) = send(
            &router,
            Method::PATCH,
            &format!("/web/factory/projects/{project_id}/repositories/{link_id}"),
            Some(json!({"branch":"out-of-scope"})),
        )
        .await?;
        assert_eq!(status, StatusCode::NOT_FOUND, "{foreign_project_patch}");
    }

    let (status, catalog_after_link) = send(&router, Method::GET, &catalog_path, None).await?;
    assert_eq!(status, StatusCode::OK, "{catalog_after_link}");
    let linked_installation = catalog_after_link["installations"]
        .as_array()
        .and_then(|installations| {
            installations
                .iter()
                .find(|installation| installation["id"] == INSTALLATION)
        })
        .ok_or("catalog omitted linked installation")?;
    assert_eq!(linked_installation["repositories"][0]["linkId"], link_id);

    let (status, deleted_link) = send(&router, Method::DELETE, &repository_path, None).await?;
    assert_eq!(status, StatusCode::NO_CONTENT, "{deleted_link}");
    let (status, repeated_delete) = send(&router, Method::DELETE, &repository_path, None).await?;
    assert_eq!(status, StatusCode::NOT_FOUND, "{repeated_delete}");
    let remaining_links: i64 =
        sqlx::query_scalar("SELECT count(*) FROM factory_project_repositories WHERE id = $1::uuid")
            .bind(link_id)
            .fetch_one(&fx.pool)
            .await?;
    assert_eq!(remaining_links, 0);

    for project_id in [FOREIGN_PROJECT] {
        let (status, response) = send(
            &router,
            Method::DELETE,
            &format!("/web/factory/projects/{project_id}/source-control-connections/{CONNECTION}"),
            None,
        )
        .await?;
        assert_eq!(status, StatusCode::NOT_FOUND, "{response}");
        assert_eq!(response["error"], "Source-control connection not found");
    }
    for connection_id in [CONNECTION.to_owned(), added_connection_id] {
        let path = format!("{connections_path}/{connection_id}");
        let (status, body) = send(&router, Method::DELETE, &path, None).await?;
        assert_eq!(status, StatusCode::NO_CONTENT, "{body}");
    }
    let (status, final_list) = send(&router, Method::GET, &connections_path, None).await?;
    assert_eq!(status, StatusCode::OK, "{final_list}");
    assert_eq!(final_list["connections"].as_array().map(Vec::len), Some(0));
    let (status, final_catalog) = send(&router, Method::GET, &catalog_path, None).await?;
    assert_eq!(status, StatusCode::OK, "{final_catalog}");
    let final_installation = final_catalog["installations"]
        .as_array()
        .and_then(|installations| {
            installations
                .iter()
                .find(|installation| installation["id"] == INSTALLATION)
        })
        .ok_or("catalog omitted local installation after removal")?;
    assert!(final_installation["connectionId"].is_null());
    assert!(final_installation["repositories"][0]["linkId"].is_null());
    Ok(())
}

#[tokio::test]
async fn creating_a_source_control_connection_concurrently_with_project_deletion_leaves_no_orphan()
-> TestResult {
    let fx = fixture().await?;
    seed_source_control(&fx).await?;
    let router = integration_router(&fx, &["github"]);
    let connections_path = format!("/web/factory/projects/{PROJECT}/source-control-connections");
    let delete_path = format!("/web/factory/projects/{PROJECT}");

    let (created, deleted) = tokio::join!(
        send(
            &router,
            Method::POST,
            &connections_path,
            Some(json!({"integrationId":"github", "installationId":SECOND_INSTALLATION})),
        ),
        send(&router, Method::DELETE, &delete_path, None),
    );
    let (create_status, create_body) = created?;
    let (delete_status, delete_body) = deleted?;
    assert!(
        [StatusCode::CREATED, StatusCode::NOT_FOUND].contains(&create_status),
        "unexpected create response: {create_status} {create_body}"
    );
    assert_eq!(delete_status, StatusCode::NO_CONTENT, "{delete_body}");

    let project_exists: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM projects WHERE id = $1::uuid AND org_id = 'local')",
    )
    .bind(PROJECT)
    .fetch_one(&fx.pool)
    .await?;
    let connection_count: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM factory_project_source_control_connections WHERE factory_project_id = $1",
    )
    .bind(PROJECT)
    .fetch_one(&fx.pool)
    .await?;
    assert!(!project_exists, "concurrently deleted project remained");
    assert_eq!(connection_count, 0, "connection row was orphaned");
    Ok(())
}

#[tokio::test]
async fn source_control_routes_block_non_local_origins_without_mutating_local_records() -> TestResult
{
    let fx = fixture().await?;
    seed_source_control(&fx).await?;
    sqlx::query(
        "INSERT INTO factory_project_repositories \
         (id, connection_id, repository_id, branch, position, in_environment, last_build_status, created_at, updated_at) \
         VALUES ($1::uuid, $2::uuid, $3::text, 'main', 1, true, 'unbuilt', now(), now())",
    )
    .bind(LINK)
    .bind(CONNECTION)
    .bind(REPOSITORY)
    .execute(&fx.pool)
    .await?;
    let router = integration_router(&fx, &["github"]);
    let connections_path = format!("/web/factory/projects/{PROJECT}/source-control-connections");
    let catalog_path = format!("/web/factory/projects/{PROJECT}/source-control-catalog");
    let link_path = format!("{connections_path}/{CONNECTION}/repositories");
    let repository_path = format!("/web/factory/projects/{PROJECT}/repositories/{LINK}");

    let (status, catalog) = send_with_origin(
        &router,
        Method::GET,
        &catalog_path,
        None,
        "http://evil.example",
    )
    .await?;
    assert_eq!(status, StatusCode::UNAUTHORIZED, "{catalog}");
    assert_eq!(catalog["error"], "unauthorized");
    let (status, list) = send_with_origin(
        &router,
        Method::GET,
        &connections_path,
        None,
        "http://evil.example",
    )
    .await?;
    assert_eq!(status, StatusCode::UNAUTHORIZED, "{list}");
    assert_eq!(list["error"], "unauthorized");

    let connection_delete_path = format!("{connections_path}/{CONNECTION}");
    for (method, path, body) in [
        (
            Method::POST,
            connections_path.as_str(),
            Some(json!({"integrationId":"github", "installationId":SECOND_INSTALLATION})),
        ),
        (
            Method::POST,
            link_path.as_str(),
            Some(json!({"repositoryId":REPOSITORY})),
        ),
        (
            Method::PATCH,
            repository_path.as_str(),
            Some(json!({"branch":"must-not-write"})),
        ),
        (Method::DELETE, repository_path.as_str(), None),
        (Method::DELETE, connection_delete_path.as_str(), None),
    ] {
        let (status, response) =
            send_with_origin(&router, method, path, body, "http://evil.example").await?;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "{path}: {response}");
        assert_eq!(response["error"], "unauthorized", "{path}");
    }

    let branch: String =
        sqlx::query_scalar("SELECT branch FROM factory_project_repositories WHERE id = $1::uuid")
            .bind(LINK)
            .fetch_one(&fx.pool)
            .await?;
    assert_eq!(branch, "main");
    let link_count: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM factory_project_repositories WHERE connection_id = $1::text",
    )
    .bind(CONNECTION)
    .fetch_one(&fx.pool)
    .await?;
    assert_eq!(link_count, 1);
    let connection_count: i64 = sqlx::query_scalar("SELECT count(*) FROM factory_project_source_control_connections WHERE factory_project_id = $1::text")
        .bind(PROJECT)
        .fetch_one(&fx.pool)
        .await?;
    assert_eq!(connection_count, 1);
    Ok(())
}
