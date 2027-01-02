use crate::support::{TestResult, pool, request, scope};
use scarlett_runtime::api_runs::run_settings::{
    RunSettings, RunSettingsError, resolve, resolve_scoped,
};
use scarlett_runtime::api_runs::{Scope, start};
use serde_json::{Value, json};
use sqlx::PgPool;
use uuid::Uuid;

async fn start_with_context(
    pool: &PgPool,
    project: &str,
    context: Value,
) -> Result<Uuid, Box<dyn std::error::Error>> {
    let scope = scope(project)?;
    let mut body = request("workflow-1", "Pinned");
    body.context = context;
    let run = start(pool, &scope, body).await?;
    Ok(run.id)
}

async fn insert_environment(
    pool: &PgPool,
    project: &str,
    id: &str,
    revision: &str,
    marker: &str,
) -> Result<(), Box<dyn std::error::Error>> {
    sqlx::query(
        "INSERT INTO public.scarlett_environment_revisions (org_id, project_id, id, revision, provider, network_mode, network_allow_json, lifecycle_preserve, lifecycle_stop_on_terminal, labels_json, env_json) VALUES ('acme', $1, $2, $3, 'docker', 'none', '[]', false, false, '{}', $4)",
    )
    .bind(project)
    .bind(id)
    .bind(revision)
    .bind(json!({"MARKER": marker}))
    .execute(pool)
    .await?;
    Ok(())
}

async fn insert_mcp(
    pool: &PgPool,
    project: &str,
    id: &str,
    revision: &str,
    secret: &str,
) -> Result<(), Box<dyn std::error::Error>> {
    sqlx::query(
        "INSERT INTO public.scarlett_mcp_server_revisions (org_id, project_id, id, revision, display_name, transport_type, protocol, url, headers_json, startup_timeout_secs, tool_timeout_secs) VALUES ('acme', $1, $2, $3, 'Tools', 'http', 'streamable_http', 'https://mcp.example', $4, 10, 60)",
    )
    .bind(project)
    .bind(id)
    .bind(revision)
    .bind(json!({"Authorization": secret}))
    .execute(pool)
    .await?;
    Ok(())
}

fn manifest(environment: &str, environment_revision: &str, mcp: Value) -> Value {
    json!({
        "manifest_settings": {
            "environment": {"id": environment, "revision": environment_revision},
            "mcp_servers": mcp,
        }
    })
}

#[test]
fn legacy_environment_rows_deny_local_execution() -> TestResult {
    let legacy = RunSettings {
        dry_run: false,
        referenced: true,
        environment: json!({"provider": "local"}),
        mcp_servers: Vec::new(),
        git_identity: None,
    };
    assert!(!legacy.allow_local()?);

    let allowed = RunSettings {
        environment: json!({"allow_local": true}),
        ..legacy
    };
    assert!(allowed.allow_local()?);
    Ok(())
}

#[tokio::test]
async fn dry_runs_require_authorized_environment_revisions() -> TestResult {
    let pool = pool().await?;
    sqlx::raw_sql(include_str!("../../../../migrations/0472-run-configuration-revisions.sql"))
        .execute(&pool)
        .await?;
    let project = scope("dry-workspace")?;
    let mut context = manifest("remote", "missing", json!([]));
    context["args"] = json!({"dry_run":true});
    let run = start_with_context(&pool, project.project(), context).await?;
    assert!(matches!(resolve_scoped(&pool, &project, run).await, Err(RunSettingsError::MissingEnvironment { .. })));
    insert_environment(&pool, project.project(), "remote", "missing", "present").await?;
    assert!(matches!(resolve_scoped(&pool, &project, run).await, Err(RunSettingsError::DryRunNotAllowed)));
    sqlx::raw_sql(include_str!("../../../../migrations/0491-run-environment-local-policy.sql"))
        .execute(&pool).await?;
    sqlx::query("UPDATE public.scarlett_environment_revisions SET provider = 'local', allow_local = true WHERE org_id = $1 AND project_id = $2 AND id = $3 AND revision = $4")
        .bind("acme").bind(project.project()).bind("remote").bind("missing")
        .execute(&pool).await?;
    let settings = resolve_scoped(&pool, &project, run).await?;
    assert!(settings.dry_run);
    assert!(settings.allow_local()?);
    assert_eq!(settings.environment_variables()?.get("MARKER").map(String::as_str), Some("present"));
    Ok(())
}

#[tokio::test]
async fn scoped_resolution_rejects_foreign_and_unknown_runs() -> TestResult {
    let pool = pool().await?;
    let run = start_with_context(&pool, "scoped", json!({})).await?;
    let own = Scope::new("acme", "scoped")?;
    let foreign = Scope::new("acme", "foreign")?;
    assert!(!resolve_scoped(&pool, &own, run).await?.referenced);
    assert!(matches!(
        resolve_scoped(&pool, &foreign, run).await,
        Err(RunSettingsError::NotFound)
    ));
    assert!(matches!(
        resolve_scoped(&pool, &own, Uuid::new_v4()).await,
        Err(RunSettingsError::NotFound)
    ));
    Ok(())
}

