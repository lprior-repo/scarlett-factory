use super::*;

async fn post(fixture: &Fixture, body: Value) -> TestResult<u16> {
    let request = AxumRequest::builder().method("POST").uri("/api/knowledge/main/evidence-links")
        .header("Host", "localhost").header("Origin", "http://localhost")
        .header("X-Scarlett-Project", &fixture.project).header("Content-Type", "application/json")
        .body(Body::from(body.to_string()))?;
    Ok(fixture.router.clone().oneshot(request).await?.status().as_u16())
}

#[tokio::test]
async fn evidence_links_require_write_access_and_are_visible_in_both_directions() -> TestResult {
    let fixture = fixture().await?;
    sqlx::query("INSERT INTO scarlett_knowledge_scope_declarations (org_id,project_id,instance_key,declaration_key,config) VALUES ('local',$1,'main','resource:$resourceId','{}')")
        .bind(&fixture.project).execute(&fixture.pool).await?;
    for (key, role) in [("area:$id", "editor"), ("view:$id", "viewer")] {
        sqlx::query("INSERT INTO scarlett_knowledge_scope_declarations (org_id,project_id,instance_key,declaration_key,config) VALUES ('local',$1,'main',$2,$3)")
            .bind(&fixture.project).bind(key).bind(json!({"access":[{"principal":"resource:local","role":role}]}))
            .execute(&fixture.pool).await?;
    }
    scope(&fixture, "edit", None, "Editable").await?;
    scope(&fixture, "view", None, "View only").await?;
    sqlx::query("UPDATE scarlett_knowledge_pages SET address=CASE id WHEN 'edit' THEN 'area:one' ELSE 'view:one' END WHERE org_id='local' AND project_id=$1 AND instance_key='main' AND id IN ('edit','view')")
        .bind(&fixture.project).execute(&fixture.pool).await?;
    page(&fixture, "claim", Some("edit"), "edit", "Claim").await?;
    page(&fixture, "input", Some("edit"), "edit", "Input").await?;
    page(&fixture, "readonly", Some("view"), "view", "Read only").await?;
    assert_eq!(post(&fixture, json!({"sourcePageId":"claim","targetPageId":"readonly","kind":"evidence"})).await?, 404);
    assert_eq!(post(&fixture, json!({"sourcePageId":"claim","targetPageId":"input","kind":"depends_on"})).await?, 201);
    assert_eq!(post(&fixture, json!({"sourcePageId":"claim","targetPageId":"input","kind":"evidence"})).await?, 201);
    let (status, outgoing) = request(&fixture, "/api/knowledge/main/pages/claim/evidence").await?;
    assert_eq!(status, 200);
    assert_eq!(outgoing["links"].as_array().ok_or("missing links")?.len(), 2);
    let (status, incoming) = request(&fixture, "/api/knowledge/main/pages/input/dependents").await?;
    assert_eq!(status, 200);
    assert_eq!(incoming["links"], json!([{"sourcePageId":"claim","targetPageId":"input","kind":"depends_on"}]));
    Ok(())
}
