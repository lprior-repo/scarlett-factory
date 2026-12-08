//! Transport/bootstrap equivalents of `integrations/platform/platform-connect.js`.
//!
//! Concrete Connect clients and HTTP transports enter through explicit ports. This keeps the
//! proxy boundary and failure logging deterministic without introducing a network client here.

use async_trait::async_trait;
use serde_json::{Map, Value};
use std::collections::BTreeMap;
use std::error::Error;
use std::fmt::{Display, Formatter};
use std::io::Write;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use url::Url;

/// The placeholder bearer provider clients use when Connect supplies the real platform credential.
pub const CONNECT_PROXY_TOKEN: &str = "mastra-connect";

/// A normalized Fetch `Headers` collection: lower-case names, trimmed values, sorted entries.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct HeaderList(BTreeMap<String, String>);

impl HeaderList {
    /// Normalizes names and values before collecting Fetch entries into an object.
    pub fn from_entries(
        entries: impl IntoIterator<Item = (String, String)>,
    ) -> Result<Self, HeaderError> {
        let values = entries.into_iter().try_fold(
            BTreeMap::<String, String>::new(),
            |mut values, (mut name, value)| {
                if name.is_empty() || !name.bytes().all(is_header_name_byte) {
                    return Err(HeaderError::InvalidName(name));
                }
                let trimmed = value.trim_matches([' ', '\t', '\r', '\n']);
                if !trimmed.chars().all(is_header_value_char) {
                    return Err(HeaderError::InvalidValue(name));
                }
                name.make_ascii_lowercase();
                let value = if trimmed.len() == value.len() {
                    value
                } else {
                    trimmed.to_owned()
                };
                if name == "set-cookie" {
                    // Headers yields separate Set-Cookie entries; Object.fromEntries keeps the last.
                    values.insert(name, value);
                } else {
                    match values.entry(name) {
                        std::collections::btree_map::Entry::Occupied(mut entry) => {
                            entry.get_mut().push_str(", ");
                            entry.get_mut().push_str(&value);
                        }
                        std::collections::btree_map::Entry::Vacant(entry) => {
                            entry.insert(value);
                        }
                    }
                }
                Ok(values)
            },
        )?;
        Ok(Self(values))
    }

    /// An empty header collection.
    #[must_use]
    pub fn empty() -> Self {
        Self(BTreeMap::new())
    }

    /// Looks up a header without regard to ASCII case.
    #[must_use]
    pub fn get(&self, name: &str) -> Option<&str> {
        if name.bytes().any(|byte| byte.is_ascii_uppercase()) {
            self.0.get(&name.to_ascii_lowercase())
        } else {
            self.0.get(name)
        }
        .map(String::as_str)
    }

    /// Iterates normalized entries in the order exposed by Fetch `Headers.entries()`.
    pub fn entries(&self) -> impl Iterator<Item = (&str, &str)> {
        self.0
            .iter()
            .map(|(name, value)| (name.as_str(), value.as_str()))
    }
}

fn is_header_name_byte(byte: u8) -> bool {
    matches!(
        byte,
        b'!'
            | b'#'..=b'\''
            | b'*'
            | b'+'
            | b'-'
            | b'.'
            | b'0'..=b'9'
            | b'A'..=b'Z'
            | b'^'
            | b'_'
            | b'`'
            | b'a'..=b'z'
            | b'|'
            | b'~'
    )
}

fn is_header_value_char(character: char) -> bool {
    character <= '\u{00ff}' && !matches!(character, '\0' | '\r' | '\n')
}

/// Why a header list could not be represented as a Fetch `Headers` object.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HeaderError {
    InvalidName(String),
    InvalidValue(String),
}

impl Display for HeaderError {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::InvalidName(name) => write!(formatter, "invalid HTTP header name: {name}"),
            Self::InvalidValue(name) => write!(formatter, "invalid HTTP header value for {name}"),
        }
    }
}

impl Error for HeaderError {}

/// A Fetch input, retaining whether the source passed a string, URL, or Request.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FetchInput {
    String(String),
    Url(Url),
    Request { url: String },
}

impl FetchInput {
    fn url(&self) -> &str {
        match self {
            Self::String(url) => url,
            Self::Url(url) => url.as_str(),
            Self::Request { url } => url,
        }
    }
}

/// The values of `init.body` relevant to the Connect proxy's JSON-only boundary.
#[derive(Clone, Debug, Default, PartialEq)]
pub enum ProxyBody {
    #[default]
    Missing,
    Null,
    String(String),
    NonString,
}

