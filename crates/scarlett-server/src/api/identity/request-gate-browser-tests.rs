use super::{browser_api_read, browser_read, local_read, local_request};
use axum::body::Body;
use axum::extract::Request;

const PROJECT: &str = "/web/factory/projects/a1000000-0000-4000-8000-000000000001";

fn browser_request(method: &str, path: &str, host: &str) -> Request {
    Request::builder()
        .extension(crate::connection_metadata::loopback())
        .method(method)
        .uri(path)
        .header("host", host)
        .header("sec-fetch-site", "same-origin")
        .body(Body::empty())
        .expect("valid request")
}

#[test]
fn browser_read_accepts_only_the_allowlisted_project_read_paths() {
    for tail in [
        "run-queue",
        "session-rows",
        "work-items",
        "audit",
        "attention",
        "health/thresholds",
        "metrics",
        "daily",
        "goals",
    ] {
        let path = format!("{PROJECT}/{tail}");
        assert!(
            browser_read(&browser_request("GET", &path, "127.0.0.1:4111")),
            "GET {tail} must be readable with browser fetch proof"
        );
        assert!(
            browser_read(&browser_request("HEAD", &path, "127.0.0.1:4111")),
            "HEAD {tail} must be readable with browser fetch proof"
        );
        let query = format!("{path}?sort=updated&since=1");
        assert!(
            browser_read(&browser_request("GET", &query, "127.0.0.1:4111")),
            "query strings must not change path matching for {tail}"
        );
    }
}

#[test]
fn browser_read_accepts_ipv4_and_ipv6_loopback_without_origin() {
    let path = format!("{PROJECT}/run-queue");
    for host in ["127.0.0.1:4111", "localhost:4111", "[::1]:4111"] {
        assert!(
            browser_read(&browser_request("GET", &path, host)),
            "loopback host {host} must be accepted"
        );
    }
    let absolute = Request::builder()
        .extension(crate::connection_metadata::loopback())
        .method("GET")
        .uri(format!("http://127.0.0.1:4111{path}"))
        .header("host", "127.0.0.1:4111")
        .header("sec-fetch-site", "same-origin")
        .body(Body::empty())
        .expect("valid request");
    assert!(browser_read(&absolute));
}

#[test]
fn browser_read_applies_the_full_origin_comparison_when_origin_is_present() {
    let path = format!("{PROJECT}/work-items");
    let matching = Request::builder()
        .extension(crate::connection_metadata::loopback())
        .method("GET")
        .uri(&path)
        .header("host", "127.0.0.1:4111")
        .header("origin", "http://127.0.0.1:4111")
        .header("sec-fetch-site", "same-origin")
        .body(Body::empty())
        .expect("valid request");
    assert!(browser_read(&matching));

    for origin in [
        "http://localhost:4111",
        "http://127.0.0.1:9999",
        "https://127.0.0.1:4111",
        "http://example.com",
        "null",
    ] {
        let mismatched = Request::builder()
            .extension(crate::connection_metadata::loopback())
            .method("GET")
            .uri(&path)
            .header("host", "127.0.0.1:4111")
            .header("origin", origin)
            .header("sec-fetch-site", "same-origin")
            .body(Body::empty())
            .expect("valid request");
        assert!(
            !browser_read(&mismatched),
            "Origin {origin} must not authorize a browser read"
        );
    }
}

