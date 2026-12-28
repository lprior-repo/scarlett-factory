use anyhow::Result;
use axum::body::{Body, to_bytes};
use bytes::Bytes;
use futures_util::Stream;
use serde::{Serialize, de::DeserializeOwned};
use std::{fs, path::Path, time::Duration};

/// Typed error for the public `net` helpers: callers can match on the failure
/// kind instead of parsing flattened strings.
#[derive(Debug, thiserror::Error)]
pub enum NetError {
    #[error("timed out fetching {url} after {timeout_secs}s")]
    Timeout { url: String, timeout_secs: u64 },
    #[error(transparent)]
    Request(#[from] reqwest::Error),
    #[error(transparent)]
    Body(#[from] axum::Error),
    #[error("oversized {name}")]
    Oversized { name: String },
    #[error(transparent)]
    Io(#[from] std::io::Error),
    #[error("invalid JSON: {0}")]
    Json(#[source] serde_json::Error),
}

impl From<serde_json::Error> for NetError {
    fn from(error: serde_json::Error) -> Self {
        Self::Json(error)
    }
}

pub const SCAN_CONCURRENCY: usize = 5;
pub const PAGE_TIMEOUT: Duration = Duration::from_secs(10);
pub(crate) const MAX_PAGE: usize = 12_000_000;

/// Flush small SSE frames without waiting for a delayed ACK on reused connections.
pub fn low_latency(
    listener: tokio::net::TcpListener,
) -> impl axum::serve::Listener<Io = tokio::net::TcpStream, Addr = std::net::SocketAddr> {
    use axum::serve::ListenerExt;
    listener.tap_io(|socket| {
        if let Err(error) = socket.set_nodelay(true) {
            crate::elog!("model router: setting TCP_NODELAY: {error}");
        }
    })
}

pub fn client() -> reqwest::ClientBuilder {
    reqwest::Client::builder()
        .no_proxy()
        .retry(reqwest::retry::never())
        .redirect(reqwest::redirect::Policy::none())
        .connect_timeout(Duration::from_secs(5))
        .pool_idle_timeout(Duration::from_secs(330))
        .pool_max_idle_per_host(64)
}

pub(crate) async fn capped<E>(
    stream: impl Stream<Item = Result<Bytes, E>> + Send + 'static,
    limit: usize,
) -> Result<Bytes, axum::Error>
where
    E: Into<axum::BoxError>,
{
    // Axum's to_bytes applies http_body_util::Limited before collecting frames.
    to_bytes(Body::from_stream(stream), limit).await
}

pub async fn get(http: &reqwest::Client, url: &str) -> Result<Bytes, NetError> {
    let send = http
        .get(url)
        .header("User-Agent", "scarlett-router/1.0")
        .send();
    let response = tokio::time::timeout(PAGE_TIMEOUT, send)
        .await
        .map_err(|_| NetError::Timeout {
            url: url.to_owned(),
            timeout_secs: PAGE_TIMEOUT.as_secs(),
        })??
        .error_for_status()?;
    Ok(
        tokio::time::timeout(PAGE_TIMEOUT, capped(response.bytes_stream(), MAX_PAGE))
            .await
            .map_err(|_| NetError::Timeout {
                url: url.to_owned(),
                timeout_secs: PAGE_TIMEOUT.as_secs(),
            })??,
    )
}

pub fn load<T: DeserializeOwned + Default>(dir: &Path, name: &str) -> Result<T, NetError> {
    let path = dir.join(name);
    if !path.try_exists()? {
        return Ok(T::default());
    }
    if path.metadata()?.len() > MAX_PAGE as u64 {
        return Err(NetError::Oversized {
            name: name.to_owned(),
        });
    }
    Ok(serde_json::from_slice(&fs::read(path)?)?)
}

pub fn save(dir: &Path, name: &str, value: &impl Serialize) -> Result<(), NetError> {
    let tmp = dir.join(format!("{name}.new"));
    fs::write(&tmp, serde_json::to_vec_pretty(value)?)?;
    Ok(fs::rename(tmp, dir.join(name))?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{
        Router,
        http::StatusCode,
        routing::{get, post},
    };
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };

    #[tokio::test]
    async fn body_limit_counts_all_frames_and_never_returns_a_truncated_page() {
        let chunks = || {
            futures_util::stream::iter([
                Ok::<_, std::io::Error>(Bytes::from_static(b"ab")),
                Ok(Bytes::from_static(b"cd")),
            ])
        };
        assert_eq!(capped(chunks(), 4).await.unwrap(), "abcd");
        let error = capped(chunks(), 3).await.unwrap_err();
        assert!(error.into_inner().is::<http_body_util::LengthLimitError>());
    }

    #[tokio::test]
    async fn post_redirect_is_returned_without_following_as_get() -> anyhow::Result<()> {
        let target_gets = Arc::new(AtomicUsize::new(0));
        let gets = Arc::clone(&target_gets);
        let app = Router::new()
            .route(
                "/start",
                post(|| async {
                    (
                        StatusCode::FOUND,
                        [(axum::http::header::LOCATION, "/target")],
                    )
                }),
            )
            .route(
                "/target",
                get(move || {
                    let gets = Arc::clone(&gets);
                    async move {
                        gets.fetch_add(1, Ordering::SeqCst);
                        "unexpected GET"
                    }
                }),
            );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let addr = listener.local_addr()?;
        let server = tokio::spawn(async move { axum::serve(listener, app).await });

        let response = client()
            .build()?
            .post(format!("http://{addr}/start"))
            .body("original POST")
            .send()
            .await?;

        assert_eq!(response.status(), StatusCode::FOUND);
        assert_eq!(response.headers()[axum::http::header::LOCATION], "/target");
        assert_eq!(target_gets.load(Ordering::SeqCst), 0);
        server.abort();
        Ok(())
    }
}
