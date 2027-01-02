use super::*;

async fn seed_skill(pool: &PgPool, id: &str, description: &str, instructions: &str, author: &str, scope: &crate::units::contract::agent_api::stored_scope::StoredScope) -> Result<(), sqlx::Error> {
    let version = format!("{id}-version");
    sqlx::query(r#"INSERT INTO scarlett_skills (id,status,"activeVersionId","authorId",visibility,"createdAt","updatedAt",org_id,project_id) VALUES ($1,'published',$2,$3,'private',now(),now(),$4,$5)"#)
        .bind(id).bind(&version).bind(author).bind(scope.org_id()).bind(scope.project_id()).execute(pool).await?;
    sqlx::query(r#"INSERT INTO scarlett_skill_versions (id,"skillId","versionNumber",name,description,instructions,tree,"createdAt",org_id,project_id) VALUES ($1,$2,1,$2,$3,$4,$5,now(),$6,$7)"#)
        .bind(version).bind(id).bind(description).bind(instructions).bind(json!({"entries":{"SKILL.md":{}}})).bind(scope.org_id()).bind(scope.project_id()).execute(pool).await?;
    Ok(())
}

#[tokio::test]
async fn agent_skill_detail_excludes_assigned_drafts() -> Result<(), Box<dyn Error>> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let (router, pool) = fixture(&db).await?;
    seed(&pool).await?;
    let scope = crate::units::contract::agent_api::stored_scope::StoredScope::new("local", crate::units::contract::agent_api::stored_scope::test_support::PROJECT, "local");
    seed_skill(&pool, "published-skill", "Published", "Published instructions", "local", &scope).await?;
    seed_skill(&pool, "draft-skill", "Draft", "Draft instructions", "local", &scope).await?;
    sqlx::query("UPDATE scarlett_skills SET status='draft' WHERE id=$1 AND org_id=$2 AND project_id=$3")
        .bind("draft-skill").bind(scope.org_id()).bind(scope.project_id()).execute(&pool).await?;
    sqlx::query("UPDATE scarlett_agent_versions SET skills=$1 WHERE id='ver-stored-native' AND org_id=$2 AND project_id=$3")
        .bind(json!({"published-skill":{"strategy":"latest"},"draft-skill":{"strategy":"latest"}}))
        .bind(scope.org_id()).bind(scope.project_id()).execute(&pool).await?;
    let (status, skill) = send(&router, Method::GET, "/api/agents/stored-native-agent/skills/published-skill", None).await?;
    assert_eq!(status, StatusCode::OK, "{skill}");
    assert_eq!(skill["instructions"], "Published instructions");
    let (status, skill) = send(&router, Method::GET, "/api/agents/stored-native-agent/skills/draft-skill", None).await?;
    assert_eq!(status, StatusCode::NOT_FOUND, "{skill}");
    assert!(!skill.to_string().contains("Draft instructions"));
    Ok(())
}

#[tokio::test]
async fn generation_injects_authorized_assigned_skills_once() -> Result<(), Box<dyn Error>> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let (router, pool) = fixture(&db).await?;
    seed(&pool).await?;
    let scope = crate::units::contract::agent_api::stored_scope::StoredScope::new("local", crate::units::contract::agent_api::stored_scope::test_support::PROJECT, "local");
    let foreign = crate::units::contract::agent_api::stored_scope::StoredScope::new(scope.org_id().to_owned(), uuid::Uuid::new_v4(), "local");
    for (id, text, author, target) in [
        ("assigned", "Use the astronomy catalogue.", "local", &scope),
        ("duplicate", "Use the astronomy catalogue.", "local", &scope),
        ("private", "Private instruction.", "other", &scope),
        ("foreign", "Other project instruction.", "local", &foreign),
        ("unassigned", "Unassigned instruction.", "local", &scope),
    ] {
        seed_skill(&pool, id, "astronomy", text, author, target).await?;
    }
    sqlx::query("UPDATE scarlett_agent_versions SET skills=$1,\"inputProcessors\"=$2 WHERE id='ver-stored-native' AND org_id=$3 AND project_id=$4")
        .bind(json!({"assigned":{"pin":"assigned-version"},"duplicate":{"strategy":"latest"},"private":{"strategy":"latest"},"foreign":{"strategy":"latest"}}))
        .bind(json!([{"type":"step","step":{"id":"assigned-skills","providerId":"skills","config":{},"enabledPhases":["processInput"]}}]))
        .bind(scope.org_id()).bind(scope.project_id()).execute(&pool).await?;
    let provider = Loopback::start().await?;
    let router = provider.router(router);
    for extra in [Value::Null, json!({"instructions":"Caller instruction."})] {
        let (status, result) = generate(&router, "stored-native-agent", extra).await?;
        assert_eq!(status, StatusCode::OK, "{result}");
    }
    let requests = provider.requests();
    for request in &requests {
        let wire = request.to_string();
        assert_eq!(wire.matches("Use the astronomy catalogue.").count(), 1);
        assert!(!wire.contains("Private instruction."));
        assert!(!wire.contains("Other project instruction."));
        assert!(!wire.contains("Unassigned instruction."));
    }
    assert!(requests[0].to_string().contains(INSTRUCTIONS));
    assert!(requests[1].to_string().contains("Caller instruction."));
    Ok(())
}

