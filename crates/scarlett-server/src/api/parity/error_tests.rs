use axum::body::to_bytes;
use axum::http::StatusCode;
use serde_json::{Value, json};

use super::*;

type TestResult = Result<(), Box<dyn std::error::Error>>;

async fn body_of(response: Response) -> Result<(StatusCode, Option<String>, Vec<u8>), axum::Error> {
    let status = response.status();
    let content_type = response
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .map(str::to_owned);
    let bytes = to_bytes(response.into_body(), 1 << 20).await?;
    Ok((status, content_type, bytes.to_vec()))
}

async fn json_of(response: Response) -> Result<(StatusCode, Value), Box<dyn std::error::Error>> {
    let (status, _, bytes) = body_of(response).await?;
    Ok((status, serde_json::from_slice(&bytes)?))
}

fn request_id() -> Result<RequestId, Box<dyn std::error::Error>> {
    RequestId::accept(&HeaderValue::from_static("rid-1")).ok_or_else(|| "rid".into())
}

#[tokio::test]
async fn fabro_bodies_are_literal() -> TestResult {
    let id = request_id()?;
    let cases = [
        (
            ApiError::Unauthorized(Rejection::Missing),
            401,
            json!({"errors":[{"status":"401","title":"Unauthorized","detail":"Authentication required.","request_id":"rid-1"}],"request_id":"rid-1"}),
        ),
        (
            ApiError::Unauthorized(Rejection::Expired),
            401,
            json!({"errors":[{"status":"401","title":"Unauthorized","detail":"Authentication required.","code":"access_token_expired","request_id":"rid-1"}],"request_id":"rid-1"}),
        ),
        (
            ApiError::Unauthorized(Rejection::Invalid),
            401,
            json!({"errors":[{"status":"401","title":"Unauthorized","detail":"Authentication required.","code":"access_token_invalid","request_id":"rid-1"}],"request_id":"rid-1"}),
        ),
        (
            ApiError::Forbidden(Denial::Forbidden),
            403,
            json!({"errors":[{"status":"403","title":"Forbidden","detail":"Access denied.","request_id":"rid-1"}],"request_id":"rid-1"}),
        ),
        (
            ApiError::not_found("Run not found"),
            404,
            json!({"errors":[{"status":"404","title":"Not Found","detail":"Run not found","request_id":"rid-1"}],"request_id":"rid-1"}),
        ),
        (
            ApiError::ProjectRequired,
            400,
            json!({"errors":[{"status":"400","title":"Bad Request","detail":"Project is required: send the X-Scarlett-Project header.","code":"project_required","request_id":"rid-1"}],"request_id":"rid-1"}),
        ),
        (
            ApiError::Coded {
                status: StatusCode::PAYLOAD_TOO_LARGE,
                detail: "too big".to_owned(),
                code: "workflow_version_too_large",
                meta: None,
            },
            413,
            json!({"errors":[{"status":"413","title":"Payload Too Large","detail":"too big","code":"workflow_version_too_large","request_id":"rid-1"}],"request_id":"rid-1"}),
        ),
        (
            ApiError::Conflict("busy".to_owned()),
            409,
            json!({"errors":[{"status":"409","title":"Conflict","detail":"busy","request_id":"rid-1"}],"request_id":"rid-1"}),
        ),
    ];
    for (error, status, expected) in cases {
        let (got_status, body) = json_of(error.fabro(Some(&id))).await?;
        assert_eq!(got_status.as_u16(), status, "{error:?}");
        assert_eq!(body, expected, "{error:?}");
    }
    Ok(())
}

#[tokio::test]
async fn fabro_body_omits_request_id_when_absent() -> TestResult {
    let (_, body) = json_of(ApiError::bad_request("bad").fabro(None)).await?;
    assert_eq!(
        body,
        json!({"errors":[{"status":"400","title":"Bad Request","detail":"bad"}]})
    );
    Ok(())
}

#[tokio::test]
async fn fabro_plain_oversize_is_axum_text() -> TestResult {
    let (status, content_type, bytes) = body_of(ApiError::PayloadTooLarge(None).fabro(None)).await?;
    assert_eq!(status, StatusCode::PAYLOAD_TOO_LARGE);
    assert_eq!(content_type.as_deref(), Some("text/plain; charset=utf-8"));
    assert_eq!(bytes, FABRO_BODY_TOO_LARGE.as_bytes());
    Ok(())
}

