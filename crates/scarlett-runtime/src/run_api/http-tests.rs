use std::future::Future;
use std::sync::Mutex;

use axum::body::{Body, to_bytes};
use axum::http::{Request, StatusCode, header};
use futures_util::future::BoxFuture;
use hmac::{Hmac, KeyInit, Mac};
use serde_json::{Value, json};
use sha2_modern::Sha256;
use tower::ServiceExt as _;

use super::*;
use crate::run_api::github::{
    CreatePullRequest, GithubError, PullRequest, PullRequestDetails, RepositoryDetails,
};
use crate::run_api::store::{CreateValidationError, RunFacade, RunPullRequestInputs};
use crate::run_api::webhook::{GithubWebhookPorts, GithubWebhookProject, WebhookError};

#[derive(Clone)]
struct FakeRuns {
    scope: Result<RunScope, RunFacadeError>,
    enqueued: Arc<Mutex<Vec<(RunScope, Timestamp)>>>,
}

impl FakeRuns {
    fn new(project_id: &str) -> Self {
        Self {
            scope: Ok(RunScope {
                org_id: "org".to_owned(),
                project_id: project_id.to_owned(),
                run_id: uuid::Uuid::nil(),
                external_id: "01ARZ3NDEKTSV4RRFFQ69G5FAV".to_owned(),
            }),
            enqueued: Arc::new(Mutex::new(Vec::new())),
        }
    }
}

impl RunFacade for FakeRuns {
    fn scope(
        &self,
        _external_run_id: &str,
    ) -> impl Future<Output = Result<RunScope, RunFacadeError>> + Send {
        let result = self.scope.clone();
        async move { result }
    }

    fn pull_request_inputs(
        &self,
        _scope: &RunScope,
        _force: bool,
    ) -> impl Future<Output = Result<RunPullRequestInputs, CreateValidationError>> + Send {
        async move {
            Ok(RunPullRequestInputs {
                goal: String::new(),
                base_branch: "main".to_owned(),
                run_branch: "run_api/run".to_owned(),
                final_git_sha: "abc123".to_owned(),
                diff: "diff --git a/a b/a\n".to_owned(),
                conclusion: Some("succeeded".to_owned()),
                successful: true,
                normalized_origin: "https://github.com/acme/widgets.git".to_owned(),
            })
        }
    }

    fn default_model(&self) -> impl Future<Output = Result<String, RunFacadeError>> + Send {
        async move { Ok("model-a".to_owned()) }
    }

    fn enqueue_pull_request_creation(
        &self,
        scope: &RunScope,
        requested_at: Timestamp,
    ) -> impl Future<Output = Result<(), RunFacadeError>> + Send {
        self.enqueued
            .lock()
            .unwrap()
            .push((scope.clone(), requested_at));
        async move { Ok(()) }
    }
}

#[derive(Clone)]
struct FakeGithub;

impl GithubClient for FakeGithub {
    fn pull_request(
        &self,
        _owner: &str,
        _repo: &str,
        _number: u64,
    ) -> impl Future<Output = Result<PullRequestDetails, GithubError>> + Send {
        async move { Err(GithubError::Unavailable("unused".to_owned())) }
    }

    fn check_integration(
        &self, _owner: &str, _repo: &str, _number: u64, _candidate: &PullRequestDetails,
    ) -> impl Future<Output = Result<bool, GithubError>> + Send {
        async { Err(GithubError::Unavailable("integration checks unavailable".into())) }
    }
    fn merge_pull_request(
        &self,
        _owner: &str,
        _repo: &str,
        _number: u64,
        _method: &str,
        _expected_head_sha: Option<&str>,
    ) -> impl Future<Output = Result<(), GithubError>> + Send {
        async move { Ok(()) }
    }

    fn close_pull_request(
        &self,
        _owner: &str,
        _repo: &str,
        _number: u64,
    ) -> impl Future<Output = Result<(), GithubError>> + Send {
        async move { Ok(()) }
    }

    fn repository(
        &self,
        _owner: &str,
        _name: &str,
    ) -> impl Future<Output = Result<RepositoryDetails, GithubError>> + Send {
        async move { Err(GithubError::NotFound) }
    }

    fn create_pull_request(
        &self,
        _owner: &str,
        _repo: &str,
        _request: CreatePullRequest<'_>,
    ) -> impl Future<Output = Result<PullRequest, GithubError>> + Send {
        async move { Err(GithubError::Unavailable("unused".to_owned())) }
    }

    fn find_open_pull_request(
        &self,
        _owner: &str,
        _repo: &str,
        _head_branch: &str,
    ) -> impl Future<Output = Result<Option<PullRequest>, GithubError>> + Send {
        async move { Ok(None) }
    }
}

