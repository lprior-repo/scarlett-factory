use super::*;

#[tokio::test]
#[ignore = "requires a disposable PostgreSQL database"]
async fn environment_listing_and_deletion_preserve_other_projects() -> Result<(), Box<dyn std::error::Error>> {
    let Some(lab) = Lab::open("environment_http").await? else { return Ok(()); };
    let project = Uuid::new_v4();
    let foreign = Uuid::new_v4();
    for id in [project, foreign] {
        sqlx::query("INSERT INTO projects(id,org_id,created_by,name,created_at,updated_at) VALUES ($1,'local','local','configuration',now(),now())").bind(id).execute(&lab.pool).await?;
    }
    let app = router(lab.pool.clone());
    let draft = json!({"id":"nightly","provider":"docker","image":{"docker":"alpine:3.20"},"resources":{},"network":{},"lifecycle":{},"labels":{},"env":{}});
    let (status, _, saved) = request(&app, project, "POST", "/api/v1/environments", Some(draft.clone()), None).await?;
    assert_eq!(status, StatusCode::CREATED);
    let revision = saved["revision"].as_str().ok_or("missing revision")?;
    let (status, _, _) = request(&app, foreign, "POST", "/api/v1/environments", Some(draft), None).await?;
    assert_eq!(status, StatusCode::CREATED);
    let (status, _, listed) = request(&app, project, "GET", "/api/v1/environments", None, None).await?;
    assert_eq!(status, StatusCode::OK);
    let saved_rows = listed["data"].as_array().ok_or("missing environments")?;
    let nightly: Vec<_> = saved_rows.iter().filter(|row| row["id"] == "nightly").collect();
    assert_eq!(nightly.len(), 1);
    assert_eq!(nightly[0]["image"]["docker"], "alpine:3.20");
    let (status, _, body) = request(&app, project, "DELETE", "/api/v1/environments/nightly", None, Some(&format!("\"{revision}\""))).await?;
    assert_eq!(status, StatusCode::NO_CONTENT);
    assert_eq!(body, Value::Null);
    let (status, _, listed) = request(&app, project, "GET", "/api/v1/environments", None, None).await?;
    assert_eq!(status, StatusCode::OK);
    assert!(listed["data"].as_array().ok_or("missing environments")?.iter().all(|row| row["id"] != "nightly"));
    let (status, _, listed) = request(&app, foreign, "GET", "/api/v1/environments", None, None).await?;
    assert_eq!(status, StatusCode::OK);
    assert!(listed["data"].as_array().ok_or("missing environments")?.iter().any(|row| row["id"] == "nightly"));
    lab.finish().await
}
