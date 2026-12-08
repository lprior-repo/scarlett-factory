//! The seam between the turn and a model provider's HTTP API. The HTTP client
//! lives outside this crate; tests replay captured exchanges through it.

use std::collections::BTreeMap;

use serde_json::Value;

use crate::FactoryError;

/// One HTTP request a turn sends to its model provider.
#[derive(Clone, Debug, PartialEq)]
pub struct WireRequest {
    pub path: String,
    pub headers: BTreeMap<String, String>,
    pub body: Value,
}

/// The provider's answer: the HTTP status and the parsed JSON body.
#[derive(Clone, Debug, PartialEq)]
pub struct ProviderReply {
    pub status: u16,
    pub body: Value,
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
