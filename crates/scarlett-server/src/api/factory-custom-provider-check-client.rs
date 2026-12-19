use rig_reqwest::reqwest;
use std::error::Error;
use std::time::{Duration, Instant};

use reqwest::header::{ACCEPT, CONTENT_TYPE, HeaderMap, HeaderName, HeaderValue};
use reqwest::{Client, Method, Response, StatusCode, Url};
use serde::Serialize;
use serde_json::{Value, json};

use super::diagnostics::Secrets;
use super::draft::{AuthScheme, Resolved, js_trim};

#[path = "factory-custom-provider-check-stream.rs"]
mod stream;

const MAX_BYTES: usize = 2 * 1024 * 1024;
const MODEL_LIST: Duration = Duration::from_secs(10);
const REPLY_TEST: Duration = Duration::from_secs(30);
const BAD_PORTS: [u16; 82] = [
    1, 7, 9, 11, 13, 15, 17, 19, 20, 21, 22, 23, 25, 37, 42, 43, 53, 69, 77, 79, 87, 95, 101, 102,
    103, 104, 109, 110, 111, 113, 115, 117, 119, 123, 135, 137, 139, 143, 161, 179, 389, 427, 465,
    512, 513, 514, 515, 526, 530, 531, 532, 540, 548, 554, 556, 563, 587, 601, 636, 989, 990, 993,
    995, 1719, 1720, 1723, 2049, 3659, 4045, 4190, 5060, 5061, 6000, 6566, 6665, 6666, 6667, 6668,
    6669, 6679, 6697, 10080,
];

pub(super) fn bad_port(url: &Url) -> bool {
    matches!(url.scheme(), "http" | "https")
        && url.port().is_some_and(|port| BAD_PORTS.contains(&port))
}

#[derive(Serialize)]
pub(super) struct Failure {
    kind: &'static str,
    message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    status: Option<u16>,
    #[serde(skip_serializing_if = "Option::is_none")]
    detail: Option<String>,
}

#[derive(Serialize)]
pub(super) struct Outcome<T> {
    ok: bool,
    #[serde(flatten)]
    value: Option<T>,
    #[serde(skip_serializing_if = "Option::is_none")]
    failure: Option<Failure>,
    #[serde(rename = "latencyMs")]
    latency_ms: u128,
}

impl<T> Outcome<T> {
    fn after(started: Instant, result: Result<T, Failure>) -> Self {
        let latency_ms = started.elapsed().as_micros().saturating_add(500) / 1_000;
        match result {
            Ok(value) => Self {
                ok: true,
                value: Some(value),
                failure: None,
                latency_ms,
            },
            Err(failure) => Self {
                ok: false,
                value: None,
                failure: Some(failure),
                latency_ms,
            },
        }
    }

    pub(super) fn failure_message(&self) -> Option<&str> {
        self.failure
            .as_ref()
            .map(|failure| failure.message.as_str())
    }

    pub(super) fn into_result(self) -> Result<(), Failure> {
        self.failure.map_or(Ok(()), Err)
    }
}

#[derive(Serialize)]
pub(super) struct Models {
    models: Vec<String>,
}

#[derive(Serialize)]
pub(super) struct Reply {
    reply: String,
    #[serde(rename = "finishReason", skip_serializing_if = "Option::is_none")]
    finish_reason: Option<&'static str>,
}

struct Check {
    url: String,
    secrets: Secrets,
    timeout: Duration,
}

impl Check {
    fn new(url: &str, route: &str, connection: &Resolved<'_>, timeout: Duration) -> Self {
        Self {
            url: format!("{}{route}", js_trim(url).trim_end_matches('/')),
            secrets: Secrets::new(connection.api_key, &connection.headers),
            timeout,
        }
    }

    fn failure(&self, kind: &'static str, message: String) -> Failure {
        Failure {
            kind,
            message: self.secrets.message(&message),
            status: None,
            detail: None,
        }
    }

    async fn send(
        &self,
        client: &Client,
        connection: &Resolved<'_>,
        model: Option<&str>,
    ) -> Result<Response, Failure> {
        let url = validate_url(&self.url).map_err(|message| self.failure("network", message))?;
        let method = if model.is_some() {
            Method::POST
        } else {
            Method::GET
        };
        let headers = request_headers(connection, model.is_some()).ok_or_else(|| {
            self.failure(
                "network",
                format!("Could not reach {}: invalid request header", self.url),
            )
        })?;
        let request = client
            .request(method, url)
            .headers(headers)
            .timeout(self.timeout);
        let request =
            if let Some(model) = model {
                request.body(json!({
                "model": model,
                "messages": [{"role":"user", "content":"Reply with the single word \"yes\"."}],
                "stream": true,
            }).to_string())
            } else {
                request
            };
        let response = request
            .send()
            .await
            .map_err(|error| self.network(&error, false))?;
        if matches!(response.status().as_u16(), 301 | 302 | 303 | 307 | 308) {
            return Err(self.failure(
                "redirect",
                format!(
                    "{} answered with a redirect, and redirects are refused",
                    self.url
                ),
            ));
        }
        Ok(response)
    }

