use serde_json::{Value, json};
use sha2::{Digest as _, Sha256};
use uuid::Uuid;

use crate::e2e_support::{Call, Caller, Stack};

fn title(status: u16) -> &'static str {
    match status {
        400 => "Bad Request",
        401 => "Unauthorized",
        404 => "Not Found",
        405 => "Method Not Allowed",
        other => panic!("unexpected status {other}"),
    }
}

fn expect_error(
    failures: &mut Vec<String>,
    call: &Call,
    status: u16,
    detail: &str,
    code: Option<&str>,
) {
    let label = format!("{} {}", status, detail);
    if call.status != status {
        failures.push(format!("{label}: got {} {}", call.status, call.text));
        return;
    }
    let header_id = call
        .headers
        .get("x-request-id")
        .and_then(|value| value.to_str().ok())
        .unwrap_or_default();
    let errors = call.json["errors"].as_array().cloned().unwrap_or_default();
    let entry = errors.first().cloned().unwrap_or(Value::Null);
    let object = call.json.as_object().cloned().unwrap_or_default();
    let entry_object = entry.as_object().cloned().unwrap_or_default();
    let expected_keys = if code.is_some() { 5 } else { 4 };
    if errors.len() != 1
        || object.len() != 2
        || entry_object.len() != expected_keys
        || entry["status"] != json!(status.to_string())
        || entry["title"] != json!(title(status))
        || entry["detail"] != json!(detail)
        || entry["code"] != code.map(|code| json!(code)).unwrap_or(Value::Null)
        || entry_object.contains_key("code") != code.is_some()
        || header_id.is_empty()
        || call.json["request_id"] != json!(header_id)
        || entry["request_id"] != json!(header_id)
    {
        failures.push(format!("{label}: unexpected body {} {}", call.status, call.text));
    }
}

fn local_user() -> Value {
    json!({"login": "local"})
}

fn local_me(demo_mode: bool) -> Value {
    json!({
        "user": {
            "login": "local",
            "name": "Local user",
            "email": "",
            "idpIssuer": "scarlett:local",
            "idpSubject": "local",
            "avatarUrl": "",
            "userUrl": ""
        },
        "provider": "local",
        "demoMode": demo_mode
    })
}

async fn member(stack: &Stack, name: &str) -> anyhow::Result<Caller> {
    let project = stack.project(name).await?;
    Ok(Caller::token(&stack.token(&[project]).await?, project))
}

async fn insert_session(
    stack: &Stack,
    subject: &str,
    provider: &str,
    agent: &str,
    age: &str,
) -> anyhow::Result<Uuid> {
    let id = Uuid::new_v4();
    let hash = Sha256::digest(format!("e2e-access-{id}").as_bytes());
    sqlx::query(
        "INSERT INTO scarlett_auth_sessions \
         (id, token_hash, issuer, subject, login, provider, user_agent, created_at, last_seen_at, expires_at) \
         VALUES ($1, $2, 'scarlett:local', $3, 'local', $4, $5, now(), now() + $6::interval, now() + interval '1 day')",
    )
    .bind(id)
    .bind(hash.as_slice())
    .bind(subject)
    .bind(provider)
    .bind(agent)
    .bind(age)
    .execute(stack.pool())
    .await?;
    Ok(id)
}

