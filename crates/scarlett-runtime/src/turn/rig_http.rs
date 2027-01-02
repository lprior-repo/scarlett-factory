use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::Duration;

use bytes::Bytes;
use futures_util::TryStreamExt;
use http::HeaderMap;
use rig_reqwest::reqwest;
use tokio::time;

use crate::turn::FactoryError;
use crate::turn::http_endpoint::redacted_reqwest_error;
pub use crate::turn::provider::BodyStream;

mod bounded;
pub use bounded::{BoundedError, read_bounded};
pub mod once;
use crate::turn::provider::{
    Provider, ProviderReply, StreamedReply, StreamingProvider, WireRequest,
};
use bounded::{BoundedStream, MAX_BODY_BYTES, classify, oversize};
use once::read_bounded_receipt;
pub use once::{OnceError, OnceResponse, RESPONSES_PATH, ResponsesOnce};

const DEFAULT_CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
/// Streaming replies send headers before the first token, so a short wait.
const DEFAULT_STREAM_HEADERS_TIMEOUT: Duration = Duration::from_secs(60);
/// Buffered replies send headers only after the whole generation finished.
const DEFAULT_BUFFERED_HEADERS_TIMEOUT: Duration = Duration::from_secs(600);
const DEFAULT_BODY_TIMEOUT: Duration = Duration::from_secs(120);
const MAX_SCOPED_CLIENTS: usize = 64;
const MAX_IDLE_CONNECTIONS_PER_HOST: usize = 2;
const MAX_REDIRECTS: usize = 20;

#[derive(Clone, Copy)]
struct StageTimeouts {
    connect_timeout: Duration,
    stream_headers_timeout: Duration,
    buffered_headers_timeout: Duration,
    body_timeout: Duration,
}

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
    client: Arc<reqwest::Client>,
    stream_headers_timeout: Duration,
    buffered_headers_timeout: Duration,
    body_timeout: Duration,
    funding: Option<super::funded_http::CallFunding>,
}

fn base_client_builder() -> reqwest::ClientBuilder {
    reqwest::Client::builder()
        .no_proxy()
        .referer(false)
        .retry(reqwest::retry::never())
        .gzip(true)
        .deflate(true)
        .pool_idle_timeout(Duration::from_secs(45))
        .pool_max_idle_per_host(MAX_IDLE_CONNECTIONS_PER_HOST)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
struct ClientKey([u8; 32]);

#[derive(Default)]
struct ClientPool {
    clients: HashMap<ClientKey, Arc<reqwest::Client>>,
    insertion_order: VecDeque<ClientKey>,
}

impl ClientPool {
    fn get(
        &mut self,
        base_url: &str,
        tenant: &str,
        credential: &str,
        policy: &str,
        transport_policy: &str,
        build: impl FnOnce() -> Result<reqwest::Client, FactoryError>,
    ) -> Result<Arc<reqwest::Client>, FactoryError> {
        let key = client_key(base_url, tenant, credential, policy, transport_policy)?;
        if let Some(client) = self.clients.get(&key) {
            return Ok(Arc::clone(client));
        }

        let client = Arc::new(build()?);
        if self.clients.len() == MAX_SCOPED_CLIENTS
            && let Some(oldest) = self.insertion_order.pop_front()
        {
            self.clients.remove(&oldest);
        }
        self.insertion_order.push_back(key);
        self.clients.insert(key, Arc::clone(&client));
        Ok(client)
    }
}

fn client_key(
    base_url: &str,
    tenant: &str,
    credential: &str,
    policy: &str,
    transport_policy: &str,
) -> Result<ClientKey, FactoryError> {
    static KEY: LazyLock<[u8; 32]> =
        LazyLock::new(|| *blake3::hash(uuid::Uuid::new_v4().as_bytes()).as_bytes());
    let mut hasher = blake3::Hasher::new_keyed(&KEY);
    for value in [base_url, tenant, credential, policy, transport_policy] {
        let length = u64::try_from(value.len())
            .map_err(|_| FactoryError::new("rig http scope key length overflow"))?;
        hasher.update(&length.to_be_bytes());
        hasher.update(value.as_bytes());
    }
    Ok(ClientKey(*hasher.finalize().as_bytes()))
}

static CLIENT_POOL: LazyLock<Mutex<ClientPool>> = LazyLock::new(|| {
    Mutex::new(ClientPool {
        clients: HashMap::with_capacity(MAX_SCOPED_CLIENTS),
        insertion_order: VecDeque::with_capacity(MAX_SCOPED_CLIENTS),
    })
});

fn client_pool() -> &'static Mutex<ClientPool> {
    &CLIENT_POOL
}

