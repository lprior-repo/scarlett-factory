use axum::body::Body;

use super::*;

fn request(headers: &[(&str, &str)], host: &str, origin: Option<&str>) -> Request {
    let mut builder = Request::builder()
        .extension(crate::connection_metadata::loopback())
        .uri("/api/v1/user")
        .header("host", host);
    if let Some(origin) = origin {
        builder = builder.header("origin", origin);
    }
    for (name, value) in headers {
        builder = builder.header(*name, *value);
    }
    builder
        .body(Body::empty())
        .unwrap_or_else(|error| panic!("request: {error}"))
}

#[test]
fn bearer_and_session_tokens_are_parsed_without_retaining_them() {
    let authorization = format!("Bearer {}", "test-token");
    let bearer = request(&[("authorization", &authorization)], "localhost", None);
    assert_eq!(bearer_token(&bearer.headers()), Some("test-token"));
    let session = request(
        &[("cookie", "other=x; scarlett_session=session-token")],
        "localhost",
        None,
    );
    assert_eq!(session_token(&session.headers()), Some("session-token"));
    assert_eq!(hash_token("test-token").len(), 32);
    assert!(tokens_equal("test-token", "test-token"));
    assert!(!tokens_equal("test-token", "other-token"));
}

#[test]
fn malformed_or_wrong_kind_credentials_are_not_local_fallbacks() {
    for authorization in ["Basic abc", "Bearer", "Bearer ", "bearer token"] {
        let request = request(
            &[("authorization", authorization)],
            "localhost:4111",
            Some("http://localhost:4111"),
        );
        assert!(
            bearer_token(&request.headers()).is_none(),
            "{authorization}"
        );
        assert!(ResolveInput::extract(&request).malformed_credential);
    }
    let unrelated_cookie = request(
        &[("cookie", "theme=dark")],
        "localhost:4111",
        Some("http://localhost:4111"),
    );
    assert!(!has_explicit_credential(&unrelated_cookie));
    assert!(!ResolveInput::extract(&unrelated_cookie).malformed_credential);
    let empty_session = request(
        &[("cookie", "scarlett_session=")],
        "localhost:4111",
        Some("http://localhost:4111"),
    );
    assert!(ResolveInput::extract(&empty_session).malformed_credential);
    let mut remote = request(&[], "localhost:4111", Some("http://localhost:4111"));
    remote
        .extensions_mut()
        .insert(crate::connection_metadata::ConnectionMetadata::new(
            std::net::SocketAddr::new(std::net::IpAddr::from([192, 0, 2, 1]), 12345),
            std::net::SocketAddr::new(std::net::IpAddr::from([127, 0, 0, 1]), 4111),
        ));
    assert!(!ResolveInput::extract(&remote).local);
}

fn local_request_from_loopback(headers: &[(&str, &str)], method: &str, path: &str) -> Request {
    let mut builder = Request::builder()
        .extension(crate::connection_metadata::loopback())
        .method(method)
        .uri(path)
        .header("host", "127.0.0.1:4111");
    for (name, value) in headers {
        builder = builder.header(*name, *value);
    }
    let mut request = builder.body(Body::empty()).expect("valid request");
    request
        .extensions_mut()
        .insert(crate::connection_metadata::ConnectionMetadata::new(
            std::net::SocketAddr::new(std::net::IpAddr::from([127, 0, 0, 1]), 12345),
            std::net::SocketAddr::new(std::net::IpAddr::from([127, 0, 0, 1]), 4111),
        ));
    request
}