#[tokio::test]
async fn fabro_entry_carries_meta() -> TestResult {
    let mut meta = Map::new();
    meta.insert("limit".to_owned(), json!(250));
    let error = ApiError::Coded {
        status: StatusCode::BAD_REQUEST,
        detail: "too many".to_owned(),
        code: "batch_too_large",
        meta: Some(meta),
    };
    assert_eq!(
        error.fabro_entry(None),
        json!({"status":"400","title":"Bad Request","detail":"too many","code":"batch_too_large","meta":{"limit":250}})
    );
    Ok(())
}

#[tokio::test]
async fn mastra_bodies_are_literal() -> TestResult {
    let cases = [
        (
            ApiError::Unauthorized(Rejection::Missing),
            401,
            json!({"error":"Authentication required"}),
        ),
        (
            ApiError::Unauthorized(Rejection::Invalid),
            401,
            json!({"error":"Invalid or expired token"}),
        ),
        (
            ApiError::Unauthorized(Rejection::Expired),
            401,
            json!({"error":"Invalid or expired token"}),
        ),
        (
            ApiError::Forbidden(Denial::Permission("agents:read".to_owned())),
            403,
            json!({"error":"Forbidden","message":"Missing required permission: agents:read"}),
        ),
        (
            ApiError::Forbidden(Denial::CrossOrigin),
            403,
            json!({"error":"Forbidden"}),
        ),
        (
            ApiError::not_found("Agent with id x not found"),
            404,
            json!({"error":"Agent with id x not found"}),
        ),
        (
            ApiError::internal("secret detail"),
            500,
            json!({"error":"Internal Server Error"}),
        ),
        (
            ApiError::ProjectRequired,
            400,
            json!({"error":"Project is required: send the X-Scarlett-Project header."}),
        ),
        (
            ApiError::PayloadTooLarge(None),
            413,
            json!({"error":"Request body too large"}),
        ),
        (
            ApiError::Validation {
                context: Context::Query,
                issues: vec![Issue {
                    field: "perPage".to_owned(),
                    message: "Invalid input".to_owned(),
                }],
            },
            400,
            json!({"error":"Invalid query parameters","issues":[{"field":"perPage","message":"Invalid input"}]}),
        ),
        (
            ApiError::invalid_body("Unexpected end of JSON input"),
            400,
            json!({"error":"Invalid request body","issues":[{"field":"body","message":"Unexpected end of JSON input"}]}),
        ),
        (
            ApiError::Validation {
                context: Context::Path,
                issues: Vec::new(),
            },
            400,
            json!({"error":"Invalid path parameters","issues":[]}),
        ),
        (
            ApiError::Coded {
                status: StatusCode::CONFLICT,
                detail: "claimed".to_owned(),
                code: "RUN_CLAIM_CONFLICT",
                meta: None,
            },
            409,
            json!({"error":"claimed","code":"RUN_CLAIM_CONFLICT"}),
        ),
        (
            ApiError::ModelNotAllowed(Box::new(ModelNotAllowed {
                code: "MODEL_NOT_ALLOWED".to_owned(),
                message: "no".to_owned(),
                allowed: vec!["a".to_owned()],
                attempted: Some("b".to_owned()),
                offending_label: None,
            })),
            422,
            json!({"error":{"code":"MODEL_NOT_ALLOWED","message":"no","allowed":["a"],"attempted":"b","offendingLabel":null}}),
        ),
    ];
    for (error, status, expected) in cases {
        let (got_status, body) = json_of(error.mastra()).await?;
        assert_eq!(got_status.as_u16(), status, "{error:?}");
        assert_eq!(body, expected, "{error:?}");
    }
    Ok(())
}

#[tokio::test]
async fn respond_selects_the_family_encoder() -> TestResult {
    let error = ApiError::not_found("gone");
    let (_, fabro) = json_of(error.respond(Family::Fabro, None)).await?;
    let (_, mastra) = json_of(error.respond(Family::Mastra, None)).await?;
    assert!(fabro.get("errors").is_some());
    assert_eq!(mastra, json!({"error":"gone"}));
    Ok(())
}