/// Optional values accepted by `connectProxyFetch`.
#[derive(Clone, Debug, Default)]
pub struct ProxyFetchInit {
    pub method: Option<String>,
    pub headers: Vec<(String, String)>,
    pub body: ProxyBody,
    pub signal: Option<AbortSignal>,
}

/// A cloneable abort signal that preserves identity across the client boundary.
#[derive(Clone, Debug, Default)]
pub struct AbortSignal(Arc<AtomicBool>);

impl AbortSignal {
    /// Creates a non-aborted signal.
    #[must_use]
    pub fn new() -> Self {
        Self(Arc::new(AtomicBool::new(false)))
    }

    /// Marks the shared signal as aborted.
    pub fn abort(&self) {
        self.0.store(true, Ordering::Release);
    }

    /// Reads the shared aborted state.
    #[must_use]
    pub fn is_aborted(&self) -> bool {
        self.0.load(Ordering::Acquire)
    }

    /// Whether two handles refer to the same abort signal.
    #[must_use]
    pub fn is_same_signal(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

/// Options passed from the proxy to the Connect client's raw JSON request method.
#[derive(Clone, Debug)]
pub struct ConnectRequestInit {
    pub headers: HeaderList,
    pub body: Option<Value>,
    pub signal: Option<AbortSignal>,
}

/// A response returned by an injected transport. It is shared to preserve response identity.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlatformResponse {
    pub status: u16,
    pub headers: HeaderList,
    pub body: Arc<[u8]>,
}

impl PlatformResponse {
    /// The Fetch `Response.ok` status predicate.
    #[must_use]
    pub fn is_ok(&self) -> bool {
        (200..=299).contains(&self.status)
    }
}

/// A Fetch failure, including non-Error JavaScript throws stringified at the adapter boundary.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FetchFailure {
    Error { name: String, message: String },
    NonError { stringified: String },
}

impl FetchFailure {
    fn name(&self) -> Option<&str> {
        match self {
            Self::Error { name, .. } => Some(name),
            Self::NonError { .. } => None,
        }
    }

    fn message(&self) -> &str {
        match self {
            Self::Error { message, .. } => message,
            Self::NonError { stringified } => stringified,
        }
    }
}

impl Display for FetchFailure {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(self.message())
    }
}

impl Error for FetchFailure {}

/// The request shape passed through the wrapped Fetch implementation.
#[derive(Clone, Debug)]
pub struct FetchInit {
    pub method: Option<String>,
    pub headers: HeaderList,
    pub body: Option<String>,
    pub signal: Option<AbortSignal>,
    pub redirect: Option<String>,
}

/// Input to a Fetch implementation, preserving the opaque response path.
#[derive(Clone, Debug)]
pub struct FetchRequest {
    pub input: FetchInput,
    pub init: Option<FetchInit>,
}

/// I/O port corresponding to the `fetch` implementation passed to ConnectClient.
#[async_trait]
pub trait PlatformFetch: Send + Sync {
    async fn fetch(
        &self,
        request: FetchRequest,
    ) -> Result<Arc<PlatformResponse>, Arc<FetchFailure>>;
}

/// The raw-call subset of `@mastra/connect`'s `ConnectClient` used by this integration.
/// As in Connect's `fetchRaw`, implementations must validate the relative path and
/// replace reserved request headers with the platform credential and context.
#[async_trait]
pub trait ConnectClient: Send + Sync {
    fn base_url(&self) -> &str;

    async fn fetch_raw(
        &self,
        method: &str,
        path: &str,
        init: ConnectRequestInit,
    ) -> Result<Arc<PlatformResponse>, Arc<FetchFailure>>;
}

/// Severity used by the platform stderr log format.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LogLevel {
    Info,
    Warn,
    Error,
}

impl LogLevel {
    fn as_str(self) -> &'static str {
        match self {
            Self::Info => "INFO",
            Self::Warn => "WARN",
            Self::Error => "ERROR",
        }
    }
}

/// Structured line emitted by the platform failure logger.
#[derive(Clone, Debug, PartialEq)]
pub struct PlatformLogRecord {
    pub level: LogLevel,
    pub message: String,
    pub fields: Vec<(String, Value)>,
}

