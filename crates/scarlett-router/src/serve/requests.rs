use super::{
    HeaderMap, HeaderValue, Response, Shell, State, StatusCode, Upstream, error, header, plan,
};
use crate::net;
use ai_deals_core::receipt::valid_id;
use axum::{extract::Path, response::IntoResponse};

const MAX_DETAIL: usize = 256 * 1024;

pub(super) async fn detail<U: Upstream>(
    State(shell): State<Shell<U>>,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> Response {
    if !valid_id(&id) {
        return error(
            StatusCode::BAD_REQUEST,
            "invalid_request_error",
            "model router: malformed request id",
        );
    }
    let Some(key) = plan::bearer(&headers) else {
        return error(
            StatusCode::UNAUTHORIZED,
            "missing_credentials",
            "model router: reading a request needs cloud credentials",
        );
    };
    let url = plan::join_base(&shell.tuning.surplus, &format!("v1/requests/{id}"));
    let read = async {
        let reply = shell
            .hub
            .http
            .get(url)
            .bearer_auth(key)
            .timeout(net::PAGE_TIMEOUT)
            .send()
            .await
            .ok()?;
        let status = reply.status();
        let body = net::capped(reply.bytes_stream(), MAX_DETAIL).await.ok()?;
        Some((status, body))
    };
    match read.await {
        Some((status, body)) => {
            let json = HeaderValue::from_static("application/json");
            (status, [(header::CONTENT_TYPE, json)], body).into_response()
        }
        None => error(
            StatusCode::BAD_GATEWAY,
            "upstream_unavailable",
            "model router: the request could not be read from Surplus",
        ),
    }
}
