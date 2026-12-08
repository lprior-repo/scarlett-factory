//! Replays `fixtures/platform_connect_capture.jsonl` captured from the installed Factory exports
//! under Node 24.14.0 with synthetic transports only.

use async_trait::async_trait;
use factory_reconcile::platform_connect::{
    AbortSignal, CONNECT_PROXY_TOKEN, ConnectClient, ConnectProxyError, ConnectRequestInit,
    FetchFailure, FetchInit, FetchInput, FetchRequest, HeaderList, PlatformConnectClientInput,
    PlatformFetch, PlatformLogRecord, PlatformLogSink, PlatformResponse, ProxyBody, ProxyFetchInit,
    connect_proxy_fetch, create_platform_connect_client, format_platform_log,
};
use serde_json::{Value, json};
use std::error::Error;
use std::sync::{Arc, Mutex};
use url::Url;

const FIXTURE: &str = include_str!("fixtures/platform_connect_capture.jsonl");
const SYNTHETIC_TOKEN: &str = "synthetic-platform-connect-token";
type TestResult = Result<(), Box<dyn Error>>;

fn field<'a>(value: &'a Value, name: &str) -> Result<&'a Value, Box<dyn Error>> {
    value
        .get(name)
        .ok_or_else(|| format!("missing field {name}").into())
}

fn text(value: &Value, name: &str) -> Result<String, Box<dyn Error>> {
    field(value, name)?
        .as_str()
        .map(str::to_owned)
        .ok_or_else(|| format!("field {name} is not a string").into())
}

fn pairs(value: &Value) -> Result<Vec<(String, String)>, Box<dyn Error>> {
    value
        .as_array()
        .ok_or("header pairs are not an array")?
        .iter()
        .map(|pair| {
            let pair = pair.as_array().ok_or("header pair is not an array")?;
            let name = pair
                .first()
                .and_then(Value::as_str)
                .ok_or("header name is missing")?;
            let value = pair
                .get(1)
                .and_then(Value::as_str)
                .ok_or("header value is missing")?;
            Ok((name.to_owned(), value.to_owned()))
        })
        .collect()
}

fn fixture_rows() -> Result<Vec<Value>, serde_json::Error> {
    FIXTURE
        .lines()
        .filter(|line| !line.is_empty())
        .map(serde_json::from_str)
        .collect()
}

#[derive(Clone)]
struct RawCall {
    method: String,
    path: String,
    headers: HeaderList,
    body: Option<Value>,
    signal_forwarded: bool,
}

struct FakeConnect {
    base_url: String,
    response: Arc<PlatformResponse>,
    failure: Option<Arc<FetchFailure>>,
    expected_signal: Option<AbortSignal>,
    calls: Mutex<Vec<RawCall>>,
}

#[async_trait]
impl ConnectClient for FakeConnect {
    fn base_url(&self) -> &str {
        &self.base_url
    }

    async fn fetch_raw(
        &self,
        method: &str,
        path: &str,
        init: ConnectRequestInit,
    ) -> Result<Arc<PlatformResponse>, Arc<FetchFailure>> {
        let signal_forwarded = match (&self.expected_signal, &init.signal) {
            (Some(expected), Some(actual)) => expected.is_same_signal(actual),
            (None, None) => true,
            _ => false,
        };
        let call = RawCall {
            method: method.to_owned(),
            path: path.to_owned(),
            headers: init.headers,
            body: init.body,
            signal_forwarded,
        };
        match self.calls.lock() {
            Ok(mut calls) => calls.push(call),
            Err(poisoned) => poisoned.into_inner().push(call),
        }
        match &self.failure {
            Some(failure) => Err(failure.clone()),
            None => Ok(self.response.clone()),
        }
    }
}

fn call_json(call: &RawCall) -> Value {
    let body = match &call.body {
        Some(value) => json!({"state": "value", "value": value}),
        None => json!({"state": "missing"}),
    };
    let headers = call
        .headers
        .entries()
        .map(|(name, value)| json!([name, value]))
        .collect::<Vec<_>>();
    json!({
        "method": call.method,
        "path": call.path,
        "headers": headers,
        "body": body,
        "signalForwarded": call.signal_forwarded,
    })
}

