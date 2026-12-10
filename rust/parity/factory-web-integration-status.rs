#![forbid(unsafe_code)]

use axum::extract::Request;
use axum::http::{Method, StatusCode};
use axum::response::Response;
use serde_json::json;

use super::{factory_disabled_integrations, native_json, native_raw_json};

pub(super) async fn handle(request: Request) -> Response {
    let path = request.uri().path().to_owned();
    let method = request.method().clone();
    let headers = request.headers().clone();
    match body(&path, &method) {
        Some(body) => native_raw_json(StatusCode::OK, body, &headers),
        None => native_json(
            StatusCode::NOT_FOUND,
            json!({"error":"Not Found"}),
            &headers,
        ),
    }
}

fn body(path: &str, method: &Method) -> Option<&'static str> {
    (*method == Method::GET)
        .then(|| factory_disabled_integrations::body(path))
        .flatten()
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::{Body, to_bytes};
    use axum::http::HeaderMap;
    use serde_json::Value;

    const PIN: &str = include_str!("web-integration-status-original.json");

    const PATHS: [&str; 3] = ["/linear/status", "/jira/status", "/channel-accounts"];

    struct Case {
        name: &'static str,
        query: &'static str,
        headers: &'static [(&'static str, &'static str)],
    }

    const CASES: &[Case] = &[
        Case {
            name: "loopback",
            query: "",
            headers: &[],
        },
        Case {
            name: "loopback-json-accept",
            query: "",
            headers: &[("accept", "application/json")],
        },
        Case {
            name: "html-accept",
            query: "",
            headers: &[("accept", "text/html,application/xhtml+xml")],
        },
        Case {
            name: "query-ignored",
            query: "?probe=1",
            headers: &[],
        },
        Case {
            name: "bearer",
            query: "",
            headers: &[("authorization", "Bearer parity-synthetic")],
        },
        Case {
            name: "bearer-foreign-org",
            query: "",
            headers: &[
                ("authorization", "Bearer parity-synthetic"),
                ("x-mastra-organization-id", "other-org"),
            ],
        },
        Case {
            name: "org-header-no-token",
            query: "",
            headers: &[("x-mastra-organization-id", "other-org")],
        },
        Case {
            name: "loopback-origin",
            query: "",
            headers: &[("origin", "http://127.0.0.1:4127")],
        },
        Case {
            name: "external-origin",
            query: "",
            headers: &[("origin", "https://example.test")],
        },
        Case {
            name: "foreign-host",
            query: "",
            headers: &[("host", "scarlett.example")],
        },
        Case {
            name: "foreign-host-html",
            query: "",
            headers: &[("host", "scarlett.example"), ("accept", "text/html")],
        },
        Case {
            name: "foreign-host-external-origin",
            query: "",
            headers: &[
                ("host", "scarlett.example"),
                ("origin", "https://example.test"),
            ],
        },
    ];

    const COMPARED_HEADERS: [&str; 4] = [
        "content-type",
        "vary",
        "access-control-allow-origin",
        "access-control-expose-headers",
    ];

    fn absent_profile() -> Vec<Value> {
        serde_json::from_str::<Value>(PIN).expect("valid capture")["absent"]
            .as_array()
            .expect("absent profile")
            .clone()
    }

    async fn get(
        method: Method,
        path: &str,
        headers: &[(&str, &str)],
    ) -> (StatusCode, HeaderMap, Vec<u8>) {
        let mut builder = Request::builder().method(method).uri(path);
        for (key, value) in headers {
            builder = builder.header(*key, *value);
        }
        let response = handle(builder.body(Body::empty()).expect("valid request")).await;
        let status = response.status();
        let headers = response.headers().clone();
        let bytes = to_bytes(response.into_body(), usize::MAX)
            .await
            .expect("readable body");
        (status, headers, bytes.to_vec())
    }

    #[tokio::test]
    async fn every_recorded_absent_get_matches_the_original() {
        let recorded = absent_profile();
        let served = recorded
            .iter()
            .filter(|case| case["status"] == 200 && case["body"].is_object())
            .collect::<Vec<_>>();
        assert_eq!(served.len(), PATHS.len() * CASES.len());
        for path in PATHS {
            for case in CASES {
                let name = format!("{}:{}", path.trim_start_matches('/'), case.name);
                let expected = served
                    .iter()
                    .find(|case| case["name"] == name)
                    .unwrap_or_else(|| panic!("{name} is recorded"));
                let (status, headers, bytes) = get(
                    Method::GET,
                    &format!("/web{path}{}", case.query),
                    case.headers,
                )
                .await;
                assert_eq!(
                    u64::from(status.as_u16()),
                    expected["status"].as_u64().expect("status"),
                    "{name}"
                );
                assert_eq!(
                    serde_json::from_slice::<Value>(&bytes).expect("JSON body"),
                    expected["body"],
                    "{name}"
                );
                for key in COMPARED_HEADERS {
                    assert_eq!(
                        headers.get(key).and_then(|value| value.to_str().ok()),
                        expected["headers"][key].as_str(),
                        "{name}: {key}"
                    );
                }
            }
        }
    }

    #[tokio::test]
    async fn other_methods_and_paths_never_receive_a_status_body() {
        for path in PATHS {
            let (status, _, bytes) = get(Method::POST, &format!("/web{path}"), &[]).await;
            assert_eq!(status, StatusCode::NOT_FOUND, "{path}");
            assert_eq!(bytes, br#"{"error":"Not Found"}"#);
            let (status, _, bytes) = get(Method::GET, &format!("/web{path}/"), &[]).await;
            assert_eq!(status, StatusCode::NOT_FOUND, "{path}/");
            assert_eq!(bytes, br#"{"error":"Not Found"}"#);
        }
        let (status, _, _) = get(Method::GET, "/web/github/status", &[]).await;
        assert_eq!(status, StatusCode::NOT_FOUND);
    }
}
