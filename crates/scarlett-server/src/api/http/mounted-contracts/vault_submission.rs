use super::*;
use crate::vault::{SUBMIT_VAULT_REQUEST_PATH, crypto::{VaultConfig, SIGNING_VARIABLE, ENCRYPTION_VARIABLE}};

const CHILD: &str = "SCARLETT_VAULT_SUBMISSION_TEST_CHILD";
const OTHER: &str = "a7100000-0000-4000-8000-000000000082";
const HOST: &str = "api.vault.example.test";

#[tokio::test]
async fn signed_ticket_is_scoped_and_consumed_by_the_postgres_vault() -> TestResult {
    if std::env::var_os(CHILD).is_some() {
        return check_submission().await;
    }
    let (_, module) = module_path!().split_once("::").ok_or("missing test module")?;
    let test_name = format!("{module}::signed_ticket_is_scoped_and_consumed_by_the_postgres_vault");
    let output = timeout(
        Duration::from_secs(60),
        tokio::process::Command::new(std::env::current_exe()?)
            .args(["--exact", &test_name])
            .env_clear()
            .env("PATH", std::env::var_os("PATH").ok_or("missing PostgreSQL tool path")?)
            .env(CHILD, "1")
            .env(SIGNING_VARIABLE, uuid::Uuid::new_v4().simple().to_string())
            .env(ENCRYPTION_VARIABLE, uuid::Uuid::new_v4().simple().to_string())
            .kill_on_drop(true)
            .output(),
    ).await??;
    assert!(output.status.success() && String::from_utf8_lossy(&output.stdout).contains("1 passed"),
        "{}", String::from_utf8_lossy(&output.stdout));
    Ok(())
}

async fn check_submission() -> TestResult {
    let fx = fixture().await?;
    let keys = VaultConfig::from_launch_environment().ok_or("fixture vault configuration")?.keys;
    let app = router_without_local_store(&fx);
    let owner = mcp_authenticated(&fx, app.clone(), V1_PROJECT).await?;
    let foreign = mcp_authenticated(&fx, app, OTHER).await?;
    let secret = uuid::Uuid::new_v4().simple().to_string();
    let first = signed_submission(&keys, "initial-grant", &secret)?;
    let (status, body) = submit(&foreign, OTHER, first.clone()).await?;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(body["error"], "Credential request not found");
    let count: i64 = sqlx::query_scalar("SELECT count(*) FROM scarlett_vault_grants")
        .fetch_one(&fx.pool).await?;
    assert_eq!(count, 0);

    let (status, body) = submit(&owner, V1_PROJECT, first.clone()).await?;
    assert_eq!(status, StatusCode::OK);
    assert!(body == json!({"grantId":"initial-grant","hosts":[HOST]}), "unexpected grant response shape");
    check_stored_grant(&fx, &keys, &secret).await?;
    assert_eq!(submit(&owner, V1_PROJECT, first.clone()).await?.0, StatusCode::CONFLICT);
    let replacement = signed_submission(&keys, "replacement-grant", &secret)?;
    assert_eq!(submit(&owner, V1_PROJECT, replacement).await?.0, StatusCode::OK);
    assert_eq!(submit(&owner, V1_PROJECT, first).await?.0, StatusCode::CONFLICT);
    let active: Vec<String> = sqlx::query_scalar(r#"SELECT id FROM scarlett_vault_grants WHERE "revokedAt" IS NULL"#)
        .fetch_all(&fx.pool).await?;
    assert_eq!(active, ["replacement-grant"]);
    Ok(())
}

fn signed_submission(keys: &crate::vault::crypto::VaultKeys, id: &str, secret: &str) -> TestResult<Value> {
    let expires = jiff::Timestamp::now() + jiff::SignedDuration::from_secs(300);
    let ticket = keys.sign_ticket(&json!({
        "id":id,"orgId":"local","projectId":V1_PROJECT,"userId":"local",
        "label":"App credential","hosts":[HOST,"cdn.vault.example.test"],
        "fields":[{"name":"token"}],"expiresAt":expires.to_string()
    }))?;
    Ok(json!({"ticket":ticket,"hosts":[HOST],"values":{"token":secret}}))
}

async fn submit(router: &Router, project: &str, body: Value) -> TestResult<(StatusCode, Value)> {
    let (status, _, body) = raw_project(router, Method::POST, SUBMIT_VAULT_REQUEST_PATH, Some(project), Some(body)).await?;
    Ok((status, serde_json::from_slice(&body)?))
}

async fn check_stored_grant(fx: &Fixture, keys: &crate::vault::crypto::VaultKeys, secret: &str) -> TestResult {
    let (org, project, owner, hosts, credential, sealed): (String, String, String, Value, Value, String) =
        sqlx::query_as(r#"SELECT "orgId", "projectId", "ownerId", hosts, credential, "secretCiphertext"
                          FROM scarlett_vault_grants WHERE id = 'initial-grant'"#)
            .fetch_one(&fx.pool).await?;
    assert_eq!((org.as_str(), project.as_str(), owner.as_str()), ("local", V1_PROJECT, "local"));
    assert_eq!(hosts, json!([HOST]));
    assert!(credential == json!({"fields":["token"],"type":"fields"}), "unexpected credential metadata");
    assert!(!sealed.contains(secret), "credential stored in plaintext");
    let decrypted: Value = serde_json::from_str(&keys.unseal(&sealed, "initial-grant")?)?;
    assert!(decrypted == json!({"token":secret}), "stored credential values differ");
    Ok(())
}
