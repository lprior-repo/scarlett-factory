use std::{io::Read, time::Duration};

use reqwest::{
    Method,
    blocking::Client as HttpClient,
    header::{ACCEPT, CONTENT_TYPE},
    redirect::Policy,
};
use serde_json::Value;
use url::{Host, Url};

const MAX_RESPONSE_BYTES: u64 = 16 * 1024 * 1024;

pub(crate) struct Client {
    base: Url,
    http: HttpClient,
}

pub(crate) struct Response {
    pub(crate) status: u16,
    pub(crate) content_type: Option<String>,
    pub(crate) body: Vec<u8>,
}

impl Client {
    pub(crate) fn new(port: u16, timeout: Duration) -> Result<Self, String> {
        Self::from_base(&format!("http://127.0.0.1:{port}"), timeout)
    }

    pub(crate) fn from_base(base: &str, timeout: Duration) -> Result<Self, String> {
        let base = loopback_base(base)?;
        let http = HttpClient::builder()
            .no_proxy()
            .redirect(Policy::none())
            .timeout(timeout)
            .build()
            .map_err(|error| format!("could not configure HTTP client: {error}"))?;
        Ok(Self { base, http })
    }

    pub(crate) fn get(&self, path: &str) -> Result<Response, String> {
        self.request("GET", path, None)
    }

    pub(crate) fn request(
        &self,
        method: &str,
        path: &str,
        body: Option<&Value>,
    ) -> Result<Response, String> {
        self.request_with_headers(method, path, body, &[])
    }

    pub(crate) fn request_with_headers(
        &self,
        method: &str,
        path: &str,
        body: Option<&Value>,
        headers: &[(&str, &str)],
    ) -> Result<Response, String> {
        let method = Method::from_bytes(method.as_bytes()).map_err(|error| error.to_string())?;
        let url = request_url(&self.base, path)?;
        let request = headers.iter().fold(
            self.http
                .request(method.clone(), url)
                .header(ACCEPT, "application/json"),
            |request, (name, value)| request.header(*name, *value),
        );
        let request = match body {
            Some(body) => request.json(body),
            None => request,
        };
        let incoming = request
            .send()
            .map_err(|error| format!("{method} {path}: {error}"))?;
        let status = incoming.status().as_u16();
        let content_type = incoming
            .headers()
            .get(CONTENT_TYPE)
            .and_then(|value| value.to_str().ok())
            .map(str::to_owned);
        let mut body = Vec::new();
        let len = incoming
            .take(MAX_RESPONSE_BYTES + 1)
            .read_to_end(&mut body)
            .map_err(|error| format!("{method} {path}: could not read response: {error}"))?;
        if u64::try_from(len).map_or(true, |len| len > MAX_RESPONSE_BYTES) {
            return Err(format!(
                "{method} {path}: response exceeds the smoke-test byte limit"
            ));
        }
        Ok(Response {
            status,
            content_type,
            body,
        })
    }
}

impl Response {
    pub(crate) fn json(&self) -> Result<Value, String> {
        if !self.content_type.as_deref().is_some_and(|value| {
            value
                .split(';')
                .next()
                .is_some_and(|media| media.trim().eq_ignore_ascii_case("application/json"))
        }) {
            return Err(format!(
                "HTTP {} did not return application/json",
                self.status
            ));
        }
        serde_json::from_slice(&self.body)
            .map_err(|error| format!("HTTP {} returned invalid JSON: {error}", self.status))
    }
}

fn loopback_base(base: &str) -> Result<Url, String> {
    let base = Url::parse(base).map_err(|_| "expected a local loopback HTTP URL".to_owned())?;
    let loopback = match base.host() {
        Some(Host::Domain("localhost")) => true,
        Some(Host::Ipv4(ip)) => ip.is_loopback(),
        Some(Host::Ipv6(ip)) => ip.is_loopback(),
        _ => false,
    };
    if base.scheme() != "http"
        || !loopback
        || base.port() == Some(0)
        || !base.username().is_empty()
        || base.password().is_some()
        || base.query().is_some()
        || base.fragment().is_some()
    {
        return Err(
            "expected a local loopback HTTP URL without credentials, query, or fragment".to_owned(),
        );
    }
    Ok(base)
}

fn request_url(base: &Url, path: &str) -> Result<Url, String> {
    if !path.starts_with('/')
        || path.starts_with("//")
        || path.contains(['\\', '#'])
        || path.bytes().any(|byte| byte.is_ascii_control())
    {
        return Err("expected an absolute local request path".to_owned());
    }
    Url::parse(&format!("{}{path}", base.as_str().trim_end_matches('/')))
        .map_err(|error| format!("invalid local request path: {error}"))
}

pub(crate) fn require_disposable() -> Result<(), String> {
    if std::env::var("SCARLETT_DISPOSABLE_DB").as_deref() == Ok("1") {
        Ok(())
    } else {
        Err("set SCARLETT_DISPOSABLE_DB=1 only for a dedicated disposable database".to_owned())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_loopback_without_accepting_credentials_or_another_transport() {
        assert!(loopback_base("http://127.0.0.1:4112").is_ok());
        assert!(loopback_base("http://[::1]:4112").is_ok());
        assert!(loopback_base("http://localhost:3000/dioxus").is_ok());
        assert!(loopback_base("http://localhost.example:4112").is_err());
        assert!(loopback_base("https://localhost:4112").is_err());
        assert!(loopback_base("http://secret@localhost:4112").is_err());
        assert!(loopback_base("http://127.0.0.1:0").is_err());
    }

    #[test]
    fn preserves_mount_and_encoded_query_but_refuses_ambiguous_paths() -> Result<(), String> {
        let base = loopback_base("http://127.0.0.1:4112/dioxus/")?;
        assert_eq!(
            request_url(&base, "/factories/id?name=a%20b")?.as_str(),
            "http://127.0.0.1:4112/dioxus/factories/id?name=a%20b"
        );
        assert!(request_url(&base, "//example.test/").is_err());
        assert!(request_url(&base, "/\\example.test/").is_err());
        assert!(request_url(&base, "/api\r\nHost: example.test").is_err());
        Ok(())
    }
}