#[derive(Default)]
struct FakePorts {
    deliveries: Mutex<Vec<(GithubWebhookProject, String)>>,
}

impl GithubWebhookPorts for FakePorts {
    fn project_for_repository<'a>(
        &'a self,
        _owner: &'a str,
        _repo: &'a str,
    ) -> BoxFuture<'a, Result<Option<GithubWebhookProject>, WebhookError>> {
        Box::pin(async move {
            Ok(Some(GithubWebhookProject {
                org_id: "org".to_owned(),
                project_id: "project".to_owned(),
            }))
        })
    }

    fn record_delivery<'a>(
        &'a self,
        project: &'a GithubWebhookProject,
        delivery_id: &'a str,
    ) -> BoxFuture<'a, Result<bool, WebhookError>> {
        let recorded = {
            let mut deliveries = self.deliveries.lock().unwrap();
            if deliveries.iter().any(|(recorded_project, recorded_id)| {
                recorded_project == project && recorded_id == delivery_id
            }) {
                false
            } else {
                deliveries.push((project.clone(), delivery_id.to_owned()));
                true
            }
        };
        Box::pin(async move { Ok(recorded) })
    }
}

async fn app(project_id: &str) -> axum::Router {
    let url = std::env::var("SCARLETT_PG_TEST_URL").expect("disposable SCARLETT_PG_TEST_URL");
    assert_eq!(
        std::env::var("SCARLETT_TEST_DISPOSABLE_DB").as_deref(),
        Ok("yes")
    );
    let pool = sqlx::PgPool::connect(&url).await.unwrap();
    let store = PullRequestStore::new(pool);
    store.install_schema().await.unwrap();
    let mut runs = FakeRuns::new(project_id);
    if let Ok(scope) = &mut runs.scope {
        scope.run_id = uuid::Uuid::new_v4();
    }
    router(
        RunApiHttp::new(
            runs,
            store,
            Some(FakeGithub),
            "secret",
            Arc::new(FakePorts::default()),
        )
        .with_clock(|| Timestamp::from_second(1_700_000_000).unwrap()),
    )
}

async fn body(response: axum::response::Response) -> Value {
    let bytes = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    serde_json::from_slice(&bytes).unwrap()
}

fn request(method: &str, uri: &str, project: Option<&str>, body: Option<Value>) -> Request<Body> {
    let mut builder = Request::builder().method(method).uri(uri);
    if let Some(project) = project {
        builder = builder.header("x-scarlett-project", project);
    }
    if body.is_some() {
        builder = builder.header(header::CONTENT_TYPE, "application/json");
    }
    builder
        .body(Body::from(
            body.map(|value| value.to_string()).unwrap_or_default(),
        ))
        .unwrap()
}

