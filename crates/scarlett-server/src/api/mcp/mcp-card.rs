use super::registry::{ID, VERSION};
use super::{
    Arc, HeaderValue, Method, Request, Response, Server, StatusCode, Value, header, json,
    native_json,
};
use axum::body::Body;
use sha2::{Digest, Sha256};

const SCHEMA: &str = "https://static.modelcontextprotocol.io/schemas/v1/server-card.schema.json";
const DESCRIPTION: &str = "Scarlett server exposing agents, workflows, and tools over MCP";
const MAX_NAME: usize = 200;

fn clean(text: &str, allowed: &[char]) -> String {
    text.chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || allowed.contains(&c) {
                c
            } else {
                '-'
            }
        })
        .collect()
}

fn card_name(endpoint: &url::Url, id: &str) -> String {
    let host = match endpoint.host_str() {
        Some(host) => host,
        None => "",
    };
    let namespace = match endpoint.host() {
        Some(url::Host::Ipv4(_)) => host.to_owned(),
        Some(url::Host::Domain(_)) => host.rsplit('.').collect::<Vec<_>>().join("."),
        Some(url::Host::Ipv6(_)) | None => "localhost".to_owned(),
    };
    let namespace = clean(&namespace, &['.', '-']);
    let slug = clean(id, &['.', '_', '-']);
    let name = format!("{namespace}/{slug}");
    if name.len() <= MAX_NAME {
        return name;
    }
    short_card_name(host, id, &namespace, &slug)
}

fn short_card_name(host: &str, id: &str, namespace: &str, slug: &str) -> String {
    let hash = hex(format!("{host}/{id}").as_bytes());
    let Some(hash) = hash.get(..16) else {
        return format!("{namespace}/{slug}");
    };
    let Some(namespace) = namespace.get(..namespace.len().min(100)) else {
        return format!("{namespace}/{slug}");
    };
    let room = MAX_NAME - namespace.len() - hash.len() - 2;
    let Some(slug) = slug.get(..slug.len().min(room)) else {
        return format!("{namespace}/{slug}");
    };
    format!("{namespace}/{slug}-{hash}")
}

fn hex(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

fn names_tag(header: Option<&HeaderValue>, etag: &str) -> bool {
    let value = match header {
        Some(value) => match value.to_str() {
            Ok(value) => value,
            Err(_) => return false,
        },
        None => return false,
    };
    value.split(',').map(str::trim).any(|tag| {
        if tag == "*" {
            return true;
        }
        let tag = match tag.strip_prefix("W/") {
            Some(tag) => tag,
            None => tag,
        };
        tag == etag
    })
}

pub(in crate::units) async fn handle(request: Request) -> Response {
    let missing = || {
        native_json(
            StatusCode::NOT_FOUND,
            json!({"error":"Not Found"}),
            request.headers(),
        )
    };
    let Some(server) = request.extensions().get::<Arc<Server>>() else {
        return missing();
    };
    if !server.settings.host.card {
        return missing();
    }
    let pinned = server
        .settings
        .protection
        .as_ref()
        .and_then(|protection| protection.metadata.get("resource").and_then(Value::as_str));
    let endpoint = match pinned {
        Some(resource) => resource.to_owned(),
        None => {
            let host = match request.headers().get(header::HOST) {
                Some(host) => match host.to_str() {
                    Ok(host) => host,
                    Err(_) => "localhost",
                },
                None => "localhost",
            };
            format!("http://{host}/api/mcp")
        }
    };
    let Ok(endpoint) = url::Url::parse(&endpoint) else {
        return missing();
    };
    render(&request, &endpoint, pinned.is_some())
}

fn respond(status: StatusCode, headers: &[(header::HeaderName, &str)], body: Body) -> Response {
    let mut response = Response::new(body);
    *response.status_mut() = status;
    let shared = [
        (header::ACCESS_CONTROL_ALLOW_ORIGIN, "*"),
        (header::ACCESS_CONTROL_ALLOW_METHODS, "GET"),
        (
            header::ACCESS_CONTROL_ALLOW_HEADERS,
            "Content-Type, If-None-Match",
        ),
        (header::ACCESS_CONTROL_EXPOSE_HEADERS, "ETag"),
    ];
    for (name, value) in shared.iter().chain(headers) {
        if let Ok(value) = HeaderValue::from_str(value) {
            response.headers_mut().insert(name.clone(), value);
        }
    }
    response
}

fn method_response(request: &Request) -> Option<Response> {
    match *request.method() {
        Method::OPTIONS => Some(respond(
            StatusCode::NO_CONTENT,
            &[(header::ACCESS_CONTROL_MAX_AGE, "3600")],
            Body::empty(),
        )),
        Method::GET | Method::HEAD => None,
        _ => Some(respond(
            StatusCode::METHOD_NOT_ALLOWED,
            &[(header::ALLOW, "GET, HEAD, OPTIONS")],
            Body::empty(),
        )),
    }
}

fn card_body(endpoint: &url::Url) -> String {
    json!({
        "$schema":SCHEMA,
        "name":card_name(endpoint, ID),
        "version":VERSION,
        "description":DESCRIPTION,
        "title":"Scarlett",
        "remotes":[{
            "type":"streamable-http",
            "url":endpoint.as_str(),
            "supportedProtocolVersions":super::protocol::versions().collect::<Vec<_>>()
        }]
    })
    .to_string()
}

fn render(request: &Request, endpoint: &url::Url, pinned: bool) -> Response {
    if let Some(response) = method_response(request) {
        return response;
    }
    let body = card_body(endpoint);
    let hash = hex(body.as_bytes());
    let digest = match hash.get(..32) {
        Some(digest) => digest,
        None => hash.as_str(),
    };
    let etag = format!("\"{digest}\"");
    let cache = if pinned {
        "public, max-age=3600"
    } else {
        "no-cache"
    };
    let identity = [
        (header::CACHE_CONTROL, cache),
        (header::ETAG, etag.as_str()),
    ];
    if names_tag(request.headers().get(header::IF_NONE_MATCH), &etag) {
        return respond(StatusCode::NOT_MODIFIED, &identity, Body::empty());
    }
    let caching = [
        (header::CACHE_CONTROL, cache),
        (header::ETAG, etag.as_str()),
        (header::CONTENT_TYPE, "application/mcp-server-card+json"),
    ];
    let body = if request.method() == Method::HEAD {
        Body::empty()
    } else {
        Body::from(body)
    };
    respond(StatusCode::OK, &caching, body)
}

#[cfg(test)]
mod tests {
    use super::card_name;

    #[test]
    fn names_follow_the_endpoint_host() -> Result<(), url::ParseError> {
        for (endpoint, expected) in [
            (
                "https://mcp.example.com/api/mcp",
                "com.example.mcp/scarlett",
            ),
            ("http://localhost:4111/api/mcp", "localhost/scarlett"),
            ("http://127.0.0.1:4111/api/mcp", "127.0.0.1/scarlett"),
            ("http://[::1]:4111/api/mcp", "localhost/scarlett"),
        ] {
            assert_eq!(card_name(&url::Url::parse(endpoint)?, "scarlett"), expected);
        }
        let long = format!("https://{}example.com/mcp", "abcdefgh.".repeat(24));
        let name = card_name(&url::Url::parse(&long)?, &"s".repeat(150));
        assert_eq!(name.len(), 200);
        assert_ne!(name, card_name(&url::Url::parse(&long)?, &"s".repeat(151)));
        Ok(())
    }
}
