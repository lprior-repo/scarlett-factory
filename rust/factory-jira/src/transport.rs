//! Transport seam for the Jira HTTP client. The host supplies the wire
//! (async runtime, TLS, proxies); the client only builds requests and reads
//! responses.

use serde_json::Value;

/// One HTTP request as the Jira client builds it.
#[derive(Debug, Clone, PartialEq)]
pub struct Request {
    pub method: &'static str,
    /// Fully serialized URL including the query string.
    pub url: String,
    pub authorization: String,
    pub accept: &'static str,
    /// Headers beyond `authorization` and `accept`, in insertion order.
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
    /// Send one request. `Err` is a transport failure (no response received).
    fn send(&self, request: &Request) -> Result<RawResponse, String>;
}

impl<R: JiraTransport + ?Sized> JiraTransport for &R {
    fn send(&self, request: &Request) -> Result<RawResponse, String> {
        (**self).send(request)
    }
}