/// Formats records using `platform/logging.js`'s stderr prefix and JSON metadata shape.
pub fn format_platform_log(record: &PlatformLogRecord) -> Result<String, serde_json::Error> {
    let fields = record
        .fields
        .iter()
        .fold(Map::new(), |mut fields, (name, value)| {
            fields.insert(name.clone(), value.clone());
            fields
        });
    let metadata = if fields.is_empty() {
        String::new()
    } else {
        format!(" {}", serde_json::to_string(&Value::Object(fields))?)
    };
    Ok(format!(
        "[Mastra Factory] {} {}{}\n",
        record.level.as_str(),
        record.message,
        metadata
    ))
}

/// A non-fallible log port so diagnostic failures cannot replace a transport result or error.
pub trait PlatformLogSink: Send + Sync {
    fn emit(&self, record: PlatformLogRecord);
}

/// Writes platform log records to stderr and records whether any write failed.
#[derive(Debug, Default)]
pub struct StderrPlatformLogSink {
    write_failed: AtomicBool,
}

impl StderrPlatformLogSink {
    /// Whether formatting or writing a record has failed since construction.
    #[must_use]
    pub fn write_failed(&self) -> bool {
        self.write_failed.load(Ordering::Relaxed)
    }
}

impl PlatformLogSink for StderrPlatformLogSink {
    fn emit(&self, record: PlatformLogRecord) {
        match format_platform_log(&record) {
            Ok(line) => match std::io::stderr().lock().write_all(line.as_bytes()) {
                Ok(()) => (),
                Err(_) => self.write_failed.store(true, Ordering::Relaxed),
            },
            Err(_) => self.write_failed.store(true, Ordering::Relaxed),
        }
    }
}

struct FailureLoggingFetch {
    inner: Arc<dyn PlatformFetch>,
    logger: Arc<dyn PlatformLogSink>,
}

impl FailureLoggingFetch {
    fn new(inner: Arc<dyn PlatformFetch>, logger: Arc<dyn PlatformLogSink>) -> Self {
        Self { inner, logger }
    }
}

#[async_trait]
impl PlatformFetch for FailureLoggingFetch {
    #[tracing::instrument(skip_all)]
    async fn fetch(
        &self,
        request: FetchRequest,
    ) -> Result<Arc<PlatformResponse>, Arc<FetchFailure>> {
        let method = request
            .init
            .as_ref()
            .and_then(|init| init.method.as_deref())
            .map_or_else(|| "GET".to_owned(), str::to_owned);
        let path = request_path(request.input.url());
        let token = request
            .init
            .as_ref()
            .and_then(|init| bearer_token(&init.headers).map(str::to_owned));
        match self.inner.fetch(request).await {
            Ok(response) => {
                if !response.is_ok() && !(300..=399).contains(&response.status) {
                    self.logger
                        .emit(response_failure_log(&method, &path, &response));
                }
                Ok(response)
            }
            Err(error) => {
                self.logger.emit(transport_failure_log(
                    &method,
                    &path,
                    &error,
                    token.as_deref(),
                ));
                Err(error)
            }
        }
    }
}

/// Selects an already-constructed Connect client or creates one with wrapped Fetch logging.
pub enum PlatformConnectClientInput<C, O> {
    Existing(C),
    Options {
        options: O,
        fetch: Arc<dyn PlatformFetch>,
        logger: Arc<dyn PlatformLogSink>,
    },
}

/// Returns existing clients unchanged; new clients receive Fetch failure logging.
pub fn create_platform_connect_client<C, O, E>(
    input: PlatformConnectClientInput<C, O>,
    build: impl FnOnce(O, Arc<dyn PlatformFetch>) -> Result<C, E>,
) -> Result<C, E> {
    match input {
        PlatformConnectClientInput::Existing(client) => Ok(client),
        PlatformConnectClientInput::Options {
            options,
            fetch,
            logger,
        } => build(options, Arc::new(FailureLoggingFetch::new(fetch, logger))),
    }
}

/// Errors produced before or during a Connect proxy request.
#[derive(Debug)]
pub enum ConnectProxyError {
    InvalidUrl,
    OutsideConnectApi { origin: String },
    NonStringJsonBody,
    InvalidJson(serde_json::Error),
    InvalidHeaders(HeaderError),
    Fetch(Arc<FetchFailure>),
}

impl Display for ConnectProxyError {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::InvalidUrl => formatter.write_str("Invalid URL"),
            Self::OutsideConnectApi { origin } => write!(
                formatter,
                "Refusing to send a request outside the Connect API: {origin}."
            ),
            Self::NonStringJsonBody => {
                formatter.write_str("Connect proxy requests must have a JSON string body.")
            }
            Self::InvalidJson(error) => Display::fmt(error, formatter),
            Self::InvalidHeaders(error) => Display::fmt(error, formatter),
            Self::Fetch(error) => Display::fmt(error, formatter),
        }
    }
}

