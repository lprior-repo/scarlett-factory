use super::*;

const PROJECT: &str = "b1000000-0000-4000-8000-000000000001";

struct BrowserRequest {
    method: Method,
    path: String,
    host: String,
    origin: Option<String>,
    fetch_site: Option<&'static str>,
    extra_headers: Vec<(&'static str, &'static str)>,
    repeated_fetch_site: bool,
}

impl BrowserRequest {
    fn get(path: &str) -> Self {
        Self {
            method: Method::GET,
            path: path.to_owned(),
            host: "127.0.0.1:4111".to_owned(),
            origin: None,
            fetch_site: Some("same-origin"),
            extra_headers: Vec::new(),
            repeated_fetch_site: false,
        }
    }

    fn project(tail: &str) -> Self {
        Self::get(&format!("/web/factory/projects/{PROJECT}/{tail}"))
    }

    fn host(mut self, host: &str) -> Self {
        self.host = host.to_owned();
        self
    }

    fn origin(mut self, origin: &str) -> Self {
        self.origin = Some(origin.to_owned());
        self
    }

    fn fetch_site(mut self, site: Option<&'static str>) -> Self {
        self.fetch_site = site;
        self
    }

    fn repeated_fetch_site(mut self) -> Self {
        self.repeated_fetch_site = true;
        self
    }

    fn header(mut self, name: &'static str, value: &'static str) -> Self {
        self.extra_headers.push((name, value));
        self
    }

    fn method(mut self, method: Method) -> Self {
        self.method = method;
        self
    }

    async fn send(self, router: &Router) -> TestResult<(StatusCode, Bytes)> {
        let mut builder = Request::builder()
            .extension(crate::connection_metadata::loopback())
            .method(self.method)
            .uri(self.path.as_str())
            .header(header::HOST, &self.host);
        if let Some(origin) = &self.origin {
            builder = builder.header(header::ORIGIN, origin);
        }
        if let Some(site) = self.fetch_site {
            builder = builder.header("sec-fetch-site", site);
            if self.repeated_fetch_site {
                builder = builder.header("sec-fetch-site", site);
            }
        }
        for (name, value) in &self.extra_headers {
            builder = builder.header(*name, *value);
        }
        let response = timeout(
            Duration::from_secs(5),
            router.clone().oneshot(builder.body(Body::empty())?),
        )
        .await??;
        let status = response.status();
        let bytes = timeout(
            Duration::from_secs(5),
            to_bytes(response.into_body(), 1024 * 1024),
        )
        .await??;
        Ok((status, bytes))
    }
}

fn browser_router(fx: &Fixture) -> Router {
    let mut storage = crate::units::agent_controller::test_support::storage_at(&fx.url);
    storage.pool = fx.pool.clone();
    crate::units::test_app(storage)
}

async fn seed_project(fx: &Fixture) -> TestResult {
    sqlx::query(
        "INSERT INTO projects (id, org_id, created_by, name, created_at, updated_at) \
         VALUES ($1::uuid, 'local', 'owner', 'Browser read gate fixture', now(), now())",
    )
    .bind(PROJECT)
    .execute(&fx.pool)
    .await?;
    Ok(())
}

#[tokio::test]
async fn browser_fetch_proof_reads_the_project_snapshots_and_audit() -> TestResult {
    let fx = fixture().await?;
    let router = browser_router(&fx);
    seed_project(&fx).await?;

    for tail in ["run-queue", "session-rows", "work-items"] {
        let (status, body) = BrowserRequest::project(tail).send(&router).await?;
        assert_eq!(
            status,
            StatusCode::OK,
            "GET {tail} without Origin: {}",
            String::from_utf8_lossy(&body)
        );

        let query = BrowserRequest::get(&format!(
            "/web/factory/projects/{PROJECT}/{tail}?sort=updated&since=1"
        ));
        let (status, body) = query.send(&router).await?;
        assert!(
            status == StatusCode::OK || status == StatusCode::BAD_REQUEST,
            "GET {tail} with query must reach the handler, got {status}: {}",
            String::from_utf8_lossy(&body)
        );
        assert_ne!(status, StatusCode::UNAUTHORIZED);

        let (status, _) = BrowserRequest::project(tail)
            .method(Method::HEAD)
            .send(&router)
            .await?;
        assert_eq!(status, StatusCode::OK, "HEAD {tail} must be readable");
    }

    let (status, body) = BrowserRequest::project("run-queue").send(&router).await?;
    assert_eq!(status, StatusCode::OK);
    let queue: Value = serde_json::from_slice(&body)?;
    assert_eq!(queue["queuedCount"], 0);
    Ok(())
}