#[test]
fn browser_read_requires_exactly_one_same_origin_fetch_site() {
    let path = format!("{PROJECT}/session-rows");
    let missing = Request::builder()
        .extension(crate::connection_metadata::loopback())
        .method("GET")
        .uri(&path)
        .header("host", "127.0.0.1:4111")
        .body(Body::empty())
        .expect("valid request");
    assert!(!browser_read(&missing));

    for site in ["cross-site", "same-site", "none"] {
        let request = Request::builder()
            .extension(crate::connection_metadata::loopback())
            .method("GET")
            .uri(&path)
            .header("host", "127.0.0.1:4111")
            .header("sec-fetch-site", site)
            .body(Body::empty())
            .expect("valid request");
        assert!(
            !browser_read(&request),
            "Sec-Fetch-Site {site} must be refused"
        );
    }

    let repeated = Request::builder()
        .extension(crate::connection_metadata::loopback())
        .method("GET")
        .uri(&path)
        .header("host", "127.0.0.1:4111")
        .header("sec-fetch-site", "same-origin")
        .header("sec-fetch-site", "same-origin")
        .body(Body::empty())
        .expect("valid request");
    assert!(!browser_read(&repeated));
}

#[test]
fn browser_read_rejects_forwarded_header_ambiguity() {
    let path = format!("{PROJECT}/run-queue");
    for (name, value) in [
        ("forwarded", "for=127.0.0.1;host=127.0.0.1:4111;proto=http"),
        ("x-forwarded-host", "127.0.0.1:4111"),
        ("x-forwarded-proto", "http"),
        ("x-forwarded-proto", "https"),
        ("x-forwarded-for", "127.0.0.1"),
    ] {
        let request = Request::builder()
            .extension(crate::connection_metadata::loopback())
            .method("GET")
            .uri(&path)
            .header("host", "127.0.0.1:4111")
            .header("sec-fetch-site", "same-origin")
            .header(name, value)
            .body(Body::empty())
            .expect("valid request");
        assert!(
            !browser_read(&request),
            "{name}: {value} must never authorize a browser read"
        );
    }

    let forwarded_with_valid_origin = Request::builder()
        .extension(crate::connection_metadata::loopback())
        .method("GET")
        .uri(&path)
        .header("host", "127.0.0.1:4111")
        .header("origin", "http://127.0.0.1:4111")
        .header("sec-fetch-site", "same-origin")
        .header("x-forwarded-proto", "http")
        .body(Body::empty())
        .expect("valid request");
    assert!(!browser_read(&forwarded_with_valid_origin));
    assert!(!local_read(&forwarded_with_valid_origin));
    assert!(local_request(&forwarded_with_valid_origin));
}

#[test]
fn browser_read_rejects_non_loopback_hosts_and_ambiguous_host_headers() {
    let path = format!("{PROJECT}/work-items");
    for host in ["example.com", "192.168.1.20:4111", "[::2]:4111"] {
        assert!(
            !browser_read(&browser_request("GET", &path, host)),
            "non-loopback host {host} must be refused"
        );
    }

    let repeated_host = Request::builder()
        .extension(crate::connection_metadata::loopback())
        .method("GET")
        .uri(&path)
        .header("host", "127.0.0.1:4111")
        .header("host", "example.com")
        .header("sec-fetch-site", "same-origin")
        .body(Body::empty())
        .expect("valid request");
    assert!(!browser_read(&repeated_host));

    let https_uri = Request::builder()
        .extension(crate::connection_metadata::loopback())
        .method("GET")
        .uri(format!("https://127.0.0.1:4111{path}"))
        .header("host", "127.0.0.1:4111")
        .header("sec-fetch-site", "same-origin")
        .body(Body::empty())
        .expect("valid request");
    assert!(!browser_read(&https_uri));
}

#[test]
fn browser_read_does_not_widen_other_routes_or_methods() {
    for path in [
        format!("{PROJECT}/work-items/starters"),
        format!("{PROJECT}/work-items/activity"),
        format!("{PROJECT}/work-items/filter-options"),
        format!("{PROJECT}/session-activity"),
        format!("{PROJECT}/decisions"),
        format!("{PROJECT}/skills"),
        format!("{PROJECT}/audit/extra"),
        "/web/config/default-model".to_owned(),
        "/web/factory/projects".to_owned(),
    ] {
        assert!(
            !browser_read(&browser_request("GET", &path, "127.0.0.1:4111")),
            "GET {path} must keep the old gate"
        );
    }
    let path = format!("{PROJECT}/work-items");
    assert!(!browser_read(&browser_request(
        "POST",
        &path,
        "127.0.0.1:4111"
    )));
    assert!(!browser_read(&browser_request(
        "PUT",
        &path,
        "127.0.0.1:4111"
    )));
}