#[tokio::test]
async fn array_processor_selects_relevant_skill_before_generation() -> Result<(), Box<dyn Error>> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let (router, pool) = fixture(&db).await?;
    seed(&pool).await?;
    let scope = crate::units::contract::agent_api::stored_scope::StoredScope::new("local", crate::units::contract::agent_api::stored_scope::test_support::PROJECT, "local");
    seed_skill(&pool, "astronomy", "astronomy nebula", "Look up star coordinates.", "local", &scope).await?;
    seed_skill(&pool, "gardening", "gardening soil", "Measure soil moisture.", "local", &scope).await?;
    sqlx::query(r#"UPDATE scarlett_agent_versions SET skills=$1,"inputProcessors"=$2 WHERE id='ver-stored-native' AND org_id=$3 AND project_id=$4"#)
        .bind(json!({"astronomy":{"strategy":"latest"},"gardening":{"strategy":"latest"}}))
        .bind(json!([{"type":"step","step":{"id":"search","providerId":"skill-search","config":{"topK":1},"enabledPhases":["processInput"]}}]))
        .bind(scope.org_id()).bind(scope.project_id()).execute(&pool).await?;
    let provider = Loopback::start().await?;
    let router = provider.router(router);
    let (status, result) = generate(&router, "stored-native-agent", json!({"messages":"Astronomy nebula"})).await?;
    assert_eq!(status, StatusCode::OK, "{result}");
    let requests = provider.requests();
    let request = requests.first().ok_or("missing provider request")?.to_string();
    assert!(request.contains("Look up star coordinates."));
    assert!(!request.contains("Measure soil moisture."));
    Ok(())
}

