use super::*;

#[tokio::test]
async fn graph_filters_hidden_scopes_edges_and_summaries() -> TestResult {
    let fixture = fixture().await?;
    for (key, config) in [
        ("resource:$resourceId", json!({"access":[{"principal":"self","role":"owner"}]})),
        ("area:$areaId", json!({"access":[{"principal":"resource:local","role":"viewer"},{"principal":"resource:other","role":"none"}]})),
        ("secret:$secretId", json!({"access":[{"principal":"self","role":"owner"}]})),
    ] {
        sqlx::query("INSERT INTO scarlett_knowledge_scope_declarations (org_id,project_id,instance_key,declaration_key,config) VALUES ('local',$1,'main',$2,$3)")
            .bind(&fixture.project).bind(key).bind(config).execute(&fixture.pool).await?;
    }
    scope(&fixture, "visible", None, "Visible").await?;
    scope(&fixture, "hidden", None, "Hidden").await?;
    sqlx::query("UPDATE scarlett_knowledge_pages SET address=CASE id WHEN 'visible' THEN 'area:public' ELSE 'secret:private' END WHERE org_id='local' AND project_id=$1 AND instance_key='main' AND id IN ('visible','hidden')")
        .bind(&fixture.project).execute(&fixture.pool).await?;
    page(&fixture, "public-page", Some("visible"), "visible", "Public").await?;
    page(&fixture, "private-page", Some("hidden"), "hidden", "Private").await?;
    sqlx::query("INSERT INTO scarlett_knowledge_notes (org_id,project_id,instance_key,id,page_id,text,mentions) VALUES ('local',$1,'main','mention','public-page','link',ARRAY['private-page'])")
        .bind(&fixture.project).execute(&fixture.pool).await?;
    sqlx::query("INSERT INTO scarlett_knowledge_sequences (org_id,project_id,instance_key,page_id) VALUES ('local',$1,'main','public-page'),('local',$1,'main','private-page')")
        .bind(&fixture.project).execute(&fixture.pool).await?;
    sqlx::query("INSERT INTO scarlett_knowledge_sequence_items (org_id,project_id,instance_key,id,sequence_id,external_id) VALUES ('local',$1,'main','one','public-page','one'),('local',$1,'main','two','private-page','two')")
        .bind(&fixture.project).execute(&fixture.pool).await?;
    let (status, body) = request(&fixture, "/api/knowledge/main/graph").await?;
    assert_eq!(status, 200, "{body}");
    let pages = body["pages"].as_array().ok_or("missing pages")?;
    let public = pages.iter().find(|p| p["id"] == "public-page").ok_or("missing public page")?;
    assert_eq!(public["sequence"]["itemCount"], 1);
    assert!(pages.iter().all(|p| p["id"] != "private-page" && p["id"] != "hidden"));
    assert!(!body.to_string().contains("private-page"));
    assert_eq!(body["outsideIds"], json!([]));
    assert!(body["grants"].as_array().ok_or("missing grants")?.iter().any(|grant| grant["target"] == "visible" && grant["principal"] == "resource:local" && grant["role"] == "viewer"));
    assert!(body["denials"].as_array().ok_or("missing denials")?.iter().any(|denial| denial["target"] == "visible" && denial["principal"] == "resource:other"));
    let (status, _) = request(&fixture, "/api/knowledge/main/graph?rootId=hidden").await?;
    assert_eq!(status, 404);
    Ok(())
}

