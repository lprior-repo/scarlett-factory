use scarlett_runtime::turn::funded_http::CallFunding;
use scarlett_runtime::pg::work_item_funding::FundingError;


use super::super::contract::ProjectScope;
use super::AgentProvider;

fn direct_tier(provider: &str, model: &str) -> &'static str {
    let model = model.rsplit('/').next().map_or(model, str::trim);
    if model.starts_with("gpt-6") && (model.contains("-sol") || model.contains("-astra")) {
        "smart"
    } else if provider.starts_with("local-") || provider.starts_with("glimmer-") {
        "cheap"
    } else {
        "mid"
    }
}

/// Budget identity for one provider send.
///
/// `None` means the request carried no authenticated project, and the send
/// stays unbilled rather than being charged to a project nobody named. The
/// model is kept qualified so the catalogue prices it; a model that resolves
/// to no price still funds its call, and admission refuses a money budget
/// instead of letting an unpriced model spend.
pub(super) fn for_call(
    pool: &sqlx::PgPool,
    scope: Option<&ProjectScope>,
    provider: AgentProvider,
    model: &str,
    agent_id: &str,
    run_id: &str,
) -> Result<Option<CallFunding>, FundingError> {
    let Some(scope) = scope else { return Ok(None); };
    let visible = model.split_once('/').map_or(model, |(_, id)| id).trim();
    CallFunding::new(
        pool.clone(),
        scope.org_id(),
        scope.project_id(),
        agent_id,
        run_id,
        direct_tier(provider.name(), model),
        provider.name(),
        visible,
    )
    .map(Some)
}

/// Budget identity for a provider send outside the agent generate route, where
/// the caller already resolved the provider and model separately.
pub(in crate::units) fn for_provider(
    pool: &sqlx::PgPool,
    scope: Option<&ProjectScope>,
    provider: &str,
    model: &str,
    agent_id: &str,
    run_id: &str,
) -> Result<Option<CallFunding>, FundingError> {
    let Some(scope) = scope else { return Ok(None); };
    CallFunding::new(
        pool.clone(),
        scope.org_id(),
        scope.project_id(),
        agent_id,
        run_id,
        direct_tier(provider, model),
        provider,
        model,
    )
    .map(Some)
}

#[cfg(test)]
mod tests {
    use super::{ProjectScope, direct_tier, for_provider};
    use scarlett_runtime::turn::{provider::WireRequest, rig_http::RigHttp};
    use serde_json::json;
    use std::sync::{Arc, atomic::{AtomicUsize, Ordering}};
    use uuid::Uuid;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    #[tokio::test]
    async fn invalid_scoped_funding_sends_no_provider_request() -> TestResult {
        let storage = crate::units::agent_controller::test_support::storage_at("postgres://127.0.0.1:9/test");
        let scope = ProjectScope::new("local", Uuid::new_v4());
        let fixture = TestProvider::start().await?;
        let outcome = async {
            let funding = for_provider(&storage.pool, Some(&scope), "openai", "gpt-4o-mini", &"x".repeat(257), "run")?;
            let mut http = RigHttp::new(&fixture.base).map_err(std::io::Error::other)?;
            if let Some(funding) = funding {
                http = http.with_funding(funding);
            }
            http.send_raw(&wire("initial")).await.map_err(std::io::Error::other)?;
            Ok::<(), Box<dyn std::error::Error>>(())
        }.await;
        assert_eq!(fixture.requests(), 0, "invalid project funding must not send");
        assert!(outcome.is_err());
        Ok(())
    }

    #[tokio::test]
    async fn rebuilt_request_after_midnight_conflicts_without_resending() -> TestResult {
        let db = crate::units::observability_traces::delta_tests::fixture().await?;
        let fixture = TestProvider::start().await?;
        let http = positioned_http(&db.pool, &fixture)?;
        assert_eq!(http.send_raw(&wire("before midnight")).await?.status, 429);
        let restarted = positioned_http(&db.pool, &fixture)?;
        let error = restarted.send_raw(&wire("after midnight")).await.err().ok_or("different wire was dispatched")?;
        assert_eq!(error.answered_status(), Some(409));
        assert_eq!(fixture.requests(), 1);
        assert_eq!(attempts(&db.pool).await?, vec![0]);
        Ok(())
    }