#[test]
fn browser_api_get_without_origin_resolves_local_only_for_same_origin_reads() {
    for path in [
        "/api/v1/system/info",
        "/api/v1/runs",
        "/api/workflows",
        "/api/v1/runs?page[limit]=25",
    ] {
        let request =
            local_request_from_loopback(&[("sec-fetch-site", "same-origin")], "GET", path);
        assert!(ResolveInput::extract(&request).local, "GET {path}");
    }
    for (method, path) in [
        ("POST", "/api/v1/runs"),
        ("DELETE", "/api/v1/runs/not-a-run"),
        ("GET", "/web/factory/projects"),
        ("GET", "/ready"),
    ] {
        let request =
            local_request_from_loopback(&[("sec-fetch-site", "same-origin")], method, path);
        assert!(!ResolveInput::extract(&request).local, "{method} {path}");
    }
    for headers in [
        vec![],
        vec![("sec-fetch-site", "cross-site")],
        vec![
            ("sec-fetch-site", "same-origin"),
            ("forwarded", "host=example.com"),
        ],
        vec![
            ("sec-fetch-site", "same-origin"),
            ("x-forwarded-for", "127.0.0.1"),
        ],
        vec![
            ("sec-fetch-site", "same-origin"),
            ("origin", "http://example.com"),
        ],
    ] {
        let request = local_request_from_loopback(&headers, "GET", "/api/v1/runs");
        assert!(!ResolveInput::extract(&request).local, "{headers:?}");
    }
}

#[test]
fn browser_api_fallback_never_overrides_explicit_credential_mismatch() {
    for headers in [
        vec![("authorization", "Basic **redacted**")],
        vec![("authorization", "Bearer")],
        vec![("cookie", "scarlett_session=")],
    ] {
        let mut all = headers;
        all.push(("sec-fetch-site", "same-origin"));
        let request = local_request_from_loopback(&all, "GET", "/api/v1/runs");
        let input = ResolveInput::extract(&request);
        assert!(input.malformed_credential, "{all:?}");
        assert!(!input.local, "{all:?}");
    }
}

#[test]
fn worker_token_is_refused_for_another_run() {
    let run_a = Uuid::new_v4();
    let principal = ApiPrincipal::new(
        "org",
        "worker",
        vec![Uuid::new_v4()],
        None,
        PrincipalKind::Worker {
            credential_id: Uuid::nil(),
            run_id: run_a,
        },
    );
    assert!(principal.require_worker_run(run_a).is_ok());
    assert_eq!(
        principal
            .require_worker_run(Uuid::new_v4())
            .unwrap_err()
            .status(),
        axum::http::StatusCode::FORBIDDEN
    );
}

#[test]
fn worker_dispatch_is_an_allowlist_of_own_run_operations() {
    let run_a = Uuid::new_v4();
    let run_b = Uuid::new_v4();
    let principal = ApiPrincipal::new(
        "org",
        "worker",
        vec![Uuid::new_v4()],
        None,
        PrincipalKind::Worker {
            credential_id: Uuid::nil(),
            run_id: run_a,
        },
    );
    for (method, path) in [
        (Method::GET, format!("/api/v1/runs/{run_a}")),
        (Method::GET, format!("/api/logs/{run_a}")),
        (Method::POST, format!("/api/v1/runs/{run_a}/petri/open")),
        (Method::POST, format!("/api/v1/runs/{run_a}/petri/release")),
        (
            Method::GET,
            format!("/api/v1/runs/{run_a}/petri/logs/log/records"),
        ),
        (
            Method::POST,
            format!("/api/v1/runs/{run_a}/petri/logs/log/records"),
        ),
        (Method::POST, format!("/api/v1/runs/{run_a}/petri/blobs")),
        (
            Method::GET,
            format!("/api/v1/runs/{run_a}/petri/blobs/hash"),
        ),
        (
            Method::GET,
            format!("/api/v1/runs/{run_a}/petri/platform-records"),
        ),
        (
            Method::POST,
            format!("/api/v1/runs/{run_a}/petri/platform-records"),
        ),
        (Method::POST, format!("/api/v1/runs/{run_a}/blobs")),
        (Method::GET, format!("/api/v1/runs/{run_a}/blobs/hash")),
        (
            Method::PUT,
            format!("/api/v1/runs/{run_a}/artifacts/content/digest"),
        ),
        (Method::GET, format!("/api/v1/runs/{run_a}/artifacts")),
        (
            Method::GET,
            format!("/api/v1/runs/{run_a}/artifacts/download"),
        ),
        (
            Method::GET,
            format!("/api/v1/runs/{run_a}/stages/stage/artifacts"),
        ),
        (
            Method::GET,
            format!("/api/v1/runs/{run_a}/stages/stage/artifacts/download"),
        ),
    ] {
        assert!(
            principal.confine_worker_dispatch(&method, &path).is_ok(),
            "{method} {path}"
        );
    }
    for (method, path) in [
        (Method::GET, format!("/api/v1/runs/{run_b}")),
        (Method::GET, format!("/api/logs/{run_b}")),
        (Method::POST, format!("/api/v1/runs/{run_b}/petri/open")),
        (Method::PATCH, format!("/api/v1/runs/{run_a}")),
        (Method::DELETE, format!("/api/v1/runs/{run_a}")),
        (Method::POST, format!("/api/v1/runs/{run_a}/approve")),
        (Method::POST, format!("/api/v1/runs/{run_a}/start")),
        (Method::GET, format!("/api/v1/runs/{run_a}/logs")),
        (Method::GET, format!("/api/v1/runs/{run_a}/state")),
        (Method::GET, format!("/api/v1/runs/{run_a}/sessions")),
        (Method::GET, format!("/api/v1/runs/{run_a}/terminal")),
        (Method::GET, format!("/api/v1/runs/{run_a}/preview")),
        (Method::GET, format!("/api/v1/runs/{run_a}/ssh")),
        (Method::GET, format!("/api/v1/runs/{run_a}/sandbox")),
        (Method::GET, "/api/v1/runs".to_owned()),
        (Method::GET, "/api/v1/settings".to_owned()),
        (Method::GET, "/api/v1/secrets".to_owned()),
    ] {
        assert_eq!(
            principal
                .confine_worker_dispatch(&method, &path)
                .unwrap_err()
                .status(),
            axum::http::StatusCode::FORBIDDEN,
            "{method} {path}"
        );
    }
}

