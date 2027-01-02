use std::{future::Future, pin::Pin, sync::Arc};

use scarlett_runtime::api_vault::{SecretType, VaultScope, VaultStore};
use scarlett_runtime::flow::{
    owner,
    steps::{Worker, remote::{RemoteCommand, RemoteFailure, RemoteLauncher, RemoteOutcome}},
    store::{history, projects},
};
use serde_json::json;

use super::{MACHINE, PROJECT, Test, setup};

struct LocalCommand;

impl RemoteLauncher for LocalCommand {
    fn launch<'a>(&'a self, command: RemoteCommand) -> Pin<Box<dyn Future<Output = Result<RemoteOutcome, RemoteFailure>> + Send + 'a>> {
        Box::pin(async move {
            let output = tokio::process::Command::new(command.program)
                .args(command.args).env_clear().envs(command.environment)
                .output().await.map_err(|_| RemoteFailure::Permanent("launch"))?;
            Ok(RemoteOutcome { stdout: output.stdout, stderr: output.stderr, exit_code: output.status.code() })
        })
    }
}

#[tokio::test]
#[ignore = "requires disposable SCARLETT_PG_WORKFLOW_TEST_URL and FACTORY_CREDENTIAL_ENCRYPTION_KEY"]
async fn vault_secret_reaches_command_and_persisted_records_are_masked() -> Test {
    let key = std::env::var("FACTORY_CREDENTIAL_ENCRYPTION_KEY")?;
    let db = crate::fixture().await?;
    let pool = &db.pool;
    for migration in [
        include_str!("../../../../../migrations/0100-api-runs.sql"),
        include_str!("../../../../../migrations/0472-run-configuration-revisions.sql"),
    ] {
        sqlx::raw_sql(migration).execute(pool).await?;
    }
    let mut tx = pool.begin().await?;
    VaultStore::ensure_schema_in(&mut tx).await?;
    tx.commit().await?;
    let vault = VaultStore::from_config_key(pool.clone(), &key)?;
    let scope = VaultScope::new("org", PROJECT)?;
    vault.set_secret(&scope, "TOKEN", "quiet-value-42", SecretType::Token, None).await?;
    let dir = tempfile::tempdir()?;
    let source = "nodes:\n  build:\n    run:\n      command: 'test \"$TOKEN\" = \"$(printf %s%s quiet-value- 42)\" && printf \"token is %s\" \"$TOKEN\"'\n      env:\n        TOKEN: {\"$secret\": TOKEN}\n";
    let (mut driver, _spaces, run) = setup(pool, dir.path().to_owned(), source).await?;
    sqlx::query("INSERT INTO public.scarlett_api_runs (org, project_id, run_id, request_digest, title) VALUES ('org', $1, $2, $3, 'secret test')")
        .bind(PROJECT).bind(run).bind([0_u8; 32].as_slice()).execute(pool).await?;
    let worker = Worker {
        pool: pool.clone(), machine: MACHINE.into(), owner: "secret-worker".into(),
        model: None, judge: None, publish: None, remote: Some(Arc::new(LocalCommand)),
    };
    assert!(worker.tick("sandbox").await?);
    for _ in 0..8 { driver.tick().await?; }
    assert_eq!(projects::status(pool, PROJECT, run).await?.as_deref(), Some("success"));
    let report = owner::inspect(pool, PROJECT, run).await?;
    assert_eq!(report["outcomes"][0]["output"]["stdout"], json!("token is ***"));
    let lease = crate::lease(pool, run, "build-owner").await?;
    let (_, records) = history::load(pool, &lease).await?;
    assert!(!records.is_empty());
    assert!(records.iter().all(|record| !record.body.contains("quiet-value-42")));
    assert!(records.iter().any(|record| record.body.contains("token is ***")));
    Ok(())
}