fn pooled_client(
    base_url: &str,
    tenant: &str,
    credential: &str,
    policy: &str,
    transport_policy: &str,
    build: impl FnOnce() -> Result<reqwest::Client, FactoryError>,
) -> Result<Arc<reqwest::Client>, FactoryError> {
    match client_pool().lock() {
        Ok(mut pool) => pool.get(
            base_url,
            tenant,
            credential,
            policy,
            transport_policy,
            build,
        ),
        Err(poisoned) => poisoned.into_inner().get(
            base_url,
            tenant,
            credential,
            policy,
            transport_policy,
            build,
        ),
    }
}

pub(crate) fn pooled_transport_client(
    base_url: &str,
    tenant: &str,
    credential: &str,
    policy: &str,
    transport_policy: &str,
    build: impl FnOnce() -> Result<reqwest::Client, FactoryError>,
) -> Result<Arc<reqwest::Client>, FactoryError> {
    pooled_client(
        base_url,
        tenant,
        credential,
        policy,
        transport_policy,
        build,
    )
}

#[derive(Clone, Copy, Debug)]
enum Redirects {
    Follow,
    Refuse,
}

/// Follows redirects only within the origin that was first asked. reqwest drops
/// `Authorization` on a change of host but keeps `x-api-key`, `x-goog-api-key`
/// and the prompt, so a redirect elsewhere comes back as its own 3xx reply.
pub(crate) fn same_origin_redirects() -> reqwest::redirect::Policy {
    reqwest::redirect::Policy::custom(|attempt| {
        let same_origin = attempt
            .previous()
            .first()
            .is_some_and(|first| first.origin() == attempt.url().origin());
        if !same_origin {
            attempt.stop()
        } else if attempt.previous().len() > MAX_REDIRECTS {
            attempt.error("too many redirects")
        } else {
            attempt.follow()
        }
    })
}

fn build_client(
    connect_timeout: Duration,
    redirects: Redirects,
) -> Result<reqwest::Client, FactoryError> {
    base_client_builder()
        .redirect(match redirects {
            Redirects::Follow => same_origin_redirects(),
            Redirects::Refuse => reqwest::redirect::Policy::none(),
        })
        .default_headers(fetch_default_headers())
        .connect_timeout(connect_timeout)
        .build()
        .map_err(|error| FactoryError::new(format!("rig http client: {error}")))
}

impl RigHttp {
    pub fn new(base_url: impl Into<String>) -> Result<Self, FactoryError> {
        let base_url = base_url.into();
        let client = Arc::new(build_client(DEFAULT_CONNECT_TIMEOUT, Redirects::Follow)?);
        Ok(Self {
            base_url,
            client,
            stream_headers_timeout: DEFAULT_STREAM_HEADERS_TIMEOUT,
            buffered_headers_timeout: DEFAULT_BUFFERED_HEADERS_TIMEOUT,
            body_timeout: DEFAULT_BODY_TIMEOUT,
            funding: None,
        })
    }

    pub(crate) fn with_pool_scope(
        base_url: impl Into<String>,
        tenant: &str,
        credential: &str,
        policy: &str,
    ) -> Result<Self, FactoryError> {
        Self::with_scoped_stage_timeouts(
            base_url,
            tenant,
            credential,
            policy,
            Redirects::Follow,
            StageTimeouts {
                connect_timeout: DEFAULT_CONNECT_TIMEOUT,
                stream_headers_timeout: DEFAULT_STREAM_HEADERS_TIMEOUT,
                buffered_headers_timeout: DEFAULT_BUFFERED_HEADERS_TIMEOUT,
                body_timeout: DEFAULT_BODY_TIMEOUT,
            },
        )
    }

    pub(crate) fn with_pool_scope_no_redirects(
        base_url: impl Into<String>,
        tenant: &str,
        credential: &str,
        policy: &str,
    ) -> Result<Self, FactoryError> {
        Self::with_scoped_stage_timeouts(
            base_url,
            tenant,
            credential,
            policy,
            Redirects::Refuse,
            StageTimeouts {
                connect_timeout: DEFAULT_CONNECT_TIMEOUT,
                stream_headers_timeout: DEFAULT_STREAM_HEADERS_TIMEOUT,
                buffered_headers_timeout: DEFAULT_BUFFERED_HEADERS_TIMEOUT,
                body_timeout: DEFAULT_BODY_TIMEOUT,
            },
        )
    }