#[test]
fn worker_dispatch_refuses_non_canonical_paths() {
    let run_a = Uuid::new_v4();
    let principal = ApiPrincipal::new(
        "org",
        "worker",
        vec![Uuid::new_v4()],
        None,
        PrincipalKind::Worker {
            credential_id: Uuid::nil(),
            run_id: run_a,
        },
    );
    let canonical = format!("/api/v1/runs/{run_a}");
    assert!(
        principal
            .confine_worker_dispatch(&Method::GET, &canonical)
            .is_ok()
    );
    for path in [
        format!("/api/v1/runs/{run_a}/"),
        format!("/api//v1/runs/{run_a}"),
        format!("//api/v1/runs/{run_a}"),
        format!("/API/v1/runs/{run_a}"),
        format!("/api/V1/runs/{run_a}"),
        format!("/api/v1/Runs/{run_a}"),
        format!("/api/v1/runs/{run_a}%2F"),
        format!("/api/v1/runs/{run_a}%2fpetri%2Fopen"),
        format!("/api/v1/runs/{run_a}/petri%2Fopen"),
        format!("/api/v1/runs/{run_a}/petri//open"),
        format!("/api/v1/runs/{run_a}/petri/%6Fpen"),
        format!("/api/v1/runs/{run_a}/petri/%ZZ"),
        format!("/api/v1/runs/{run_a}/petri/open/"),
        format!("/api/v1/runs/not-a-run"),
        format!("/api/v1/runs/{run_a}/runs/{run_a}"),
        format!("/api/v1/runs"),
        format!("/api/logs/{run_a}/"),
        format!("/api/logs/{run_a}/extra"),
        "api/v1/runs".to_owned(),
        "/".to_owned(),
        String::new(),
    ] {
        assert_eq!(
            principal
                .confine_worker_dispatch(&Method::GET, &path)
                .unwrap_err()
                .status(),
            axum::http::StatusCode::FORBIDDEN,
            "{path}"
        );
    }
    for method in [Method::POST, Method::PUT, Method::DELETE, Method::HEAD] {
        assert_eq!(
            principal
                .confine_worker_dispatch(&method, &canonical)
                .unwrap_err()
                .status(),
            axum::http::StatusCode::FORBIDDEN,
            "{method} {canonical}"
        );
    }
}

