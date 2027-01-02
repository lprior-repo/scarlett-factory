use std::sync::Mutex;

use axum::{
    body::Body,
    http::{Request, StatusCode, header},
};
use http_body_util::BodyExt;
use jiff::{SignedDuration, Timestamp};
use serde_json::{Value, json};
use tower::ServiceExt;
use uuid::Uuid;

use super::*;
use crate::units::contract::{ApiPrincipal, PrincipalKind, ProjectScope};

struct FakeVault {
    request: Mutex<Option<VaultCredentialRequest>>,
    grants: Mutex<Vec<NewVaultGrant>>,
    fail_create: Mutex<Option<VaultPortError>>,
    opens: Mutex<usize>,
}

impl FakeVault {
    fn new(request: VaultCredentialRequest) -> Self {
        Self {
            request: Mutex::new(Some(request)),
            grants: Mutex::new(Vec::new()),
            fail_create: Mutex::new(None),
            opens: Mutex::new(0),
        }
    }

    fn open_count(&self) -> usize {
        *self.opens.lock().expect("opens lock")
    }
}

impl VaultPort for FakeVault {
    async fn open(&self, ticket: &str) -> Result<Option<VaultCredentialRequest>, VaultPortError> {
        *self.opens.lock().expect("opens lock") += 1;
        let request = self.request.lock().expect("request lock");
        Ok(request
            .as_ref()
            .filter(|request| request.id == ticket)
            .cloned())
    }

    async fn create_grant(&self, grant: NewVaultGrant) -> Result<VaultGrant, VaultPortError> {
        if let Some(error) = self.fail_create.lock().expect("fail lock").clone() {
            return Err(error);
        }
        let mut grants = self.grants.lock().expect("grants lock");
        if grants.iter().any(|existing| existing.id == grant.id) {
            return Err(VaultPortError::Rejected);
        }
        let created = VaultGrant {
            id: grant.id.clone(),
            hosts: grant.hosts.clone(),
        };
        grants.push(grant);
        Ok(created)
    }

    async fn answer(&self, _request: &VaultCredentialRequest) -> Result<bool, VaultPortError> {
        Ok(!self.grants.lock().expect("grants lock").is_empty())
    }
}

fn project_id() -> Uuid {
    Uuid::from_u128(0x1000)
}

fn other_project_id() -> Uuid {
    Uuid::from_u128(0x2000)
}

fn principal() -> ApiPrincipal {
    ApiPrincipal::new(
        "o",
        "u",
        vec![project_id()],
        Some(project_id()),
        PrincipalKind::Session {
            credential_id: Uuid::from_u128(0x3000),
        },
    )
}

fn foreign_principal() -> ApiPrincipal {
    ApiPrincipal::new(
        "o",
        "mallory",
        vec![project_id()],
        Some(project_id()),
        PrincipalKind::Session {
            credential_id: Uuid::from_u128(0x3000),
        },
    )
}

fn scope(project: Uuid) -> ProjectScope {
    ProjectScope::new("o", project)
}

fn request() -> VaultCredentialRequest {
    VaultCredentialRequest {
        id: "ticket-1".to_owned(),
        org_id: "o".to_owned(),
        project_id: Some(project_id().to_string()),
        environment_id: None,
        user_id: "u".to_owned(),
        agent_id: None,
        label: "Acme".to_owned(),
        hosts: vec!["api.acme.test".to_owned(), "cdn.acme.test".to_owned()],
        fields: vec!["username".to_owned(), "password".to_owned()],
        expires_at: Some(Timestamp::now() + SignedDuration::from_secs(600)),
        header: None,
        format: None,
    }
}

fn secret() -> String {
    ["hunt", "er2"].concat()
}

fn values() -> Value {
    json!({"username": "octo", "password": secret()})
}

fn body(extra: Value) -> String {
    let mut body = json!({"ticket": "ticket-1", "values": values()});
    body.as_object_mut()
        .expect("body object")
        .extend(extra.as_object().cloned().unwrap_or_default());
    body.to_string()
}

async fn call(
    vault: Option<Arc<FakeVault>>,
    caller: Option<(ApiPrincipal, ProjectScope)>,
    payload: String,
) -> (StatusCode, Value) {
    let mut request = Request::post(SUBMIT_VAULT_REQUEST_PATH)
        .header("content-type", "application/json")
        .body(Body::from(payload))
        .expect("request");
    if let Some((principal, scope)) = caller {
        request.extensions_mut().insert(scope);
        request.extensions_mut().insert(principal);
    }
    respond(router(vault), request).await
}

