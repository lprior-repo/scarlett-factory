use axum::body::Body;
use axum::http::{Request, StatusCode};
use tower::ServiceExt;

use super::{OPERATIONS, ROUTE_PROBE, State, sample_path};

#[tokio::test]
async fn no_typed_501_row_has_a_mounted_route_behind_it() -> Result<(), Box<dyn std::error::Error>>
{
    let storage =
        crate::units::factory_scarlett_api_agent_controller::test_support::storage_at(
            "postgres://probe:probe@127.0.0.1:1/probe",
        );
    let app = crate::units::test_app(storage);
    let mut blocked = Vec::new();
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
            blocked.push(format!(
                "{} {} ({} {})",
                operation.method, operation.path, operation.slice, operation.operation
            ));
        }
    }
    assert!(
        blocked.is_empty(),
        "{} operations are Typed501 in parity/operations.rs although a route is mounted:\n{}",
        blocked.len(),
        blocked.join("\n")
    );
    Ok(())
}
