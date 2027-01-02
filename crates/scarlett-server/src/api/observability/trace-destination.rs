use std::time::Duration;

use axum::http::{HeaderMap, HeaderName, HeaderValue, header};
use opentelemetry_http::{Bytes, HttpClient, HttpError, Request, Response};
use opentelemetry_otlp::{Protocol, SpanExporter, WithExportConfig, WithHttpConfig};
use opentelemetry_sdk::{Resource, trace::SpanExporter as _};
use rig_reqwest::reqwest::{Client, Url, redirect};
use scarlett_scrub::{Policy, Redactor};

use super::SEND_TIMEOUT;

pub(super) struct Destination {
    pub endpoint: String,
    pub exporter: SpanExporter,
    pub content: Option<Redactor>,
    pub fields: Vec<String>,
}

struct Collector {
    client: Client,
    headers: HeaderMap,
}

impl std::fmt::Debug for Collector {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Collector")
    }
}

#[async_trait::async_trait]
impl HttpClient for Collector {
    async fn send_bytes(&self, mut request: Request<Bytes>) -> Result<Response<Bytes>, HttpError> {
        let headers = request.headers_mut();
        headers.clear();
        headers.insert(header::CONTENT_TYPE, HeaderValue::from_static("application/json"));
        headers.extend(self.headers.clone());
        self.client.send_bytes(request).await
    }
}

fn headers(get: &impl Fn(&str) -> Option<String>) -> Result<HeaderMap, ()> {
    let mut result = HeaderMap::new();
    let Some(names) = get("SCARLETT_OTLP_HEADER_ENV") else { return Ok(result); };
    if names.len() > 4096 { return Err(()); }
    for pair in names.split(',') {
        let (header, variable) = pair.split_once('=').ok_or(())?;
        let name = HeaderName::from_bytes(header.trim().as_bytes()).map_err(|_| ())?;
        let variable = variable.trim();
        if result.len() >= 16 || variable.is_empty() || variable.len() > 128
            || !variable.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
            || matches!(name.as_str(), "host" | "connection" | "transfer-encoding" | "content-length"
                | "content-type" | "content-encoding" | "upgrade" | "proxy-authorization" | "trailer") {
            return Err(());
        }
        let value = get(variable).filter(|v| !v.trim().is_empty() && v.len() <= 4096).ok_or(())?;
        let mut value = HeaderValue::from_str(&value).map_err(|_| ())?;
        value.set_sensitive(true);
        if result.insert(name, value).is_some() { return Err(()); }
    }
    Ok(result)
}

fn endpoint(get: &impl Fn(&str) -> Option<String>) -> Result<Option<Url>, ()> {
    let raw = if let Some(url) = get("OTEL_EXPORTER_OTLP_TRACES_ENDPOINT") {
        url
    } else if let Some(base) = get("OTEL_EXPORTER_OTLP_ENDPOINT") {
        format!("{}/v1/traces", base.trim_end_matches('/'))
    } else {
        return Ok(None);
    };
    if raw.len() > 2048 { return Err(()); }
    let url = Url::parse(&raw).map_err(|_| ())?;
    let local = matches!(url.host_str(), Some("127.0.0.1" | "localhost" | "[::1]"));
    if !url.has_host() || !url.username().is_empty() || url.password().is_some()
        || url.fragment().is_some() || url.query().is_some()
        || !(url.scheme() == "https" || (url.scheme() == "http" && local)) {
        return Err(());
    }
    Ok(Some(url))
}

pub(super) fn destination(get: impl Fn(&str) -> Option<String>) -> Result<Option<Destination>, ()> {
    let Some(url) = endpoint(&get)? else { return Ok(None); };
    let headers = headers(&get)?;
    let fields = match get("SCARLETT_OTLP_MASK_FIELDS") {
        Some(raw) => {
            if raw.len() > 4096 { return Err(()); }
            let fields: Vec<String> = raw.split(',').map(|name| name.trim().to_ascii_lowercase()).collect();
            if fields.len() > 64 || fields.iter().any(|name| name.is_empty() || name.len() > 128) {
                return Err(());
            }
            fields
        }
        None => Vec::new(),
    };
    let content = match get("SCARLETT_OTLP_INCLUDE_CONTENT").as_deref() {
        Some("true" | "1") => Some(Redactor::from_env(Policy::SecretsAndPii)
            .map_err(|_| ())?.for_client(&headers)),
        _ => None,
    };
    let client = Client::builder().redirect(redirect::Policy::none()).no_proxy()
        .retry(rig_reqwest::reqwest::retry::never())
        .connect_timeout(Duration::from_millis(500)).timeout(SEND_TIMEOUT)
        .build().map_err(|_| ())?;
    let mut exporter = SpanExporter::builder().with_http()
        .with_protocol(Protocol::HttpJson).with_endpoint(url.to_string())
        .with_timeout(SEND_TIMEOUT).with_http_client(Collector { client, headers })
        .build().map_err(|_| ())?;
    let service = get("OTEL_SERVICE_NAME").filter(|s| !s.is_empty() && s.len() <= 128)
        .map_or_else(|| "scarlett".to_owned(), |s| s);
    let mut resource = Resource::builder_empty().with_service_name(service);
    if let Some(environment) = get("SCARLETT_OTLP_ENVIRONMENT").filter(|v| v.len() <= 128) {
        resource = resource.with_attribute(opentelemetry::KeyValue::new("deployment.environment.name", environment));
    }
    exporter.set_resource(&resource.build());
    Ok(Some(Destination { endpoint: url.to_string(), exporter, content, fields }))
}
