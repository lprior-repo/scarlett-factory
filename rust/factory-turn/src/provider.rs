//! The seam between the turn and a model provider's HTTP API. The HTTP client
//! lives outside this crate; tests replay captured exchanges through it.

use std::collections::BTreeMap;
use std::pin::Pin;

use bytes::Bytes;
use futures_util::Stream;
use serde_json::Value;

use crate::FactoryError;

/// One HTTP request a turn sends to its model provider.
#[derive(Clone, Debug, PartialEq)]
pub struct WireRequest {
    pub path: String,
    pub headers: BTreeMap<String, String>,
    pub body: Value,
}

/// The provider's answer: the HTTP status, the parsed JSON body and its raw text.
#[derive(Clone, Debug, PartialEq)]
pub struct ProviderReply {
    pub status: u16,
    pub body: Value,
    /// The body text as received, before parsing.
    pub raw: String,
}

/// Sends one request. An `Err` is a transport failure, not an HTTP error status.
pub trait Provider {
    fn send(&self, request: &WireRequest) -> Result<ProviderReply, FactoryError>;
}

/// Sends one request from async code, with the same contract as [`Provider`].
pub trait AsyncProvider {
    fn send(
        &self,
        request: &WireRequest,
    ) -> impl Future<Output = Result<ProviderReply, FactoryError>> + Send;
}

/// A streamed body: the transport's chunks, with transport errors as [`FactoryError`].
pub type BodyStream = Pin<Box<dyn Stream<Item = Result<Bytes, FactoryError>> + Send + 'static>>;

/// A reply whose body is read as the provider sends it. A non-success status
/// carries its whole body as one chunk.
pub struct StreamedReply {
    pub status: u16,
    pub body: BodyStream,
}

/// Sends one request and streams its reply, with the same contract as [`AsyncProvider`].
pub trait StreamingProvider {
    fn send_stream(
        &self,
        request: &WireRequest,
    ) -> impl Future<Output = Result<StreamedReply, FactoryError>> + Send;
}