#[test]
fn run_tools_worker_may_only_create_and_start_runs() {
    let run_id = Uuid::new_v4();
    let other = Uuid::new_v4();
    let mut principal = ApiPrincipal::new(
        "org",
        "worker",
        vec![Uuid::new_v4()],
        None,
        PrincipalKind::Worker {
            credential_id: Uuid::nil(),
            run_id,
        },
    );
    assert_eq!(
        principal
            .confine_worker_dispatch(&Method::POST, "/api/v1/runs")
            .unwrap_err()
            .status(),
        axum::http::StatusCode::FORBIDDEN
    );
    principal.run_tools = true;
    for path in [
        "/api/v1/runs".to_owned(),
        format!("/api/v1/runs/{other}/start"),
        format!("/api/v1/runs/{run_id}/start"),
    ] {
        assert!(
            principal
                .confine_worker_dispatch(&Method::POST, &path)
                .is_ok(),
            "POST {path}"
        );
    }
    for (method, path) in [
        (Method::GET, "/api/v1/runs".to_owned()),
        (Method::GET, "/api/v1/runs/resolve".to_owned()),
        (Method::GET, format!("/api/v1/runs/{other}")),
        (Method::PUT, format!("/api/v1/runs/{other}/parent")),
        (Method::DELETE, format!("/api/v1/runs/{other}/parent")),
        (Method::POST, format!("/api/v1/runs/{other}/archive")),
        (Method::POST, format!("/api/v1/runs/{other}/unarchive")),
        (Method::POST, format!("/api/v1/runs/{other}/approve")),
        (Method::POST, format!("/api/v1/runs/{other}/cancel")),
        (Method::PATCH, format!("/api/v1/runs/{other}")),
        (Method::DELETE, format!("/api/v1/runs/{other}")),
        (Method::GET, format!("/api/v1/runs/{other}/settings")),
        (Method::POST, "/api/v1/runs/archive".to_owned()),
        (Method::POST, "/api/v1/runs/unarchive".to_owned()),
        (Method::POST, "/api/v1/runs/delete".to_owned()),
        (Method::GET, format!("/api/v1/runs/{other}/sandbox")),
        (Method::POST, format!("/api/v1/runs/{other}/start/")),
        (Method::POST, format!("/api/v1/runs/{other}/%73tart")),
        (Method::POST, format!("/api/v1/runs/not-a-run/start")),
        (Method::GET, format!("/api/v1/runs/{other}/start")),
    ] {
        assert_eq!(
            principal
                .confine_worker_dispatch(&method, &path)
                .unwrap_err()
                .status(),
            axum::http::StatusCode::FORBIDDEN,
            "{method} {path}"
        );
    }
    assert!(
        principal
            .confine_worker_dispatch(&Method::GET, &format!("/api/v1/runs/{run_id}"))
            .is_ok()
    );
}

#[test]
fn sandbox_inventory_requires_stored_capability_and_exact_get_paths() {
    let run_id = Uuid::new_v4();
    let mut principal = ApiPrincipal::new(
        "org",
        "worker",
        vec![Uuid::new_v4()],
        None,
        PrincipalKind::Worker {
            credential_id: Uuid::nil(),
            run_id,
        },
    );
    assert_eq!(
        principal.require_sandbox_inventory().unwrap_err().status(),
        axum::http::StatusCode::FORBIDDEN
    );
    assert_eq!(
        principal
            .confine_worker_dispatch(&Method::GET, "/api/v1/sandboxes")
            .unwrap_err()
            .status(),
        axum::http::StatusCode::FORBIDDEN
    );
    principal.sandbox_inventory = true;
    assert!(principal.require_sandbox_inventory().is_ok());
    for path in ["/api/v1/sandboxes", "/api/v1/sandboxes/provider-native-id"] {
        assert!(
            principal
                .confine_worker_dispatch(&Method::GET, path)
                .is_ok(),
            "{path}"
        );
        for method in [Method::HEAD, Method::POST, Method::PUT, Method::DELETE] {
            assert_eq!(
                principal
                    .confine_worker_dispatch(&method, path)
                    .unwrap_err()
                    .status(),
                axum::http::StatusCode::FORBIDDEN,
                "{method} {path}"
            );
        }
    }
    for path in [
        "/api/v1/sandboxes/",
        "/api/v1/sandboxes/id/extra",
        "/api/v1/sandboxes/%2F",
        "/api/v1/sandboxes/%ZZ",
        &format!("/api/v1/sandboxes/id/runs/{run_id}"),
    ] {
        assert_eq!(
            principal
                .confine_worker_dispatch(&Method::GET, path)
                .unwrap_err()
                .status(),
            axum::http::StatusCode::FORBIDDEN,
            "{path}"
        );
    }
    assert_eq!(
        principal.require_user().unwrap_err().status(),
        axum::http::StatusCode::FORBIDDEN
    );
    for kind in [
        PrincipalKind::Local,
        PrincipalKind::Session {
            credential_id: Uuid::nil(),
        },
        PrincipalKind::Token {
            credential_id: Uuid::nil(),
        },
    ] {
        let user = ApiPrincipal::new("org", "user", vec![Uuid::new_v4()], None, kind);
        assert!(user.require_user().is_ok());
        assert!(user.require_sandbox_inventory().is_ok());
    }
}