fn cli_entry(entry: &Value, id: Uuid, provider: &str, agent: &str) -> bool {
    entry["id"] == json!(format!("cli:{id}"))
        && entry["kind"] == json!("cli")
        && entry["current"] == json!(false)
        && entry["provider"] == json!(provider)
        && entry["login"] == json!("local")
        && entry["label"] == json!("Scarlett CLI")
        && entry["userAgent"] == json!(agent)
        && entry["revocable"] == json!(true)
        && entry["createdAt"].as_str().is_some()
        && entry["lastSeenAt"].as_str().is_some()
        && entry["expiresAt"].as_str().is_some()
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires SCARLETT_TEST_DISPOSABLE_DB=yes and disposable loopback SCARLETT_PG_TEST_URL"]
async fn public_discovery_health_openapi_config_and_diagnostics_match_the_handlers()
-> anyhow::Result<()> {
    let stack = Stack::start().await?;
    let token = member(&stack, "access-public").await?;
    let mut failures = Vec::new();

    for caller in [&Caller::Anonymous, &token] {
        let health = stack.get(caller, "/api/v1/health").await?;
        if health.status != 200 || health.json != json!({"status": "ok"}) {
            failures.push(format!("health: {} {}", health.status, health.text));
        }
        let config = stack.get(caller, "/api/v1/auth/config").await?;
        if config.status != 200 || config.json != json!({"methods": []}) {
            failures.push(format!("auth config: {} {}", config.status, config.text));
        }
    }

    let spec = stack.get(&Caller::Anonymous, "/api/v1/openapi.json").await?;
    let operations = [
        ("/api/v1/health", "get", "getApiHealth"),
        ("/api/v1/health/diagnostics", "post", "runDiagnostics"),
        ("/api/v1/openapi.json", "get", "getOpenApiSpec"),
        ("/api/v1/user", "get", "getUser"),
        ("/api/v1/auth/config", "get", "getAuthConfig"),
        ("/api/v1/auth/me", "get", "getAuthMe"),
        ("/api/v1/auth/sessions", "get", "listAuthSessions"),
        ("/api/v1/auth/sessions/{id}", "delete", "deleteAuthSession"),
    ];
    if spec.status != 200 {
        failures.push(format!("openapi: {} {}", spec.status, spec.text));
    }
    for (path, method, operation) in operations {
        if spec.json["paths"][path][method]["operationId"] != json!(operation) {
            failures.push(format!("openapi {method} {path}: {}", spec.text));
        }
    }
    for path in ["/api/v1/health", "/api/v1/openapi.json", "/api/v1/auth/config"] {
        if spec.json["paths"][path]["get"]["security"] != json!([]) {
            failures.push(format!("openapi {path} is not public: {}", spec.text));
        }
    }
    for (path, method) in [
        ("/api/v1/user", "get"),
        ("/api/v1/auth/me", "get"),
        ("/api/v1/auth/sessions", "get"),
        ("/api/v1/auth/sessions/{id}", "delete"),
    ] {
        if spec.json["paths"][path][method]["security"] == json!([]) {
            failures.push(format!("openapi {method} {path} is public: {}", spec.text));
        }
    }

    let wrong_method = stack.get(&Caller::local(), "/api/v1/health/diagnostics").await?;
    let allow = wrong_method
        .headers
        .get("allow")
        .and_then(|value| value.to_str().ok())
        .unwrap_or_default();
    if wrong_method.status != 405 || !allow.eq_ignore_ascii_case("post") {
        failures.push(format!(
            "GET diagnostics: {} allow={allow} {}",
            wrong_method.status, wrong_method.text
        ));
    }
    let report = stack
        .post(&Caller::local(), "/api/v1/health/diagnostics", &json!({}))
        .await?;
    let expected = json!({
        "version": "1",
        "sections": [{
            "title": "Server",
            "checks": [{
                "name": "storage",
                "status": "pass",
                "summary": "Storage is available",
                "remediation": null
            }]
        }]
    });
    if report.status != 200 || report.json != expected {
        failures.push(format!("diagnostics: {} {}", report.status, report.text));
    }
    let anonymous = stack
        .post(&Caller::Anonymous, "/api/v1/health/diagnostics", &json!({}))
        .await?;
    expect_error(&mut failures, &anonymous, 401, "Authentication required.", None);
    let invalid = stack
        .post(&token, "/api/v1/health/diagnostics", &json!({}))
        .await?;
    expect_error(
        &mut failures,
        &invalid,
        401,
        "Authentication required.",
        Some("access_token_invalid"),
    );

    anyhow::ensure!(failures.is_empty(), "{}", failures.join("\n"));
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires SCARLETT_TEST_DISPOSABLE_DB=yes and disposable loopback SCARLETT_PG_TEST_URL"]
async fn user_and_auth_me_report_the_local_identity_and_refuse_other_callers()
-> anyhow::Result<()> {
    let stack = Stack::start().await?;
    let token = member(&stack, "access-identity").await?;
    let local = Caller::local();
    let mut failures = Vec::new();

    let user = stack.get(&local, "/api/v1/user").await?;
    if user.status != 200 || user.json != local_user() {
        failures.push(format!("user: {} {}", user.status, user.text));
    }
    let me = stack.get(&local, "/api/v1/auth/me").await?;
    if me.status != 200 || me.json != local_me(false) {
        failures.push(format!("auth me: {} {}", me.status, me.text));
    }
    let demo = stack
        .send(
            &local,
            "GET",
            "/api/v1/auth/me",
            None,
            "application/json",
            &[("cookie", "run-api-demo=1")],
        )
        .await?;
    if demo.status != 200 || demo.json != local_me(true) {
        failures.push(format!("auth me demo: {} {}", demo.status, demo.text));
    }

    for caller in [Caller::Anonymous, Caller::bare()] {
        for path in ["/api/v1/user", "/api/v1/auth/me", "/api/v1/auth/sessions"] {
            let call = stack.get(&caller, path).await?;
            expect_error(&mut failures, &call, 401, "Authentication required.", None);
        }
        let delete = stack
            .delete(&caller, "/api/v1/auth/sessions/browser:current")
            .await?;
        expect_error(&mut failures, &delete, 401, "Authentication required.", None);
    }
    for path in ["/api/v1/user", "/api/v1/auth/me", "/api/v1/auth/sessions"] {
        let call = stack.get(&token, path).await?;
        expect_error(
            &mut failures,
            &call,
            401,
            "Authentication required.",
            Some("access_token_invalid"),
        );
    }

    anyhow::ensure!(failures.is_empty(), "{}", failures.join("\n"));
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires SCARLETT_TEST_DISPOSABLE_DB=yes and disposable loopback SCARLETT_PG_TEST_URL"]
async fn cli_sessions_are_listed_per_identity_and_revocable_without_losing_auth()
-> anyhow::Result<()> {
    let stack = Stack::start().await?;
    let local = Caller::local();
    let mut failures = Vec::new();

    let empty = stack.get(&local, "/api/v1/auth/sessions").await?;
    if empty.status != 200 || empty.json != json!({"sessions": []}) {
        failures.push(format!("empty sessions: {} {}", empty.status, empty.text));
    }

    let recent = insert_session(&stack, "local", "local", "run-api-cli/two", "0 minutes").await?;
    let older = insert_session(&stack, "local", "github", "run-api-cli/one", "-1 minute").await?;
    let foreign = insert_session(&stack, "other", "local", "run-api-cli/foreign", "0 minutes").await?;

    let listed = stack.get(&local, "/api/v1/auth/sessions").await?;
    let rows = listed.json["sessions"].as_array().cloned().unwrap_or_default();
    if listed.status != 200
        || rows.len() != 2
        || !cli_entry(&rows[0], recent, "local", "run-api-cli/two")
        || !cli_entry(&rows[1], older, "github", "run-api-cli/one")
    {
        failures.push(format!("listed sessions: {} {}", listed.status, listed.text));
    }

    let browser = stack
        .delete(&local, "/api/v1/auth/sessions/browser:current")
        .await?;
    expect_error(
        &mut failures,
        &browser,
        400,
        "Browser sessions cannot be revoked by this API version.",
        None,
    );
    let unknown = stack.delete(&local, "/api/v1/auth/sessions/other").await?;
    expect_error(&mut failures, &unknown, 404, "Auth session not found.", None);
    let malformed = stack
        .delete(&local, "/api/v1/auth/sessions/cli:not-a-uuid")
        .await?;
    expect_error(
        &mut failures,
        &malformed,
        400,
        "Malformed CLI auth session id.",
        None,
    );
    let missing = stack
        .delete(&local, &format!("/api/v1/auth/sessions/cli:{}", Uuid::new_v4()))
        .await?;
    expect_error(&mut failures, &missing, 404, "Auth session not found.", None);

    let foreign_delete = stack
        .delete(&local, &format!("/api/v1/auth/sessions/cli:{foreign}"))
        .await?;
    expect_error(&mut failures, &foreign_delete, 404, "Auth session not found.", None);
    let foreign_intact: bool = sqlx::query_scalar(
        "SELECT revoked_at IS NULL FROM scarlett_auth_sessions WHERE id = $1",
    )
    .bind(foreign)
    .fetch_one(stack.pool())
    .await?;
    if !foreign_intact {
        failures.push("a foreign identity's session was revoked".to_owned());
    }

    let revoked = stack
        .delete(&local, &format!("/api/v1/auth/sessions/cli:{recent}"))
        .await?;
    if revoked.status != 204 || !revoked.bytes.is_empty() {
        failures.push(format!("revoke: {} {}", revoked.status, revoked.text));
    }
    let remaining = stack.get(&local, "/api/v1/auth/sessions").await?;
    let rows = remaining.json["sessions"].as_array().cloned().unwrap_or_default();
    if remaining.status != 200
        || rows.len() != 1
        || !cli_entry(&rows[0], older, "github", "run-api-cli/one")
    {
        failures.push(format!("remaining sessions: {} {}", remaining.status, remaining.text));
    }
    let repeated = stack
        .delete(&local, &format!("/api/v1/auth/sessions/cli:{recent}"))
        .await?;
    expect_error(&mut failures, &repeated, 404, "Auth session not found.", None);

    let last = stack
        .delete(&local, &format!("/api/v1/auth/sessions/cli:{older}"))
        .await?;
    if last.status != 204 || !last.bytes.is_empty() {
        failures.push(format!("revoke second: {} {}", last.status, last.text));
    }
    let drained = stack.get(&local, "/api/v1/auth/sessions").await?;
    if drained.status != 200 || drained.json != json!({"sessions": []}) {
        failures.push(format!("drained sessions: {} {}", drained.status, drained.text));
    }

    let user = stack.get(&local, "/api/v1/user").await?;
    if user.status != 200 || user.json != local_user() {
        failures.push(format!("user after revokes: {} {}", user.status, user.text));
    }
    let me = stack.get(&local, "/api/v1/auth/me").await?;
    if me.status != 200 || me.json != local_me(false) {
        failures.push(format!("auth me after revokes: {} {}", me.status, me.text));
    }

    anyhow::ensure!(failures.is_empty(), "{}", failures.join("\n"));
    Ok(())
}
