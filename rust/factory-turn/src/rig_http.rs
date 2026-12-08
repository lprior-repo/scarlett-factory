//! The production [`Provider`]: each [`WireRequest`] goes out through rig's
//! reqwest transport, with the native app's provider client policy.
//!
//! The policy matches the app's provider check client: no proxy, no redirect
//! following, no retries. A redirect or error status comes back as the reply
//! rather than being followed or turned into a failure.

use std::pin::Pin;

use bytes::Bytes;
use futures_util::{Stream, StreamExt, stream};
use http::{HeaderMap, Request};
use rig_core::http_client::{Error as HttpError, HttpClientExt};
use rig_reqwest::ReqwestClient;
use rig_reqwest::reqwest;

use crate::FactoryError;
use crate::provider::{Provider, ProviderReply, WireRequest};

/// A streamed body: rig's transport chunks, with transport errors as [`FactoryError`].
pub type BodyStream = Pin<Box<dyn Stream<Item = Result<Bytes, FactoryError>> + Send + 'static>>;

/// A whole reply: status, headers and the undecoded body bytes.
pub struct RawReply {
    pub status: u16,
    pub headers: HeaderMap,
    pub body: Bytes,
}

/// A streamed reply. The body is not read; it is polled by the caller and owns its response.
pub struct StreamReply {
    pub status: u16,
    pub headers: HeaderMap,
    pub body: BodyStream,
}

/// Sends wire requests to one provider base URL, blocking the caller until the
/// reply arrives. Must not be called from inside a tokio runtime.
pub struct RigProvider {
    base_url: String,
    client: ReqwestClient,
    runtime: tokio::runtime::Runtime,
}

impl RigProvider {
    pub fn new(base_url: impl Into<String>) -> Result<Self, FactoryError> {
        let http = reqwest::Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .retry(reqwest::retry::never())
            .build()
            .map_err(|error| FactoryError::new(error.to_string()))?;
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(|error| FactoryError::new(error.to_string()))?;
        Ok(Self {
            base_url: base_url.into(),
            client: ReqwestClient::from(http),
            runtime,
        })
    }
}

fn parse_json(bytes: &[u8]) -> Result<serde_json::Value, FactoryError> {
    serde_json::from_slice(bytes).map_err(|error| FactoryError::new(error.to_string()))
}

impl RigProvider {
    /// Sends `request` and waits for the whole reply, status and headers included.
    /// A non-success status is a reply, not an error. Blocks on this provider's runtime.
    pub fn send_raw(&self, request: &WireRequest) -> Result<RawReply, FactoryError> {
        let http_request = self.build(request)?;
        let client = self.client.clone();
        self.runtime.block_on(async move {
            match client.send(http_request).await {
                Ok(response) => {
                    let (parts, lazy) = response.into_parts();
                    let body = lazy
                        .await
                        .map_err(|error| FactoryError::new(error.to_string()))?;
                    Ok(RawReply {
                        status: parts.status.as_u16(),
                        headers: parts.headers,
                        body,
                    })
                }
                Err(HttpError::InvalidStatusCodeWithDetails {
                    status,
                    headers,
                    body,
                    ..
                }) => Ok(RawReply {
                    status: status.as_u16(),
                    headers,
                    body: Bytes::from(body),
                }),
                Err(error) => Err(FactoryError::new(error.to_string())),
            }
        })
    }

    /// Sends `request` as a streamed exchange. The body is left unread and
    /// streams as the provider sends it. Must be awaited inside a tokio
    /// runtime, which polls the body; it does not use this provider's own runtime.
    /// A non-success status comes back as the reply, its body as one chunk.
    pub async fn send_stream(&self, request: &WireRequest) -> Result<StreamReply, FactoryError> {
        let http_request = self.build(request)?;
        match self.client.send_streaming(http_request).await {
            Ok(response) => {
                let (parts, body) = response.into_parts();
                Ok(StreamReply {
                    status: parts.status.as_u16(),
                    headers: parts.headers,
                    body: Box::pin(body.map(|chunk| {
                        chunk.map_err(|error| FactoryError::new(error.to_string()))
                    })),
                })
            }
            Err(HttpError::InvalidStatusCodeWithDetails {
                status,
                headers,
                body,
                ..
            }) => Ok(StreamReply {
                status: status.as_u16(),
                headers,
                body: Box::pin(stream::once(async move { Ok(Bytes::from(body)) })),
            }),
            Err(error) => Err(FactoryError::new(error.to_string())),
        }
    }

    fn build(&self, request: &WireRequest) -> Result<Request<Bytes>, FactoryError> {
        let body = serde_json::to_vec(&request.body)
            .map_err(|error| FactoryError::new(error.to_string()))?;
        let mut builder = Request::post(format!("{}{}", self.base_url, request.path));
        for (name, value) in &request.headers {
            builder = builder.header(name.as_str(), value.as_str());
        }
        builder
            .body(Bytes::from(body))
            .map_err(|error| FactoryError::new(error.to_string()))
    }
}

impl Provider for RigProvider {
    fn send(&self, request: &WireRequest) -> Result<ProviderReply, FactoryError> {
        let reply = self.send_raw(request)?;
        Ok(ProviderReply {
            status: reply.status,
            body: parse_json(&reply.body)?,
        })
    }
}