    fn network(&self, error: &reqwest::Error, chat_stream: bool) -> Failure {
        if error.is_timeout() {
            return self.failure(
                "timeout",
                format!(
                    "No answer from {} within {} s",
                    self.url,
                    self.timeout.as_secs()
                ),
            );
        }
        let io = std::iter::successors(error.source(), |&source| source.source())
            .find_map(|source| source.downcast_ref::<std::io::Error>());
        let reason = match io.map(std::io::Error::kind) {
            Some(std::io::ErrorKind::ConnectionRefused) => match Url::parse(&self.url) {
                Ok(url) => format!(
                    "connect ECONNREFUSED {}:{}",
                    url.host_str().map_or("", |host| host),
                    url.port_or_known_default().map_or(0, |port| port)
                ),
                Err(_) => String::from("connection refused"),
            },
            _ if error.is_body() || error.is_decode() => String::from("other side closed"),
            _ => String::from("fetch failed"),
        };
        let message = if chat_stream {
            format!("The answer from {} broke off: {reason}", self.url)
        } else {
            format!("Could not reach {}: {reason}", self.url)
        };
        self.failure("network", message)
    }

    fn http(&self, status: StatusCode, body: &str, content_type: Option<&str>) -> Failure {
        let suffix = match status.as_u16() {
            413 => "Payload Too Large",
            414 => "URI Too Long",
            416 => "Range Not Satisfiable",
            422 => "Unprocessable Entity",
            _ => status.canonical_reason().map_or("", |phrase| phrase),
        };
        let status_text = if suffix.is_empty() {
            status.as_u16().to_string()
        } else {
            format!("{} {suffix}", status.as_u16())
        };
        Failure {
            status: Some(status.as_u16()),
            detail: self.secrets.detail(body, content_type),
            ..self.failure("http", format!("HTTP {status_text} from {}", self.url))
        }
    }
}

fn latin1(value: &str) -> Option<HeaderValue> {
    if value.is_ascii() {
        return HeaderValue::from_str(value).ok();
    }
    let bytes = value
        .chars()
        .map(|ch| u8::try_from(u32::from(ch)).ok())
        .collect::<Option<Vec<_>>>()?;
    HeaderValue::from_bytes(&bytes).ok()
}

pub(super) fn request_headers(connection: &Resolved<'_>, chat: bool) -> Option<HeaderMap> {
    let mut headers = HeaderMap::new();
    if chat {
        headers.insert(CONTENT_TYPE, HeaderValue::from_static("application/json"));
    } else {
        headers.insert(ACCEPT, HeaderValue::from_static("application/json"));
    }
    for header in &connection.headers {
        let mut value = latin1(header.value)?;
        value.set_sensitive(header.secret);
        headers.insert(HeaderName::from_bytes(header.name.as_bytes()).ok()?, value);
    }
    if let Some(key) = connection
        .api_key
        .map(js_trim)
        .filter(|key| !key.is_empty())
    {
        let auth = connection.auth.map_or(AuthScheme::Bearer, |auth| auth);
        let mut value = match auth {
            AuthScheme::Bearer => latin1(&format!("Bearer {key}"))?,
            AuthScheme::ApiKey => latin1(key)?,
        };
        value.set_sensitive(true);
        headers.insert(HeaderName::from_static(auth.header()), value);
    }
    Some(headers)
}

pub(super) fn validate_url(url: &str) -> Result<Url, String> {
    let parsed = Url::parse(url).map_err(|_| "Invalid provider endpoint URL".to_owned())?;
    if bad_port(&parsed) {
        return Err(format!("Could not reach {url}: bad port"));
    }
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err("Provider endpoint URLs cannot contain credentials".to_owned());
    }
    Ok(parsed)
}

struct Body {
    bytes: Vec<u8>,
    truncated: bool,
}

async fn read_chunks(
    response: &mut Response,
    mut consume: impl FnMut(&[u8], bool) -> bool,
) -> Result<(), reqwest::Error> {
    let mut received = 0_usize;
    while let Some(chunk) = response.chunk().await? {
        received = received.saturating_add(chunk.len());
        let over_limit = received > MAX_BYTES;
        if !consume(&chunk, over_limit) || over_limit {
            break;
        }
    }
    Ok(())
}

async fn read_body(response: &mut Response) -> Result<Body, reqwest::Error> {
    let mut bytes = Vec::new();
    let mut truncated = false;
    read_chunks(response, |chunk, over_limit| {
        if over_limit {
            let room = MAX_BYTES.saturating_sub(bytes.len());
            bytes.extend_from_slice(chunk.get(..room).unwrap_or(chunk));
            truncated = true;
            false
        } else {
            bytes.extend_from_slice(chunk);
            true
        }
    })
    .await?;
    Ok(Body { bytes, truncated })
}

