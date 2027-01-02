use std::sync::Mutex;

use axum::{
    body::Body,
    http::{HeaderValue, Request, StatusCode, header},
};
use http_body_util::BodyExt;
use jiff::Timestamp;
use serde_json::{Value, json};
use tower::ServiceExt;

use super::*;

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

fn caller() -> VaultCaller {
    VaultCaller {
        org_id: "o".to_owned(),
        project_id: "p".to_owned(),
        environment_id: Some("e".to_owned()),
        user_id: "u".to_owned(),
        agent_id: Some("a".to_owned()),
    }
}

fn request() -> VaultCredentialRequest {
    VaultCredentialRequest {
        id: "ticket-1".to_owned(),
        org_id: "o".to_owned(),
        project_id: Some("p".to_owned()),
        environment_id: Some("e".to_owned()),
        user_id: "u".to_owned(),
        agent_id: Some("a".to_owned()),
        label: "Acme".to_owned(),
        hosts: vec!["api.acme.test".to_owned(), "cdn.acme.test".to_owned()],
        fields: vec!["username".to_owned(), "password".to_owned()],
        expires_at: Timestamp::now() + jiff::SignedDuration::from_secs(600),
        header: None,
        format: None,
    }
}

fn values() -> Value {
    json!({"username": "octo", "password": "hunter2"})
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
    caller: Option<VaultCaller>,
    payload: String,
) -> (StatusCode, Value) {
    let header = caller
        .as_ref()
        .and_then(|caller| HeaderValue::from_str(&caller.project_id).ok());
    call_with_header(vault, caller, header, payload).await
}

async fn call_with_header(
    vault: Option<Arc<FakeVault>>,
    caller: Option<VaultCaller>,
    header: Option<HeaderValue>,
    payload: String,
) -> (StatusCode, Value) {
    let mut request = Request::post(SUBMIT_VAULT_REQUEST_PATH)
        .header("content-type", "application/json")
        .body(Body::from(payload))
        .expect("request");
    if let Some(header) = header {
        request
            .headers_mut()
            .insert(SCARLETT_PROJECT_HEADER, header);
    }
    if let Some(caller) = caller {
        request.extensions_mut().insert(caller);
    }
    let response = router(vault).oneshot(request).await.expect("response");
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
    let (status, json) = call(Some(vault.clone()), Some(caller()), body(Value::Null)).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        json,
        json!({"grantId": "ticket-1", "hosts": ["api.acme.test", "cdn.acme.test"]})
    );
    assert!(!json.to_string().contains("hunter2"));
    let grants = vault.grants.lock().expect("grants lock");
    assert_eq!(grants.len(), 1);
    assert_eq!(
        grants[0].values.get("password").map(String::as_str),
        Some("hunter2")
    );
    drop(grants);
    let (status, json) = call(Some(vault), Some(caller()), body(Value::Null)).await;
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
async fn foreign_caller_and_forged_ticket_are_not_found() {
    let vault = Arc::new(FakeVault::new(request()));
    let mut foreign = caller();
    foreign.user_id = "mallory".to_owned();
    let (status, _) = call(Some(vault.clone()), Some(foreign), body(Value::Null)).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let mut other_project = caller();
    other_project.project_id = "other".to_owned();
    let (status, _) = call(Some(vault.clone()), Some(other_project), body(Value::Null)).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let forged = json!({"ticket": "a.b.c", "values": values()}).to_string();
    let (status, json) = call(Some(vault.clone()), Some(caller()), forged).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(json, json!({"error": "Credential request not found"}));
    assert!(vault.grants.lock().expect("grants lock").is_empty());
}
#[tokio::test]
async fn requires_project_header() {
    let vault = Arc::new(FakeVault::new(request()));
    let mut request = Request::post(SUBMIT_VAULT_REQUEST_PATH)
        .header("content-type", "application/json")
        .body(Body::from(body(Value::Null)))
        .expect("request");
    request.extensions_mut().insert(caller());
    let response = router(Some(vault.clone()))
        .oneshot(request)
        .await
        .expect("response");
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    let bytes = response
        .into_body()
        .collect()
        .await
        .expect("body")
        .to_bytes();
    let json: Value = serde_json::from_slice(&bytes).expect("JSON error");
    assert_eq!(
        json,
        json!({"error": "X-Scarlett-Project header is required"})
    );
    assert!(vault.grants.lock().expect("grants lock").is_empty());
}