#[test]
fn browser_read_requires_the_exact_raw_route_and_host() {
    for path in [
        format!("{PROJECT}/%72un-queue"),
        format!("{PROJECT}/run-queue/"),
        format!("{PROJECT}//run-queue"),
        format!("{PROJECT}/run-queue%2Fextra"),
    ] {
        assert!(
            !browser_read(&browser_request("GET", &path, "127.0.0.1:4111")),
            "non-exact path {path} must not be widened"
        );
    }
    let missing_host = Request::builder()
        .extension(crate::connection_metadata::loopback())
        .method("GET")
        .uri(format!("{PROJECT}/run-queue"))
        .header("sec-fetch-site", "same-origin")
        .body(Body::empty())
        .expect("valid request");
    assert!(!browser_read(&missing_host));

    let mismatched_authority = Request::builder()
        .extension(crate::connection_metadata::loopback())
        .method("GET")
        .uri(format!("http://127.0.0.1:4112{PROJECT}/run-queue"))
        .header("host", "127.0.0.1:4111")
        .header("sec-fetch-site", "same-origin")
        .body(Body::empty())
        .expect("valid request");
    assert!(!browser_read(&mismatched_authority));
}

#[test]
fn browser_api_read_accepts_get_on_api_paths_without_origin() {
    for path in [
        "/api/workflows",
        "/api/workflows?partial=true",
        "/api/v1/system/info",
        "/api/v1/runs?page[limit]=25",
    ] {
        for host in ["127.0.0.1:4111", "localhost:4111", "[::1]:4111"] {
            assert!(
                browser_api_read(&browser_request("GET", path, host)),
                "GET {path} on {host} must be readable with browser fetch proof"
            );
        }
    }
    let absolute = Request::builder()
        .extension(crate::connection_metadata::loopback())
        .method("GET")
        .uri("http://127.0.0.1:4111/api/v1/system/info")
        .header("host", "127.0.0.1:4111")
        .header("sec-fetch-site", "same-origin")
        .body(Body::empty())
        .expect("valid request");
    assert!(browser_api_read(&absolute));
}

#[test]
fn browser_api_read_refuses_mutations_and_non_api_paths() {
    for method in ["HEAD", "POST", "PUT", "PATCH", "DELETE", "OPTIONS", "QUERY"] {
        assert!(
            !browser_api_read(&browser_request(method, "/api/v1/runs", "127.0.0.1:4111")),
            "{method} must not be widened"
        );
    }
    for path in [
        "/api",
        "/apix/v1/runs",
        "/web/factory/projects",
        "/web/factory/projects/a1000000-0000-4000-8000-000000000001/run-queue",
        "/ready",
    ] {
        assert!(
            !browser_api_read(&browser_request("GET", path, "127.0.0.1:4111")),
            "GET {path} is outside the API read proof"
        );
    }
}