#[tokio::test]
async fn graph_grants_only_the_authenticated_organization() -> TestResult {
    let fixture = fixture().await?;
    sqlx::query("INSERT INTO scarlett_knowledge_scope_declarations (org_id,project_id,instance_key,declaration_key,config) VALUES ('local',$1,'main','org:$orgId',$2)")
        .bind(&fixture.project).bind(json!({"access":[{"principal":"self","role":"viewer"}]})).execute(&fixture.pool).await?;
    scope(&fixture, "own-org", None, "Own").await?;
    scope(&fixture, "other-org", None, "Other").await?;
    sqlx::query("UPDATE scarlett_knowledge_pages SET address=CASE id WHEN 'own-org' THEN 'org:local' ELSE 'org:other' END WHERE org_id='local' AND project_id=$1 AND instance_key='main' AND id=ANY($2)")
        .bind(&fixture.project).bind(&["own-org", "other-org"]).execute(&fixture.pool).await?;
    let (status, body) = request(&fixture, "/api/knowledge/main/graph?rootId=own-org").await?;
    assert_eq!(status, 200, "{body}");
    assert!(body["pages"].as_array().ok_or("missing pages")?.iter().any(|page| page["id"] == "own-org"));
    let (status, _) = request(&fixture, "/api/knowledge/main/graph?rootId=other-org").await?;
    assert_eq!(status, 404);
    Ok(())
}
#[tokio::test]
async fn graph_resolves_readable_principals_outside_the_walk() -> TestResult {
    let fixture = fixture().await?;
    for (key, config) in [
        ("resource:$resourceId", json!({"displayLabel":"Person $resourceId","access":[{"principal":"resource:local","role":"viewer"}]})),
        ("area:$areaId", json!({"access":[{"principal":"resource:local","role":"viewer"},{"principal":"resource:other","role":"none"}]})),
    ] {
        sqlx::query("INSERT INTO scarlett_knowledge_scope_declarations (org_id,project_id,instance_key,declaration_key,config) VALUES ('local',$1,'main',$2,$3)")
            .bind(&fixture.project).bind(key).bind(config).execute(&fixture.pool).await?;
    }
    scope(&fixture, "area", None, "Area").await?;
    scope(&fixture, "local-person", None, "Local").await?;
    scope(&fixture, "other-person", None, "Other").await?;
    sqlx::query("UPDATE scarlett_knowledge_pages SET address=CASE id WHEN 'area' THEN 'area:public' WHEN 'local-person' THEN 'resource:local' ELSE 'resource:other' END WHERE org_id='local' AND project_id=$1 AND instance_key='main' AND id=ANY($2)")
        .bind(&fixture.project).bind(&["area", "local-person", "other-person"]).execute(&fixture.pool).await?;
    let (status, body) = request(&fixture, "/api/knowledge/main/graph?rootId=area").await?;
    assert_eq!(status, 200, "{body}");
    assert!(body["grants"].as_array().ok_or("missing grants")?.iter().any(|grant| grant["principal"] == "resource:local" && grant["principalId"] == "local-person"));
    assert!(body["denials"].as_array().ok_or("missing denials")?.iter().any(|denial| denial["principal"] == "resource:other" && denial["principalId"] == "other-person" && denial["principalLabel"] == "Person other"));
    assert!(body["pages"].as_array().ok_or("missing pages")?.iter().all(|page| page["id"] != "local-person" && page["id"] != "other-person"));
    Ok(())
}