type ProxyInput = (FetchInput, Option<ProxyFetchInit>, Option<AbortSignal>);

fn proxy_input(value: &Value) -> Result<ProxyInput, Box<dyn Error>> {
    let url = text(value, "url")?;
    let input = match text(value, "urlKind")?.as_str() {
        "string" => FetchInput::String(url),
        "url" => FetchInput::Url(Url::parse(&url)?),
        "request" => FetchInput::Request { url },
        kind => return Err(format!("unknown Fetch input kind {kind}").into()),
    };
    let init_value = field(value, "init")?;
    if init_value.is_null() {
        return Ok((input, None, None));
    }
    let method = init_value
        .get("method")
        .and_then(Value::as_str)
        .map(str::to_owned);
    let headers = init_value
        .get("headers")
        .map(pairs)
        .transpose()?
        .unwrap_or_default();
    let body = match init_value.get("body") {
        None => ProxyBody::Missing,
        Some(Value::Null) => ProxyBody::Null,
        Some(Value::String(body)) => ProxyBody::String(body.clone()),
        Some(_) => ProxyBody::NonString,
    };
    let signal = match init_value.get("signal").and_then(Value::as_bool) {
        Some(true) => Some(AbortSignal::new()),
        Some(false) | None => None,
    };
    let init = ProxyFetchInit {
        method,
        headers,
        body,
        signal: signal.clone(),
    };
    Ok((input, Some(init), signal))
}

fn proxy_error(error: &ConnectProxyError) -> (Value, bool, bool) {
    match error {
        ConnectProxyError::InvalidUrl => (
            json!({"name": "TypeError", "message": error.to_string()}),
            false,
            false,
        ),
        ConnectProxyError::OutsideConnectApi { .. } | ConnectProxyError::NonStringJsonBody => (
            json!({"name": "Error", "message": error.to_string()}),
            false,
            false,
        ),
        ConnectProxyError::InvalidJson(_) => (
            json!({"name": "SyntaxError", "message": error.to_string()}),
            false,
            true,
        ),
        ConnectProxyError::InvalidHeaders(_) => (
            json!({"name": "TypeError", "message": error.to_string()}),
            false,
            true,
        ),
        ConnectProxyError::Fetch(error) => match error.as_ref() {
            FetchFailure::Error { name, message } => {
                (json!({"name": name, "message": message}), true, false)
            }
            FetchFailure::NonError { stringified } => {
                (json!({"name": null, "message": stringified}), true, false)
            }
        },
    }
}

