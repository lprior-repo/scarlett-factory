#![forbid(unsafe_code)]

use axum::extract::{Extension, Request, State};
use axum::http::{Method, StatusCode};
use axum::response::Response;
use serde_json::json;

use super::{ProjectReads, factory_disabled_integrations, native_json, native_raw_json};
use crate::original::{self, Original};

pub(super) async fn handle(
    State(original): State<Original>,
    Extension(storage): Extension<ProjectReads>,
    request: Request,
) -> Response {
    let path = request.uri().path();
    if registered(path, storage.integrations) {
        return original::proxy(State(original), request).await;
    }
    let method = request.method().clone();
    let headers = request.headers().clone();
    if integration_status_subpath(path) {
        return super::factory_route_registry::no_route_response(&method, path, &headers);
    }
    match body(path, &method) {
        Some(body) => native_raw_json(StatusCode::OK, body, &headers),
        None => native_json(
            StatusCode::NOT_FOUND,
            json!({"error":"Not Found"}),
            &headers,
        ),
    }
}

fn registered(path: &str, integrations: &[&'static str]) -> bool {
    let integration = match path {
        "/web/linear/status" => "linear",
        "/web/jira/status" => "jira",
        "/web/channel-accounts" => "slack",
        _ => return false,
    };
    integrations.contains(&integration)
}

fn integration_status_subpath(path: &str) -> bool {
    path.starts_with("/web/linear/status/")
        || path.starts_with("/web/jira/status/")
        || path.starts_with("/web/channel-accounts/")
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

    fn storage(integrations: &'static [&'static str]) -> ProjectReads {
        ProjectReads {
            pool: sqlx::PgPool::connect_lazy(
                "postgres://factory:factory@127.0.0.1:54339/scarlett_rust_parity",
            )
            .expect("lazy pool"),
            split_window: crate::units::SplitWindow::default(),
            integrations,
            session_repository_registered: false,
            native_features: false,
            mcp_configuration: None,
            cold_session_integrations: None,
            cold_run_queue: false,
            sandbox_env_key: crate::units::SandboxEnvKey::from_config(
                "AQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQE=",
            )
            .expect("synthetic key"),
            cold_model_catalog: false,
            catalog_state: crate::catalog_environment::CatalogState::Unavailable,
            provider_check_client: reqwest::Client::new(),
            gitlab: None,
            github_webhook_secret: String::new(),
            github_app: None,
            gitlab_webhook_secret: String::new(),
            local_factory_settings: false,
        }
    }

    async fn get(
        method: Method,
        path: &str,
        headers: &[(&str, &str)],
        integrations: &'static [&'static str],
    ) -> (StatusCode, HeaderMap, Vec<u8>) {
        let mut builder = Request::builder().method(method).uri(path);
        for (key, value) in headers {
            builder = builder.header(*key, *value);
        }
        let response = handle(
            State(Original::Disabled),
            Extension(storage(integrations)),
            builder.body(Body::empty()).expect("valid request"),
        )
        .await;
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
                    &[],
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
            let (status, _, bytes) = get(Method::POST, &format!("/web{path}"), &[], &[]).await;
            assert_eq!(status, StatusCode::NOT_FOUND, "{path}");
            assert_eq!(bytes, br#"{"error":"Not Found"}"#);
            let (status, headers, _) =
                get(Method::GET, &format!("/web{path}/"), &[], &[]).await;
            assert_eq!(status, StatusCode::OK, "{path}/");
            assert_eq!(
                headers
                    .get(axum::http::header::CONTENT_TYPE)
                    .and_then(|value| value.to_str().ok()),
                Some("text/html"),
                "{path}/"
            );
        }
        let (status, _, _) = get(Method::GET, "/web/github/status", &[], &[]).await;
        assert_eq!(status, StatusCode::NOT_FOUND);
    }

    const LINEAR_ONLY: &[&str] = &["linear"];
    const JIRA_ONLY: &[&str] = &["jira"];
    const SLACK_ONLY: &[&str] = &["slack"];

    #[tokio::test]
    async fn a_registered_integration_never_receives_the_static_body() {
        for (path, integrations) in [
            ("/web/linear/status", LINEAR_ONLY),
            ("/web/jira/status", JIRA_ONLY),
            ("/web/channel-accounts", SLACK_ONLY),
        ] {
            let (status, _, bytes) = get(Method::GET, path, &[], integrations).await;
            assert_eq!(status, StatusCode::NOT_IMPLEMENTED, "{path}");
            assert_eq!(bytes, br#"{"error":"native_route_unavailable"}"#, "{path}");
        }
    }

    #[tokio::test]
    async fn a_trailing_slash_json_request_receives_the_original_not_found() {
        let (status, headers, bytes) = get(
            Method::GET,
            "/web/channel-accounts/",
            &[("accept", "application/json")],
            &[],
        )
        .await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        assert_eq!(bytes, b"404 Not Found");
        assert_eq!(
            headers
                .get(axum::http::header::VARY)
                .and_then(|value| value.to_str().ok()),
            Some("Origin"),
        );
    }
}