    pub(crate) fn with_pinned_pool_scope(
        base_url: &str,
        tenant: &str,
        credential: &str,
        policy: &str,
        pinned: &crate::outbound_http::PinnedEndpoint,
    ) -> Result<Self, FactoryError> {
        let transport_policy = format!("rig-http-pinned-v1:{}", pinned.address_scope());
        let client = pooled_client(base_url, tenant, credential, policy, &transport_policy, || {
            pinned.apply(base_client_builder())
                .default_headers(fetch_default_headers())
                .connect_timeout(DEFAULT_CONNECT_TIMEOUT)
                .build()
                .map_err(|error| FactoryError::new(format!("rig http client: {error}")))
        })?;
        Ok(Self {
            base_url: base_url.to_owned(),
            client,
            stream_headers_timeout: DEFAULT_STREAM_HEADERS_TIMEOUT,
            buffered_headers_timeout: DEFAULT_BUFFERED_HEADERS_TIMEOUT,
            body_timeout: DEFAULT_BODY_TIMEOUT,
            funding: None,
        })
    }

    /// One explicit header deadline for both buffered and streaming sends.
    pub fn with_timeouts(
        base_url: impl Into<String>,
        connect_timeout: Duration,
        headers_timeout: Duration,
        body_timeout: Duration,
    ) -> Result<Self, FactoryError> {
        let base_url = base_url.into();
        let client = Arc::new(build_client(connect_timeout, Redirects::Follow)?);
        Ok(Self {
            base_url,
            client,
            stream_headers_timeout: headers_timeout,
            buffered_headers_timeout: headers_timeout,
            body_timeout,
            funding: None,
        })
    }

    /// Separate header deadlines per mode. The body deadline is total and is
    /// enforced by [`read_bounded_receipt`] / [`BoundedStream`] only: reqwest's client
    /// `read_timeout` also covers the wait for response headers, so setting it
    /// would silently cap `buffered_headers_timeout` at the body deadline.
    pub fn with_stage_timeouts(
        base_url: impl Into<String>,
        connect_timeout: Duration,
        stream_headers_timeout: Duration,
        buffered_headers_timeout: Duration,
        body_timeout: Duration,
    ) -> Result<Self, FactoryError> {
        let base_url = base_url.into();
        let client = Arc::new(build_client(connect_timeout, Redirects::Follow)?);
        Ok(Self {
            base_url,
            client,
            stream_headers_timeout,
            buffered_headers_timeout,
            body_timeout,
            funding: None,
        })
    }

    fn with_scoped_stage_timeouts(
        base_url: impl Into<String>,
        tenant: &str,
        credential: &str,
        policy: &str,
        redirects: Redirects,
        timeouts: StageTimeouts,
    ) -> Result<Self, FactoryError> {
        let StageTimeouts {
            connect_timeout,
            stream_headers_timeout,
            buffered_headers_timeout,
            body_timeout,
        } = timeouts;
        let base_url = base_url.into();
        let transport_policy = format!(
            "rig-http-v1:connect-nanos={}:redirects={redirects:?}",
            connect_timeout.as_nanos()
        );
        let client = pooled_client(
            &base_url,
            tenant,
            credential,
            policy,
            &transport_policy,
            || build_client(connect_timeout, redirects),
        )?;
        Ok(Self {
            base_url,
            client,
            stream_headers_timeout,
            buffered_headers_timeout,
            body_timeout,
            funding: None,
        })
    }

    /// Attaches the budget identity this client sends under. Every later send
    /// is admitted before dispatch and settled from the reply it produced. A
    /// client without funding is unchanged: unscoped callers stay unbilled
    /// rather than being charged to a project nobody authenticated.
    pub fn with_funding(
        mut self,
        funding: super::funded_http::CallFunding,
    ) -> Self {
        self.funding = Some(funding);
        self
    }

    pub fn funded_round(&self) -> u32 {
        self.funding.as_ref().map_or(0, super::funded_http::CallFunding::round)
    }

    pub fn advance_funded_call(&self) -> Result<(), FactoryError> {
        self.funding.as_ref().map_or(Ok(()), super::funded_http::CallFunding::advance)
    }

    pub async fn send_raw(&self, request: &WireRequest) -> Result<RawReply, FactoryError> {
        self.send_raw_with_admission(request).await?
    }

