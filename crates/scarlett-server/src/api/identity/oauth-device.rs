use rig_reqwest::reqwest;
use std::sync::LazyLock;
use std::time::Duration;

use reqwest::header::CONTENT_TYPE;
use serde_json::{Map, Value, json};

use super::oauth_device_copilot as copilot;
use super::oauth_device_openai as openai;
use super::oauth_device_xai as xai;

pub(super) static CLIENT: LazyLock<reqwest::Client> = LazyLock::new(reqwest::Client::new);
const MAX_DEVICE_BODY_BYTES: usize = 64 * 1024;
const DEVICE_BODY_TIMEOUT: Duration = Duration::from_secs(30);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Device {
    OpenAi,
    Copilot,
    Xai,
}

impl Device {
    pub(super) fn of(provider: &str) -> Option<Self> {
        match provider {
            "openai" => Some(Self::OpenAi),
            "github-copilot" => Some(Self::Copilot),
            "xai" => Some(Self::Xai),
            _ => None,
        }
    }
}

pub(super) struct Started {
    pub pending: Value,
    pub url: String,
    pub user_code: String,
    pub instructions: String,
    pub expires_at_ms: f64,
    pub next_poll_ms: f64,
}

pub(super) enum Step {
    Complete(Map<String, Value>),
    Failed(String),
    Pending {
        next_ms: f64,
        pending: Option<Value>,
    },
}

pub(super) async fn start(device: Device, now_ms: f64) -> Result<Started, String> {
    match device {
        Device::OpenAi => openai::start(now_ms).await,
        Device::Copilot => copilot::start(now_ms).await,
        Device::Xai => xai::start(now_ms).await,
    }
}

pub(super) async fn poll(device: Device, pending: &Value, now_ms: f64) -> Result<Step, String> {
    match device {
        Device::OpenAi => openai::poll(pending, now_ms).await,
        Device::Copilot => copilot::poll(pending, now_ms).await,
        Device::Xai => xai::poll(pending, now_ms).await,
    }
}

pub(super) async fn send(request: reqwest::RequestBuilder) -> Result<reqwest::Response, String> {
    request.send().await.map_err(|error| {
        if error.is_timeout() {
            "The operation was aborted due to timeout".to_owned()
        } else {
            "fetch failed".to_owned()
        }
    })
}

pub(super) async fn read_body(response: reqwest::Response) -> Result<bytes::Bytes, String> {
    use scarlett_runtime::turn::rig_http::{BoundedError, read_bounded};

    read_bounded(response, MAX_DEVICE_BODY_BYTES, DEVICE_BODY_TIMEOUT).await.map_err(|error| {
        match error {
            BoundedError::Oversize { .. } => "Device authorization response is too large".to_owned(),
            BoundedError::Timeout(_) => "The operation was aborted due to timeout".to_owned(),
            _ => "fetch failed".to_owned(),
        }
    })
}

pub(super) async fn read_json(response: reqwest::Response) -> Result<Value, String> {
    let bytes = read_body(response).await?;
    serde_json::from_slice(&bytes).map_err(|error| error.to_string())
}

pub(super) fn post_form(
    url: &str,
    fields: &[(&str, &str)],
    timeout: Duration,
) -> reqwest::RequestBuilder {
    let mut body = form_urlencoded::Serializer::new(String::new());
    for (key, value) in fields {
        body.append_pair(key, value);
    }
    CLIENT
        .post(url)
        .timeout(timeout)
        .header(CONTENT_TYPE, "application/x-www-form-urlencoded")
        .body(body.finish())
}

pub(super) fn post_json(url: &str, body: &Value, timeout: Duration) -> reqwest::RequestBuilder {
    CLIENT
        .post(url)
        .timeout(timeout)
        .header(CONTENT_TYPE, "application/json")
        .body(body.to_string())
}

pub(super) fn number(value: f64) -> Value {
    if value.fract() == 0.0 && value.abs() < 9.0e15 {
        json!(value as i64)
    } else {
        json!(value)
    }
}

pub(super) fn text<'a>(value: &'a Value, key: &str) -> Option<&'a str> {
    value
        .get(key)
        .and_then(Value::as_str)
        .filter(|text| !text.is_empty())
}

pub(super) fn f64_field(value: &Value, key: &str) -> Option<f64> {
    value.get(key).and_then(Value::as_f64)
}
