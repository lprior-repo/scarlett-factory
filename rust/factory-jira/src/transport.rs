use serde_json::Value;

#[derive(Debug, Clone, PartialEq)]
pub struct Request {
    pub method: &'static str,
    pub url: String,
    pub authorization: String,
    pub accept: &'static str,
    pub extra_headers: Vec<(&'static str, String)>,
    pub body: Option<Value>,
    pub timeout_ms: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RawResponse {
    pub status: u16,
    pub body: String,
}

pub trait JiraTransport {
    fn send(&self, request: &Request) -> Result<RawResponse, String>;
}

impl<R: JiraTransport + ?Sized> JiraTransport for &R {
    fn send(&self, request: &Request) -> Result<RawResponse, String> {
        (**self).send(request)
    }
}