    pub(crate) async fn send_raw_with_admission(&self, request: &WireRequest) -> Result<Result<RawReply, FactoryError>, FactoryError> {
        let Some(funding) = self.funding.clone() else {
            return Ok(self.send_raw_unfunded(request).await);
        };
        let call_id = funding.admit(request).await?;
        let settlement = super::funded_http::Settlement::new(funding, call_id);
        let reply = self.send_raw_unfunded(request).await;
        let (status, parsed) = match reply.as_ref() {
            Ok(reply) => (
                reply.status,
                serde_json::from_slice::<serde_json::Value>(&reply.body).ok(),
            ),
            Err(_) => (0, None),
        };
        if status == 429 {
            if let Err(error) = settlement.record_rate_limit().await {
                return Ok(Err(error));
            }
        } else {
            settlement.settle_buffered(status, parsed.as_ref());
        }
        Ok(reply)
    }

    async fn send_raw_unfunded(&self, request: &WireRequest) -> Result<RawReply, FactoryError> {
        let response = self.execute(request, self.buffered_headers_timeout).await?;
        let status = response.status().as_u16();
        let headers = response.headers().clone();
        let body = read_bounded_receipt(response, self.body_timeout)
            .await
            .map_err(BoundedError::from)?;
        Ok(RawReply {
            status,
            headers,
            body,
        })
    }

    pub async fn send_stream(&self, request: &WireRequest) -> Result<StreamReply, FactoryError> {
        let funding = self.funding.clone();
        let settlement = match &funding {
            Some(funding) => {
                let call_id = funding.admit(request).await?;
                Some(super::funded_http::Settlement::new(funding.clone(), call_id))
            }
            None => None,
        };
        let reply = self.send_stream_unfunded(request).await;
        let (status, headers, body) = match reply {
            Ok(reply) => (reply.status, reply.headers, reply.body),
            Err(error) => return Err(error),
        };
        let body = match settlement {
            Some(settlement) if status == 429 => {
                settlement.record_rate_limit().await?;
                body
            }
            Some(settlement) => Box::pin(super::funded_http::FundedBody::from_settlement(
                settlement, status, body,
            )) as BodyStream,
            None => body,
        };
        Ok(StreamReply {
            status,
            headers,
            body,
        })
    }

    async fn send_stream_unfunded(
        &self,
        request: &WireRequest,
    ) -> Result<StreamReply, FactoryError> {
        let response = self.execute(request, self.stream_headers_timeout).await?;
        let status = response.status().as_u16();
        let headers = response.headers().clone();
        let limit = u64::try_from(MAX_BODY_BYTES)
            .map_err(|_| FactoryError::new("rig http body limit overflow"))?;
        if let Some(declared) = response.content_length()
            && declared > limit
        {
            return Err(FactoryError::from(oversize(MAX_BODY_BYTES)));
        }
        let inner: BodyStream = Box::pin(
            response
                .bytes_stream()
                .map_err(|error| FactoryError::from(classify(&error, "response body"))),
        );
        let bounded = BoundedStream::new(inner, MAX_BODY_BYTES, self.body_timeout);
        let body: BodyStream = Box::pin(bounded);
        Ok(StreamReply {
            status,
            headers,
            body,
        })
    }

    async fn execute(
        &self,
        request: &WireRequest,
        headers_timeout: Duration,
    ) -> Result<reqwest::Response, FactoryError> {
        let request = self.build(request)?;
        match time::timeout(headers_timeout, self.client.execute(request)).await {
            Err(_) => Err(FactoryError::from(BoundedError::Timeout(
                "response headers",
            ))),
            Ok(Err(error)) => Err(FactoryError::from(classify(&error, "response headers"))),
            Ok(Ok(response)) => Ok(response),
        }
    }

