use std::fmt;

use gloo_net::http::{Method, Request};
use percent_encoding::{AsciiSet, NON_ALPHANUMERIC, utf8_percent_encode};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::Value;

const URI_COMPONENT: &AsciiSet = &NON_ALPHANUMERIC.remove(b'-').remove(b'_').remove(b'~');

pub const PROJECT_HEADER: &str = "x-scarlett-project";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RequestError {
    pub method: String,
    pub path: String,
    pub status: Option<u16>,
    pub detail: Option<String>,
    pub unauthorized: bool,
}

impl RequestError {
    pub fn new(method: &str, path: String, detail: String) -> Self {
        Self {
            method: method.to_owned(),
            path,
            status: None,
            detail: Some(detail),
            unauthorized: false,
        }
    }

    pub fn status(&self) -> Option<u16> {
        self.status
    }

    pub fn is_unauthorized(&self) -> bool {
        self.unauthorized
    }
}

impl fmt::Display for RequestError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if let Some(detail) = &self.detail {
            return f.write_str(detail);
        }
        match self.status {
            Some(status) => write!(f, "{} {}: {status}", self.method, self.path),
            None => write!(f, "{} {}: network error", self.method, self.path),
        }
    }
}

impl std::error::Error for RequestError {}

#[derive(Deserialize)]
struct ErrorBody {
    error: Option<String>,
    message: Option<String>,
    errors: Option<Vec<ErrorDetail>>,
}

#[derive(Deserialize)]
struct ErrorDetail {
    detail: Option<String>,
}

pub fn encode(value: &str) -> String {
    utf8_percent_encode(value, URI_COMPONENT).to_string()
}

pub async fn request<T: DeserializeOwned>(
    method: Method,
    path: &str,
    body: Option<&Value>,
    project: &str,
) -> Result<T, RequestError> {
    let name = method.to_string();
    #[cfg(test)]
    if let Some(method_name) = match method { Method::GET => Some("GET"), Method::POST => Some("POST"), Method::PUT => Some("PUT"), Method::PATCH => Some("PATCH"), Method::DELETE => Some("DELETE"), _ => None } {
        if let Some(response) = crate::api::test_request(method_name, path, body.cloned(), Some(project)) {
            let value = response.await.map_err(|error| RequestError { method: name.clone(), path: path.to_owned(), status: error.status, detail: Some(error.message), unauthorized: error.status == Some(401) })?;
            return serde_json::from_value(value).map_err(|_| RequestError::new(&name, path.to_owned(), "The server returned invalid JSON".to_owned()));
        }
    }
    let failure = |status: Option<u16>, detail: Option<String>| RequestError {
        method: name.clone(),
        path: path.to_owned(),
        status,
        detail,
        unauthorized: status == Some(401),
    };
    let builder = match method {
        Method::GET => Request::get(path),
        Method::POST => Request::post(path),
        Method::PUT => Request::put(path),
        Method::PATCH => Request::patch(path),
        Method::DELETE => Request::delete(path),
        _ => return Err(failure(None, Some(format!("Unsupported method {name}")))),
    }
    .header("accept", "application/json");
    let builder = builder.header(PROJECT_HEADER, project);
    let response = match body {
        Some(body) => {
            builder
                .json(body)
                .map_err(|_| failure(None, None))?
                .send()
                .await
        }
        None => builder.send().await,
    }
    .map_err(|_| failure(None, None))?;
    let status = response.status();
    if !response.ok() {
        let problem = response.json::<ErrorBody>().await.ok();
        let detail = problem.and_then(|body| {
            body.errors
                .and_then(|errors| errors.into_iter().find_map(|error| error.detail))
                .or(body.message)
                .or(body.error)
        });
        return Err(failure(Some(status), detail));
    }
    response
        .json()
        .await
        .map_err(|_| failure(None, Some("The server returned invalid JSON".to_owned())))
}

pub async fn get<T: DeserializeOwned>(path: &str, project: &str) -> Result<T, RequestError> {
    request(Method::GET, path, None, project).await
}

pub async fn send<T: DeserializeOwned, B: Serialize>(
    method: Method,
    path: &str,
    body: &B,
    project: &str,
) -> Result<T, RequestError> {
    let body = serde_json::to_value(body).map_err(|_| {
        RequestError::new(
            &method.to_string(),
            path.to_owned(),
            "The request could not be encoded".to_owned(),
        )
    })?;
    request(method, path, Some(&body), project).await
}

pub async fn post<T: DeserializeOwned, B: Serialize>(
    path: &str,
    body: &B,
    project: &str,
) -> Result<T, RequestError> {
    send(Method::POST, path, body, project).await
}

pub async fn delete<T: DeserializeOwned>(path: &str, project: &str) -> Result<T, RequestError> {
    request(Method::DELETE, path, None, project).await
}

pub fn run_api_path(path: &str) -> String {
    format!("/api/v1{path}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn new_errors_are_not_unauthorized_and_display_the_detail() {
        let error = RequestError::new(
            "GET",
            "/runs/1/state".to_owned(),
            "missing target".to_owned(),
        );
        assert!(!error.is_unauthorized());
        assert_eq!(error.status(), None);
        assert_eq!(error.to_string(), "missing target");
    }

    #[test]
    fn encode_matches_uri_component_escaping() {
        assert_eq!(encode("a/b c"), "a%2Fb%20c");
        assert_eq!(encode("wf-1_~"), "wf-1_~");
    }

    #[test]
    fn run_api_paths_are_prefixed() {
        assert_eq!(run_api_path("/runs"), "/api/v1/runs");
    }
}
