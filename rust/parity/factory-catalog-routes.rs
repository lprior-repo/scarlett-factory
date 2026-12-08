//! Native read-only Factory configuration routes for Scarlett's local auth profile.

use std::net::Ipv4Addr;
use std::sync::Arc;

use axum::{
    Extension,
    body::Body,
    extract::Request,
    http::{HeaderMap, Method, StatusCode, header},
    response::Response,
};
use reqwest::Url;
use serde_json::json;
use sqlx::PgPool;
use tokio::{
    sync::{Mutex, watch},
    task::{JoinError, JoinHandle},
};

use super::{
    SandboxEnvKey, factory_catalog_custom_reads as reads,
    factory_custom_provider_readiness::{self as readiness, FactorySecretCrypto, ReadinessOwner},
    factory_health,
    factory_model_credential_readiness::{self as credential_readiness, ReadinessGate},
    factory_model_credential_reads::CredentialCatalog,
    native_json,
};

const LOCAL: &str = "local";

#[derive(Clone, Copy, PartialEq, Eq)]
enum Readiness {
    Pending,
    Ready,
    Failed,
}

struct Attempt {
    result: watch::Receiver<Readiness>,
    task: JoinHandle<()>,
}

#[derive(Default)]
struct StateOfInit {
    attempt: Option<Attempt>,
    closed: bool,
}

pub(crate) struct CustomProviders {
    pool: PgPool,
    key: SandboxEnvKey,
    hosted: bool,
    init: Mutex<StateOfInit>,
    migrations: Arc<ReadinessOwner>,
    credential_readiness: ReadinessGate,
}

impl CustomProviders {
    pub(crate) fn new(pool: PgPool, key: SandboxEnvKey, hosted: bool) -> Self {
        Self {
            pool,
            key,
            hosted,
            init: Mutex::default(),
            migrations: Arc::default(),
            credential_readiness: ReadinessGate::default(),
        }
    }
    #[tracing::instrument(skip(self))]
    pub(super) async fn model_catalog_data(
        &self,
    ) -> Result<(CredentialCatalog, serde_json::Value), ()> {
        if !self.ensure_model_catalog_ready().await {
            return Err(());
        }
        let credentials =
            credential_readiness::list_initialized(&self.pool, LOCAL, LOCAL, &self.key)
                .await
                .map_err(|error| {
                    tracing::warn!(%error, "model credential catalog read failed");
                })?;
        let providers = reads::list_settings(&self.pool, LOCAL, LOCAL, self.hosted, &self.key)
            .await
            .map_err(|error| {
                tracing::warn!(%error, "custom-provider catalog read failed");
            })?;
        let providers = serde_json::to_value(providers).map_err(|error| {
            tracing::warn!(%error, "custom-provider catalog serialization failed");
        })?;
        Ok((credentials, providers))
    }

    #[tracing::instrument(skip(self))]
    async fn ensure_model_catalog_ready(&self) -> bool {
        if !self.ensure_ready().await {
            return false;
        }
        match self
            .credential_readiness
            .ensure_ready_soft(&self.pool, &self.key)
            .await
        {
            Ok(ready) => ready,
            Err(error) => {
                tracing::warn!(%error, "model credential readiness failed");
                false
            }
        }
    }

    async fn ensure_ready(&self) -> bool {
        let mut result = {
            let mut init = self.init.lock().await;
            if init.closed {
                return false;
            }
            match init.attempt.as_ref() {
                Some(attempt) if *attempt.result.borrow() == Readiness::Ready => return true,
                Some(attempt)
                    if *attempt.result.borrow() == Readiness::Pending
                        && !attempt.task.is_finished() =>
                {
                    attempt.result.clone()
                }
                _ => {
                    let attempt = self.start_attempt();
                    let result = attempt.result.clone();
                    init.attempt = Some(attempt);
                    result
                }
            }
        };
        result
            .wait_for(|outcome| *outcome != Readiness::Pending)
            .await
            .is_ok_and(|outcome| *outcome == Readiness::Ready)
    }