#[tokio::test]
async fn malformed_run_id_is_a_bad_request_before_run_lookup() {
    let app = app("project").await;
    let response = app
        .clone()
        .oneshot(request(
            "GET",
            "/api/v1/runs/not-a-ulid/pull_request",
            Some("project"),
            None,
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    let value = body(response).await;
    assert_eq!(value["errors"][0]["detail"], "Invalid run ID.");

    let response = app.clone()
        .oneshot(request(
            "GET",
            "/api/v1/runs/not-a-ulid/pull_request",
            None,
            None,
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    let value = body(response).await;
    assert_eq!(value["errors"][0]["detail"], "Invalid run ID.");
}

#[tokio::test]
async fn request_id_stream_error_drops_stale_content_length() {
    let stream = futures::stream::iter([
        Ok::<_, axum::Error>(Bytes::from_static(b"{\"errors\":")),
        Err(axum::Error::new(std::io::Error::other("stream failed"))),
    ]);
    let response = Response::builder()
        .status(StatusCode::BAD_REQUEST)
        .header(header::CONTENT_TYPE, "application/json")
        .header(header::CONTENT_LENGTH, "999")
        .body(Body::from_stream(stream))
        .unwrap();
    let response = with_request_id(response, "request-id".to_owned()).await;
    assert!(!response.headers().contains_key(header::CONTENT_LENGTH));
}

#[tokio::test]
async fn request_id_rewrite_replaces_stale_content_length() {
    let mut response = error_response(ApiError {
        status: ApiErrorKind::BadRequest,
        code: None,
        detail: "a considerably longer error detail than its original body".to_owned(),
    });
    response
        .headers_mut()
        .insert(header::CONTENT_LENGTH, HeaderValue::from_static("2"));
    let request_id = "request-id".to_owned();
    let response = with_request_id(response, request_id.clone()).await;
    let length = response
        .headers()
        .get(header::CONTENT_LENGTH)
        .unwrap()
        .to_str()
        .unwrap()
        .parse::<usize>()
        .unwrap();
    let bytes = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    assert_eq!(length, bytes.len());
    let value: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(value["request_id"], request_id);
    assert_eq!(value["errors"][0]["request_id"], request_id);
}

#[tokio::test]
async fn request_id_preserves_success_and_non_envelope_json() {
    for (status, bytes) in [
        (StatusCode::OK, &br#"{"status":"pending"}"#[..]),
        (StatusCode::OK, &br#"[{"status":"pending"}]"#[..]),
        (
            StatusCode::BAD_REQUEST,
            &br#"["not-an-error-envelope"]"#[..],
        ),
        (StatusCode::BAD_REQUEST, &br#"null"#[..]),
    ] {
        let response = Response::builder()
            .status(status)
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(bytes))
            .unwrap();
        let response = with_request_id(response, "request-id".to_owned()).await;
        assert_eq!(
            to_bytes(response.into_body(), usize::MAX)
                .await
                .unwrap()
                .as_ref(),
            bytes
        );
    }
}

#[tokio::test]
async fn oversized_error_body_is_not_emptied() {
    let detail = "x".repeat((1 << 20) + 1);
    let response = error_response(ApiError {
        status: ApiErrorKind::BadRequest,
        code: None,
        detail: detail.clone(),
    });
    let response = with_request_id(response, "request-id".to_owned()).await;
    let bytes = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    assert!(bytes.len() > 1 << 20);
    let value: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(value["errors"][0]["detail"], detail);
    assert_eq!(value["errors"][0]["request_id"], "request-id");
}

#[tokio::test]
async fn project_header_is_required_and_scopes_runs() {
    let app = app("project").await;
    let response = app
        .clone()
        .oneshot(request(
            "GET",
            "/api/v1/runs/01ARZ3NDEKTSV4RRFFQ69G5FAV/pull_request",
            None,
            None,
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    let value = body(response).await;
    assert_eq!(value["errors"][0]["code"], "project_required");
    let response = app
        .clone()
        .oneshot(request(
            "GET",
            "/api/v1/runs/01ARZ3NDEKTSV4RRFFQ69G5FAV/pull_request",
            Some("foreign"),
            None,
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
    let response = app
        .oneshot(request(
            "GET",
            "/api/v1/runs/01ARZ3NDEKTSV4RRFFQ69G5FAV/pull_request",
            Some("project"),
            None,
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn create_response_omits_absent_result_fields_and_sets_poll_headers() {
    let app = app("project").await;
    let response = app
        .oneshot(request(
            "POST",
            "/api/v1/runs/01ARZ3NDEKTSV4RRFFQ69G5FAV/pull_request",
            Some("project"),
            Some(json!({"force": false})),
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::ACCEPTED);
    assert_eq!(
        response
            .headers()
            .get(header::LOCATION)
            .unwrap()
            .to_str()
            .unwrap(),
        "/api/v1/runs/01ARZ3NDEKTSV4RRFFQ69G5FAV/pull_request/creation"
    );
    assert_eq!(response.headers().get(header::RETRY_AFTER).unwrap(), "1");
    assert!(response.headers().contains_key("x-request-id"));
    let value = body(response).await;
    assert!(value.get("request_id").is_none());
    assert_eq!(value["status"], "pending");
    assert!(value.get("pull_request").is_none());
    assert!(value.get("error").is_none());
}

#[tokio::test]
async fn errors_carry_matching_request_ids() {
    let app = app("project").await;
    let response = app
        .oneshot(request(
            "GET",
            "/api/v1/runs/01ARZ3NDEKTSV4RRFFQ69G5FAV/pull_request",
            None,
            None,
        ))
        .await
        .unwrap();
    let request_id = response
        .headers()
        .get("x-request-id")
        .unwrap()
        .to_str()
        .unwrap()
        .to_owned();
    let value = body(response).await;
    assert_eq!(value["request_id"], request_id);
    assert_eq!(value["errors"][0]["request_id"], request_id);
}

#[tokio::test]
async fn webhook_uses_raw_signature_and_empty_status_bodies() {
    let app = app("project").await;
    let payload = br#"{"repository":{"full_name":"acme/widgets"}}"#;
    let mut mac = <Hmac<Sha256> as KeyInit>::new_from_slice(b"secret").unwrap();
    mac.update(payload);
    let digest = mac.finalize().into_bytes();
    let signature = format!(
        "sha256={}",
        digest
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect::<String>()
    );
    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/webhooks/github")
                .header("content-type", "application/json")
                .header("x-hub-signature-256", signature)
                .header("x-github-delivery", "delivery-1")
                .body(Body::from(&payload[..]))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert!(
        to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap()
            .is_empty()
    );
    let response = app
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/webhooks/github")
                .header("content-type", "application/json")
                .header("x-github-delivery", "delivery-1")
                .body(Body::from(&payload[..]))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    assert!(
        to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap()
            .is_empty()
    );
}

#[test]
fn route_metadata_covers_the_contract_operations() {
    let operations = route_metadata()
        .iter()
        .map(|route| route.operation)
        .collect::<Vec<_>>();
    assert_eq!(operations.len(), 9);
    assert!(
        route_metadata()
            .iter()
            .any(|route| { route.operation == "receiveGithubWebhook" && !route.project_scoped })
    );
    assert!(
        route_metadata()
            .iter()
            .any(|route| { route.operation == "createRunPullRequest" && route.project_scoped })
    );
}

fn webhook_request(payload: &[u8], secret: &[u8], delivery: Option<&str>) -> Request<Body> {
    let mut mac = <Hmac<Sha256> as KeyInit>::new_from_slice(secret).unwrap();
    mac.update(payload);
    let digest = mac.finalize().into_bytes();
    let signature = format!(
        "sha256={}",
        digest
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect::<String>()
    );
    let mut builder = Request::builder()
        .method("POST")
        .uri("/api/v1/webhooks/github")
        .header(header::CONTENT_TYPE, "application/json")
        .header("x-hub-signature-256", signature);
    if let Some(delivery) = delivery {
        builder = builder.header("x-github-delivery", delivery);
    }
    builder.body(Body::from(payload.to_vec())).unwrap()
}

#[tokio::test]
async fn webhook_rejects_a_wrong_secret_and_accepts_repeated_deliveries() {
    let app = app("project").await;
    let payload = br#"{"repository":{"full_name":"acme/widgets"}}"#;
    let response = app
        .clone()
        .oneshot(webhook_request(payload, b"wrong-secret", Some("d-1")))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    assert!(
        to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap()
            .is_empty()
    );
    for _ in 0..2 {
        let response = app
            .clone()
            .oneshot(webhook_request(payload, b"secret", Some("d-1")))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        assert!(
            to_bytes(response.into_body(), usize::MAX)
                .await
                .unwrap()
                .is_empty()
        );
    }
}

#[tokio::test]
async fn webhook_rejects_bodies_over_the_size_limit() {
    let app = app("project").await;
    let payload = vec![b' '; webhook::MAX_WEBHOOK_BODY_BYTES + 1];
    let response = app
        .oneshot(webhook_request(&payload, b"secret", Some("d-1")))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::PAYLOAD_TOO_LARGE);
}

#[tokio::test]
async fn webhook_requires_a_delivery_id() {
    let app = app("project").await;
    let payload = br#"{"repository":{"full_name":"acme/widgets"}}"#;
    let response = app
        .oneshot(webhook_request(payload, b"secret", None))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn http_errors_keep_run_api_codes_and_repo_check_requires_project() {
    let app = app("project").await;
    let response = app
        .clone()
        .oneshot(request(
            "PUT",
            "/api/v1/runs/01ARZ3NDEKTSV4RRFFQ69G5FAV/pull_request",
            Some("project"),
            Some(json!({"html_url": "https://gitlab.com/acme/widgets/-/merge_requests/42"})),
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    let value = body(response).await;
    assert_eq!(
        value["errors"][0]["code"],
        "unsupported_pull_request_provider"
    );

    let response = app
        .clone()
        .oneshot(request(
            "GET",
            "/api/v1/runs/01ARZ3NDEKTSV4RRFFQ69G5FAV/pull_request/creation",
            Some("project"),
            None,
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
    let value = body(response).await;
    assert_eq!(value["errors"][0]["code"], "no_pull_request_creation");

    let response = app
        .clone()
        .oneshot(request(
            "DELETE",
            "/api/v1/runs/01ARZ3NDEKTSV4RRFFQ69G5FAV/pull_request",
            Some("project"),
            None,
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
    let value = body(response).await;
    assert_eq!(value["errors"][0]["code"], "no_stored_record");

    let response = app
        .clone()
        .oneshot(request("GET", "/api/v1/repos/github/acme/n@me", None, None))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    let value = body(response).await;
    assert_eq!(value["errors"][0]["code"], "project_required");

    let response = app
        .oneshot(request(
            "GET",
            "/api/v1/repos/github/acme/widgets",
            Some("project"),
            None,
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let value = body(response).await;
    assert_eq!(value["accessible"], false);
    assert!(value.get("install_url").is_some_and(Value::is_null));
}