    fn build(&self, request: &WireRequest) -> Result<reqwest::Request, FactoryError> {
        let body = serde_json::to_vec(&request.body)
            .map_err(|error| FactoryError::new(format!("rig http payload: {error}")))?;
        let mut headers = HeaderMap::new();
        for (name, value) in &request.headers {
            let name = http::HeaderName::from_bytes(name.as_bytes())
                .map_err(|error| FactoryError::new(format!("rig http header: {error}")))?;
            let value = http::HeaderValue::from_bytes(value.as_bytes())
                .map_err(|error| FactoryError::new(format!("rig http header: {error}")))?;
            headers.insert(name, value);
        }
        self.client
            .post(format!("{}{}", self.base_url, request.path))
            .headers(headers)
            .body(Bytes::from(body))
            .build()
            .map_err(|error| BoundedError::Build(redacted_reqwest_error(&error).to_string()).into())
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

    pub fn with_pool_scope(
        base_url: impl Into<String>,
        tenant: &str,
        credential: &str,
        policy: &str,
    ) -> Result<Self, FactoryError> {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(|error| FactoryError::new(error.to_string()))?;
        Ok(Self {
            http: RigHttp::with_pool_scope(base_url, tenant, credential, policy)?,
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

/// A failed reply may be an HTML or plain-text page. Its status decides whether
/// the turn is retried, so only a successful reply must be JSON.
fn provider_reply(reply: &RawReply) -> Result<ProviderReply, FactoryError> {
    let raw = String::from_utf8_lossy(&reply.body).into_owned();
    let body = match parse_json(&reply.body) {
        Ok(body) => body,
        Err(error) if (200..300).contains(&reply.status) => return Err(error),
        Err(_) => serde_json::Value::String(raw.clone()),
    };
    Ok(ProviderReply {
        status: reply.status,
        body,
        raw,
    })
}

impl Provider for RigProvider {
    fn send(&self, request: &WireRequest) -> Result<ProviderReply, FactoryError> {
        provider_reply(&self.send_raw_blocking(request)?)
    }
}

#[cfg(test)]
mod pool_tests {
    use super::*;

    fn get(
        pool: &mut ClientPool,
        tenant: &str,
        credential: &str,
        policy: &str,
    ) -> Arc<reqwest::Client> {
        pool.get(
            "https://provider.example/v1",
            tenant,
            credential,
            policy,
            "transport-a",
            || {
                base_client_builder()
                    .build()
                    .map_err(|error| FactoryError::new(error.to_string()))
            },
        )
        .expect("test client builds")
    }

    #[test]
    fn reuses_a_client_only_for_the_exact_endpoint_credential_policy_and_tenant() {
        let mut pool = ClientPool::default();
        let tenant_a = get(&mut pool, "tenant-a", "credential-a", "policy-a");
        let same_scope = get(&mut pool, "tenant-a", "credential-a", "policy-a");
        let other_tenant = get(&mut pool, "tenant-b", "credential-a", "policy-a");
        let other_credential = get(&mut pool, "tenant-a", "credential-b", "policy-a");
        let other_policy = get(&mut pool, "tenant-a", "credential-a", "policy-b");
        let other_endpoint = pool
            .get(
                "https://other-provider.example/v1",
                "tenant-a",
                "credential-a",
                "policy-a",
                "transport-a",
                || {
                    base_client_builder()
                        .build()
                        .map_err(|error| FactoryError::new(error.to_string()))
                },
            )
            .expect("test client builds");

        assert!(Arc::ptr_eq(&tenant_a, &same_scope));
        assert!(!Arc::ptr_eq(&tenant_a, &other_tenant));
        assert!(!Arc::ptr_eq(&tenant_a, &other_credential));
        assert!(!Arc::ptr_eq(&tenant_a, &other_policy));
        assert!(!Arc::ptr_eq(&tenant_a, &other_endpoint));
        let other_transport = pool
            .get(
                "https://provider.example/v1",
                "tenant-a",
                "credential-a",
                "policy-a",
                "transport-b",
                || {
                    base_client_builder()
                        .build()
                        .map_err(|error| FactoryError::new(error.to_string()))
                },
            )
            .expect("test client builds");
        assert!(!Arc::ptr_eq(&tenant_a, &other_transport));
        assert_eq!(pool.clients.len(), 6);
    }

    #[test]
    fn pool_evicts_oldest_scope_at_its_fixed_capacity() {
        let mut pool = ClientPool::default();
        let oldest = client_key(
            "https://provider.example/v1",
            "tenant-0",
            "credential",
            "policy",
            "transport-a",
        )
        .expect("client key lengths fit u64");
        for tenant in 0..=MAX_SCOPED_CLIENTS {
            let tenant = format!("tenant-{tenant}");
            let _ = get(&mut pool, &tenant, "credential", "policy");
        }

        assert_eq!(pool.clients.len(), MAX_SCOPED_CLIENTS);
        assert_eq!(pool.insertion_order.len(), MAX_SCOPED_CLIENTS);
        assert!(!pool.clients.contains_key(&oldest));
    }

    #[test]
    fn html_error_page_keeps_its_status_but_a_success_must_be_json() {
        let page = |status| RawReply {
            status,
            body: "<html>Bad Gateway</html>".into(),
            headers: HeaderMap::new(),
        };
        let failed = provider_reply(&page(502)).expect("a failed reply keeps its status");
        assert_eq!(failed.status, 502);
        assert_eq!(failed.body, "<html>Bad Gateway</html>");
        assert!(provider_reply(&page(200)).is_err());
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
