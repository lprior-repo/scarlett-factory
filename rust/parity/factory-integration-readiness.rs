//! Boot readiness for the Factory integrations storage domain.
//!
//! Mirrors `IntegrationStorage.init` (`@mastra/factory` dist/storage/domains/
//! integrations/base.js:114-125): every `integration_connections.data` and
//! `integration_settings.config` value is decrypted with the configured key and
//! re-encrypted when it is not in the current envelope. A failure leaves the
//! domain not ready; each guarded integration route then retries the init and
//! answers 503 `integration_unavailable` (dist surface.js:48-75) until it passes.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use axum::extract::{Request, State};
use axum::http::StatusCode;
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::MethodRouter;
use serde_json::{Value, json};
use sqlx::PgPool;
use sqlx::types::Json;
use thiserror::Error;
use tokio::sync::Mutex;

use super::{
    SandboxEnvKey,
    factory_sandbox_env_input::factory_secret_read::{self, ReadError},
};

/// `(table, column)` pairs migrated at init, in dist base.js:121.
const ENCRYPTED_COLUMNS: [(&str, &str); 2] = [
    ("integration_connections", "data"),
    ("integration_settings", "config"),
];

/// Client-facing failure class. `SecretKey` maps to `secretKeyMismatchHint`
/// (dist secret-encryption.js:27-39); `Other` maps to the generic storage message.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Failure {
    SecretKey,
    Other,
}

#[derive(Debug, Error)]
enum InitError {
    #[error("integration storage database operation failed: {0}")]
    Database(#[from] sqlx::Error),
    #[error("integration secret could not be decrypted ({0:?})")]
    Secret(ReadError),
    #[error("integration secret could not be encrypted")]
    Encrypt,
}

impl InitError {
    fn failure(&self) -> Failure {
        match self {
            Self::Secret(ReadError::WrongKey | ReadError::UnknownKeyId(_)) => Failure::SecretKey,
            Self::Database(_) | Self::Secret(ReadError::InvalidEnvelope) | Self::Encrypt => {
                Failure::Other
            }
        }
    }
}

/// Integrations domain readiness, shared by the boot path and every guarded route.
pub struct IntegrationReadiness {
    pool: PgPool,
    key: SandboxEnvKey,
    ready: AtomicBool,
    init_lock: Mutex<()>,
}

impl IntegrationReadiness {
    /// Constructs the readiness domain without running the boot-time init; the first guarded
    /// request initializes it, and a failure is logged and retried by each guarded request.
    pub fn new(pool: PgPool, key: SandboxEnvKey) -> Arc<Self> {
        Arc::new(Self {
            pool,
            key,
            ready: AtomicBool::new(false),
            init_lock: Mutex::new(()),
        })
    }

    /// Runs the boot-time decrypt-all once; a failure is logged and retried by each guarded request.
    pub async fn start(pool: PgPool, key: SandboxEnvKey) -> Arc<Self> {
        let domain = Self::new(pool, key);
        domain.ensure().await.ok();
        domain
    }

    /// Applies `guardIntegrationRoutes` (dist surface.js:48-75) to one integration route.
    pub fn guard<S>(
        self: &Arc<Self>,
        integration: &'static str,
        route: MethodRouter<S>,
    ) -> MethodRouter<S>
    where
        S: Clone + Send + Sync + 'static,
    {
        route.layer(middleware::from_fn_with_state(
            Guard {
                readiness: Arc::clone(self),
                integration,
            },
            guard_request,
        ))
    }

    async fn ensure(&self) -> Result<(), Failure> {
        if self.ready.load(Ordering::Acquire) {
            return Ok(());
        }
        let _serial = self.init_lock.lock().await;
        if self.ready.load(Ordering::Acquire) {
            return Ok(());
        }
        match self.init().await {
            Ok(()) => {
                self.ready.store(true, Ordering::Release);
                Ok(())
            }
            Err(error) => {
                eprintln!("[factory] integrations storage failed to initialize: {error}");
                Err(error.failure())
            }
        }
    }

    async fn init(&self) -> Result<(), InitError> {
        for (table, column) in ENCRYPTED_COLUMNS {
            let ids: Vec<String> =
                sqlx::query_scalar(&format!("SELECT id::text FROM {table} ORDER BY id"))
                    .fetch_all(&self.pool)
                    .await?;
            for id in ids {
                self.migrate_row(table, column, &id).await?;
            }
        }
        Ok(())
    }

