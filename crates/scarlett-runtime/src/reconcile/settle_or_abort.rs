use async_trait::async_trait;
use futures_util::future::{Either, select};
use std::pin::pin;

#[async_trait]
pub trait AbortSignal: Send + Sync {
    fn is_aborted(&self) -> bool;
    async fn aborted(&self);
}

pub async fn settle_or_abort<T, E, F>(
    upstream: F,
    signal: Option<&dyn AbortSignal>,
    fallback: T,
) -> Result<T, E>
where
    F: Future<Output = Result<T, E>>,
{
    let Some(signal) = signal else {
        return upstream.await;
    };
    if signal.is_aborted() {
        return Ok(fallback);
    }
    let upstream = pin!(upstream);
    let aborted = pin!(signal.aborted());
    match select(upstream, aborted).await {
        Either::Left((Ok(value), _)) => Ok(value),
        Either::Left((Err(_), _)) | Either::Right(((), _)) => Ok(fallback),
    }
}
