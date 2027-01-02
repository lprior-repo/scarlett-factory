use std::collections::HashMap;
use std::error::Error;

use uuid::Uuid;

use super::*;
use crate::fresh_schema::tests::Lab;

fn project_scope(org_id: &str, project_id: Uuid) -> Scope {
    Scope::new(org_id, project_id)
}

fn environment_settings() -> EnvironmentSettings {
    EnvironmentSettings {
        provider: "docker".to_owned(),
        allow_local: false,
        cwd: None,
        image: ImageSettings {
            docker: Some("alpine:3.20".to_owned()),
            dockerfile: None,
        },
        resources: ResourceSettings::default(),
        network: NetworkSettings::default(),
        lifecycle: LifecycleSettings::default(),
        labels: HashMap::new(),
        env: HashMap::new(),
    }
}

fn environment_id(value: &str) -> Result<ConfigurationId, ConfigurationError> {
    ConfigurationId::new(ConfigurationKind::Environment, value)
}

fn mcp_id(value: &str) -> Result<ConfigurationId, ConfigurationError> {
    ConfigurationId::new(ConfigurationKind::McpServer, value)
}

fn mcp_replacement(display_name: &str, secret: &str) -> McpServerReplace {
    McpServerReplace {
        display_name: display_name.to_owned(),
        description: None,
        transport: McpTransport::Stdio {
            command: vec!["fixture-server".to_owned()],
            env: HashMap::from([("TOKEN".to_owned(), secret.to_owned())]),
        },
        startup_timeout_secs: 10,
        tool_timeout_secs: 60,
    }
}

#[tokio::test]
#[ignore = "requires DATABASE_URL and SCARLETT_TEST_DISPOSABLE_DB=yes for a fresh disposable database"]
async fn environment_defaults_follow_storage_and_local_provider_policy()
-> Result<(), Box<dyn Error>> {
    let Some(lab) = Lab::open("fb12_environment_defaults").await? else {
        return Ok(());
    };
    let project_id = Uuid::new_v4();
    let scope = project_scope("org-a", project_id);
    let foreign = project_scope("org-b", project_id);
    let disabled = PgConfigurationStore::new(lab.pool.clone(), false);
    let enabled = PgConfigurationStore::new(lab.pool.clone(), true);

    assert!(EnvironmentStore::list(&disabled, scope.clone())
        .await?
        .is_empty());
    assert!(EnvironmentStore::list(&disabled, foreign.clone())
        .await?
        .is_empty());
    let error = disabled
        .resolve_run_defaults(scope.clone(), &mut *lab.pool.acquire().await?)
        .await
        .expect_err("an empty project has no run environment");
    assert!(matches!(&error, ConfigurationError::RunEnvironment(id) if id == "default"));
    assert_eq!(
        error.to_string(),
        "run.environment.id: invalid value - unknown environment: default"
    );

    let local = environment_id("local")?;
    assert_eq!(
        EnvironmentStore::list(&enabled, scope.clone()).await?[0].id,
        local
    );
    assert_eq!(
        EnvironmentStore::get(&enabled, scope.clone(), local.clone())
            .await?
            .id,
        local
    );
    assert!(matches!(
        EnvironmentStore::get(&disabled, scope.clone(), local.clone()).await,
        Err(ConfigurationError::NotFound { .. })
    ));
    let error = disabled
        .resolve_run_defaults_for(
            scope.clone(),
            &mut *lab.pool.acquire().await?,
            Some("local"),
        )
        .await
        .expect_err("disabled local cannot be used by a run");
    assert!(matches!(&error, ConfigurationError::RunEnvironment(id) if id == "local"));
    assert_eq!(
        enabled
            .resolve_run_defaults_for(
                scope.clone(),
                &mut *lab.pool.acquire().await?,
                Some("local"),
            )
            .await?
            .environments
            .len(),
        1
    );

    let default_id = environment_id("default")?;
    let default = EnvironmentStore::create(
        &enabled,
        scope.clone(),
        default_id.clone(),
        environment_settings(),
    )
    .await?;
    assert!(matches!(
        EnvironmentStore::get(&enabled, foreign.clone(), default_id.clone()).await,
        Err(ConfigurationError::NotFound { .. })
    ));
    assert!(
        EnvironmentStore::list(&disabled, foreign.clone())
            .await?
            .is_empty()
    );
    let ids = EnvironmentStore::list(&enabled, scope.clone())
        .await?
        .iter()
        .map(|environment| environment.id.clone())
        .collect::<Vec<_>>();
    assert_eq!(
        ids.iter().map(ConfigurationId::as_str).collect::<Vec<_>>(),
        ["default", "local"]
    );
    assert_eq!(
        disabled
            .resolve_run_defaults(scope.clone(), &mut *lab.pool.acquire().await?)
            .await?
            .environments
            .len(),
        1
    );

    EnvironmentStore::delete(
        &enabled,
        scope.clone(),
        default_id.clone(),
        default.revision.clone(),
    )
    .await?;
    assert!(
        EnvironmentStore::list(&disabled, scope.clone())
            .await?
            .is_empty()
    );
    assert_eq!(
        EnvironmentStore::list(&enabled, scope.clone())
            .await?
            .len(),
        1
    );
    assert!(matches!(
        disabled
            .resolve_run_defaults(scope.clone(), &mut *lab.pool.acquire().await?)
            .await,
        Err(ConfigurationError::RunEnvironment(id)) if id == "default"
    ));
    EnvironmentStore::create(&enabled, scope.clone(), default_id, environment_settings()).await?;
    assert_eq!(
        EnvironmentStore::list(&disabled, scope.clone())
            .await?
            .len(),
        1
    );
    lab.finish().await
}

