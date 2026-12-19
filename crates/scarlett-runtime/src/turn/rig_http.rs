use bytes::Bytes;
use futures_util::{StreamExt, stream};
use http::{HeaderMap, Request};
use rig_core::http_client::{Error as HttpError, HttpClientExt};
use rig_reqwest::ReqwestClient;
use rig_reqwest::reqwest;

use crate::turn::FactoryError;
pub use crate::turn::provider::BodyStream;

pub mod once;
use crate::turn::provider::{
    AsyncProvider, Provider, ProviderReply, StreamedReply, StreamingProvider, WireRequest,
};
pub use once::{OnceError, OnceResponse, RESPONSES_PATH, ResponsesOnce};

pub struct StreamReply {
    pub status: u16,
    pub headers: HeaderMap,
    pub body: BodyStream,
}

pub struct RawReply {
    pub status: u16,
    pub headers: HeaderMap,
    pub body: Bytes,
}

#[derive(Clone)]
pub struct RigHttp {
    base_url: String,
    client: ReqwestClient,
}

fn base_client_builder() -> reqwest::ClientBuilder {
    reqwest::Client::builder()
        .no_proxy()
        .referer(false)
        .retry(reqwest::retry::never())
        .gzip(true)
        .deflate(true)
}

impl RigHttp {
    pub fn new(base_url: impl Into<String>) -> Result<Self, FactoryError> {
        let http = base_client_builder()
            .redirect(reqwest::redirect::Policy::limited(20))
            .default_headers(fetch_default_headers())
            .build()
            .map_err(|error| FactoryError::new(error.to_string()))?;
        Ok(Self {
            base_url: base_url.into(),
            client: ReqwestClient::from(http),
        })
    }

    pub async fn send_raw(&self, request: &WireRequest) -> Result<RawReply, FactoryError> {
        let http_request = self.build(request)?;
        match self.client.send(http_request).await {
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
    }

    pub async fn send_stream(&self, request: &WireRequest) -> Result<StreamReply, FactoryError> {
        let http_request = self.build(request)?;
        match self.client.send_streaming(http_request).await {
            Ok(response) => {
                let (parts, body) = response.into_parts();
                Ok(StreamReply {
                    status: parts.status.as_u16(),
                    headers: parts.headers,
                    body: Box::pin(
                        body.map(|chunk| {
                            chunk.map_err(|error| FactoryError::new(error.to_string()))
                        }),
                    ),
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

fn fetch_default_headers() -> HeaderMap {
    [
        ("accept", "*/*"),
        ("accept-encoding", "gzip, deflate"),
        ("accept-language", "*"),
        ("connection", "keep-alive"),
        ("sec-fetch-mode", "cors"),
    ]
    .into_iter()
    .map(|(name, value)| {
        (
            http::HeaderName::from_static(name),
            http::HeaderValue::from_static(value),
        )
    })
    .collect()
}

pub struct RigProvider {
    http: RigHttp,
    runtime: tokio::runtime::Runtime,
}

impl RigProvider {
    pub fn new(base_url: impl Into<String>) -> Result<Self, FactoryError> {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(|error| FactoryError::new(error.to_string()))?;
        Ok(Self {
            http: RigHttp::new(base_url)?,
            runtime,
        })
    }

    pub fn send_raw_blocking(&self, request: &WireRequest) -> Result<RawReply, FactoryError> {
        self.runtime.block_on(self.http.send_raw(request))
    }
}

fn parse_json(bytes: &[u8]) -> Result<serde_json::Value, FactoryError> {
    serde_json::from_slice(bytes).map_err(|error| FactoryError::new(error.to_string()))
}

impl Provider for RigProvider {
    fn send(&self, request: &WireRequest) -> Result<ProviderReply, FactoryError> {
        let reply = self.send_raw_blocking(request)?;
        Ok(ProviderReply {
            status: reply.status,
            body: parse_json(&reply.body)?,
            raw: String::from_utf8_lossy(&reply.body).into_owned(),
        })
    }
}

impl AsyncProvider for RigHttp {
    async fn send(&self, request: &WireRequest) -> Result<ProviderReply, FactoryError> {
        let reply = self.send_raw(request).await?;
        Ok(ProviderReply {
            status: reply.status,
            body: parse_json(&reply.body)?,
            raw: String::from_utf8_lossy(&reply.body).into_owned(),
        })
    }
}

impl StreamingProvider for RigHttp {
    async fn send_stream(&self, request: &WireRequest) -> Result<StreamedReply, FactoryError> {
        let reply = RigHttp::send_stream(self, request).await?;
        Ok(StreamedReply {
            status: reply.status,
            body: reply.body,
        })
    }
}