#[tokio::test]
async fn rejects_foreign_project_header() {
    let vault = Arc::new(FakeVault::new(request()));
    let mut request = Request::post(SUBMIT_VAULT_REQUEST_PATH)
        .header("content-type", "application/json")
        .header(SCARLETT_PROJECT_HEADER, "other")
        .body(Body::from(body(Value::Null)))
        .expect("request");
    request.extensions_mut().insert(caller());
    let response = router(Some(vault.clone()))
        .oneshot(request)
        .await
        .expect("response");
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
    let bytes = response
        .into_body()
        .collect()
        .await
        .expect("body")
        .to_bytes();
    let json: Value = serde_json::from_slice(&bytes).expect("JSON error");
    assert_eq!(json, json!({"error": "Credential request not found"}));
    assert!(vault.grants.lock().expect("grants lock").is_empty());
    assert_eq!(vault.open_count(), 0);
}

#[tokio::test]
async fn project_header_is_checked_against_caller_before_opening_request() {
    let vault = Arc::new(FakeVault::new(request()));
    let mut other_caller = caller();
    other_caller.project_id = "other".to_owned();
    let (status, json) = call_with_header(
        Some(vault.clone()),
        Some(other_caller),
        Some(HeaderValue::from_static("p")),
        body(Value::Null),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(json, json!({"error": "Credential request not found"}));
    assert_eq!(vault.open_count(), 0);
    assert!(vault.grants.lock().expect("grants lock").is_empty());
}

#[tokio::test]
async fn matching_header_does_not_override_request_project_ownership() {
    let mut stored_request = request();
    stored_request.project_id = Some("request-project".to_owned());
    let vault = Arc::new(FakeVault::new(stored_request));
    let (status, json) = call_with_header(
        Some(vault.clone()),
        Some(caller()),
        Some(HeaderValue::from_static("p")),
        body(Value::Null),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(json, json!({"error": "Credential request not found"}));
    assert_eq!(vault.open_count(), 1);
    assert!(vault.grants.lock().expect("grants lock").is_empty());
}

#[tokio::test]
async fn rejects_empty_and_non_ascii_project_headers_before_opening_request() {
    let vault = Arc::new(FakeVault::new(request()));
    for header in [
        HeaderValue::from_static(""),
        HeaderValue::from_bytes("prøject".as_bytes()).expect("non-ASCII header"),
    ] {
        let (status, json) = call_with_header(
            Some(vault.clone()),
            Some(caller()),
            Some(header),
            body(Value::Null),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert_eq!(
            json,
            json!({"error": "X-Scarlett-Project header is required"})
        );
    }
    assert_eq!(vault.open_count(), 0);
    assert!(vault.grants.lock().expect("grants lock").is_empty());
}

#[tokio::test]
async fn project_header_precedes_missing_vault_and_malformed_body() {
    let (status, json) = call_with_header(None, Some(caller()), None, body(Value::Null)).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(
        json,
        json!({"error": "X-Scarlett-Project header is required"})
    );

    let vault = Arc::new(FakeVault::new(request()));
    let (status, json) =
        call_with_header(Some(vault.clone()), Some(caller()), None, "{".to_owned()).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(
        json,
        json!({"error": "X-Scarlett-Project header is required"})
    );
    assert_eq!(vault.open_count(), 0);
    assert!(vault.grants.lock().expect("grants lock").is_empty());
}

#[tokio::test]
async fn explicit_correct_project_header_allows_submission() {
    let vault = Arc::new(FakeVault::new(request()));
    let mut submit = Request::post(SUBMIT_VAULT_REQUEST_PATH)
        .header("content-type", "application/json")
        .header(SCARLETT_PROJECT_HEADER, "p")
        .body(Body::from(body(Value::Null)))
        .expect("request");
    submit.extensions_mut().insert(caller());
    let response = router(Some(vault.clone()))
        .oneshot(submit)
        .await
        .expect("response");
    assert_eq!(response.status(), StatusCode::OK);
    let bytes = response
        .into_body()
        .collect()
        .await
        .expect("body")
        .to_bytes();
    let json: Value = serde_json::from_slice(&bytes).expect("JSON response");
    assert_eq!(
        json,
        json!({"grantId": "ticket-1", "hosts": ["api.acme.test", "cdn.acme.test"]})
    );
    assert_eq!(vault.open_count(), 1);
    let grants = vault.grants.lock().expect("grants lock");
    assert_eq!(grants.len(), 1);
    assert_eq!(grants[0].project_id.as_deref(), Some("p"));
    assert_eq!(
        grants[0].values.get("password").map(String::as_str),
        Some("hunter2")
    );
}

#[tokio::test]
async fn expired_request_is_gone() {
    let mut expired = request();
    expired.expires_at = Timestamp::now() - jiff::SignedDuration::from_secs(1);
    let vault = Arc::new(FakeVault::new(expired));
    let (status, json) = call(Some(vault), Some(caller()), body(Value::Null)).await;
    assert_eq!(status, StatusCode::GONE);
    assert_eq!(json, json!({"error": "Credential request has expired"}));
}

#[tokio::test]
async fn refuses_extra_hosts_and_fields_without_echoing_secrets() {
    let vault = Arc::new(FakeVault::new(request()));
    let (status, json) = call(
        Some(vault.clone()),
        Some(caller()),
        body(json!({"hosts": ["evil.test"]})),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(
        json,
        json!({"error": "Hosts were not requested: evil.test"})
    );
    let extra = json!({"username": "octo", "password": "hunter2", "hunter2-field": "hunter2"});
    let payload = json!({"ticket": "ticket-1", "values": extra}).to_string();
    let (status, json) = call(Some(vault.clone()), Some(caller()), payload).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(!json.to_string().contains("hunter2"));
    assert!(vault.grants.lock().expect("grants lock").is_empty());
}

#[tokio::test]
async fn allows_narrowing_hosts() {
    let vault = Arc::new(FakeVault::new(request()));
    let (status, json) = call(
        Some(vault),
        Some(caller()),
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
async fn missing_vault_is_not_found() {
    let (status, json) = call(None, Some(caller()), body(Value::Null)).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(json, json!({"error": "Credential request not found"}));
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
            json!({"ticket": "ticket-1", "values": {"username": 4, "password": "hunter2"}}),
            "values.username",
        ),
    ];
    for (payload, field) in cases {
        let (status, json) = call(Some(vault.clone()), Some(caller()), payload.to_string()).await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert_eq!(json["error"], "Invalid request body");
        let issues = json["issues"].as_array().expect("issues");
        assert!(issues.iter().any(|issue| issue["field"] == field));
    }
}

#[tokio::test]
async fn rejects_malformed_json_and_oversize_body() {
    let vault = Arc::new(FakeVault::new(request()));
    let (status, json) = call(Some(vault.clone()), Some(caller()), "{".to_owned()).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(json["issues"][0]["field"], "body");
    let oversized = format!(
        "{{\"ticket\":\"ticket-1\",\"values\":{{\"username\":\"{}\",\"password\":\"hunter2\"}}}}",
        "a".repeat(SUBMIT_VAULT_REQUEST_BODY_LIMIT)
    );
    let (status, _) = call(Some(vault), Some(caller()), oversized).await;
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
        let (status, json) = call(Some(vault), Some(caller()), body(Value::Null)).await;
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
        .header(SCARLETT_PROJECT_HEADER, "p")
        .body(Body::from(body(Value::Null)))
        .expect("request");
    submit.extensions_mut().insert(caller());
    let response = router(Some(vault)).oneshot(submit).await.expect("response");
    assert_eq!(response.status(), StatusCode::OK);
    let headers = response.headers();
    assert_eq!(
        headers[header::ACCESS_CONTROL_ALLOW_ORIGIN],
        "http://127.0.0.1:4111"
    );
    assert!(!headers.contains_key(header::AUTHORIZATION));
    assert!(!headers.contains_key(header::COOKIE));
    assert!(!headers.contains_key(header::CONTENT_LENGTH));
    assert!(!headers.contains_key(SCARLETT_PROJECT_HEADER));
}