    #[tokio::test]
    async fn restart_retries_recorded_refusal_but_not_unknown_attempt() -> TestResult {
        let db = crate::units::observability_traces::delta_tests::fixture().await?;
        let fixture = TestProvider::start().await?;
        let wire = wire("same request");
        assert_eq!(positioned_http(&db.pool, &fixture)?.send_raw(&wire).await?.status, 429);
        let response = positioned_http(&db.pool, &fixture)?.send_stream(&wire).await?;
        assert_eq!(response.status, 200);
        let restarted = positioned_http(&db.pool, &fixture)?;
        let error = restarted.send_raw(&wire).await.err().ok_or("unknown attempt was dispatched again")?;
        assert_eq!(error.answered_status(), Some(409));
        assert_eq!(fixture.requests(), 2);
        assert_eq!(attempts(&db.pool).await?, vec![0, 1]);
        restarted.advance_funded_call()?;
        assert_eq!(restarted.send_raw(&wire).await?.status, 200);
        assert_eq!(fixture.requests(), 3, "identical wire at next round is a new call");
        assert_eq!(attempts(&db.pool).await?, vec![0, 0, 1]);
        drop(response);
        Ok(())
    }

    fn positioned_http(pool: &sqlx::PgPool, fixture: &TestProvider) -> Result<RigHttp, Box<dyn std::error::Error>> {
        let scope = ProjectScope::new("local", Uuid::from_u128(1));
        let funding = for_provider(pool, Some(&scope), "openai", "gpt-4o-mini", "agent", "run")?
            .ok_or("missing project funding")?.with_position("actor", 0);
        Ok(RigHttp::new(&fixture.base)?.with_funding(funding))
    }

    async fn attempts(pool: &sqlx::PgPool) -> Result<Vec<i16>, sqlx::Error> {
        sqlx::query_scalar("SELECT attempt FROM factory_agent_call_attempts ORDER BY attempt")
            .fetch_all(pool).await
    }

    fn wire(content: &str) -> WireRequest {
        WireRequest { path: "/responses".to_owned(), headers: Default::default(), body: json!({"input":content}) }
    }

    struct TestProvider {
        base: String,
        count: Arc<AtomicUsize>,
        server: tokio::task::JoinHandle<()>,
    }

    impl TestProvider {
        async fn start() -> std::io::Result<Self> {
            let count = Arc::new(AtomicUsize::new(0));
            let captured = Arc::clone(&count);
            let app = axum::Router::new().route("/responses", axum::routing::post(move || {
                let count = Arc::clone(&captured);
                async move {
                    let status = if count.fetch_add(1, Ordering::Relaxed) == 0 {
                        axum::http::StatusCode::TOO_MANY_REQUESTS
                    } else {
                        axum::http::StatusCode::OK
                    };
                    (status, axum::Json(json!({})))
                }
            }));
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
            let base = format!("http://{}", listener.local_addr()?);
            let server = tokio::spawn(async move { let _ = axum::serve(listener, app).await; });
            Ok(Self { base, count, server })
        }

        fn requests(&self) -> usize {
            self.count.load(Ordering::Relaxed)
        }
    }

    impl Drop for TestProvider {
        fn drop(&mut self) {
            self.server.abort();
        }
    }

    #[test]
    fn direct_calls_use_the_model_budget_tier() {
        assert_eq!(direct_tier("local-3090-llama", "muse"), "cheap");
        assert_eq!(direct_tier("surplus", "openai/gpt-6-luna"), "mid");
        assert_eq!(direct_tier("openai-codex", "gpt-6.2-sol"), "smart");
        assert_eq!(direct_tier("topapi", "gpt-6.2-astra"), "smart");
        assert_eq!(direct_tier("local-cloud-relay", "gpt-6.2-sol"), "smart");
    }
}