#[tokio::test]
async fn graph_binds_parent_dependent_denials_to_parent_scope() -> TestResult {
    let fixture = fixture().await?;
    for (key, config) in [
        ("resource:$resourceId", json!({"access":[{"principal":"resource:local","role":"viewer"}]})),
        ("org:$orgId", json!({})),
        ("project:$projectId", json!({"belongsTo":"resource:$resourceId","access":[{"principal":"org:$resourceId","role":"viewer"},{"principal":"resource:$resourceId","role":"none"}]})),
    ] {
        sqlx::query("INSERT INTO scarlett_knowledge_scope_declarations (org_id,project_id,instance_key,declaration_key,config) VALUES ('local',$1,'main',$2,$3)")
            .bind(&fixture.project).bind(key).bind(config).execute(&fixture.pool).await?;
    }
    scope(&fixture, "parent-local", None, "Local").await?;
    scope(&fixture, "parent-other", None, "Other").await?;
    scope(&fixture, "child-project", Some("parent-local"), "Child project").await?;
    sqlx::query("UPDATE scarlett_knowledge_pages SET address=CASE id WHEN 'parent-local' THEN 'resource:local' WHEN 'parent-other' THEN 'resource:other' ELSE 'project:child' END WHERE org_id='local' AND project_id=$1 AND instance_key='main' AND id=ANY($2)")
        .bind(&fixture.project).bind(&["parent-local", "parent-other", "child-project"]).execute(&fixture.pool).await?;
    for sql in [
        include_str!("../../../../../../migrations/0310-api-credentials.sql"),
        include_str!("../../../../../../migrations/0430-agent-run-tools.sql"),
        include_str!("../../../../../../migrations/0440-agent-run-tools-scope.sql"),
    ] {
        sqlx::raw_sql(sql).execute(&fixture.pool).await?;
    }
    use crate::units::contract::principal::{CredentialKind, CredentialStore, IssueCredential};
    let project = uuid::Uuid::parse_str(&fixture.project)?;
    let now = jiff::Timestamp::now();
    let other = CredentialStore::new(fixture.pool.clone()).issue(IssueCredential {
        kind: CredentialKind::Token, org_id: "local", user_id: "other", project_ids: &[project],
        default_project_id: None, run_id: None, sandbox_inventory: false, run_tools: false,
        expires_at: now + jiff::Span::new().hours(1), now,
    }).await?;
    let path = "/api/knowledge/main/graph?rootId=child-project";
    let (status, body) = request(&fixture, path).await?;
    assert_eq!(status, 404, "{body}");
    let signed = || AxumRequest::builder()
        .uri(path).header("Host", "localhost").header("Origin", "http://localhost")
        .header("Authorization", format!("Bearer {}", other.token))
        .header("X-Scarlett-Project", &fixture.project).body(Body::empty());
    let response = fixture.router.clone().oneshot(signed()?).await?;
    assert_eq!(response.status(), 200);
    let body: Value = serde_json::from_slice(&response.into_body().collect().await?.to_bytes())?;
    assert!(body["pages"].as_array().ok_or("missing pages")?.iter().any(|page| page["id"] == "child-project"));
    sqlx::query("UPDATE scarlett_knowledge_pages SET parent_id='parent-other' WHERE org_id='local' AND project_id=$1 AND instance_key='main' AND id='child-project'")
        .bind(&fixture.project).execute(&fixture.pool).await?;
    let response = fixture.router.oneshot(signed()?).await?;
    assert_eq!(response.status(), 404);
    Ok(())
}

#[tokio::test]
async fn search_results_identify_source_and_matching_terms() -> TestResult {
    let fixture = fixture().await?;
    page(&fixture, "page-a", None, "scope-a", "retry charge").await?;
    page(&fixture, "page-b", None, "scope-a", "Other").await?;
    sqlx::query("INSERT INTO scarlett_knowledge_notes (org_id,project_id,instance_key,id,page_id,text) VALUES ('local',$1,'main','note-b','page-b','retry charge')")
        .bind(&fixture.project).execute(&fixture.pool).await?;
    let (status, body) = request(&fixture, "/api/knowledge/main/search?q=retry%20charge").await?;
    assert_eq!(status, 200);
    let results = body["results"].as_array().ok_or("missing results")?;
    let page = results.iter().find(|result| result["type"] == "page").ok_or("missing page")?;
    assert_eq!(page["source"], json!({"type":"page","id":"page-a"}));
    assert_eq!(page["relevance"]["matchedTerms"], 2);
    assert_eq!(page["relevance"]["exactNamePhrase"], true);
    let note = results.iter().find(|result| result["type"] == "note").ok_or("missing note")?;
    assert_eq!(note["source"], json!({"type":"note","id":"note-b","pageId":"page-b"}));
    assert_eq!(note["relevance"]["matchedTerms"], 2);
    assert_eq!(note["relevance"]["exactNamePhrase"], false);
    Ok(())
}

#[tokio::test]
async fn graph_cursor_preserves_walk_across_inserts_and_project_boundaries() -> TestResult {
    let mut fixture = fixture().await?;
    local_scope(&fixture, "root", None, "Root").await?;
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
    local_scope(&fixture, "root", None, "Other root").await?;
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
async fn page_routes_reject_oversized_references_before_lookup() -> TestResult {
    let fixture = fixture().await?;
    let reference = "a".repeat(2049);
    for suffix in ["", "/links", "/sequence", "/item-links"] {
        let path = format!("/api/knowledge/main/pages/{reference}{suffix}");
        let (status, body) = request(&fixture, &path).await?;
        assert_eq!(status, 400, "{suffix}: {body}");
        assert_eq!(body["error"], "Invalid page reference");
    }
    Ok(())
}

#[tokio::test]
async fn knowledge_activity_pages_by_timestamp_and_id() -> TestResult {
    let fixture = fixture().await?;
    local_scope(&fixture, "scope", None, "Support").await?;
    page(&fixture, "page", Some("scope"), "scope", "Refunds").await?;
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
