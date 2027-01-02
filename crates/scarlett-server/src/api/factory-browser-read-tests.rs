use std::error::Error;

use axum::{
    Router,
    body::Body,
    http::{Method, Request, StatusCode},
};
use replay_db_rs::{ReplayDb, ToolPaths};
use tower::ServiceExt as _;

const HOST: &str = "127.0.0.1:4111";
const PROJECT: &str = "a1000000-0000-4000-8000-000000000001";
const ITEM: &str = "e8000000-0000-4000-8000-000000000001";

fn reads() -> [String; 3] {
    [
        format!("/web/factory/projects/{PROJECT}/run-queue"),
        format!("/web/factory/projects/{PROJECT}/session-rows"),
        format!("/web/factory/projects/{PROJECT}/work-items?workItemId={ITEM}"),
    ]
}

struct Fixture {
    app: Router,
    pool: sqlx::PgPool,
    db: ReplayDb,
}

impl Fixture {
    async fn start() -> Result<Self, Box<dyn Error>> {
        let db = ReplayDb::start(ToolPaths::from_path()?).await?;
        let storage = crate::units::factory_scarlett_api_agent_controller::test_support::storage_at(
            &db.url(),
        );
        crate::fresh_schema::ensure_public_schema(&mut *storage.pool.acquire().await?).await?;
        let pool = storage.pool.clone();
        let app = crate::units::test_app(storage);
        Ok(Self { app, pool, db })
    }

    async fn stop(self) -> Result<(), Box<dyn Error>> {
        let Self { app, pool, db } = self;
        drop(app);
        pool.close().await;
        db.stop().await?;
        Ok(())
    }
}

async fn status(
    app: &Router,
    method: Method,
    path: &str,
    host: &str,
    headers: &[(&str, &str)],
) -> Result<StatusCode, Box<dyn Error>> {
    let mut request = Request::builder()
        .method(method)
        .uri(path)
        .header("host", host);
    for (name, value) in headers {
        request = request.header(*name, *value);
    }
    Ok(app
        .clone()
        .oneshot(request.body(Body::empty())?)
        .await?
        .status())
}

#[tokio::test]
async fn same_origin_browser_reads_reach_the_three_reported_routes() -> Result<(), Box<dyn Error>> {
    let fixture = Fixture::start().await?;
    for path in reads() {
        for host in [HOST, "localhost:4111", "[::1]:4111"] {
            let status = status(
                &fixture.app,
                Method::GET,
                &path,
                host,
                &[("sec-fetch-site", "same-origin")],
            )
            .await?;
            assert_eq!(status, StatusCode::NOT_FOUND, "{host} {path}");
        }
        let head = status(
            &fixture.app,
            Method::HEAD,
            &path,
            HOST,
            &[("sec-fetch-site", "same-origin")],
        )
        .await?;
        assert_eq!(head, StatusCode::NOT_FOUND, "HEAD {path}");
        let origin = format!("http://{HOST}");
        let with_origin = status(
            &fixture.app,
            Method::GET,
            &path,
            HOST,
            &[("sec-fetch-site", "same-origin"), ("origin", origin.as_str())],
        )
        .await?;
        assert_eq!(with_origin, StatusCode::NOT_FOUND, "origin {path}");
        let missing_fetch = status(
            &fixture.app,
            Method::GET,
            &path,
            HOST,
            &[("origin", origin.as_str())],
        )
        .await?;
        assert_eq!(
            missing_fetch,
            StatusCode::UNAUTHORIZED,
            "missing Sec-Fetch-Site {path}"
        );
        let forwarded_origin = format!("https://{HOST}");
        let forwarded = status(
            &fixture.app,
            Method::GET,
            &path,
            HOST,
            &[
                ("sec-fetch-site", "same-origin"),
                ("origin", forwarded_origin.as_str()),
                ("x-forwarded-proto", "https"),
            ],
        )
        .await?;
        assert_eq!(forwarded, StatusCode::NOT_FOUND, "forwarded {path}");
    }
    fixture.stop().await
}