    // The server, not a request, owns the driver; dropping any request does
    // not restart it, cancel its DDL, or skip the second owner collection.
    fn start_attempt(&self) -> Attempt {
        let (send, result) = watch::channel(Readiness::Pending);
        let pool = self.pool.clone();
        let owner = Arc::clone(&self.migrations);
        let crypto = Arc::new(FactorySecretCrypto::new(self.key.clone()));
        let task = tokio::spawn(async move {
            let outcome = match readiness::init(&owner, &pool, crypto).await {
                Ok(()) => Readiness::Ready,
                Err(error) => {
                    eprintln!("Native Factory custom-provider readiness failed: {error}");
                    Readiness::Failed
                }
            };
            send.send_replace(outcome);
        });
        Attempt { result, task }
    }

    pub(crate) async fn drain(&self) -> Result<(), JoinError> {
        let attempt = {
            let mut init = self.init.lock().await;
            init.closed = true;
            init.attempt.take()
        };
        let init_result = match attempt {
            Some(attempt) => attempt.task.await,
            None => Ok(()),
        };
        let migration_result = self.migrations.drain().await;
        init_result.and(migration_result)
    }
}

// The established native Host/Authorization guard is applied separately. Use
// the shipped LocalFactoryAuth hostname rule for Origin, not the narrower
// cross-route guard for mutation requests.
pub(super) fn local_origin(headers: &HeaderMap) -> bool {
    let mut values = headers.get_all(header::ORIGIN).iter();
    let Some(first) = values.next() else {
        return true;
    };
    if values.next().is_none() {
        return first.to_str().is_ok_and(is_loopback_origin);
    }
    // Node joins repeated Origin values with ", " before parsing, so a
    // mixed list is judged on the joined string, not on its first value.
    headers
        .get_all(header::ORIGIN)
        .iter()
        .map(|value| value.to_str())
        .collect::<Result<Vec<_>, _>>()
        .is_ok_and(|parts| is_loopback_origin(&parts.join(", ")))
}

fn is_loopback_origin(origin: &str) -> bool {
    Url::parse(origin).ok().is_some_and(|origin| {
        origin.host_str().is_some_and(|host| {
            host.eq_ignore_ascii_case("localhost")
                || host
                    .get(host.len().saturating_sub(".localhost".len())..)
                    .is_some_and(|suffix| suffix.eq_ignore_ascii_case(".localhost"))
                || host == "[::1]"
                || host
                    .parse::<Ipv4Addr>()
                    .is_ok_and(|address| address.is_loopback())
        })
    })
}

pub(super) async fn custom_providers(
    Extension(domain): Extension<Arc<CustomProviders>>,
    request: Request,
) -> Response {
    if request.method() == Method::OPTIONS {
        return factory_health::options(request.headers());
    }
    let head = request.method() == Method::HEAD;
    let local = super::factory_request_gate::local_request(&request);
    let response = custom_providers_response(&domain, local, request.headers()).await;
    if head {
        // Hono answers HEAD from the GET handler with no body (`hono-base.js:262`).
        let (mut parts, _) = response.into_parts();
        parts.headers.remove(header::CONTENT_LENGTH);
        return Response::from_parts(parts, Body::empty());
    }
    response
}

