//! Bounded transport machinery shared by the older RigHttp wire and the
//! native Responses once transport.
//!
//! Every exchange is capped before it grows: a declared content length above
//! [`MAX_BODY_BYTES`] is rejected before a single body byte is read, buffered
//! reads fold through [`read_bounded`] under one overall deadline, and
//! incremental streams pass through [`BoundedStream`], which enforces the
//! same cumulative ceiling and overall body deadline and yields one
//! explicit terminal failure once either fires. Dropping any of these types
//! drops the underlying reqwest body stream, cancelling the upstream
//! connection.
//!
//! Error redaction: every reqwest error text goes through
//! [`crate::turn::http_endpoint::redacted_reqwest_error`] so URL credentials
//! never reach a [`FactoryError`].

use std::fmt::{self, Display, Formatter};
use std::pin::Pin;
use std::task::{Context, Poll};
use std::time::Duration;

use bytes::Bytes;
use futures_util::{Stream, TryStreamExt, stream};
use rig_reqwest::reqwest;
use tokio::time::{self, Sleep};

use crate::turn::FactoryError;
use crate::turn::http_endpoint::redacted_reqwest_error;
use crate::turn::provider::BodyStream;

/// Hard ceiling on terminal payload bytes per request, any status; shared by
/// the older RigHttp wire and the native Responses transport.
pub(crate) const MAX_BODY_BYTES: usize = super::once::MAX_ONCE_BODY_BYTES;

/// Typed outcome of one bounded RigHttp exchange.
#[derive(Debug)]
pub(crate) enum BoundedError {
    /// Known pre-I/O failure: nothing left the process.
    Build(String),
    /// Ambiguous post-I/O transport failure reported by reqwest.
    Transport(String),
    /// The terminal response was malformed at the HTTP framing level.
    MalformedPayload(String),
    /// A stage deadline fired; a partial exchange is never a success.
    Timeout(&'static str),
    /// The bounded body read exceeded its limit.
    Oversize { limit_bytes: usize },
    /// Allocation failed after an upstream exchange could already have run.
    BufferUnavailable,
}

impl Display for BoundedError {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        match self {
            Self::Build(message) => write!(formatter, "rig http build: {message}"),
            Self::Transport(message) => write!(formatter, "rig http transport: {message}"),
            Self::MalformedPayload(message) => {
                write!(formatter, "rig http malformed payload: {message}")
            }
            Self::Timeout(stage) => write!(formatter, "rig http {stage} timed out"),
            Self::Oversize { limit_bytes } => {
                write!(formatter, "rig http payload exceeds {limit_bytes} bytes")
            }
            Self::BufferUnavailable => formatter.write_str("rig http payload buffer unavailable"),
        }
    }
}

impl std::error::Error for BoundedError {}

impl From<BoundedError> for FactoryError {
    fn from(error: BoundedError) -> Self {
        FactoryError::new(error.to_string())
    }
}

pub(crate) fn oversize(limit_bytes: usize) -> BoundedError {
    BoundedError::Oversize { limit_bytes }
}

pub(crate) fn classify(error: &reqwest::Error, stage: &'static str) -> BoundedError {
    let redacted = redacted_reqwest_error(error);
    if error.is_timeout() {
        BoundedError::Timeout(stage)
    } else if error.is_decode() {
        BoundedError::MalformedPayload(redacted)
    } else {
        BoundedError::Transport(redacted)
    }
}

