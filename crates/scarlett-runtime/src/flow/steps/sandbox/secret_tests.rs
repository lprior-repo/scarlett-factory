use std::collections::BTreeMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, atomic::{AtomicBool, Ordering}};

use serde_json::json;
use uuid::Uuid;

use super::*;
use crate::flow::store::types::StepKey;
use crate::flow::steps::remote::{RemoteCommand, RemoteFailure, RemoteLauncher, RemoteOutcome};

struct Launcher(AtomicBool);

impl RemoteLauncher for Launcher {
    fn launch<'a>(&'a self, _command: RemoteCommand) -> Pin<Box<dyn Future<Output = Result<RemoteOutcome, RemoteFailure>> + Send + 'a>> {
        self.0.store(true, Ordering::SeqCst);
        Box::pin(async { Ok(RemoteOutcome { stdout: Vec::new(), stderr: Vec::new(), exit_code: Some(0) }) })
    }
}

struct ExecutingLauncher;

impl RemoteLauncher for ExecutingLauncher {
    fn launch<'a>(&'a self, command: RemoteCommand) -> Pin<Box<dyn Future<Output = Result<RemoteOutcome, RemoteFailure>> + Send + 'a>> {
        Box::pin(async move {
            let output = tokio::process::Command::new(command.program)
                .args(command.args)
                .env_clear()
                .envs(command.environment)
                .output().await.map_err(|_| RemoteFailure::Permanent("launch"))?;
            Ok(RemoteOutcome { stdout: output.stdout, stderr: output.stderr, exit_code: output.status.code() })
        })
    }
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_TEST_URL pointing to a disposable PostgreSQL instance"]
async fn vault_token_is_resolved_for_process_and_masked_in_output() -> Result<(), Box<dyn std::error::Error>> {
    use crate::api_vault::{SecretType, VaultScope, VaultStore, run_secrets::RunSecrets};
    let options: sqlx::postgres::PgConnectOptions = std::env::var("SCARLETT_PG_TEST_URL")?.parse()?;
    let admin = sqlx::postgres::PgPoolOptions::new().max_connections(1).connect_with(options.clone()).await?;
    let database = format!("secret_process_{}", Uuid::new_v4().simple());
    sqlx::query(&format!("CREATE DATABASE {database}")).execute(&admin).await?;
    let pool = sqlx::postgres::PgPoolOptions::new().max_connections(2).connect_with(options.database(&database)).await?;
    let mut transaction = pool.begin().await?;
    VaultStore::ensure_schema_in(&mut transaction).await?;
    transaction.commit().await?;
    let store = VaultStore::from_config_key(pool.clone(), "test-process-secret-encryption-key")?;
    let scope = VaultScope::new("org", "project")?;
    store.set_secret(&scope, "TOKEN", "quiet-value-42", SecretType::Token, None).await?;
    let secrets = RunSecrets::new(store, scope);
    let masker = secrets.masker();
    assert_eq!(masker.mask("quiet-value-42")?, "quiet-value-42");
    let input = StepInput {
        key: StepKey { run_id: Uuid::new_v4(), execution: 0, firing: 0, attempt: 0 },
        job: Job { kind: "process".into(), node: "test".into(), config: json!({"command":"printf '%s' \"$TOKEN\"; printf '%s' \"$TOKEN\" >&2", "secrets":["TOKEN"]}), inputs: Vec::new(), generation: 0, scope: 0, workspace: None, stage_id: None },
        claim_no: 1,
    };
    let result = Process::new(Some(Arc::new(ExecutingLauncher))).run_with_secrets(input, Signals::default(), &BTreeMap::new(), false, Some(&secrets)).await;
    assert_eq!(result.status, Status::Success);
    assert_eq!(secrets.resolve("TOKEN").await?, "quiet-value-42");
    assert_eq!(masker.mask("quiet-value-42")?, "***");
    assert_eq!(result.output["stdout"], "***");
    assert_eq!(result.output["stderr"], "***");
    pool.close().await;
    sqlx::query(&format!("DROP DATABASE {database}")).execute(&admin).await?;
    Ok(())
}

#[tokio::test]
async fn missing_declared_secret_fails_before_command_launch() {
    let launcher = Arc::new(Launcher(AtomicBool::new(false)));
    let input = StepInput {
        key: StepKey { run_id: Uuid::new_v4(), execution: 0, firing: 0, attempt: 0 },
        job: Job { kind: "process".into(), node: "test".into(), config: json!({"command":"true", "secrets":["TOKEN"]}), inputs: Vec::new(), generation: 0, scope: 0, workspace: None, stage_id: None },
        claim_no: 1,
    };
    let result = Process::new(Some(launcher.clone())).run_with_environment(input, Signals::default(), &BTreeMap::new()).await;
    assert_eq!(result.status, Status::Failure);
    assert_eq!(result.message.as_deref(), Some("no secret named `TOKEN`"));
    assert!(!launcher.0.load(Ordering::SeqCst));
}
