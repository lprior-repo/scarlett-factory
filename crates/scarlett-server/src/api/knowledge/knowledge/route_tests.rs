use super::*;

#[tokio::test]
async fn graph_cursor_preserves_walk_across_inserts_and_project_boundaries() -> TestResult {
    let mut fixture = fixture().await?;
    scope(&fixture, "root", None, "Root").await?;
    for id in ["b", "d", "f"] {
        page(&fixture, id, Some("root"), "root", id).await?;
    }
    let url = "/api/knowledge/main/graph?rootId=root&maxPages=2";
    let ids = |body: &Value| -> Vec<Value> {
        body["pages"].as_array().unwrap().iter().map(|row| row["id"].clone()).collect()
    };
    let (status, first) = request(&fixture, url).await?;
    assert_eq!(status, 200);
    assert_eq!(ids(&first), vec![json!("root"), json!("b")]);
    let continuation = |body: &Value| {
        let mut query = form_urlencoded::Serializer::new(String::new());
        query.append_pair("cursor", body["nextCursor"].as_str().unwrap());
        let query = query.finish();
        format!("{url}&{query}")
    };
    let second_url = continuation(&first);
    for id in ["a", "c"] {
        page(&fixture, id, Some("root"), "root", id).await?;
    }
    let (status, second) = request(&fixture, &second_url).await?;
    assert_eq!(status, 200);
    assert_eq!(ids(&second), vec![json!("c"), json!("d")]);
    let (status, last) = request(&fixture, &continuation(&second)).await?;
    assert_eq!(status, 200);
    assert_eq!(ids(&last), vec![json!("f")]);
    assert_eq!(last["truncated"], false);
    assert!(last["nextCursor"].is_null());
    let edges: Vec<_> = [&first, &second, &last].into_iter()
        .flat_map(|body| body["edges"].as_array().unwrap()).cloned().collect();
    assert_eq!(edges, ["b", "c", "d", "f"].map(|id| json!({"source":"root","target":id,"kind":"parent"})));
    let (status, invalid) = request(&fixture, &format!("{url}&cursor=garbage")).await?;
    assert_eq!(status, 400);
    assert_eq!(invalid["issues"][0]["field"], "cursor");
    let other = uuid::Uuid::new_v4();
    sqlx::query("INSERT INTO projects (id,org_id) VALUES ($1,'local')")
        .bind(other).execute(&fixture.pool).await?;
    fixture.project = other.to_string();
    sqlx::query("INSERT INTO scarlett_knowledge_instances (org_id,project_id,knowledge_key,id) VALUES ('local',$1,'main','other-kb')")
        .bind(&fixture.project).execute(&fixture.pool).await?;
    scope(&fixture, "root", None, "Other root").await?;
    let (status, wrong_project) = request(&fixture, &second_url).await?;
    assert_eq!(status, 400);
    assert_eq!(wrong_project["issues"][0]["field"], "cursor");
    Ok(())
}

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
