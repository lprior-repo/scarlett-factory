use super::*;
use axum::body::{Body, to_bytes};
use axum::http::Request;
use serde_json::{Value, json};
use tower::ServiceExt;
use uuid::Uuid;
use crate::fresh_schema::tests::Lab;
use crate::units::contract::ApiPrincipal;

#[path = "configuration_http_tests.rs"]
mod environment_tests;

async fn request(app: &Router, project: Uuid, method: &str, path: &str, body: Option<Value>, revision: Option<&str>) -> Result<(StatusCode, HeaderMap, Value), Box<dyn std::error::Error>> {
    let mut builder = Request::builder()
        .extension(crate::connection_metadata::loopback())
        .extension(ApiPrincipal::local(vec![project], Some(project)))
        .header("x-scarlett-project", project.to_string())
        .header("host", "localhost:4111")
        .header("origin", "http://localhost:4111")
        .header(header::CONTENT_TYPE, "application/json")
        .method(method)
        .uri(path);
    if let Some(revision) = revision {
        builder = builder.header(header::IF_MATCH, revision);
    }
    let response = app.clone().oneshot(builder.body(Body::from(body.map_or_else(String::new, |v| v.to_string())))?).await?;
    let status = response.status();
    let headers = response.headers().clone();
    let bytes = to_bytes(response.into_body(), 65536).await?;
    let body = if bytes.is_empty() { Value::Null } else { serde_json::from_slice(&bytes)? };
    Ok((status, headers, body))
}

#[tokio::test]
#[ignore = "requires a disposable PostgreSQL database"]
async fn mounted_servers_list_replace_and_delete_saved_configuration() -> Result<(), Box<dyn std::error::Error>> {
    let Some(lab) = Lab::open("server_http_routes").await? else { return Ok(()); };
    let project = Uuid::new_v4();
    sqlx::query("INSERT INTO projects(id,org_id,created_by,name,created_at,updated_at) VALUES ($1,'local','local','configuration',now(),now())")
        .bind(project).execute(&lab.pool).await?;
    let app = router(lab.pool.clone());
    let path = "/api/v1/mcp-servers/tools";
    let draft = json!({"id":"tools","display_name":"Original","transport":{"type":"stdio","command":["server"],"env":{}},"startup_timeout_secs":10,"tool_timeout_secs":60});
    let (status, headers, _) = request(&app, project, "POST", "/api/v1/mcp-servers", Some(draft), None).await?;
    assert_eq!(status, StatusCode::CREATED);
    let revision = headers[header::ETAG].to_str()?.to_owned();
    let (status, _, listed) = request(&app, project, "GET", "/api/v1/mcp-servers", None, None).await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(listed["meta"]["total"], 1);
    assert_eq!(listed["data"][0]["display_name"], "Original");
    let replacement = json!({"display_name":"Updated","transport":{"type":"stdio","command":["server"],"env":{}},"startup_timeout_secs":10,"tool_timeout_secs":60});
    let (status, headers, updated) = request(&app, project, "PUT", path, Some(replacement), Some(&revision)).await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(updated["display_name"], "Updated");
    let revision = headers[header::ETAG].to_str()?.to_owned();
    let (status, _, listed) = request(&app, project, "GET", "/api/v1/mcp-servers", None, None).await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(listed["data"][0]["display_name"], "Updated");
    let (status, _, body) = request(&app, project, "DELETE", path, None, Some(&revision)).await?;
    assert_eq!(status, StatusCode::NO_CONTENT);
    assert_eq!(body, Value::Null);
    let (status, _, listed) = request(&app, project, "GET", "/api/v1/mcp-servers", None, None).await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(listed["meta"]["total"], 0);
    lab.finish().await?;
    Ok(())
}