#[tokio::test]
async fn browser_fetch_proof_lists_the_projects_workflows() -> TestResult {
    let fx = fixture().await?;
    let router = browser_router(&fx);
    seed_project(&fx).await?;

    let path = "/api/v1/workflows?page[limit]=10&page[offset]=0";
    let (status, body) = BrowserRequest::get(path)
        .header("x-scarlett-project", PROJECT)
        .send(&router)
        .await?;
    assert_eq!(status, StatusCode::OK, "{}", String::from_utf8_lossy(&body));
    let (status, _) = BrowserRequest::get(path)
        .header("x-scarlett-project", PROJECT)
        .fetch_site(Some("cross-site"))
        .send(&router)
        .await?;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    Ok(())
}

#[tokio::test]
async fn browser_fetch_proof_reaches_every_dashboard_read_and_nothing_cross_site() -> TestResult {
    let fx = fixture().await?;
    let router = browser_router(&fx);
    seed_project(&fx).await?;

    let mut paths: Vec<String> = [
        "attention",
        "health/thresholds",
        "metrics",
        "daily",
        "goals",
    ]
    .iter()
    .map(|tail| format!("/web/factory/projects/{PROJECT}/{tail}"))
    .collect();
    paths.push("/web/verification".to_owned());
    for path in &paths {
        let (status, body) = BrowserRequest::get(path).send(&router).await?;
        assert_ne!(
            status,
            StatusCode::UNAUTHORIZED,
            "GET {path} without Origin: {}",
            String::from_utf8_lossy(&body)
        );
        for site in [None, Some("cross-site"), Some("same-site")] {
            let (status, _) = BrowserRequest::get(path)
                .fetch_site(site)
                .send(&router)
                .await?;
            assert_eq!(
                status,
                StatusCode::UNAUTHORIZED,
                "GET {path} with Sec-Fetch-Site {site:?} must be refused"
            );
        }
    }
    Ok(())
}

#[tokio::test]
async fn browser_fetch_proof_reads_only_the_native_audit_get_route() -> TestResult {
    let fx = fixture().await?;
    let router = browser_router(&fx);
    seed_project(&fx).await?;

    let (status, body) = BrowserRequest::project("audit").send(&router).await?;
    assert_eq!(status, StatusCode::OK, "{}", String::from_utf8_lossy(&body));

    for request in [
        BrowserRequest::project("audit").fetch_site(None),
        BrowserRequest::project("audit")
            .origin("http://example.com")
            .fetch_site(None),
        BrowserRequest::project("audit").header("x-forwarded-for", "127.0.0.1"),
        BrowserRequest::project("audit/extra"),
        BrowserRequest::project("audit").method(Method::POST),
    ] {
        let path = request.path.clone();
        let method = request.method.clone();
        let (status, _) = request.send(&router).await?;
        assert_ne!(
            status,
            StatusCode::OK,
            "{method} {path} must not pass the browser audit-read proof"
        );
    }
    Ok(())
}

#[tokio::test]
async fn browser_reads_accept_ipv4_and_ipv6_loopback_hosts() -> TestResult {
    let fx = fixture().await?;
    let router = browser_router(&fx);
    seed_project(&fx).await?;

    for host in ["127.0.0.1:4111", "localhost:4111", "[::1]:4111"] {
        let (status, body) = BrowserRequest::project("work-items")
            .host(host)
            .send(&router)
            .await?;
        assert_eq!(
            status,
            StatusCode::OK,
            "loopback host {host}: {}",
            String::from_utf8_lossy(&body)
        );
    }
    Ok(())
}

#[tokio::test]
async fn browser_reads_with_origin_require_the_full_local_comparison() -> TestResult {
    let fx = fixture().await?;
    let router = browser_router(&fx);
    seed_project(&fx).await?;

    let (status, body) = BrowserRequest::project("session-rows")
        .origin("http://127.0.0.1:4111")
        .send(&router)
        .await?;
    assert_eq!(
        status,
        StatusCode::OK,
        "matching Origin must be accepted: {}",
        String::from_utf8_lossy(&body)
    );

    for origin in [
        "http://localhost:4111",
        "http://127.0.0.1:9999",
        "https://127.0.0.1:4111",
        "http://example.com",
    ] {
        let (status, _) = BrowserRequest::project("session-rows")
            .origin(origin)
            .send(&router)
            .await?;
        assert_eq!(
            status,
            StatusCode::UNAUTHORIZED,
            "Origin {origin} must be refused"
        );
    }
    Ok(())
}

