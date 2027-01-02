use super::*;

#[tokio::test]
async fn stored_agent_masks_configured_identifiers_before_provider_call() -> Result<(), Box<dyn Error>> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let (router, pool) = fixture(&db).await?;
    seed(&pool).await?;
    let scope = crate::units::contract::agent_api::stored_scope::StoredScope::new("local", crate::units::contract::agent_api::stored_scope::test_support::PROJECT, "local");
    sqlx::query(r#"UPDATE scarlett_agent_versions SET "inputProcessors"=$1 WHERE id='ver-stored-native' AND org_id=$2 AND project_id=$3"#)
        .bind(json!([{"type":"step","step":{"id":"redact","providerId":"personal-data-filter","enabledPhases":["processInput"],"config":{"patterns":["[a-z]+@[a-z]+\\.[a-z]+"]}}}]))
        .bind(scope.org_id()).bind(scope.project_id()).execute(&pool).await?;
    let provider = Loopback::start().await?;
    let router = provider.router(router);
    let (status, body) = generate(&router, "stored-native-agent", json!({"messages":"Contact alice@example.com about the order."})).await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    let requests = provider.requests();
    assert_eq!(requests.len(), 1);
    let sent = requests[0].to_string();
    assert!(sent.contains("[REDACTED]"), "{sent}");
    assert!(sent.contains("about the order"), "{sent}");
    assert!(!sent.contains("alice@example.com"), "{sent}");
    Ok(())
}

struct PrefixProcessor;

impl crate::units::processor_registry::Processor for PrefixProcessor {
    fn run(&self, _: &Value, messages: &mut Value) -> Result<(), ()> {
        let text = messages.as_str().ok_or(())?;
        *messages = json!(format!("processed: {text}"));
        Ok(())
    }
}

#[tokio::test]
async fn stored_agent_executes_registered_processor_and_rejects_unknown() -> Result<(), Box<dyn Error>> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let (router, pool) = fixture(&db).await?;
    seed(&pool).await?;
    let scope = crate::units::contract::agent_api::stored_scope::StoredScope::new("local", crate::units::contract::agent_api::stored_scope::test_support::PROJECT, "local");
    let mut registry = crate::units::processor_registry::ProcessorRegistry::builtins();
    registry.register("prefix", Arc::new(PrefixProcessor));
    let provider = Loopback::start().await?;
    let router = provider.router(router.layer(Extension(Arc::new(registry))));
    for (name, expected) in [("prefix", StatusCode::OK), ("missing", StatusCode::NOT_IMPLEMENTED)] {
        sqlx::query(r#"UPDATE scarlett_agent_versions SET "inputProcessors"=$1 WHERE id='ver-stored-native' AND org_id=$2 AND project_id=$3"#)
            .bind(json!([{"type":"step","step":{"id":"prefix","providerId":name,"enabledPhases":["processInput"],"config":{}}}]))
            .bind(scope.org_id()).bind(scope.project_id()).execute(&pool).await?;
        let (status, body) = generate(&router, "stored-native-agent", json!({"messages":"original"})).await?;
        assert_eq!(status, expected, "{body}");
    }
    let requests = provider.requests();
    assert_eq!(requests.len(), 1);
    assert!(requests[0].to_string().contains("processed: original"));
    Ok(())
}

#[test]
fn personal_data_filter_masks_both_message_fields() {
    let mut messages = json!([{"role":"user","content":"secret content","parts":[{"type":"text","text":"secret part"}]}]);
    let result = crate::units::agent_generate::personal_data::process(&json!({"patterns":["secret"]}), &mut messages);
    assert!(result.is_ok());
    assert_eq!(messages[0]["content"], "[REDACTED] content");
    assert_eq!(messages[0]["parts"][0]["text"], "[REDACTED] part");
}

#[tokio::test]
async fn personal_data_filter_covers_instructions_context_and_both_message_fields() -> Result<(), Box<dyn Error>> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let (router, pool) = fixture(&db).await?;
    seed(&pool).await?;
    let scope = crate::units::contract::agent_api::stored_scope::StoredScope::new("local", crate::units::contract::agent_api::stored_scope::test_support::PROJECT, "local");
    sqlx::query(r#"UPDATE scarlett_agent_versions SET "inputProcessors"=$1 WHERE id='ver-stored-native' AND org_id=$2 AND project_id=$3"#)
        .bind(json!([{"type":"step","step":{"providerId":"personal-data-filter","enabledPhases":["processInput"],"config":{"patterns":["secret"]}}}]))
        .bind(scope.org_id()).bind(scope.project_id()).execute(&pool).await?;
    let provider = Loopback::start().await?;
    let router = provider.router(router);
    let (status, body) = generate(&router, "stored-native-agent", json!({
        "messages":[{"role":"user","content":"secret content","parts":[{"type":"text","text":"secret part"}]}],
        "instructions":"secret instruction",
        "requestContext":{"note":"secret context"}
    })).await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    let requests = provider.requests();
    let sent = requests.first().ok_or("missing provider request")?.to_string();
    assert!(!sent.contains("secret"), "{sent}");
    assert!(sent.contains("[REDACTED]"), "{sent}");
    Ok(())
}

