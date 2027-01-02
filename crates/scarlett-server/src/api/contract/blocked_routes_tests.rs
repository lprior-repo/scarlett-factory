use axum::body::Body;
use axum::http::{Request, StatusCode};
use tower::ServiceExt;

use super::{OPERATIONS, ROUTE_PROBE, State, sample_path};

#[tokio::test]
async fn no_typed_501_row_has_a_mounted_route_behind_it() -> Result<(), Box<dyn std::error::Error>>
{
    let storage =
        crate::units::agent_controller::test_support::storage_at(
            "postgres://probe:probe@127.0.0.1:1/probe",
        );
    let app = crate::units::test_app(storage);
    let mut blocked = Vec::new();
    let mut wildcard = Vec::new();
    for operation in OPERATIONS
        .iter()
        .filter(|operation| operation.state == State::Typed501)
    {
        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .method(operation.method)
                    .uri(sample_path(operation.path))
                    .header(ROUTE_PROBE, "1")
                    .body(Body::empty())?,
            )
            .await?;
        if response.status() == StatusCode::NO_CONTENT {
            let matched = response
                .headers()
                .get("x-matched-path")
                .and_then(|value| value.to_str().ok())
                .unwrap_or_default()
                .to_owned();
            if operation.operation == "createRunPullRequest" && matched == operation.path {
                let pool = sqlx::PgPool::connect_lazy("postgres://127.0.0.1:1/probe")?;
                let response = crate::units::run_api::pull_requests::router::<()>(pool)
                    .oneshot(
                        Request::builder()
                            .method(operation.method)
                            .uri(sample_path(operation.path))
                            .body(Body::empty())?,
                    )
                    .await?;
                assert_eq!(response.status(), StatusCode::METHOD_NOT_ALLOWED);
                continue;
            }
            let line = format!(
                "{} {} ({} {}) matched {matched}",
                operation.method, operation.path, operation.slice, operation.operation
            );
            if matched.contains('*') {
                wildcard.push(line);
            } else {
                blocked.push(line);
            }
        }
    }
    println!(
        "{} Typed501 operations match only a wildcard route (not counted):\n{}",
        wildcard.len(),
        wildcard.join("\n")
    );
    assert!(
        blocked.is_empty(),
        "{} operations are Typed501 in contract/operations.rs although a route is mounted:\n{}",
        blocked.len(),
        blocked.join("\n")
    );
    Ok(())
}