#[tokio::test]
async fn proxy_bootstrap_and_transport_match_installed_factory_capture() -> TestResult {
    let rows = fixture_rows()?;
    assert_eq!(rows.len(), 27, "captured fixture row count");
    assert_eq!(CONNECT_PROXY_TOKEN, "mastra-connect");
    let mut proxy_count = 0_usize;

    for row in rows
        .iter()
        .filter(|row| row.get("operation").and_then(Value::as_str) == Some("proxy"))
    {
        let input = field(row, "input")?;
        let base_url = text(input, "baseUrl")?;
        let (request_input, init, signal) = proxy_input(input)?;
        let response = Arc::new(PlatformResponse {
            status: 207,
            headers: HeaderList::empty(),
            body: Arc::<[u8]>::from(Vec::<u8>::new()),
        });
        let failure = (text(row, "name")? == "proxy_raw_error_preserved").then(|| {
            Arc::new(FetchFailure::Error {
                name: "Error".to_owned(),
                message: "synthetic raw client failure".to_owned(),
            })
        });
        let fake = FakeConnect {
            base_url,
            response: response.clone(),
            failure: failure.clone(),
            expected_signal: signal,
            calls: Mutex::new(Vec::new()),
        };
        let actual = connect_proxy_fetch(&fake, request_input, init).await;
        let calls = match fake.calls.lock() {
            Ok(calls) => calls.iter().map(call_json).collect::<Vec<_>>(),
            Err(poisoned) => poisoned.into_inner().iter().map(call_json).collect(),
        };
        let expected = field(row, "output")?;
        match actual {
            Ok(result) => {
                assert_eq!(field(expected, "sameResponse")?, &json!(true));
                assert!(Arc::ptr_eq(&result, &response));
                assert_eq!(
                    field(expected, "response")?,
                    &json!({"marker": text(row, "name")?, "status": result.status})
                );
            }
            Err(error) => {
                let (actual_error, same_raw_error, message_not_compared) = proxy_error(&error);
                let expected_error = field(expected, "error")?;
                assert_eq!(
                    field(&actual_error, "name")?,
                    field(expected_error, "name")?
                );
                // JSON diagnostics are parser-specific. Header failures omit values to avoid
                // echoing credentials or invalid transport input.
                if !message_not_compared {
                    assert_eq!(
                        field(&actual_error, "message")?,
                        field(expected_error, "message")?,
                        "error text in captured case {}",
                        text(row, "name")?
                    );
                }
                assert_eq!(
                    same_raw_error,
                    expected
                        .get("sameError")
                        .and_then(Value::as_bool)
                        .unwrap_or(false)
                );
                if let (Some(expected_failure), ConnectProxyError::Fetch(actual_failure)) =
                    (failure.as_ref(), &error)
                {
                    assert!(Arc::ptr_eq(expected_failure, actual_failure));
                }
            }
        }
        assert_eq!(
            calls,
            field(expected, "calls")?
                .as_array()
                .cloned()
                .ok_or("calls are not an array")?,
            "raw calls in captured case {}",
            text(row, "name")?
        );
        proxy_count += 1;
    }
    assert_eq!(proxy_count, 21, "proxy fixture coverage");

    let bootstrap = rows
        .iter()
        .find(|row| row.get("operation").and_then(Value::as_str) == Some("bootstrap"))
        .ok_or("missing bootstrap capture")?;
    let existing = Arc::new(TestBuiltClient {
        options: "prebuilt".to_owned(),
        base_url: "https://connect.example/api".to_owned(),
        fetch: Arc::new(NoopFetch),
    });
    let build_called = std::sync::atomic::AtomicBool::new(false);
    let passed = create_platform_connect_client(
        PlatformConnectClientInput::Existing(existing.clone()),
        |_: String, _| {
            build_called.store(true, std::sync::atomic::Ordering::Relaxed);
            Err::<Arc<TestBuiltClient>, _>(std::io::Error::other("existing client rebuilt"))
        },
    )?;
    assert!(!build_called.load(std::sync::atomic::Ordering::Relaxed));
    assert!(Arc::ptr_eq(&existing, &passed));
    assert_eq!(
        field(field(bootstrap, "output")?, "sameInstance")?,
        &json!(true)
    );
    assert_eq!(
        field(field(bootstrap, "output")?, "baseUrl")?,
        &json!(existing.base_url)
    );

    replay_wrapped_fetch(&rows).await?;
    Ok(())
}

struct TestBuiltClient {
    options: String,
    base_url: String,
    fetch: Arc<dyn PlatformFetch>,
}

struct NoopFetch;

#[async_trait]
impl PlatformFetch for NoopFetch {
    async fn fetch(
        &self,
        _request: FetchRequest,
    ) -> Result<Arc<PlatformResponse>, Arc<FetchFailure>> {
        Err(Arc::new(FetchFailure::NonError {
            stringified: "unused fetch".to_owned(),
        }))
    }
}

#[derive(Default)]
struct OrderedEvents(Mutex<Vec<String>>);

impl OrderedEvents {
    fn push(&self, event: &str) {
        match self.0.lock() {
            Ok(mut events) => events.push(event.to_owned()),
            Err(poisoned) => poisoned.into_inner().push(event.to_owned()),
        }
    }

    fn values(&self) -> Vec<String> {
        match self.0.lock() {
            Ok(events) => events.clone(),
            Err(poisoned) => poisoned.into_inner().clone(),
        }
    }
}

struct ReplayFetch {
    response: Arc<PlatformResponse>,
    failure: Option<Arc<FetchFailure>>,
    order: Arc<OrderedEvents>,
    requests: Mutex<Vec<FetchRequest>>,
}