#[tokio::test]
async fn browser_read_proof_rejects_every_listed_ambiguity() -> Result<(), Box<dyn Error>> {
    let fixture = Fixture::start().await?;
    let same = ("sec-fetch-site", "same-origin");
    let origin = format!("http://{HOST}");
    let refused: &[(&str, &[(&str, &str)])] = &[
        (HOST, &[]),
        (HOST, &[("sec-fetch-site", "cross-site")]),
        (HOST, &[("sec-fetch-site", "same-site")]),
        (HOST, &[("sec-fetch-site", "none")]),
        (HOST, &[("sec-fetch-site", "")]),
        (HOST, &[("sec-fetch-site", "Same-Origin")]),
        (HOST, &[("sec-fetch-site", "same-origin, same-origin")]),
        (HOST, &[same, same]),
        (HOST, &[same, ("sec-fetch-site", "cross-site")]),
        ("rebound.example:4111", &[same]),
        ("127.0.0.1.example:4111", &[same]),
        ("192.168.1.10:4111", &[same]),
        ("[::2]:4111", &[same]),
        (HOST, &[same, ("host", "rebound.example")]),
        (HOST, &[same, ("x-forwarded-proto", "https")]),
        (
            HOST,
            &[
                same,
                ("x-forwarded-proto", "http"),
                ("x-forwarded-proto", "https"),
            ],
        ),
        (HOST, &[same, ("x-forwarded-host", "factory.example")]),
        (
            HOST,
            &[same, ("forwarded", "host=factory.example;proto=https")],
        ),
        (HOST, &[same, ("origin", "https://127.0.0.1:4111")]),
        (HOST, &[same, ("origin", "http://127.0.0.1:4112")]),
        (HOST, &[same, ("origin", "http://localhost:4111")]),
        (HOST, &[same, ("origin", "https://example.com")]),
        (HOST, &[same, ("origin", "null")]),
        (HOST, &[("origin", origin.as_str()), ("sec-fetch-site", "cross-site")]),
        (
            HOST,
            &[
                same,
                ("origin", origin.as_str()),
                ("x-forwarded-proto", "https"),
            ],
        ),
        (
            HOST,
            &[
                same,
                ("origin", origin.as_str()),
                ("forwarded", "host=factory.example"),
            ],
        ),
    ];
    for path in reads() {
        for (host, headers) in refused {
            for method in [Method::GET, Method::HEAD] {
                let status = status(&fixture.app, method.clone(), &path, host, headers).await?;
                assert_eq!(
                    status,
                    StatusCode::UNAUTHORIZED,
                    "{method} {host} {path} {headers:?}"
                );
            }
        }
        for method in [Method::GET, Method::HEAD] {
            let repeated = status(
                &fixture.app,
                method.clone(),
                &path,
                HOST,
                &[
                    same,
                    ("origin", origin.as_str()),
                    ("origin", origin.as_str()),
                ],
            )
            .await?;
            assert_eq!(repeated, StatusCode::BAD_REQUEST, "{method} {path}");
        }
    }
    fixture.stop().await
}

#[tokio::test]
async fn browser_proof_never_opens_other_reads_or_writes() -> Result<(), Box<dyn Error>> {
    let fixture = Fixture::start().await?;
    let project = format!("/web/factory/projects/{PROJECT}");
    let same = [("sec-fetch-site", "same-origin")];
    let other_reads = [
        format!("{project}/work-items/activity?since=1"),
        format!("{project}/work-items/filter-options"),
        format!("{project}/work-items/starters"),
        format!("{project}/session-activity"),
        format!("{project}/source-control-connections"),
        format!("{project}/health/thresholds"),
        format!("{project}/environment"),
        format!("{project}/intake-routes"),
        "/web/config/om".to_owned(),
        "/web/workspace/tree?workspacePath=/etc".to_owned(),
        "/web/workspace/file?workspacePath=/etc&path=passwd".to_owned(),
        "/web/workspace/files?workspacePath=/etc".to_owned(),
        "/web/workspace/changes?workspacePath=/etc".to_owned(),
        "/web/workspace/changes/patches?workspacePath=/etc".to_owned(),
        "/web/github/pat".to_owned(),
    ];
    for path in other_reads {
        let status = status(&fixture.app, Method::GET, &path, HOST, &same).await?;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "{status} {path}");
    }
    let writes = [
        (Method::POST, format!("{project}/work-items")),
        (Method::POST, format!("{project}/run-queue")),
        (Method::POST, format!("{project}/session-rows")),
        (Method::PATCH, format!("{project}/work-items?workItemId={ITEM}")),
        (Method::PUT, "/web/config/default-model".to_owned()),
        (
            Method::POST,
            "/web/config/providers/example/oauth/start".to_owned(),
        ),
        (Method::PUT, "/web/config/providers/example/key".to_owned()),
    ];
    for (method, path) in writes {
        let status = status(&fixture.app, method.clone(), &path, HOST, &same).await?;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "{method} {path}");
    }
    let custom_providers = status(
        &fixture.app,
        Method::POST,
        "/web/config/custom-providers",
        HOST,
        &same,
    )
    .await?;
    assert_eq!(custom_providers, StatusCode::UNAUTHORIZED);
    fixture.stop().await
}
