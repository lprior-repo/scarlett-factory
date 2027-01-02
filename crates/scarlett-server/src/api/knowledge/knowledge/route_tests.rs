use super::*;

const KEYED_ENDPOINTS: &[(&str, &str)] = &[
    ("tree", "parentId=scope&"),
    ("pages/page", ""),
    ("graph", "rootId=scope&"),
    ("link-counts", "pageId=page&"),
    ("pages/page/links", ""),
    ("pages/page/item-links", "itemId=item&"),
    ("search", "q=refund&"),
    ("activity", ""),
    ("pages/page/sequence", ""),
    ("events", ""),
];

#[tokio::test]
async fn knowledge_routes_reject_unknown_keys_cross_project_keys_and_bad_limits() -> TestResult {
    let mut fixture = fixture().await?;
    scope(&fixture, "scope", None, "Support").await?;
    page(&fixture, "page", Some("scope"), "scope", "Refunds").await?;
    sqlx::query("INSERT INTO scarlett_knowledge_sequences (org_id,project_id,instance_key,page_id,order_by) VALUES ('local',$1,'main','page','timeline')")
        .bind(&fixture.project).execute(&fixture.pool).await?;
    let other = uuid::Uuid::new_v4();
    sqlx::query("INSERT INTO projects (id,org_id) VALUES ($1,'local')")
        .bind(other).execute(&fixture.pool).await?;
    let (status, body) = request(&fixture, "/api/knowledge?limit=0").await?;
    assert_eq!(status, 400);
    assert_eq!(body["issues"][0]["field"], "limit");
    for &(suffix, params) in KEYED_ENDPOINTS {
        let (status, body) = request(&fixture, &format!("/api/knowledge/missing/{suffix}?{params}")).await?;
        assert_eq!(status, 404, "{suffix}");
        assert_eq!(body["error"], "Knowledge missing not found", "{suffix}");
        let (status, body) = request(&fixture, &format!("/api/knowledge/main/{suffix}?{params}limit=0")).await?;
        assert_eq!(status, 400, "{suffix}");
        assert_eq!(body["issues"][0]["field"], "limit", "{suffix}");
    }
    fixture.project = other.to_string();
    let (status, body) = request(&fixture, "/api/knowledge").await?;
    assert_eq!((status, body), (200, json!({"instances":[]})));
    for (suffix, params) in KEYED_ENDPOINTS {
        let (status, body) = request(&fixture, &format!("/api/knowledge/main/{suffix}?{params}")).await?;
        assert_eq!(status, 404, "{suffix}");
        assert_eq!(body["error"], "Knowledge main not found", "{suffix}");
    }
    Ok(())
}

#[tokio::test]
async fn knowledge_activity_pages_by_timestamp_and_id() -> TestResult {
    let fixture = fixture().await?;
    page(&fixture, "page", None, "page", "Refunds").await?;
    sqlx::query("INSERT INTO scarlett_knowledge_activity (org_id,project_id,instance_key,id,action,scope_id,page_id) VALUES ('local',$1,'main','a','create','page','page'),('local',$1,'main','b','update','page','page')")
        .bind(&fixture.project).execute(&fixture.pool).await?;
    let path = "/api/knowledge/main/activity?limit=1";
    let (status, body) = request(&fixture, path).await?;
    assert_eq!(status, 200);
    assert_eq!(body["events"][0]["id"], "b");
    assert_eq!(body["events"][0]["action"], "update");
    let cursor = body["nextCursor"].as_str().ok_or("missing activity cursor")?;
    let mut query = url::form_urlencoded::Serializer::new(String::new());
    query.append_pair("cursor", cursor);
    let query = query.finish();
    let (status, body) = request(&fixture, &format!("{path}&{query}")).await?;
    assert_eq!(status, 200);
    assert_eq!(body["events"][0]["id"], "a");
    assert!(body.get("nextCursor").is_none());
    Ok(())
}