#[async_trait]
impl PlatformFetch for ReplayFetch {
    async fn fetch(
        &self,
        request: FetchRequest,
    ) -> Result<Arc<PlatformResponse>, Arc<FetchFailure>> {
        self.order.push("fetch");
        match self.requests.lock() {
            Ok(mut requests) => requests.push(request),
            Err(poisoned) => poisoned.into_inner().push(request),
        }
        match &self.failure {
            Some(failure) => Err(failure.clone()),
            None => Ok(self.response.clone()),
        }
    }
}

struct ReplayLogger {
    records: Mutex<Vec<PlatformLogRecord>>,
    order: Arc<OrderedEvents>,
}

impl PlatformLogSink for ReplayLogger {
    fn emit(&self, record: PlatformLogRecord) {
        self.order.push("log");
        match self.records.lock() {
            Ok(mut records) => records.push(record),
            Err(poisoned) => poisoned.into_inner().push(record),
        }
    }
}

fn fetch_request_json(request: &FetchRequest) -> Value {
    let input = match &request.input {
        FetchInput::String(url) | FetchInput::Request { url } => url.as_str(),
        FetchInput::Url(url) => url.as_str(),
    };
    let init = request.init.as_ref();
    let headers = init
        .into_iter()
        .flat_map(|init| init.headers.entries())
        .map(|(name, value)| {
            let value = if name == "authorization" && value == format!("Bearer {SYNTHETIC_TOKEN}") {
                "Bearer [SYNTHETIC]"
            } else {
                value
            };
            json!([name, value])
        })
        .collect::<Vec<_>>();
    let method = init
        .and_then(|init| init.method.as_deref())
        .map_or_else(|| "GET".to_owned(), str::to_owned);
    let body = init
        .and_then(|init| init.body.as_deref())
        .unwrap_or("<missing>");
    let redirect = init.and_then(|init| init.redirect.as_deref());
    let signal_aborted = init
        .and_then(|init| init.signal.as_ref())
        .is_some_and(AbortSignal::is_aborted);
    json!({
        "url": input,
        "method": method,
        "headers": headers,
        "body": if body == "<missing>" { Value::Null } else { json!(body) },
        "redirect": redirect,
        "signalAborted": signal_aborted,
    })
}