/// Node's `LocalFactoryAuth` yields no user for a non-loopback Host or Origin (`local-auth.js:8-27`),
/// so `customProviderOwner` finds no owner and the handler answers 401 before any readiness check.
/// Bearer tokens are ignored by that provider. The 401 path does not depend on `hosted`.
async fn custom_providers_response(
    domain: &CustomProviders,
    local: bool,
    headers: &HeaderMap,
) -> Response {
    if !local {
        let mut response = native_json(
            StatusCode::UNAUTHORIZED,
            json!({"error": "unauthorized"}),
            headers,
        );
        // Hono's CORS echoes the comma-joined repeated Origin; the browser rejects that value.
        super::factory_request_gate::add_gate_cors(headers, response.headers_mut());
        return response;
    }
    if !domain.ensure_ready().await {
        return native_json(
            StatusCode::SERVICE_UNAVAILABLE,
            json!({
                "error": "custom_providers_unavailable",
                "message": "Custom provider storage is unavailable — the app database is not configured or failed to start."
            }),
            headers,
        );
    }
    match reads::list_settings(&domain.pool, LOCAL, LOCAL, domain.hosted, &domain.key).await {
        Ok(providers) => native_json(StatusCode::OK, json!({"providers": providers}), headers),
        Err(error) => native_json(
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({"error": error.message()}),
            headers,
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::{CustomProviders, SandboxEnvKey, custom_providers_response, local_origin};
    use axum::{
        body::Body,
        extract::Request,
        http::{HeaderMap, StatusCode},
    };
    use base64::Engine;
    use sqlx::postgres::PgPoolOptions;

    fn domain() -> CustomProviders {
        let pool = PgPoolOptions::new()
            .connect_lazy("postgres://scarlett@127.0.0.1:1/none")
            .expect("lazy pool");
        let encoded = base64::engine::general_purpose::STANDARD_NO_PAD.encode([7_u8; 32]);
        let key = SandboxEnvKey::from_config(&encoded).expect("valid synthetic primary key");
        CustomProviders::new(pool, key, false)
    }

    fn headers_with_origins(origins: &[&str]) -> HeaderMap {
        let mut headers = HeaderMap::new();
        for origin in origins {
            headers.append("origin", origin.parse().expect("valid header value"));
        }
        headers
    }

    #[test]
    fn origin_absent_or_loopback_is_local() {
        assert!(local_origin(&HeaderMap::new()));
        assert!(local_origin(&headers_with_origins(&[
            "http://localhost:4111"
        ])));
        assert!(local_origin(&headers_with_origins(&["http://127.0.0.2"])));
        assert!(local_origin(&headers_with_origins(&["http://[::1]:4111"])));
        assert!(local_origin(&headers_with_origins(&[
            "http://app.localhost"
        ])));
    }

    #[test]
    fn foreign_or_unparseable_origin_is_not_local() {
        assert!(!local_origin(&headers_with_origins(&[
            "https://evil.example"
        ])));
        assert!(!local_origin(&headers_with_origins(&["not a url"])));
        assert!(!local_origin(&headers_with_origins(&[
            "http://localhost:4111",
            "https://evil.example",
        ])));
    }

    async fn status_of(request: Request) -> StatusCode {
        let local = super::super::factory_request_gate::local_request(&request);
        custom_providers_response(&domain(), local, request.headers())
            .await
            .status()
    }

    fn request(host: &str, origins: &[&str]) -> Request {
        let mut builder = Request::builder()
            .uri("/api/factory/custom-providers")
            .header("host", host)
            .header("authorization", "Bearer unused");
        for origin in origins {
            builder = builder.header("origin", *origin);
        }
        builder.body(Body::empty()).expect("valid request")
    }

    #[tokio::test]
    async fn non_loopback_host_is_unauthorized_even_with_bearer() {
        let status = status_of(request("tenant.example.com", &[])).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
    }

    #[tokio::test]
    async fn repeated_origin_is_unauthorized_and_echoes_the_combined_origin() {
        // Node's Headers.get comma-joins the two Origin values; that string is what CORS echoes.
        let response = custom_providers_response(
            &domain(),
            false,
            request(
                "127.0.0.1:4111",
                &["http://localhost:4111", "http://127.0.0.1:4111"],
            )
            .headers(),
        )
        .await;
        assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
        assert_eq!(
            response.headers().get("access-control-allow-origin").expect("ACAO"),
            "http://localhost:4111, http://127.0.0.1:4111",
        );
    }

    #[tokio::test]
    async fn foreign_or_empty_origin_is_unauthorized() {
        let foreign = status_of(request("127.0.0.1:4111", &["https://evil.example"])).await;
        assert_eq!(foreign, StatusCode::UNAUTHORIZED);
        let empty = status_of(request("127.0.0.1:4111", &[""])).await;
        assert_eq!(empty, StatusCode::UNAUTHORIZED);
    }
}