#[tokio::test]
#[ignore = "requires DATABASE_URL and SCARLETT_TEST_DISPOSABLE_DB=yes for a fresh disposable database"]
async fn mcp_store_isolates_tenants_checks_cas_and_redacts_secrets() -> Result<(), Box<dyn Error>> {
    let Some(lab) = Lab::open("fb12_mcp_store").await? else {
        return Ok(());
    };
    let project_id = Uuid::new_v4();
    let scope = project_scope("org-a", project_id);
    let foreign = project_scope("org-a", Uuid::new_v4());
    let store = PgConfigurationStore::new(lab.pool.clone(), false);
    let id = mcp_id("fixture")?;
    let created = McpServerStore::create(
        &store,
        scope.clone(),
        id.clone(),
        mcp_replacement("private", "first-secret"),
    )
    .await?;

    assert!(
        McpServerStore::list(&store, foreign.clone())
            .await?
            .is_empty()
    );
    assert!(matches!(
        McpServerStore::get(&store, foreign.clone(), id.clone()).await,
        Err(ConfigurationError::NotFound { .. })
    ));
    let stale = "0".repeat(64).parse()?;
    assert!(matches!(
        McpServerStore::replace(
            &store,
            scope.clone(),
            id.clone(),
            stale,
            mcp_replacement("stale", "stale-secret"),
        )
        .await,
        Err(ConfigurationError::StaleRevision { .. })
    ));
    let replaced = McpServerStore::replace(
        &store,
        scope.clone(),
        id.clone(),
        created.revision,
        mcp_replacement("current", "current-secret"),
    )
    .await?;
    assert_ne!(replaced.revision.as_str(), "0".repeat(64));

    let stored = McpServerStore::get(&store, scope.clone(), id).await?;
    let view = serde_json::to_value(McpServerView::from(&stored))?;
    assert_eq!(view["display_name"], "current");
    assert_eq!(view["transport"]["env_keys"], serde_json::json!(["TOKEN"]));
    let rendered = view.to_string();
    assert!(!rendered.contains("current-secret"));
    assert!(!rendered.contains("first-secret"));

    EnvironmentStore::create(
        &store,
        scope.clone(),
        environment_id("default")?,
        environment_settings(),
    )
    .await?;
    let snapshot = store
        .resolve_run_defaults(scope.clone(), &mut *lab.pool.acquire().await?)
        .await?;
    assert_eq!(snapshot.mcp_servers.len(), 1);
    assert_eq!(snapshot.mcp_servers[0].replacement.display_name, "current");
    assert!(
        store
            .resolve_run_defaults(foreign, &mut *lab.pool.acquire().await?)
            .await
            .is_err()
    );
    lab.finish().await
}
