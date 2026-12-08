//! Request-target and Host gate mirroring the original's `newRequest`/`buildUrl`: a request whose
//! target or Host header the original rejects gets the same bare 400 before any routing runs.

use axum::body::{Body, Bytes};
use axum::extract::Request;
use axum::http::{HeaderValue, StatusCode, Version, header};
use axum::middleware::Next;
use axum::response::Response;
use std::convert::Infallible;

const DEFAULT_HOSTNAME: &str = "127.0.0.1";

/// Every response leaves as HTTP/1.1, as the original's Node server does, whatever the request
/// version was.
pub(crate) async fn host_gate(request: Request, next: Next) -> Response {
    let version = request.version();
    let mut response = if request_url_accepted(&request) {
        next.run(request).await
    } else {
        rejected(version)
    };
    *response.version_mut() = Version::HTTP_11;
    response
}

/// The original answers a rejected request with an empty 400: keep-alive with a chunked body over
/// HTTP/1.1, and close-delimited over HTTP/1.0.
fn rejected(version: Version) -> Response {
    let (connection, keep_alive) = if version == Version::HTTP_10 {
        ("close", false)
    } else {
        ("keep-alive", true)
    };
    let mut response = Response::new(Body::from_stream(futures_util::stream::empty::<
        Result<Bytes, Infallible>,
    >()));
    *response.status_mut() = StatusCode::BAD_REQUEST;
    let headers = response.headers_mut();
    headers.insert(header::CONNECTION, HeaderValue::from_static(connection));
    if keep_alive {
        headers.insert(
            header::HeaderName::from_static("keep-alive"),
            HeaderValue::from_static("timeout=5"),
        );
    }
    response
}

fn request_url_accepted(request: &Request) -> bool {
    if request.version() == Version::HTTP_2 {
        return h2_request_accepted(request);
    }
    let raw = request.uri().to_string();
    let Some(value) = request.headers().get(header::HOST) else {
        // The original's `newRequest` throws "Missing host header" for an HTTP/1.1 request without
        // a Host, whatever its target; HTTP/1.0 requests still get through.
        return request.version() != Version::HTTP_11
            && request_target_accepted(&raw, DEFAULT_HOSTNAME);
    };
    let host: String = value.as_bytes().iter().map(|&byte| char::from(byte)).collect();
    let host = if host.is_empty() { DEFAULT_HOSTNAME.to_owned() } else { host };
    if raw.starts_with("http://") || raw.starts_with("https://") {
        return validate_target(&raw) && url::Url::parse(&raw).is_ok();
    }
    build_url_accepted(&host, &raw)
}

/// Mirrors the `Http2ServerRequest` branch of the original's `newRequest`: the host is the
/// `:authority` (any Host header is ignored), the scheme must be http or https, and an absolute
/// `:path` is refused.
fn h2_request_accepted(request: &Request) -> bool {
    let uri = request.uri();
    if !matches!(uri.scheme_str(), Some("http" | "https")) {
        return false;
    }
    let target = uri.path_and_query().map_or("", |path| path.as_str());
    if target.starts_with("http://") || target.starts_with("https://") {
        return false;
    }
    let host = uri.authority().map_or("", |authority| authority.as_str());
    let host = if host.is_empty() { DEFAULT_HOSTNAME } else { host };
    build_url_accepted(host, target)
}

fn request_target_accepted(raw: &str, host: &str) -> bool {
    if raw.starts_with("http://") || raw.starts_with("https://") {
        return validate_target(raw) && url::Url::parse(raw).is_ok();
    }
    build_url_accepted(host, raw)
}

fn build_url_accepted(host: &str, target: &str) -> bool {
    let url = format!("http://{host}{target}");
    if !valid_host(host) {
        if !validate_target(target) {
            return false;
        }
        let Ok(parsed) = url::Url::parse(&url) else {
            return false;
        };
        let hostname = parsed.host_str().unwrap_or_default();
        let expected = match host.rfind(':') {
            Some(colon) if is_digits(&host[colon + 1..]) => &host[..colon],
            _ => host,
        };
        return hostname.len() == host.chars().count()
            || hostname == expected.to_lowercase();
    }
    if target.is_empty() {
        return true;
    }
    if !target.starts_with('/') {
        return false;
    }
    if !valid_request_url(target) || dot_segment(target) {
        return validate_target(target) && url::Url::parse(&url).is_ok();
    }
    true
}

/// A backslash before the query (or with no query at all) is rejected.
fn validate_target(target: &str) -> bool {
    match target.find('\\') {
        None => true,
        Some(backslash) => target
            .find('?')
            .is_some_and(|query| backslash > query),
    }
}

/// `^[a-z0-9._-]+(?::(?:[1-5]\d{3,4}|[6-9]\d{3}))?$`
fn valid_host(host: &str) -> bool {
    let (name, port) = match host.split_once(':') {
        Some((name, port)) => (name, Some(port)),
        None => (host, None),
    };
    let name_ok = !name.is_empty()
        && name
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || matches!(byte, b'.' | b'_' | b'-'));
    let port_ok = port.is_none_or(|port| {
        let first = port.as_bytes().first().copied().unwrap_or_default();
        is_digits(port)
            && ((matches!(port.len(), 4 | 5) && (b'1'..=b'5').contains(&first))
                || (port.len() == 4 && (b'6'..=b'9').contains(&first)))
    });
    name_ok && port_ok
}

/// `^\/[!#$&-;=?-\[\]_a-z~]*$`
fn valid_request_url(target: &str) -> bool {
    target.starts_with('/')
        && target.chars().all(|c| {
            matches!(c, '!' | '#' | '$' | '&'..=';' | '='
                | '?'..='[' | ']' | '_' | 'a'..='z' | '~')
        })
}

/// `/\/\.\.?(?:[/?#]|$)/`
fn dot_segment(target: &str) -> bool {
    target.match_indices('/').any(|(index, _)| {
        let Some(rest) = target[index + 1..].strip_prefix('.') else {
            return false;
        };
        let rest = rest.strip_prefix('.').unwrap_or(rest);
        rest.is_empty() || matches!(rest.as_bytes()[0], b'/' | b'?' | b'#')
    })
}

fn is_digits(text: &str) -> bool {
    !text.is_empty() && text.bytes().all(|byte| byte.is_ascii_digit())
}