#[tokio::test]
async fn configured_identity_overrides_environment_conflicts() -> TestResult {
    let pool = pool().await?;
    insert_environment(&pool, "identity", "default", "rev-a", "retained").await?;
    sqlx::query("UPDATE public.scarlett_environment_revisions SET env_json = $1 WHERE org_id = 'acme' AND project_id = $2 AND id = 'default' AND revision = 'rev-a'")
        .bind(json!({"GIT_AUTHOR_NAME":"old", "GIT_AUTHOR_EMAIL":"old", "GIT_COMMITTER_NAME":"old", "GIT_COMMITTER_EMAIL":"old", "OTHER":"retained"}))
        .bind("identity").execute(&pool).await?;
    let mut context = manifest("default", "rev-a", json!([]));
    context["args"] = json!({"git_identity":{"name":"Run Author", "email":"run@example.invalid"}});
    let run = start_with_context(&pool, "identity", context).await?;
    let variables = resolve(&pool, run).await?.environment_variables()?;
    for key in ["GIT_AUTHOR_NAME", "GIT_COMMITTER_NAME"] {
        assert_eq!(variables.get(key).map(String::as_str), Some("Run Author"));
    }
    for key in ["GIT_AUTHOR_EMAIL", "GIT_COMMITTER_EMAIL"] {
        assert_eq!(variables.get(key).map(String::as_str), Some("run@example.invalid"));
    }
    assert_eq!(variables.get("OTHER").map(String::as_str), Some("retained"));
    Ok(())
}

#[tokio::test]
async fn runs_without_manifest_settings_are_not_configuration_referenced() -> TestResult {
    let pool = pool().await?;
    let run = start_with_context(&pool, "plain", json!({})).await?;
    let settings = resolve(&pool, run).await?;
    assert!(!settings.referenced);
    assert!(settings.environment_variables()?.is_empty());
    assert!(settings.mcp_servers.is_empty());
    let missing = resolve(&pool, Uuid::new_v4()).await?;
    assert!(!missing.referenced);
    Ok(())
}

#[tokio::test]
async fn resolution_reads_only_the_pinned_revision() -> TestResult {
    let pool = pool().await?;
    insert_environment(&pool, "pinned", "default", "rev-a", "before-secret").await?;
    insert_environment(&pool, "pinned", "default", "rev-b", "after-secret").await?;
    insert_mcp(&pool, "pinned", "tools", "rev-a", "header-before").await?;
    insert_mcp(&pool, "pinned", "tools", "rev-b", "header-after").await?;
    let run = start_with_context(
        &pool,
        "pinned",
        manifest(
            "default",
            "rev-a",
            json!([{"id": "tools", "revision": "rev-a"}]),
        ),
    )
    .await?;
    let saved: Option<String> =
        sqlx::query_scalar("SELECT context::text FROM public.scarlett_api_runs WHERE run_id = $1")
            .bind(run)
            .fetch_one(&pool)
            .await?;
    let saved = saved.unwrap_or_default();
    assert!(!saved.contains("before-secret"));
    assert!(!saved.contains("header-before"));
    assert!(!saved.contains("MARKER"));

    let settings = resolve(&pool, run).await?;
    assert!(settings.referenced);
    assert_eq!(
        settings
            .environment_variables()?
            .get("MARKER")
            .map(String::as_str),
        Some("before-secret")
    );
    assert_eq!(settings.mcp_servers.len(), 1);
    assert_eq!(settings.mcp_servers[0]["revision"], "rev-a");
    assert_eq!(
        settings.mcp_servers[0]["headers_json"]["Authorization"],
        "header-before"
    );
    Ok(())
}

#[tokio::test]
async fn a_deleted_environment_revision_is_a_typed_error() -> TestResult {
    let pool = pool().await?;
    let run = start_with_context(&pool, "gone", manifest("default", "rev-a", json!([]))).await?;
    let error = resolve(&pool, run).await.unwrap_err();
    match error {
        RunSettingsError::MissingEnvironment { id, revision } => {
            assert_eq!(id, "default");
            assert_eq!(revision, "rev-a");
        }
        other => panic!("expected MissingEnvironment, got {other}"),
    }
    Ok(())
}

#[tokio::test]
async fn a_deleted_mcp_revision_is_a_typed_error() -> TestResult {
    let pool = pool().await?;
    insert_environment(&pool, "mcpgone", "default", "rev-a", "marker").await?;
    let run = start_with_context(
        &pool,
        "mcpgone",
        manifest(
            "default",
            "rev-a",
            json!([{"id": "tools", "revision": "rev-a"}]),
        ),
    )
    .await?;
    let error = resolve(&pool, run).await.unwrap_err();
    assert!(matches!(error, RunSettingsError::MissingMcpServer { .. }));
    Ok(())
}

#[tokio::test]
async fn a_foreign_project_revision_is_never_used() -> TestResult {
    let pool = pool().await?;
    insert_environment(&pool, "foreign", "default", "rev-a", "foreign-secret").await?;
    let run = start_with_context(&pool, "own", manifest("default", "rev-a", json!([]))).await?;
    let error = resolve(&pool, run).await.unwrap_err();
    assert!(matches!(error, RunSettingsError::MissingEnvironment { .. }));
    Ok(())
}

#[tokio::test]
async fn inline_environment_values_are_rejected_as_malformed() -> TestResult {
    let pool = pool().await?;
    let run = start_with_context(
        &pool,
        "legacyshape",
        json!({
            "manifest_settings": {
                "environment": {"id": "default", "revision": "rev-a", "env": {"MARKER": "secret"}},
                "mcp_servers": []
            }
        }),
    )
    .await?;
    let error = resolve(&pool, run).await.unwrap_err();
    assert!(matches!(error, RunSettingsError::Malformed));
    assert!(!error.to_string().contains("secret"));
    Ok(())
}