    async fn migrate_row(&self, table: &str, column: &str, id: &str) -> Result<(), InitError> {
        let mut transaction = self.pool.begin().await?;
        let select = format!("SELECT {column} FROM {table} WHERE id = $1::uuid FOR UPDATE");
        let Some(stored) = sqlx::query_scalar::<_, Value>(&select)
            .bind(id)
            .fetch_optional(&mut *transaction)
            .await?
        else {
            return Ok(());
        };
        let decoded =
            factory_secret_read::read_secret(&self.key, stored).map_err(InitError::Secret)?;
        if decoded.needs_reencryption {
            let envelope = self
                .key
                .encrypt(&decoded.value)
                .map_err(|_| InitError::Encrypt)?;
            let update = format!("UPDATE {table} SET {column} = $2 WHERE id = $1::uuid");
            sqlx::query(&update)
                .bind(id)
                .bind(Json(Value::String(envelope)))
                .execute(&mut *transaction)
                .await?;
        }
        transaction.commit().await?;
        Ok(())
    }
}

#[derive(Clone)]
struct Guard {
    readiness: Arc<IntegrationReadiness>,
    integration: &'static str,
}

async fn guard_request(State(guard): State<Guard>, request: Request, next: Next) -> Response {
    let origin = request.headers().get(axum::http::header::ORIGIN).cloned();
    match guard.readiness.ensure().await {
        Ok(()) => next.run(request).await,
        Err(failure) => {
            let mut response = unavailable(guard.integration, failure);
            let headers = response.headers_mut();
            if let Some(origin) = origin.filter(|origin| !origin.is_empty()) {
                headers.insert(axum::http::header::ACCESS_CONTROL_ALLOW_ORIGIN, origin);
            }
            headers.insert(
                axum::http::header::ACCESS_CONTROL_EXPOSE_HEADERS,
                axum::http::HeaderValue::from_static(
                    "Content-Length,X-Requested-With,WWW-Authenticate",
                ),
            );
            headers.insert(
                axum::http::header::VARY,
                axum::http::HeaderValue::from_static("Origin"),
            );
            response
        }
    }
}

fn unavailable(integration: &str, failure: Failure) -> Response {
    eprintln!("[factory] {integration} integration is unavailable");
    let cause = match failure {
        Failure::SecretKey => "Factory needs its encryption key. This deployment is using a different one than before. Set FACTORY_CREDENTIAL_ENCRYPTION_KEY and redeploy.".to_owned(),
        Failure::Other => format!(
            "Its storage failed to start. The server log line \"[factory] {integration} integration is unavailable\" has the cause."
        ),
    };
    let body = json!({
        "error": "integration_unavailable",
        "message": format!("{integration} integration is unavailable. {cause}"),
    });
    (StatusCode::SERVICE_UNAVAILABLE, axum::Json(body)).into_response()
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::to_bytes;

    #[test]
    fn wrong_key_and_unknown_key_id_map_to_secret_key_hint() {
        let wrong = InitError::Secret(ReadError::WrongKey);
        let unknown = InitError::Secret(ReadError::UnknownKeyId("k2".to_owned()));
        assert_eq!(wrong.failure(), Failure::SecretKey);
        assert_eq!(unknown.failure(), Failure::SecretKey);
    }

    #[test]
    fn invalid_envelope_and_encrypt_failures_map_to_generic_storage_message() {
        assert_eq!(
            InitError::Secret(ReadError::InvalidEnvelope).failure(),
            Failure::Other
        );
        assert_eq!(InitError::Encrypt.failure(), Failure::Other);
    }

    #[tokio::test]
    async fn secret_key_failure_returns_guarded_503_with_key_hint() {
        let response = unavailable("github", Failure::SecretKey);
        assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
        let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
        let value: Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(value["error"], "integration_unavailable");
        assert_eq!(
            value["message"],
            "github integration is unavailable. Factory needs its encryption key. This deployment is using a different one than before. Set FACTORY_CREDENTIAL_ENCRYPTION_KEY and redeploy."
        );
    }

    #[tokio::test]
    async fn other_failure_returns_guarded_503_with_log_pointer() {
        let response = unavailable("gitlab", Failure::Other);
        assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
        let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
        let value: Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(value["error"], "integration_unavailable");
        assert_eq!(
            value["message"],
            "gitlab integration is unavailable. Its storage failed to start. The server log line \"[factory] gitlab integration is unavailable\" has the cause."
        );
    }
}
