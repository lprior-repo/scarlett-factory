use super::{fixture, send};
use axum::{
    Router,
    http::{Method, StatusCode},
};
use replay_db_rs::{ReplayDb, ToolPaths};
use serde_json::{Value, json};
use std::error::Error;

type TestResult<T> = Result<T, Box<dyn Error>>;

async fn create(router: &Router, collection: &str, id: &str, scorer: bool) -> TestResult<String> {
    let body = if scorer {
        json!({"id":id,"name":id,"type":"llm-judge","instructions":id,
            "model":{"provider":"mastra","name":"openai/fixture-judge"}})
    } else {
        json!({"id":id,"name":id,"content":id})
    };
    let (status, value) = send(router, Method::POST, collection, Some(body)).await?;
    assert_eq!(status, StatusCode::OK, "{value}");
    assert_eq!(value["id"], id);
    Ok(value["resolvedVersionId"]
        .as_str()
        .ok_or("missing resolved version")?
        .to_owned())
}

async fn version(router: &Router, uri: &str, id: &str) -> TestResult<Value> {
    let (status, value) = send(router, Method::GET, uri, None).await?;
    assert_eq!(status, StatusCode::OK, "{value}");
    assert_eq!(value["id"], id);
    Ok(value)
}

async fn verify_pair(router: &Router, collection: &str, scorer: bool) -> TestResult<()> {
    let a = create(router, collection, "version-owner-a", scorer).await?;
    let b = create(router, collection, "version-owner-b", scorer).await?;
    let parent = format!("{collection}/version-owner-a");
    let owned = format!("{parent}/versions/{a}");
    let foreign = format!("{parent}/versions/{b}");
    let other = format!("{collection}/version-owner-b/versions/{b}");
    let before = version(router, &owned, &a).await?;
    let other_before = version(router, &other, &b).await?;
    for (method, uri) in [
        (Method::GET, foreign.clone()),
        (Method::POST, format!("{foreign}/activate")),
        (Method::POST, format!("{foreign}/restore")),
        (Method::DELETE, foreign),
        (
            Method::GET,
            format!("{parent}/versions/compare?from={a}&to={b}"),
        ),
        (
            Method::GET,
            format!("{parent}/versions/compare?from={b}&to={a}"),
        ),
    ] {
        let (status, value) = send(router, method.clone(), &uri, None).await?;
        assert_eq!(status, StatusCode::NOT_FOUND, "{method} {uri}: {value}");
    }
    let (status, versions) = send(router, Method::GET, &format!("{parent}/versions"), None).await?;
    assert_eq!(status, StatusCode::OK, "{versions}");
    assert_eq!(versions["versions"], json!([before]));
    assert_eq!(version(router, &other, &b).await?, other_before);
    let (status, draft) =
        send(router, Method::GET, &format!("{parent}?status=draft"), None).await?;
    assert_eq!(status, StatusCode::OK, "{draft}");
    assert!(draft["activeVersionId"].is_null(), "{draft}");
    let (status, active) = send(router, Method::POST, &format!("{owned}/activate"), None).await?;
    assert_eq!(status, StatusCode::OK, "{active}");
    assert_eq!(active["activeVersionId"], a);
    Ok(())
}

#[tokio::test]
async fn mounted_stored_versions_reject_foreign_parent_reads_and_mutations() -> TestResult<()> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let (router, _) = fixture(&db).await?;
    verify_pair(&router, "/api/stored/prompt-blocks", false).await?;
    verify_pair(&router, "/api/stored/scorers", true).await
}
