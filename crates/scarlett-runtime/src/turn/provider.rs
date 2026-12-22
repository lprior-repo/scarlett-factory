use std::collections::BTreeMap;
use std::pin::Pin;

use bytes::Bytes;
use futures_util::Stream;
use serde_json::Value;

use crate::turn::FactoryError;

#[derive(Clone, Debug, PartialEq)]
pub struct WireRequest {
    pub path: String,
    pub headers: BTreeMap<String, String>,
    pub body: Value,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ProviderReply {
    pub status: u16,
    pub body: Value,
    pub raw: String,
}

pub trait Provider {
    fn send(&self, request: &WireRequest) -> Result<ProviderReply, FactoryError>;
}

pub trait AsyncProvider {
    fn send(
        &self,
        request: &WireRequest,
    ) -> impl Future<Output = Result<ProviderReply, FactoryError>> + Send;
}

pub type BodyStream = Pin<Box<dyn Stream<Item = Result<Bytes, FactoryError>> + Send + 'static>>;

pub struct StreamedReply {
    pub status: u16,
    pub body: BodyStream,
}

pub trait StreamingProvider {
    fn send_stream(
        &self,
        request: &WireRequest,
    ) -> impl Future<Output = Result<StreamedReply, FactoryError>> + Send;
}
