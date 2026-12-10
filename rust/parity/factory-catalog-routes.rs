//! Native read-only Factory configuration routes for Scarlett's local auth profile.

use std::net::Ipv4Addr;
use std::sync::Arc;

use axum::{
    Extension,
    extract::{Request, State},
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
    Original, SandboxEnvKey, factory_catalog_custom_reads as reads,
    factory_custom_provider_readiness::{self as readiness, FactorySecretCrypto, ReadinessOwner},
    factory_health,
    factory_model_credential_readiness::{self as credential_readiness, ReadinessGate},
    factory_model_credential_reads::CredentialCatalog,
    local_auth_host, native_json, original,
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

    pub(super) async fn credential_writes_ready(&self) -> bool {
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

    /// `getTenantCredentialsStorage`: `false` while the credential domain is unavailable.
    pub(super) async fn credentials_ready(&self) -> bool {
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

    /// The last credential-domain failure was a stored secret this instance's key cannot read.
    pub(super) fn credentials_key_mismatch(&self) -> bool {
        self.credential_readiness.secret_key_mismatch()
    }

    pub(super) fn secret_key(&self) -> &SandboxEnvKey {
        &self.key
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
    headers.get(header::ORIGIN).is_none_or(|origin| {
        origin
            .to_str()
            .ok()
            .and_then(|origin| Url::parse(origin).ok())
            .is_some_and(|origin| {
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
    })
}

pub(super) async fn custom_providers(
    State(original): State<Original>,
    Extension(domain): Extension<Arc<CustomProviders>>,
    request: Request,
) -> Response {
    if request.method() == Method::OPTIONS {
        return factory_health::options(request.headers());
    }
    if request.method() != Method::GET || !local_auth_host(&request) {
        return original::proxy(State(original), request).await;
    }
    let headers = request.headers();
    if !local_origin(headers) {
        return native_json(
            StatusCode::UNAUTHORIZED,
            json!({"error": "unauthorized"}),
            headers,
        );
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