impl Error for ConnectProxyError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::InvalidJson(error) => Some(error),
            Self::InvalidHeaders(error) => Some(error),
            Self::Fetch(error) => Some(error.as_ref()),
            Self::InvalidUrl | Self::OutsideConnectApi { .. } | Self::NonStringJsonBody => None,
        }
    }
}

/// Sends one JSON-only provider request through `ConnectClient.fetchRaw`.
#[tracing::instrument(skip_all)]
pub async fn connect_proxy_fetch<C: ConnectClient + ?Sized>(
    connect: &C,
    input: FetchInput,
    init: Option<ProxyFetchInit>,
) -> Result<Arc<PlatformResponse>, ConnectProxyError> {
    let url = input.url();
    let Some(path) = url
        .strip_prefix(connect.base_url())
        .filter(|path| path.starts_with('/'))
    else {
        let origin = Url::parse(url)
            .map(|parsed| parsed.origin().ascii_serialization())
            .map_err(|_| ConnectProxyError::InvalidUrl)?;
        return Err(ConnectProxyError::OutsideConnectApi { origin });
    };
    let init = init.unwrap_or_default();
    if matches!(init.body, ProxyBody::NonString) {
        return Err(ConnectProxyError::NonStringJsonBody);
    }
    let headers =
        HeaderList::from_entries(init.headers).map_err(ConnectProxyError::InvalidHeaders)?;
    let body = parse_proxy_body(init.body)?;
    let method = init.method.as_deref().unwrap_or("GET");
    connect
        .fetch_raw(
            method,
            path,
            ConnectRequestInit {
                headers,
                body,
                signal: init.signal,
            },
        )
        .await
        .map_err(ConnectProxyError::Fetch)
}

fn parse_proxy_body(body: ProxyBody) -> Result<Option<Value>, ConnectProxyError> {
    match body {
        ProxyBody::Missing | ProxyBody::Null => Ok(None),
        ProxyBody::NonString => Err(ConnectProxyError::NonStringJsonBody),
        ProxyBody::String(body) if body.is_empty() => Ok(None),
        ProxyBody::String(body) => serde_json::from_str(&body)
            .map(Some)
            .map_err(ConnectProxyError::InvalidJson),
    }
}

fn request_path(url: &str) -> String {
    Url::parse(url).map_or_else(
        |_| url.split_once('?').map_or(url, |(path, _)| path).to_owned(),
        |parsed| parsed.path().to_owned(),
    )
}

fn bearer_token(headers: &HeaderList) -> Option<&str> {
    let authorization = headers.get("authorization")?;
    let (scheme, credentials) = authorization.split_once(factory_github::js::is_js_whitespace)?;
    if !scheme.eq_ignore_ascii_case("Bearer") {
        return None;
    }
    let token = factory_github::js::js_trim(credentials);
    (!token.is_empty()).then_some(token)
}

fn transport_failure_log(
    method: &str,
    path: &str,
    error: &FetchFailure,
    token: Option<&str>,
) -> PlatformLogRecord {
    let message = token.map_or_else(
        || error.message().to_owned(),
        |token| error.message().replace(token, "[REDACTED]"),
    );
    let fields = [
        Some(("method".to_owned(), Value::String(method.to_owned()))),
        Some(("path".to_owned(), Value::String(path.to_owned()))),
        error
            .name()
            .map(|name| ("name".to_owned(), Value::String(name.to_owned()))),
        Some(("message".to_owned(), Value::String(message))),
    ]
    .into_iter()
    .flatten()
    .collect();
    PlatformLogRecord {
        level: LogLevel::Error,
        message: "Platform API transport error".to_owned(),
        fields,
    }
}

fn response_failure_log(
    method: &str,
    path: &str,
    response: &PlatformResponse,
) -> PlatformLogRecord {
    let fields = [
        ("method".to_owned(), Value::String(method.to_owned())),
        ("path".to_owned(), Value::String(path.to_owned())),
        ("status".to_owned(), Value::from(response.status)),
    ]
    .into_iter()
    .chain(
        response
            .headers
            .get("retry-after")
            .map(|value| ("retryAfter".to_owned(), Value::String(value.to_owned()))),
    )
    .collect();
    PlatformLogRecord {
        level: LogLevel::Error,
        message: "Platform API request failed".to_owned(),
        fields,
    }
}