fn content_type(response: &Response) -> Option<&str> {
    response
        .headers()
        .get(CONTENT_TYPE)
        .and_then(|header| header.to_str().ok())
}

pub(super) async fn list(
    client: &Client,
    base: &str,
    connection: &Resolved<'_>,
) -> Outcome<Models> {
    let started = Instant::now();
    let check = Check::new(base, "/models", connection, MODEL_LIST);
    Outcome::after(started, list_once(client, connection, &check).await)
}

async fn list_once(
    client: &Client,
    connection: &Resolved<'_>,
    check: &Check,
) -> Result<Models, Failure> {
    let mut response = check.send(client, connection, None).await?;
    let status = response.status();
    let body = match read_body(&mut response).await {
        Ok(body) => body,
        Err(_) if !status.is_success() => return Err(check.http(status, "", None)),
        Err(error) => return Err(check.network(&error, false)),
    };
    let text = String::from_utf8_lossy(&body.bytes);
    let text = text
        .strip_prefix('\u{feff}')
        .map_or(text.as_ref(), |text| text);
    if !status.is_success() {
        return Err(check.http(status, text, content_type(&response)));
    }
    if body.truncated {
        return Err(check.failure(
            "invalid_response",
            format!("The model list from {} is larger than 2 MB", check.url),
        ));
    }
    serde_json::from_str::<Value>(text)
        .ok()
        .and_then(|body| {
            check
                .secrets
                .models(&body)
                .map(|models| models.into_iter().map(str::to_owned).collect())
        })
        .map(|models| Models { models })
        .ok_or_else(|| Failure {
            status: Some(status.as_u16()),
            detail: check.secrets.detail(text, content_type(&response)),
            ..check.failure(
                "invalid_response",
                format!("The response from {} is not a model list", check.url),
            )
        })
}

pub(super) async fn complete(
    client: &Client,
    base: &str,
    connection: &Resolved<'_>,
    model: &str,
) -> Outcome<Reply> {
    let started = Instant::now();
    let check = Check::new(base, "/chat/completions", connection, REPLY_TEST);
    Outcome::after(
        started,
        complete_once(client, connection, model, &check).await,
    )
}

async fn complete_once(
    client: &Client,
    connection: &Resolved<'_>,
    model: &str,
    check: &Check,
) -> Result<Reply, Failure> {
    let mut response = check.send(client, connection, Some(model)).await?;
    if !response.status().is_success() {
        let result = read_body(&mut response).await;
        let text = result
            .as_ref()
            .ok()
            .filter(|body| !body.truncated)
            .map(|body| String::from_utf8_lossy(&body.bytes));
        return Err(check.http(
            response.status(),
            text.as_deref().map_or("", |text| text),
            content_type(&response),
        ));
    }
    stream::read(&mut response, check).await
}

#[cfg(test)]
mod tests {
    use super::super::draft::{AuthScheme, Resolved};
    use super::*;
    use serde_json::Value;

    const RECORDING: &str =
        include_str!("../../../../rust/parity/web-custom-providers-original.json");

    fn failure_of(name: &str) -> Value {
        let cases = serde_json::from_str::<Vec<Value>>(RECORDING).expect("valid pinned recording");
        let case = cases
            .iter()
            .find(|case| case["name"] == name)
            .expect("recorded case");
        case["body"]["check"]["models"]["failure"].clone()
    }

    #[tokio::test]
    async fn bad_port_refuses_before_dialing_and_matches_the_original() {
        let client = Client::new();
        let connection = Resolved {
            api_key: Some("synthetic-capture-key"),
            auth: Some(AuthScheme::Bearer),
            headers: Vec::new(),
            keep_check: false,
        };
        let check = Check::new("http://127.0.0.1:9/v1", "/models", &connection, MODEL_LIST);
        let failure = check
            .send(&client, &connection, None)
            .await
            .expect_err("a bad port is refused without a network");
        assert_eq!(
            serde_json::to_value(&failure).expect("serializable failure"),
            failure_of("check_invalid_base_url")
        );
    }

    #[test]
    fn bad_port_follows_the_undici_block_list() {
        for port in BAD_PORTS {
            let url = Url::parse(&format!("http://127.0.0.1:{port}/v1")).expect("valid URL");
            assert!(bad_port(&url), "port {port} is refused by the original");
        }
        for url in [
            "http://127.0.0.1/v1",
            "https://127.0.0.1/v1",
            "http://127.0.0.1:8080/v1",
        ] {
            let url = Url::parse(url).expect("valid URL");
            assert!(!bad_port(&url), "{url} is not a bad port");
        }
    }
}
