use ai_deals_core::core::{MAX_INFLIGHT, MAX_WAITING};
use axum::{
    Router,
    http::{StatusCode, header},
    response::Response,
};
use std::{
    future::{Future, IntoFuture},
    io,
    sync::Arc,
    time::Duration,
};
use tokio::{
    net::TcpListener,
    sync::{OwnedSemaphorePermit, Semaphore},
};
use tokio_util::sync::CancellationToken;

const CAPACITY: usize = MAX_INFLIGHT + MAX_WAITING + super::ingress::MAX_UPLOADS;

#[derive(Debug, thiserror::Error)]
pub(super) enum Admission {
    #[error("router draining")]
    Draining,
    #[error("request capacity exhausted")]
    Full,
}

#[derive(Clone)]
pub struct Drain {
    stopping: CancellationToken,
    active: Arc<Semaphore>,
}

impl Drain {
    pub(super) fn new() -> Self {
        Self {
            stopping: CancellationToken::new(),
            active: Arc::new(Semaphore::new(CAPACITY)),
        }
    }

    pub(super) fn enter(&self) -> Result<OwnedSemaphorePermit, Admission> {
        let guard = Arc::clone(&self.active).try_acquire_owned();
        if self.is_draining() {
            return Err(Admission::Draining);
        }
        guard.map_err(|_| Admission::Full)
    }

    pub(super) fn is_draining(&self) -> bool {
        self.stopping.is_cancelled()
    }

    pub fn begin(&self) {
        self.stopping.cancel();
    }

    pub async fn drained(&self) {
        self.stopping.cancelled().await;
        let _all = self.active.acquire_many(CAPACITY as u32).await;
    }

    pub(super) fn unavailable() -> Response {
        let mut response = super::error(
            StatusCode::SERVICE_UNAVAILABLE,
            "server_error",
            "model router: router restarting",
        );
        response
            .headers_mut()
            .insert(header::RETRY_AFTER, header::HeaderValue::from_static("1"));
        response
    }

    /// Serves until `stop` resolves, then gives active requests `grace` to end.
    pub(crate) async fn serve(
        self,
        listener: TcpListener,
        router: Router,
        stop: impl Future<Output = ()>,
        grace: Duration,
    ) -> io::Result<()> {
        let drain = self.clone();
        let server = axum::serve(crate::net::low_latency(listener), router)
            .with_graceful_shutdown(async move { drain.drained().await })
            .into_future();
        tokio::select! {
            result = server => result,
            () = async {
                stop.await;
                self.begin();
                tokio::time::sleep(grace).await;
            } => Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "model router requests outlived the shutdown grace",
            )),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn stop_refuses_new_chats_and_reports_requests_that_outlive_the_grace()
    -> anyhow::Result<()> {
        let drain = Drain::new();
        let _active = drain.enter()?;
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let served = drain
            .clone()
            .serve(
                listener,
                Router::new(),
                std::future::ready(()),
                Duration::from_millis(20),
            )
            .await;
        assert_eq!(served.map_err(|e| e.kind()), Err(io::ErrorKind::TimedOut));
        assert!(matches!(drain.enter(), Err(Admission::Draining)));
        Ok(())
    }

    #[tokio::test]
    async fn active_chat_keeps_listener_available_for_retry_responses() -> anyhow::Result<()> {
        let client = crate::net::client().build()?;
        let (router, _, drain) = super::super::app(
            std::path::PathBuf::new(),
            client.clone(),
            super::super::ReqwestUpstream(client.clone()),
            crate::plan::Tuning::default(),
            None,
        )?;
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let addr = listener.local_addr()?;
        let guard = drain.enter()?;
        let signal = drain.clone();
        let task =
            tokio::spawn(drain.serve(listener, router, std::future::pending(), Duration::ZERO));
        signal.begin();
        let status: serde_json::Value = serde_json::from_slice(
            &client
                .get(format!("http://{addr}/status.json"))
                .send()
                .await?
                .bytes()
                .await?,
        )?;
        assert_eq!(status["draining"], true);
        assert!(
            client
                .get(format!("http://{addr}/status"))
                .send()
                .await?
                .text()
                .await?
                .contains("Draining:")
        );
        let mut ids = Vec::new();
        for path in ["v1", "gpu/5090/v1", "gpu/3090/v1"] {
            let reply = client
                .post(format!("http://{addr}/{path}/chat/completions"))
                .body("{}")
                .send()
                .await?;
            assert_eq!(reply.status(), StatusCode::SERVICE_UNAVAILABLE);
            assert_eq!(reply.headers()[header::RETRY_AFTER], "1");
            ids.push(
                reply.headers()["x-ai-deals-request-id"]
                    .to_str()?
                    .parse::<u64>()?,
            );
        }
        let logs = client
            .get(format!("http://{addr}/logs"))
            .send()
            .await?
            .error_for_status()?;
        assert_eq!(logs.headers()[header::CACHE_CONTROL], "no-store");
        let entries: Vec<serde_json::Value> = serde_json::from_slice(&logs.bytes().await?)?;
        assert_eq!(entries.len(), ids.len());
        for (entry, id) in entries.iter().zip(ids) {
            assert_eq!(entry["event"], "response");
            assert_eq!(entry["request_id"], id);
            assert_eq!(entry["status"], 503);
        }
        let metrics = client
            .get(format!("http://{addr}/metrics"))
            .send()
            .await?
            .error_for_status()?;
        assert!(
            metrics.headers()[header::CONTENT_TYPE]
                .to_str()?
                .starts_with("application/openmetrics-text")
        );
        let text = metrics.text().await?;
        for line in [
            "ai_deals_draining 1",
            "ai_deals_response_errors_total 3",
            "ai_deals_cloud_attempts_total 0",
            "# EOF",
        ] {
            assert!(text.lines().any(|s| s == line), "missing {line}");
        }
        drop(guard);
        tokio::time::timeout(std::time::Duration::from_secs(2), task).await???;
        Ok(())
    }
}
