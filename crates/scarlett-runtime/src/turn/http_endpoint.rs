use reqwest::{
    Url,
    header::{HeaderMap, HeaderName, HeaderValue},
};

use crate::turn::FactoryError;

#[derive(Clone)]
pub struct ResolvedEndpoint {
    url: Url,
    headers: HeaderMap,
}

impl ResolvedEndpoint {
    pub fn resolve(base_url: &str, path: &str) -> Result<Self, FactoryError> {
        let url = Url::parse(&format!("{}{path}", base_url.trim_end_matches('/')))
            .map_err(|error| FactoryError::new(format!("provider endpoint: {error}")))?;
        Ok(Self::from_parts(url, HeaderMap::new()))
    }

    pub fn from_parts(url: Url, headers: HeaderMap) -> Self {
        Self { url, headers }
    }

    pub fn with_header(mut self, name: HeaderName, value: HeaderValue) -> Self {
        self.headers.insert(name, value);
        self
    }

    pub fn url(&self) -> &Url {
        &self.url
    }

    pub fn headers(&self) -> &HeaderMap {
        &self.headers
    }

    pub fn redacted_url(&self) -> String {
        redacted_url(&self.url)
    }
}

fn redacted_url(url: &Url) -> String {
    if url.username().is_empty()
        && url.password().is_none()
        && url.query().is_none()
        && url.fragment().is_none()
    {
        return url.as_str().to_owned();
    }
    let mut redacted = url.clone();
    let _ = redacted.set_password(None);
    let _ = redacted.set_username("");
    redacted.set_query(None);
    redacted.set_fragment(None);
    redacted.into()
}

pub(crate) fn redacted_reqwest_error(error: &reqwest::Error) -> String {
    let text = error.to_string();
    match error.url() {
        Some(url) => text.replace(url.as_str(), &redacted_url(url)),
        None => text,
    }
}
