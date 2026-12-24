use axum::body::{Body, Bytes};
use axum::extract::Request;
use axum::http::{HeaderName, HeaderValue, StatusCode, Version, header};
use axum::middleware::Next;
use axum::response::Response;
use base64::{Engine as _, engine::general_purpose::STANDARD};
use sha2::{Digest as _, Sha256};
use std::convert::Infallible;

const DEFAULT_HOSTNAME: &str = "127.0.0.1";

const CONTENT_SECURITY_POLICY: &str = "default-src 'self'; \
     script-src 'self' 'wasm-unsafe-eval'; \
     style-src 'self' 'unsafe-inline' https://fonts.googleapis.com; \
     font-src 'self' data: https://fonts.gstatic.com; \
     img-src 'self' data: blob:; \
     object-src 'none'; base-uri 'self'; form-action 'self'; frame-ancestors 'none'";

/// The default policy plus the inline scripts found in `html`, so a rebuilt UI
/// bundle can never drift from the hashes the browser is told to accept.
pub(crate) fn page_policy(html: &str) -> Option<HeaderValue> {
    let scripts = format!(
        "script-src 'self' 'wasm-unsafe-eval'{};",
        inline_script_sources(html)
    );
    CONTENT_SECURITY_POLICY
        .replace("script-src 'self' 'wasm-unsafe-eval';", &scripts)
        .parse()
        .ok()
}

/// ` 'sha256-…'` for every inline script in `html`, ready to append to `script-src`.
pub(crate) fn inline_script_sources(html: &str) -> String {
    let lower = html.to_ascii_lowercase();
    let mut sources = String::new();
    let mut at = 0;
    while let Some(start) = lower[at..].find("<script").map(|index| at + index + 7) {
        let Some(body) = lower[start..].find('>').map(|index| start + index + 1) else {
            break;
        };
        let Some(end) = lower[body..].find("</script").map(|index| body + index) else {
            break;
        };
        let external = lower[start..body]
            .split_ascii_whitespace()
            .any(|attribute| attribute.starts_with("src="));
        if !external {
            sources.push_str(" 'sha256-");
            sources.push_str(&STANDARD.encode(Sha256::digest(&html[body..end])));
            sources.push('\'');
        }
        at = end;
    }
    sources
}

const SECURITY_HEADERS: [(HeaderName, HeaderValue); 4] = [
    (
        HeaderName::from_static("content-security-policy"),
        HeaderValue::from_static(CONTENT_SECURITY_POLICY),
    ),
    (
        HeaderName::from_static("x-content-type-options"),
        HeaderValue::from_static("nosniff"),
    ),
    (
        HeaderName::from_static("referrer-policy"),
        HeaderValue::from_static("no-referrer"),
    ),
    (
        HeaderName::from_static("x-frame-options"),
        HeaderValue::from_static("DENY"),
    ),
];

pub(crate) async fn host_gate(request: Request, next: Next) -> Response {
    let version = request.version();
    let mut response = if request_url_accepted(&request) {
        next.run(request).await
    } else {
        rejected(version)
    };
    *response.version_mut() = Version::HTTP_11;
    let headers = response.headers_mut();
    for (name, value) in &SECURITY_HEADERS {
        headers.entry(name).or_insert_with(|| value.clone());
    }
    response
}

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
    let raw = request.uri().to_string();
    let Some(value) = request.headers().get(header::HOST) else {
        return request.version() != Version::HTTP_11
            && request_target_accepted(&raw, DEFAULT_HOSTNAME);
    };
    let host: String = value
        .as_bytes()
        .iter()
        .map(|&byte| char::from(byte))
        .collect();
    let host = if host.is_empty() {
        DEFAULT_HOSTNAME.to_owned()
    } else {
        host
    };
    if raw.starts_with("http://") || raw.starts_with("https://") {
        return validate_target(&raw) && url::Url::parse(&raw).is_ok();
    }
    build_url_accepted(&host, &raw)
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
        return hostname.len() == host.chars().count() || hostname == expected.to_lowercase();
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

fn validate_target(target: &str) -> bool {
    match target.find('\\') {
        None => true,
        Some(backslash) => target.find('?').is_some_and(|query| backslash > query),
    }
}

fn valid_host(host: &str) -> bool {
    let (name, port) = match host.split_once(':') {
        Some((name, port)) => (name, Some(port)),
        None => (host, None),
    };
    let name_ok = !name.is_empty()
        && name.bytes().all(|byte| {
            byte.is_ascii_lowercase() || byte.is_ascii_digit() || matches!(byte, b'.' | b'_' | b'-')
        });
    let port_ok = port.is_none_or(|port| {
        let first = port.as_bytes().first().copied().unwrap_or_default();
        is_digits(port)
            && ((matches!(port.len(), 4 | 5) && (b'1'..=b'5').contains(&first))
                || (port.len() == 4 && (b'6'..=b'9').contains(&first)))
    });
    name_ok && port_ok
}

fn valid_request_url(target: &str) -> bool {
    target.starts_with('/')
        && target.chars().all(|c| {
            matches!(c, '!' | '#' | '$' | '&'..=';' | '='
                | '?'..='[' | ']' | '_' | 'a'..='z' | '~')
        })
}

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