async fn respond(router: axum::Router, request: Request<Body>) -> (StatusCode, Value) {
    let response = router.oneshot(request).await.expect("response");
    let status = response.status();
    let bytes = response
        .into_body()
        .collect()
        .await
        .expect("body")
        .to_bytes();
    let json = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    (status, json)
}

#[tokio::test]
async fn stores_submission_without_returning_values_and_is_single_use() {
    let vault = Arc::new(FakeVault::new(request()));
    let (status, json) = call(
        Some(vault.clone()),
        Some((principal(), scope(project_id()))),
        body(Value::Null),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        json,
        json!({"grantId": "ticket-1", "hosts": ["api.acme.test", "cdn.acme.test"]})
    );
    assert!(!json.to_string().contains(&secret()));
    let grants = vault.grants.lock().expect("grants lock");
    assert_eq!(grants.len(), 1);
    assert_eq!(
        grants[0].values.get("password"),
        Some(secret().as_str())
    );
    drop(grants);
    let (status, json) = call(
        Some(vault),
        Some((principal(), scope(project_id()))),
        body(Value::Null),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(
        json,
        json!({"error": "Credential request was already answered"})
    );
}

#[tokio::test]
async fn requires_server_authenticated_user() {
    let vault = Arc::new(FakeVault::new(request()));
    let (status, json) = call(Some(vault.clone()), None, body(Value::Null)).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert_eq!(
        json,
        json!({"error": "Sign in to answer a credential request"})
    );
    assert!(vault.grants.lock().expect("grants lock").is_empty());
}

#[tokio::test]
async fn rejects_scope_not_granted_to_principal() {
    let vault = Arc::new(FakeVault::new(request()));
    let (status, _) = call(
        Some(vault.clone()),
        Some((principal(), scope(other_project_id()))),
        body(Value::Null),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(vault.open_count(), 0);
}

#[tokio::test]
async fn foreign_user_and_forged_ticket_are_not_found() {
    let vault = Arc::new(FakeVault::new(request()));
    let (status, _) = call(
        Some(vault.clone()),
        Some((foreign_principal(), scope(project_id()))),
        body(Value::Null),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (status, _) = call(
        Some(vault.clone()),
        Some((principal(), scope(other_project_id()))),
        body(Value::Null),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let forged = json!({"ticket": "a.b.c", "values": values()}).to_string();
    let (status, json) = call(
        Some(vault.clone()),
        Some((principal(), scope(project_id()))),
        forged,
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(json, json!({"error": "Credential request not found"}));
    assert!(vault.grants.lock().expect("grants lock").is_empty());
}

#[tokio::test]
async fn missing_scope_is_unauthorized() {
    let vault = Arc::new(FakeVault::new(request()));
    let mut request = Request::post(SUBMIT_VAULT_REQUEST_PATH)
        .header("content-type", "application/json")
        .body(Body::from(body(Value::Null)))
        .expect("request");
    request.extensions_mut().insert(principal());
    let (status, json) = respond(router(Some(vault.clone())), request).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert_eq!(
        json,
        json!({"error": "Sign in to answer a credential request"})
    );
    assert!(vault.grants.lock().expect("grants lock").is_empty());
}

#[tokio::test]
async fn matching_header_does_not_override_request_project_ownership() {
    let mut stored_request = request();
    stored_request.project_id = Some(other_project_id().to_string());
    let vault = Arc::new(FakeVault::new(stored_request));
    let (status, json) = call(
        Some(vault.clone()),
        Some((principal(), scope(project_id()))),
        body(Value::Null),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(json, json!({"error": "Credential request not found"}));
    assert_eq!(vault.open_count(), 1);
    assert!(vault.grants.lock().expect("grants lock").is_empty());
}

#[tokio::test]
async fn worker_principals_are_forbidden() {
    let vault = Arc::new(FakeVault::new(request()));
    let worker = ApiPrincipal::new(
        "o",
        "u",
        vec![project_id()],
        Some(project_id()),
        PrincipalKind::Worker {
            credential_id: Uuid::from_u128(0x3000),
            run_id: Uuid::from_u128(0x4000),
        },
    );
    let mut request = Request::post(SUBMIT_VAULT_REQUEST_PATH)
        .header("content-type", "application/json")
        .body(Body::from(body(Value::Null)))
        .expect("request");
    request.extensions_mut().insert(scope(project_id()));
    request.extensions_mut().insert(worker);
    let (status, json) = respond(router(Some(vault.clone())), request).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(json, json!({"error": "Access denied."}));
    assert!(vault.grants.lock().expect("grants lock").is_empty());
}

#[tokio::test]
async fn an_answered_request_conflicts_instead_of_overwriting_its_grant() {
    let vault = Arc::new(FakeVault::new(request()));
    let payload = body(json!({"hosts": ["api.acme.test"]}));
    let (status, _) = call(
        Some(vault.clone()),
        Some((principal(), scope(project_id()))),
        payload.clone(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let (status, json) = call(
        Some(vault.clone()),
        Some((principal(), scope(project_id()))),
        payload,
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(
        json,
        json!({"error": "Credential request was already answered"})
    );
    assert_eq!(vault.grants.lock().expect("grants lock").len(), 1);
}

#[tokio::test]
async fn missing_vault_is_not_found() {
    let (status, json) = call(
        None,
        Some((principal(), scope(project_id()))),
        body(Value::Null),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(json, json!({"error": "Credential request not found"}));
}

#[tokio::test]
async fn expired_request_is_gone() {
    let mut expired = request();
    expired.expires_at = Some(Timestamp::now() - SignedDuration::from_secs(1));
    let vault = Arc::new(FakeVault::new(expired));
    let (status, json) = call(
        Some(vault),
        Some((principal(), scope(project_id()))),
        body(Value::Null),
    )
    .await;
    assert_eq!(status, StatusCode::GONE);
    assert_eq!(json, json!({"error": "Credential request has expired"}));
}

#[tokio::test]
async fn refuses_extra_hosts_and_fields_without_echoing_secrets() {
    let vault = Arc::new(FakeVault::new(request()));
    let (status, json) = call(
        Some(vault.clone()),
        Some((principal(), scope(project_id()))),
        body(json!({"hosts": ["evil.test"]})),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(
        json,
        json!({"error": "Hosts were not requested: evil.test"})
    );
    let extra = json!({
        "username": "octo",
        "password": secret(),
        "extra-field": secret(),
    });
    let payload = json!({"ticket": "ticket-1", "values": extra}).to_string();
    let (status, json) = call(
        Some(vault.clone()),
        Some((principal(), scope(project_id()))),
        payload,
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(!json.to_string().contains(&secret()));
    assert!(vault.grants.lock().expect("grants lock").is_empty());
}

#[tokio::test]
async fn allows_narrowing_hosts() {
    let vault = Arc::new(FakeVault::new(request()));
    let (status, json) = call(
        Some(vault),
        Some((principal(), scope(project_id()))),
        body(json!({"hosts": ["cdn.acme.test"]})),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        json,
        json!({"grantId": "ticket-1", "hosts": ["cdn.acme.test"]})
    );
}

#[tokio::test]
async fn wildcard_ticket_only_accepts_the_exact_requested_host() {
    let mut wildcard = request();
    wildcard.hosts = vec!["*.acme.test".to_owned()];
    let vault = Arc::new(FakeVault::new(wildcard));
    let (status, json) = call(
        Some(vault.clone()),
        Some((principal(), scope(project_id()))),
        body(json!({"hosts": ["api.acme.test"]})),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(
        json,
        json!({"error": "Hosts were not requested: api.acme.test"})
    );
    assert!(vault.grants.lock().expect("grants lock").is_empty());
    let (status, json) = call(
        Some(vault.clone()),
        Some((principal(), scope(project_id()))),
        body(json!({"hosts": ["*.acme.test"]})),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        json,
        json!({"grantId": "ticket-1", "hosts": ["*.acme.test"]})
    );
    assert_eq!(
        vault.grants.lock().expect("grants lock")[0].hosts,
        ["*.acme.test".to_owned()]
    );
}

#[tokio::test]
async fn rejects_hosts_not_listed_on_the_request() {
    let mut wildcard = request();
    wildcard.hosts = vec!["*.acme.test".to_owned()];
    let vault = Arc::new(FakeVault::new(wildcard));
    for host in ["acme.test", "api.other.test"] {
        let (status, json) = call(
            Some(vault.clone()),
            Some((principal(), scope(project_id()))),
            body(json!({"hosts": [host]})),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert_eq!(
            json,
            json!({"error": format!("Hosts were not requested: {host}")})
        );
    }
    assert!(vault.grants.lock().expect("grants lock").is_empty());
}

#[tokio::test]
async fn rejects_tickets_bound_to_environment_or_agent() {
    for bound in [
        VaultCredentialRequest {
            environment_id: Some("e".to_owned()),
            ..request()
        },
        VaultCredentialRequest {
            agent_id: Some("a".to_owned()),
            ..request()
        },
    ] {
        let vault = Arc::new(FakeVault::new(bound));
        let (status, json) = call(
            Some(vault.clone()),
            Some((principal(), scope(project_id()))),
            body(Value::Null),
        )
        .await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        assert_eq!(json, json!({"error": "Credential request not found"}));
        assert!(vault.grants.lock().expect("grants lock").is_empty());
    }
}

#[tokio::test]
async fn validates_body_shape() {
    let vault = Arc::new(FakeVault::new(request()));
    let cases = [
        (json!({"values": values()}), "ticket"),
        (json!({"ticket": "", "values": values()}), "ticket"),
        (json!({"ticket": "ticket-1"}), "values"),
        (json!({"ticket": "ticket-1", "values": []}), "values"),
        (
            json!({"ticket": "ticket-1", "values": values(), "hosts": []}),
            "hosts",
        ),
        (
            json!({"ticket": "ticket-1", "values": {"username": 4, "password": secret()}}),
            "values.username",
        ),
    ];
    for (payload, field) in cases {
        let (status, json) = call(
            Some(vault.clone()),
            Some((principal(), scope(project_id()))),
            payload.to_string(),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert_eq!(json["error"], "Invalid request body");
        let issues = json["issues"].as_array().expect("issues");
        assert!(issues.iter().any(|issue| issue["field"] == field));
    }
}

#[tokio::test]
async fn rejects_malformed_json_and_oversize_body() {
    let vault = Arc::new(FakeVault::new(request()));
    let (status, json) = call(
        Some(vault.clone()),
        Some((principal(), scope(project_id()))),
        "{".to_owned(),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(json["issues"][0]["field"], "body");
    let oversized = format!(
        "{{\"ticket\":\"ticket-1\",\"values\":{{\"username\":\"{}\",\"password\":\"**redacted**\"}}}}",
        "a".repeat(SUBMIT_VAULT_REQUEST_BODY_LIMIT)
    );
    let (status, _) = call(
        Some(vault),
        Some((principal(), scope(project_id()))),
        oversized,
    )
    .await;
    assert_eq!(status, StatusCode::PAYLOAD_TOO_LARGE);
}

#[tokio::test]
async fn store_failure_is_generic_and_does_not_echo_values() {
    for (error, expected) in [
        (
            VaultPortError::Unavailable,
            "Could not store the credential",
        ),
        (
            VaultPortError::Invalid("store internals".to_owned()),
            "Could not store the credential",
        ),
        (
            VaultPortError::Invalid("A Vault grant is invalid".to_owned()),
            "A Vault grant is invalid",
        ),
        (
            VaultPortError::TypeError("invalid grant shape".to_owned()),
            "invalid grant shape",
        ),
    ] {
        let vault = Arc::new(FakeVault::new(request()));
        *vault.fail_create.lock().expect("fail lock") = Some(error);
        let (status, json) = call(
            Some(vault),
            Some((principal(), scope(project_id()))),
            body(Value::Null),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert_eq!(json, json!({"error": expected}));
    }
}

#[test]
fn validation_uses_utf16_code_units() {
    let accepted = json!({
        "ticket": "é".repeat(32_768),
        "values": {"username": "💣".repeat(8_192)}
    });
    assert!(validate_value(&accepted).is_ok());

    let long_ticket = json!({
        "ticket": "é".repeat(32_769),
        "values": {"username": "octo"}
    });
    let issues = match validate_value(&long_ticket) {
        Ok(_) => panic!("long ticket accepted"),
        Err(issues) => issues,
    };
    assert_eq!(issues[0]["field"], "ticket");

    let long_value = json!({
        "ticket": "ticket-1",
        "values": {"username": "💣".repeat(8_193)}
    });
    let issues = match validate_value(&long_value) {
        Ok(_) => panic!("long value accepted"),
        Err(issues) => issues,
    };
    assert_eq!(issues[0]["field"], "values.username");
}

#[tokio::test]
async fn responses_reflect_only_cors_headers() {
    let vault = Arc::new(FakeVault::new(request()));
    let mut submit = Request::post(SUBMIT_VAULT_REQUEST_PATH)
        .header(header::ORIGIN, "http://127.0.0.1:4111")
        .header(header::AUTHORIZATION, "Bearer private")
        .header(header::COOKIE, "session=private")
        .header(header::CONTENT_LENGTH, "999")
        .header("content-type", "application/json")
        .body(Body::from(body(Value::Null)))
        .expect("request");
    submit.extensions_mut().insert(scope(project_id()));
    submit.extensions_mut().insert(principal());
    let response = router(Some(vault)).oneshot(submit).await.expect("response");
    assert_eq!(response.status(), StatusCode::OK);
    let headers = response.headers();
    assert_eq!(
        headers[header::ACCESS_CONTROL_ALLOW_ORIGIN],
        "http://127.0.0.1:4111"
    );
    assert!(!headers.contains_key(header::AUTHORIZATION));
    assert!(!headers.contains_key(header::COOKIE));
    assert!(!headers.contains_key(ProjectScope::HEADER));
}