#[test]
fn workers_are_refused_every_run_scoped_sandbox_operation() {
    let run_id = Uuid::new_v4();
    let mut principal = ApiPrincipal::new(
        "org",
        "worker",
        vec![Uuid::new_v4()],
        None,
        PrincipalKind::Worker {
            credential_id: Uuid::nil(),
            run_id,
        },
    );
    principal.sandbox_inventory = true;
    for suffix in [
        "preview",
        "ssh",
        "sandbox",
        "sandbox/services",
        "sandbox/files",
        "sandbox/file",
        "sandbox/vnc",
    ] {
        for method in [Method::GET, Method::POST, Method::PUT] {
            let path = format!("/api/v1/runs/{run_id}/{suffix}");
            assert_eq!(
                principal
                    .confine_worker_dispatch(&method, &path)
                    .unwrap_err()
                    .status(),
                axum::http::StatusCode::FORBIDDEN,
                "{method} {path}"
            );
        }
    }
    let encoded = format!("/api/v1/runs/{run_id}/sandbox/%66iles");
    assert_eq!(
        principal
            .confine_worker_dispatch(&Method::GET, &encoded)
            .unwrap_err()
            .status(),
        axum::http::StatusCode::FORBIDDEN
    );
    for path in [
        format!("/api/v1/runs/{run_id}/logs"),
        format!("/api/v1/runs/{run_id}/sandboxish"),
        format!("/api/v1/runs/{run_id}/sandbox/files/extra"),
        format!("/api/v1/runs/{run_id}/terminal"),
        format!("/api/v1/runs/{run_id}/sessions"),
    ] {
        assert_eq!(
            principal
                .confine_worker_dispatch(&Method::GET, &path)
                .unwrap_err()
                .status(),
            axum::http::StatusCode::FORBIDDEN,
            "{path}"
        );
    }
    assert!(
        principal
            .confine_worker_dispatch(&Method::GET, &format!("/api/v1/runs/{run_id}"))
            .is_ok()
    );
}

#[test]
fn crockford_run_ids_round_trip_through_worker_confinement() {
    let run_id = Uuid::from_u128(0x0123_4567_89ab_cdef_0123_4567_89ab_cdef);
    let mut encoded = String::new();
    let mut value = run_id.as_u128();
    for _ in 0..26 {
        const ALPHABET: &[u8; 32] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";
        encoded.push(ALPHABET[(value & 31) as usize] as char);
        value >>= 5;
    }
    assert_eq!(value, 0);
    let encoded = encoded.chars().rev().collect::<String>();
    let principal = ApiPrincipal::new(
        "org",
        "worker",
        vec![Uuid::new_v4()],
        None,
        PrincipalKind::Worker {
            credential_id: Uuid::nil(),
            run_id,
        },
    );
    assert!(
        principal
            .confine_worker_dispatch(&Method::GET, &format!("/api/v1/runs/{encoded}"))
            .is_ok()
    );
    assert!(
        principal
            .confine_worker_dispatch(
                &Method::GET,
                &format!("/api/v1/runs/{}", encoded.to_lowercase())
            )
            .is_ok()
    );
}

#[test]
fn generated_tokens_have_256_bits_of_randomness() {
    let first = generate_token().unwrap_or_else(|error| panic!("token: {error}"));
    let second = generate_token().unwrap_or_else(|error| panic!("token: {error}"));
    assert_eq!(first.len(), 43);
    assert_ne!(first, second);
}
