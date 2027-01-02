use super::{browser_read, local_read, local_request};
use axum::body::Body;
use axum::extract::Request;

const PROJECT: &str = "/web/factory/projects/a1000000-0000-4000-8000-000000000001";

fn browser_request(method: &str, path: &str, host: &str) -> Request {
    Request::builder()
        .method(method)
        .uri(path)
        .header("host", host)
        .header("sec-fetch-site", "same-origin")
        .body(Body::empty())
        .expect("valid request")
}

#[test]
fn browser_read_accepts_only_the_three_project_read_paths() {
    for tail in ["run-queue", "session-rows", "work-items"] {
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
        .method("GET")
        .uri(&path)
        .header("host", "127.0.0.1:4111")
        .body(Body::empty())
        .expect("valid request");
    assert!(!browser_read(&missing));

    for site in ["cross-site", "same-site", "none"] {
        let request = Request::builder()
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
    ] {
        let request = Request::builder()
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
        .method("GET")
        .uri(&path)
        .header("host", "127.0.0.1:4111")
        .header("host", "example.com")
        .header("sec-fetch-site", "same-origin")
        .body(Body::empty())
        .expect("valid request");
    assert!(!browser_read(&repeated_host));

    let https_uri = Request::builder()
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
        .method("GET")
        .uri(format!("{PROJECT}/run-queue"))
        .header("sec-fetch-site", "same-origin")
        .body(Body::empty())
        .expect("valid request");
    assert!(!browser_read(&missing_host));

    let mismatched_authority = Request::builder()
        .method("GET")
        .uri(format!("http://127.0.0.1:4112{PROJECT}/run-queue"))
        .header("host", "127.0.0.1:4111")
        .header("sec-fetch-site", "same-origin")
        .body(Body::empty())
        .expect("valid request");
    assert!(!browser_read(&mismatched_authority));
}

#[test]
fn local_request_still_requires_origin_without_browser_proof() {
    let path = format!("{PROJECT}/run-queue");
    let no_origin = browser_request("GET", &path, "127.0.0.1:4111");
    assert!(!local_request(&no_origin));
    assert!(browser_read(&no_origin));
    assert!(local_read(&no_origin));

    let no_fetch_proof = Request::builder()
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