async fn replay_wrapped_fetch(rows: &[Value]) -> TestResult {
    let wrapped_rows = rows
        .iter()
        .filter(|row| row.get("operation").and_then(Value::as_str) == Some("wrapped_fetch"))
        .collect::<Vec<_>>();
    assert_eq!(wrapped_rows.len(), 5, "wrapped-fetch fixture coverage");
    for row in wrapped_rows {
        let input = field(row, "input")?;
        let status = field(input, "status")?
            .as_u64()
            .and_then(|value| u16::try_from(value).ok())
            .ok_or("transport status is not a u16")?;
        let retry_after = input
            .get("retryAfter")
            .and_then(Value::as_str)
            .map(str::to_owned);
        let transport_error = field(input, "transportError")?
            .as_bool()
            .ok_or("transportError is not a boolean")?;
        let signal_aborted = field(input, "signalAborted")?
            .as_bool()
            .ok_or("signalAborted is not a boolean")?;
        let error_message = input
            .get("errorMessage")
            .and_then(Value::as_str)
            .map(str::to_owned)
            .unwrap_or_else(|| format!("transport rejected {SYNTHETIC_TOKEN}"));
        let response_headers = HeaderList::from_entries(
            retry_after
                .iter()
                .map(|value| ("retry-after".to_owned(), value.clone())),
        )?;
        let response = Arc::new(PlatformResponse {
            status,
            headers: response_headers,
            body: Arc::<[u8]>::from(b"synthetic response body".to_vec()),
        });
        let failure = transport_error.then(|| {
            Arc::new(FetchFailure::Error {
                name: "TypeError".to_owned(),
                message: error_message,
            })
        });
        let order = Arc::new(OrderedEvents::default());
        let inner = Arc::new(ReplayFetch {
            response: response.clone(),
            failure: failure.clone(),
            order: order.clone(),
            requests: Mutex::new(Vec::new()),
        });
        let logger = Arc::new(ReplayLogger {
            records: Mutex::new(Vec::new()),
            order: order.clone(),
        });
        let input_fetch: Arc<dyn PlatformFetch> = inner.clone();
        let input_logger: Arc<dyn PlatformLogSink> = logger.clone();
        let built = create_platform_connect_client(
            PlatformConnectClientInput::Options {
                options: "synthetic options".to_owned(),
                fetch: input_fetch,
                logger: input_logger,
            },
            |options, fetch| {
                Ok::<_, std::io::Error>(TestBuiltClient {
                    base_url: options.clone(),
                    options,
                    fetch,
                })
            },
        )?;
        assert_eq!(built.options, "synthetic options");
        let signal = if signal_aborted {
            let signal = AbortSignal::new();
            signal.abort();
            Some(signal)
        } else {
            None
        };
        let headers = HeaderList::from_entries([
            ("accept".to_owned(), "application/json".to_owned()),
            (
                "authorization".to_owned(),
                format!("Bearer {SYNTHETIC_TOKEN}"),
            ),
            ("content-type".to_owned(), "application/json".to_owned()),
            ("x-trace".to_owned(), "capture".to_owned()),
        ])?;
        let request = FetchRequest {
            input: FetchInput::String(
                "https://connect.example/api/route/item?private=synthetic".to_owned(),
            ),
            init: Some(FetchInit {
                method: Some("PATCH".to_owned()),
                headers,
                body: Some("{\"enabled\":true}".to_owned()),
                signal,
                redirect: Some("manual".to_owned()),
            }),
        };
        let result = built.fetch.fetch(request).await;
        let expected = field(row, "output")?;
        let recorded_request = match inner.requests.lock() {
            Ok(requests) => requests
                .first()
                .cloned()
                .ok_or("fetch request was not recorded")?,
            Err(poisoned) => poisoned
                .into_inner()
                .first()
                .cloned()
                .ok_or("fetch request was not recorded")?,
        };
        assert_eq!(
            fetch_request_json(&recorded_request),
            field(expected, "request")?.clone(),
            "transport request in captured case {}",
            text(row, "name")?
        );
        assert_eq!(json!(order.values()), field(expected, "order")?.clone());
        let actual_logs = match logger.records.lock() {
            Ok(records) => records
                .iter()
                .map(format_platform_log)
                .collect::<Result<Vec<_>, _>>()?,
            Err(poisoned) => poisoned
                .into_inner()
                .iter()
                .map(format_platform_log)
                .collect::<Result<Vec<_>, _>>()?,
        };
        assert_eq!(json!(actual_logs), field(expected, "logs")?.clone());
        assert!(
            actual_logs
                .iter()
                .all(|line| !line.contains(SYNTHETIC_TOKEN) && !line.contains("private=synthetic"))
        );
        match result {
            Ok(actual_response) => {
                assert!(Arc::ptr_eq(&actual_response, &response));
                let expected_response = field(expected, "response")?;
                assert_eq!(
                    field(expected_response, "status")?,
                    &json!(actual_response.status)
                );
                assert_eq!(
                    field(expected_response, "body")?,
                    &json!(String::from_utf8(actual_response.body.as_ref().to_vec())?)
                );
            }
            Err(actual_failure) => {
                let Some(original) = &failure else {
                    return Err("unexpected wrapped fetch error".into());
                };
                // The wrapper returns the transport error unchanged. The outer original
                // Connect client may replace that error to redact its own credential.
                assert!(Arc::ptr_eq(original, &actual_failure));
                let expected_error = field(expected, "error")?;
                let FetchFailure::Error { name, message } = actual_failure.as_ref() else {
                    return Err("expected a named transport error".into());
                };
                assert_eq!(field(expected_error, "name")?, &json!(name));
                if field(expected, "sameError")?.as_bool() == Some(true) {
                    assert_eq!(field(expected_error, "message")?, &json!(message));
                }
            }
        }
    }
    Ok(())
}
