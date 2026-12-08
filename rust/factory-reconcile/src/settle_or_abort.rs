//! `integrations/github/settle-or-abort.js`: `settleOrAbort`, which resolves to a fallback when a
//! caller's abort signal fires before the shared upstream request settles. The upstream keeps
//! running for the other callers that share it; only this caller stops waiting.
//!
//! The upstream is passed as a shared future, so every caller holds its own clone. The JS keeps the
//! promise running on its own; in Rust that holds while any clone is still alive, which is the
//! coalescing cache's own handle.

use async_trait::async_trait;
use futures_util::future::{Either, select};
use std::pin::pin;

/// The caller's cancellation (`AbortSignal`): a flag read synchronously and a wait for the abort.
#[async_trait]
pub trait AbortSignal: Send + Sync {
    fn is_aborted(&self) -> bool;
    async fn aborted(&self);
}

/// Resolves to `upstream`'s outcome, or to `fallback` when `signal` aborts first.
///
/// With no signal the upstream's outcome passes through unchanged, including its error. With a
/// signal, an upstream error also becomes `fallback`, as the JS does, so `Err` only comes from the
/// no-signal path.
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