#[test]
fn malformed_personal_data_config_rejects_absent_messages() {
    let registry = crate::units::processor_registry::ProcessorRegistry::builtins();
    let mut agent = json!({"inputProcessors":[{"type":"step","step":{"providerId":"personal-data-filter","enabledPhases":["processInput"],"config":{"patterns":["["]}}}]});
    let mut input = json!({"instructions":"secret"});
    assert!(crate::units::agent_generate::personal_data::apply(&mut agent, &mut input, &registry).is_err());
}

#[tokio::test]
async fn malformed_personal_data_config_never_reaches_provider() -> Result<(), Box<dyn Error>> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let (router, pool) = fixture(&db).await?;
    seed(&pool).await?;
    let scope = crate::units::contract::agent_api::stored_scope::StoredScope::new("local", crate::units::contract::agent_api::stored_scope::test_support::PROJECT, "local");
    let provider = Loopback::start().await?;
    let router = provider.router(router);
    for config in [json!({"patterns":["["]}), json!({"patterns":["secret"],"extra":true})] {
        sqlx::query(r#"UPDATE scarlett_agent_versions SET "inputProcessors"=$1 WHERE id='ver-stored-native' AND org_id=$2 AND project_id=$3"#)
            .bind(json!([{"type":"step","step":{"providerId":"personal-data-filter","enabledPhases":["processInput"],"config":config}}]))
            .bind(scope.org_id()).bind(scope.project_id()).execute(&pool).await?;
        let (status, body) = generate(&router, "stored-native-agent", json!({"messages":"secret", "instructions":"secret"})).await?;
        assert!(!status.is_success(), "{body}");
    }
    sqlx::query(r#"UPDATE scarlett_agent_versions SET "inputProcessors"=$1 WHERE id='ver-stored-native' AND org_id=$2 AND project_id=$3"#)
        .bind(json!([
            {"type":"step","step":{"providerId":"personal-data-filter","enabledPhases":["processInput"],"config":{"patterns":["secret"]}}},
            {"type":"step","step":{"providerId":"missing","enabledPhases":["processInput"],"config":{}}}
        ]))
        .bind(scope.org_id()).bind(scope.project_id()).execute(&pool).await?;
    let (status, body) = generate(&router, "stored-native-agent", json!({"messages":"secret"})).await?;
    assert!(!status.is_success(), "{body}");
    assert!(provider.requests().is_empty());
    Ok(())
}

#[tokio::test]
async fn stored_agent_applies_all_personal_data_processors() -> Result<(), Box<dyn Error>> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let (router, pool) = fixture(&db).await?;
    seed(&pool).await?;
    let scope = crate::units::contract::agent_api::stored_scope::StoredScope::new("local", crate::units::contract::agent_api::stored_scope::test_support::PROJECT, "local");
    sqlx::query(r#"UPDATE scarlett_agent_versions SET "inputProcessors"=$1 WHERE id='ver-stored-native' AND org_id=$2 AND project_id=$3"#)
        .bind(json!([
            {"type":"step","step":{"id":"email","providerId":"personal-data-filter","enabledPhases":["processInput"],"config":{"patterns":["alice@example\\.com"]}}},
            {"type":"step","step":{"id":"phone","providerId":"personal-data-filter","enabledPhases":["processInput"],"config":{"patterns":["555-1234"]}}}
        ]))
        .bind(scope.org_id()).bind(scope.project_id()).execute(&pool).await?;
    let provider = Loopback::start().await?;
    let router = provider.router(router);
    let (status, body) = generate(&router, "stored-native-agent", json!({"messages":"Contact alice@example.com at 555-1234."})).await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    let requests = provider.requests();
    let sent = requests.first().ok_or("missing provider request")?.to_string();
    assert_eq!(sent.matches("[REDACTED]").count(), 2);
    assert!(!sent.contains("alice@example.com"));
    assert!(!sent.contains("555-1234"));
    Ok(())
}
