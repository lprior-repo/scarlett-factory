//! Unit tests for the pure run-error classifiers and the request-context mapping. The kickoff, watch and
//! approval sequencing is replayed against the shipped dist in `tests/kickoff_replay.rs`.

use mastra_contracts::factory_dispatch_errors::FailureCode;
use serde_json::json;

use crate::StartError;
use crate::request_context::{ContextInput, factory_request_context};
use crate::run_watch::{is_permanent_provider_rejection, run_error_failure};
use crate::session::RunError;

#[test]
fn permanent_provider_rejections_are_only_the_conservative_set() {
    assert!(is_permanent_provider_rejection(
        "request failed: HTTP 400 Bad Request"
    ));
    assert!(is_permanent_provider_rejection("status code: 400"));
    assert!(is_permanent_provider_rejection("model not supported here"));
    assert!(is_permanent_provider_rejection("invalid model id"));
    assert!(!is_permanent_provider_rejection(
        "rate limit exceeded (429)"
    ));
    assert!(!is_permanent_provider_rejection("request timed out"));
    assert!(!is_permanent_provider_rejection("upstream 503"));
}

#[test]
fn run_error_failure_classifies_credentials_and_users() {
    let plain = |message: &str| RunError {
        message: message.into(),
        id: None,
        http_status: None,
        provider_auth: false,
    };
    assert_eq!(
        run_error_failure("Run", None),
        StartError::Failed {
            code: FailureCode::RunFailed,
            message: "Run ended in error.".into(),
            ended_in_error: true,
        }
    );
    assert_eq!(
        run_error_failure("Run", Some(&plain("boom"))),
        StartError::Failed {
            code: FailureCode::RunFailed,
            message: "Run ended in error: boom".into(),
            ended_in_error: true,
        }
    );
    let unauthorized = RunError {
        http_status: Some(401),
        ..plain("upstream rejected")
    };
    assert!(matches!(
        run_error_failure("Run", Some(&unauthorized)),
        StartError::Failed {
            code: FailureCode::RunCredentialsUnavailable,
            ..
        }
    ));
    let no_user = plain(
        "Tenant model credential policy could not be resolved: the request has no authenticated user",
    );
    assert!(matches!(
        run_error_failure("Run", Some(&no_user)),
        StartError::Failed {
            code: FailureCode::RunUserUnauthenticated,
            ..
        }
    ));
}

#[test]
fn request_context_carries_user_and_controller_fields() {
    let workspace = json!({ "root": "/work" });
    let context = factory_request_context(&ContextInput {
        user_id: "u1",
        org_id: "o1",
        session_id: "s1",
        thread_id: "t1",
        resource_id: "r1",
        state: json!({ "a": 1 }),
        identity_id: "id1",
        owner_id: "owner1",
        model_id: None,
        workspace: workspace.clone(),
    });
    assert_eq!(
        context,
        json!({
            "user": { "workosId": "u1", "organizationId": "o1" },
            "controller": {
                "state": { "a": 1 },
                "sessionId": "s1",
                "threadId": "t1",
                "resourceId": "r1",
                "session": { "id": "id1", "ownerId": "owner1", "modelId": "" },
                "workspace": workspace,
            },
        })
    );
}