#[tokio::test]
async fn streaming_with_skill_search_returns_run_and_selected_instructions() -> Result<(), Box<dyn Error>> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let (router, pool) = fixture(&db).await?;
    seed(&pool).await?;
    let scope = crate::units::contract::agent_api::stored_scope::StoredScope::new("local", crate::units::contract::agent_api::stored_scope::test_support::PROJECT, "local");
    seed_skill(&pool, "astronomy", "astronomy nebula", "Look up star coordinates.", "local", &scope).await?;
    seed_skill(&pool, "gardening", "gardening soil", "Measure soil moisture.", "local", &scope).await?;
    sqlx::query(r#"UPDATE scarlett_agent_versions SET skills=$1,"inputProcessors"=$2 WHERE id='ver-stored-native' AND org_id=$3 AND project_id=$4"#)
        .bind(json!({"astronomy":{"strategy":"latest"},"gardening":{"strategy":"latest"}}))
        .bind(json!({"steps":[{"type":"step","step":{"id":"search","providerId":"skill-search","config":{"topK":1},"enabledPhases":["processInput"]}}]}))
        .bind(scope.org_id()).bind(scope.project_id()).execute(&pool).await?;
    let provider = Loopback::start().await?;
    let router = provider.router(router);
    let response = send_raw(&router, Method::POST, "/api/agents/stored-native-agent/stream", Some(json!({"messages":"Astronomy nebula"}))).await?;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(response.headers()[header::CONTENT_TYPE], "text/event-stream");
    let bytes = tokio::time::timeout(Duration::from_secs(5), axum::body::to_bytes(response.into_body(), 262_144)).await??;
    let events: Vec<Value> = std::str::from_utf8(&bytes)?.lines()
        .filter_map(|line| line.strip_prefix("data: "))
        .filter(|line| *line != "[DONE]")
        .map(serde_json::from_str).collect::<Result<_, _>>()?;
    let run_id = events.first().and_then(|event| event["runId"].as_str()).filter(|id| !id.is_empty()).ok_or("missing run id")?;
    assert!(events.iter().all(|event| event["runId"] == run_id));
    assert_eq!(events.last().and_then(|event| event["type"].as_str()), Some("finish"));
    let requests = provider.requests();
    assert_eq!(requests.len(), 1);
    let wire = requests[0].to_string();
    assert!(wire.contains("Look up star coordinates."));
    assert!(!wire.contains("Measure soil moisture."));
    Ok(())
}

#[tokio::test]
async fn skill_search_selects_only_relevant_authorized_assignments() -> Result<(), Box<dyn Error>> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let (router, pool) = fixture(&db).await?;
    seed(&pool).await?;
    let scope = crate::units::contract::agent_api::stored_scope::StoredScope::new("local", crate::units::contract::agent_api::stored_scope::test_support::PROJECT, "local");
    for (id, description, text, author) in [
        ("astronomy", "astronomy nebula", "Look up star coordinates.", "local"),
        ("gardening", "gardening soil", "Measure soil moisture.", "local"),
        ("hidden", "astronomy nebula", "Hidden instruction.", "other"),
        ("zoology", "astronomy nebula", "Observe wildlife.", "local"),
    ] {
        seed_skill(&pool, id, description, text, author, &scope).await?;
    }
    sqlx::query(r#"UPDATE scarlett_agent_versions SET skills=$1,"inputProcessors"=$2 WHERE id='ver-stored-native' AND org_id=$3 AND project_id=$4"#)
        .bind(json!({"astronomy":{"strategy":"latest"},"gardening":{"strategy":"latest"},"hidden":{"strategy":"latest"},"zoology":{"strategy":"latest"}}))
        .bind(json!({"steps":[{"type":"step","step":{"id":"search","providerId":"skill-search","config":{"topK":1},"enabledPhases":["processInput"]}}]}))
        .bind(scope.org_id()).bind(scope.project_id()).execute(&pool).await?;
    let provider = Loopback::start().await?;
    let router = provider.router(router);
    for (prompt, expected, excluded) in [("Astronomy nebula", "Look up star coordinates.", "Measure soil moisture."), ("Gardening soil", "Measure soil moisture.", "Look up star coordinates.")] {
        let (status, result) = generate(&router, "stored-native-agent", json!({"messages":prompt})).await?;
        assert_eq!(status, StatusCode::OK, "{result}");
        let wire = provider.requests().last().ok_or("missing provider request")?.to_string();
        assert!(wire.contains(expected));
        assert!(!wire.contains(excluded));
        assert!(!wire.contains("Hidden instruction."));
        assert!(!wire.contains("Observe wildlife."));
    }
    Ok(())
}