#[tokio::test]
async fn browser_reads_require_exactly_one_same_origin_fetch_site() -> TestResult {
    let fx = fixture().await?;
    let router = browser_router(&fx);
    seed_project(&fx).await?;

    let (status, _) = BrowserRequest::project("run-queue")
        .fetch_site(None)
        .send(&router)
        .await?;
    assert_eq!(status, StatusCode::UNAUTHORIZED, "missing Sec-Fetch-Site");

    for site in ["cross-site", "same-site", "none"] {
        let (status, _) = BrowserRequest::project("run-queue")
            .fetch_site(Some(site))
            .send(&router)
            .await?;
        assert_eq!(
            status,
            StatusCode::UNAUTHORIZED,
            "Sec-Fetch-Site {site} must be refused"
        );
    }

    let (status, _) = BrowserRequest::project("run-queue")
        .repeated_fetch_site()
        .send(&router)
        .await?;
    assert_eq!(status, StatusCode::UNAUTHORIZED, "repeated Sec-Fetch-Site");
    Ok(())
}

#[tokio::test]
async fn browser_reads_reject_forwarded_headers_and_non_loopback_hosts() -> TestResult {
    let fx = fixture().await?;
    let router = browser_router(&fx);
    seed_project(&fx).await?;

    for (name, value) in [
        ("forwarded", "for=127.0.0.1;host=127.0.0.1:4111;proto=http"),
        ("x-forwarded-host", "127.0.0.1:4111"),
        ("x-forwarded-proto", "http"),
        ("x-forwarded-proto", "https"),
    ] {
        let (status, _) = BrowserRequest::project("work-items")
            .header(name, value)
            .send(&router)
            .await?;
        assert_eq!(
            status,
            StatusCode::UNAUTHORIZED,
            "{name}: {value} must be refused"
        );
    }

    for tail in ["%72un-queue", "run-queue/"] {
        let (status, _) = BrowserRequest::project(tail).send(&router).await?;
        assert_eq!(
            status,
            StatusCode::UNAUTHORIZED,
            "non-exact path {tail} must keep the old gate"
        );
    }

    for host in ["example.com", "192.168.1.20:4111"] {
        let (status, _) = BrowserRequest::project("work-items")
            .host(host)
            .send(&router)
            .await?;
        assert_eq!(
            status,
            StatusCode::UNAUTHORIZED,
            "non-loopback host {host} must be refused"
        );
    }
    Ok(())
}

#[tokio::test]
async fn browser_proof_does_not_open_other_reads_or_writes() -> TestResult {
    let fx = fixture().await?;
    let router = browser_router(&fx);
    seed_project(&fx).await?;

    for tail in [
        "work-items/starters",
        "work-items/activity",
        "work-items/filter-options",
        "session-activity",
        "decisions",
        "skills",
    ] {
        let (status, body) = BrowserRequest::project(tail).send(&router).await?;
        assert_eq!(
            status,
            StatusCode::UNAUTHORIZED,
            "GET {tail} must keep the old gate: {}",
            String::from_utf8_lossy(&body)
        );
    }

    let (status, _) = BrowserRequest::get("/web/config/default-model")
        .send(&router)
        .await?;
    assert_eq!(
        status,
        StatusCode::UNAUTHORIZED,
        "GET /web/config/default-model must keep the old gate"
    );

    let (status, _) = BrowserRequest::project("work-items")
        .method(Method::POST)
        .header("content-type", "application/json")
        .send(&router)
        .await?;
    assert_ne!(status, StatusCode::OK, "POST work-items must not succeed");
    assert!(
        status == StatusCode::UNAUTHORIZED
            || status == StatusCode::BAD_REQUEST
            || status == StatusCode::NOT_FOUND
            || status == StatusCode::METHOD_NOT_ALLOWED,
        "POST work-items must not reach a successful write, got {status}"
    );
    Ok(())
}

#[tokio::test]
async fn browser_proof_rejects_forwarded_headers_even_with_matching_origin() -> TestResult {
    let fx = fixture().await?;
    let router = browser_router(&fx);
    seed_project(&fx).await?;

    let (status, _) = BrowserRequest::project("work-items")
        .origin("http://127.0.0.1:4111")
        .header("x-forwarded-proto", "http")
        .send(&router)
        .await?;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    Ok(())
}

#[tokio::test]
async fn plain_local_requests_keep_working_without_fetch_proof() -> TestResult {
    let fx = fixture().await?;
    let router = browser_router(&fx);
    seed_project(&fx).await?;

    for tail in ["run-queue", "session-rows", "work-items"] {
        let (status, body) = BrowserRequest::project(tail)
            .fetch_site(None)
            .origin("http://127.0.0.1:4111")
            .send(&router)
            .await?;
        assert_eq!(
            status,
            StatusCode::OK,
            "plain local GET {tail} must be unchanged: {}",
            String::from_utf8_lossy(&body)
        );
    }

    let (status, body) = BrowserRequest::project("work-items")
        .fetch_site(None)
        .origin("http://127.0.0.1:4111")
        .header("x-forwarded-proto", "http")
        .send(&router)
        .await?;
    assert_eq!(
        status,
        StatusCode::UNAUTHORIZED,
        "forwarded headers are never trusted for login-free local reads: {}",
        String::from_utf8_lossy(&body)
    );
    Ok(())
}