#[test]
fn browser_api_read_requires_unique_same_origin_proof_and_loopback_host() {
    for site in ["cross-site", "same-site", "none"] {
        let request = Request::builder()
            .extension(crate::connection_metadata::loopback())
            .method("GET")
            .uri("/api/v1/runs")
            .header("host", "127.0.0.1:4111")
            .header("sec-fetch-site", site)
            .body(Body::empty())
            .expect("valid request");
        assert!(!browser_api_read(&request), "Sec-Fetch-Site {site}");
    }
    let missing = Request::builder()
        .extension(crate::connection_metadata::loopback())
        .method("GET")
        .uri("/api/v1/runs")
        .header("host", "127.0.0.1:4111")
        .body(Body::empty())
        .expect("valid request");
    assert!(!browser_api_read(&missing));

    let repeated = Request::builder()
        .extension(crate::connection_metadata::loopback())
        .method("GET")
        .uri("/api/v1/runs")
        .header("host", "127.0.0.1:4111")
        .header("sec-fetch-site", "same-origin")
        .header("sec-fetch-site", "same-origin")
        .body(Body::empty())
        .expect("valid request");
    assert!(!browser_api_read(&repeated));

    for host in ["example.com", "192.168.1.20:4111", "[::2]:4111"] {
        assert!(
            !browser_api_read(&browser_request("GET", "/api/v1/runs", host)),
            "non-loopback host {host} must be refused"
        );
    }
}

#[test]
fn browser_api_read_rejects_forwarding_and_mismatched_origins() {
    for name in [
        "forwarded",
        "x-forwarded-host",
        "x-forwarded-proto",
        "x-forwarded-for",
    ] {
        let request = Request::builder()
            .extension(crate::connection_metadata::loopback())
            .method("GET")
            .uri("/api/v1/runs")
            .header("host", "127.0.0.1:4111")
            .header("sec-fetch-site", "same-origin")
            .header(name, "127.0.0.1")
            .body(Body::empty())
            .expect("valid request");
        assert!(!browser_api_read(&request), "{name} must refuse the read");
    }
    for origin in [
        "https://example.com",
        "http://127.0.0.1:9999",
        "https://127.0.0.1:4111",
        "null",
    ] {
        let request = Request::builder()
            .extension(crate::connection_metadata::loopback())
            .method("GET")
            .uri("/api/v1/runs")
            .header("host", "127.0.0.1:4111")
            .header("origin", origin)
            .header("sec-fetch-site", "same-origin")
            .body(Body::empty())
            .expect("valid request");
        assert!(
            !browser_api_read(&request),
            "Origin {origin} must be refused"
        );
    }
    let matching = Request::builder()
        .extension(crate::connection_metadata::loopback())
        .method("GET")
        .uri("/api/v1/runs")
        .header("host", "127.0.0.1:4111")
        .header("origin", "http://127.0.0.1:4111")
        .header("sec-fetch-site", "same-origin")
        .body(Body::empty())
        .expect("valid request");
    assert!(browser_api_read(&matching));

    let repeated_host = Request::builder()
        .extension(crate::connection_metadata::loopback())
        .method("GET")
        .uri("/api/v1/runs")
        .header("host", "127.0.0.1:4111")
        .header("host", "example.com")
        .header("sec-fetch-site", "same-origin")
        .body(Body::empty())
        .expect("valid request");
    assert!(!browser_api_read(&repeated_host));
    let https_uri = Request::builder()
        .extension(crate::connection_metadata::loopback())
        .method("GET")
        .uri("https://127.0.0.1:4111/api/v1/runs")
        .header("host", "127.0.0.1:4111")
        .header("sec-fetch-site", "same-origin")
        .body(Body::empty())
        .expect("valid request");
    assert!(!browser_api_read(&https_uri));
}

#[test]
fn local_request_still_requires_origin_without_browser_proof() {
    let path = format!("{PROJECT}/run-queue");
    let no_origin = browser_request("GET", &path, "127.0.0.1:4111");
    assert!(!local_request(&no_origin));
    assert!(browser_read(&no_origin));
    assert!(local_read(&no_origin));

    let no_fetch_proof = Request::builder()
        .extension(crate::connection_metadata::loopback())
        .method("GET")
        .uri(&path)
        .header("host", "127.0.0.1:4111")
        .header("origin", "http://127.0.0.1:4111")
        .body(Body::empty())
        .expect("valid request");
    assert!(local_request(&no_fetch_proof));
    assert!(!browser_read(&no_fetch_proof));
    assert!(local_read(&no_fetch_proof));
}