/// Bounded buffered read: declared-length fast fail, capacity reservation,
/// chunk fold under one overall deadline. Any status is bounded alike.
pub(crate) async fn read_bounded(
    response: reqwest::Response,
    limit_bytes: usize,
    body_timeout: Duration,
) -> Result<Bytes, BoundedError> {
    let limit = match u64::try_from(limit_bytes) {
        Ok(limit) => limit,
        Err(_) => return Err(BoundedError::BufferUnavailable),
    };
    if let Some(declared) = response.content_length()
        && declared > limit
    {
        return Err(oversize(limit_bytes));
    }
    let capacity = match response.content_length() {
        Some(declared) => match usize::try_from(declared) {
            Ok(capacity) => capacity.min(limit_bytes),
            Err(_) => 0,
        },
        None => 0,
    };
    let mut body = Vec::new();
    body.try_reserve_exact(capacity)
        .map_err(|_| BoundedError::BufferUnavailable)?;
    let folded = time::timeout(
        body_timeout,
        response
            .bytes_stream()
            .map_err(|error| classify(&error, "response body"))
            .try_fold(body, |body, chunk| {
                accumulate_chunk(body, chunk, limit_bytes)
            }),
    );
    match folded.await {
        Err(_) => Err(BoundedError::Timeout("response body")),
        Ok(Err(error)) => Err(error),
        Ok(Ok(body)) => Ok(Bytes::from(body)),
    }
}

async fn accumulate_chunk(
    mut body: Vec<u8>,
    chunk: Bytes,
    limit_bytes: usize,
) -> Result<Vec<u8>, BoundedError> {
    let next_len = body
        .len()
        .checked_add(chunk.len())
        .ok_or_else(|| oversize(limit_bytes))?;
    if next_len > limit_bytes {
        return Err(oversize(limit_bytes));
    }
    body.try_reserve(chunk.len())
        .map_err(|_| BoundedError::BufferUnavailable)?;
    body.extend_from_slice(&chunk);
    Ok(body)
}

/// Incremental stream bound: cumulative ceiling, overall body deadline, and
/// exactly one explicit terminal failure. A cumulative total equal to the
/// ceiling passes; one above it fails explicitly and the stream then ends
/// cleanly. Dropping the stream drops the inner reqwest body stream,
/// cancelling the upstream connection.
pub(crate) struct BoundedStream {
    inner: BodyStream,
    limit_bytes: usize,
    total: usize,
    deadline: Pin<Box<Sleep>>,
    closed: bool,
}

impl BoundedStream {
    pub(crate) fn new(inner: BodyStream, limit_bytes: usize, body_timeout: Duration) -> Self {
        Self {
            inner,
            limit_bytes,
            total: 0,
            deadline: Box::pin(time::sleep(body_timeout)),
            closed: false,
        }
    }

    /// Terminal state: later polls end cleanly, and the inner reqwest body is
    /// dropped now, so the upstream connection is cancelled even while the
    /// consumer still holds this stream.
    fn close(&mut self) {
        self.closed = true;
        self.inner = Box::pin(stream::empty());
    }
}

impl Stream for BoundedStream {
    type Item = Result<Bytes, FactoryError>;

    fn poll_next(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<Result<Bytes, FactoryError>>> {
        if self.closed {
            return Poll::Ready(None);
        }
        if self.deadline.as_mut().poll(cx).is_ready() {
            self.close();
            return Poll::Ready(Some(Err(FactoryError::from(BoundedError::Timeout(
                "response body",
            )))));
        }
        match self.inner.as_mut().poll_next(cx) {
            Poll::Ready(Some(Ok(chunk))) => match self.total.checked_add(chunk.len()) {
                Some(total) if total > self.limit_bytes => {
                    self.close();
                    Poll::Ready(Some(Err(FactoryError::from(oversize(self.limit_bytes)))))
                }
                Some(total) => {
                    self.total = total;
                    Poll::Ready(Some(Ok(chunk)))
                }
                None => {
                    self.close();
                    Poll::Ready(Some(Err(FactoryError::from(oversize(self.limit_bytes)))))
                }
            },
            Poll::Ready(Some(Err(error))) => {
                self.close();
                Poll::Ready(Some(Err(error)))
            }
            Poll::Ready(None) => {
                self.close();
                Poll::Ready(None)
            }
            Poll::Pending => Poll::Pending,
        }
    }
}

#[cfg(test)]
#[path = "bounded_tests.rs"]
mod tests;
