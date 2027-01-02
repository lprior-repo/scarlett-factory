use std::cell::RefCell;
use std::fmt;

use gloo_net::http::{Method, Request};
use percent_encoding::{AsciiSet, NON_ALPHANUMERIC, utf8_percent_encode};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::Value;

const URI_COMPONENT: &AsciiSet = &NON_ALPHANUMERIC.remove(b'-').remove(b'_').remove(b'~');

pub const PROJECT_HEADER: &str = "x-scarlett-project";

thread_local! {
    static PROJECT: RefCell<Option<String>> = const { RefCell::new(None) };
}

pub fn set_project(project: Option<String>) {
    PROJECT.with(|current| *current.borrow_mut() = project);
}

pub fn project() -> Option<String> {
    PROJECT.with(|current| current.borrow().clone())
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RequestError {
    pub method: String,
    pub path: String,
    pub status: Option<u16>,
    pub detail: Option<String>,
}

impl RequestError {
    pub fn new(method: &str, path: String, detail: String) -> Self {
        Self {
            method: method.to_owned(),
            path,
            status: None,
            detail: Some(detail),
        }
    }

    pub fn status(&self) -> Option<u16> {
        self.status
    }

    /// Only a 401 means the session expired; 403 and other failures are shown
    /// with a Retry action instead of redirecting to sign in.
    pub fn is_unauthorized(&self) -> bool {
        self.status == Some(401)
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
) -> Result<T, RequestError> {
    let name = method.to_string();
    let failure = |status: Option<u16>, detail: Option<String>| RequestError {
        method: name.clone(),
        path: path.to_owned(),
        status,
        detail,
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
    let builder = match project() {
        Some(project) => builder.header(PROJECT_HEADER, &project),
        None => builder,
    };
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

pub async fn get<T: DeserializeOwned>(path: &str) -> Result<T, RequestError> {
    request(Method::GET, path, None).await
}

pub async fn send<T: DeserializeOwned, B: Serialize>(
    method: Method,
    path: &str,
    body: &B,
) -> Result<T, RequestError> {
    let body = serde_json::to_value(body).map_err(|_| {
        RequestError::new(
            &method.to_string(),
            path.to_owned(),
            "The request could not be encoded".to_owned(),
        )
    })?;
    request(method, path, Some(&body)).await
}

pub async fn post<T: DeserializeOwned, B: Serialize>(
    path: &str,
    body: &B,
) -> Result<T, RequestError> {
    send(Method::POST, path, body).await
}

pub async fn delete<T: DeserializeOwned>(path: &str) -> Result<T, RequestError> {
    request(Method::DELETE, path, None).await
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
    fn only_a_401_status_is_unauthorized() {
        let mut error = RequestError::new("GET", "/runs".to_owned(), "no".to_owned());
        assert!(!error.is_unauthorized());
        error.status = Some(403);
        assert!(!error.is_unauthorized());
        error.status = Some(401);
        assert!(error.is_unauthorized());
    }

    #[test]
    fn project_selection_is_thread_local_and_round_trips() {
        set_project(None);
        assert_eq!(project(), None);
        set_project(Some("project-a".to_owned()));
        assert_eq!(project(), Some("project-a".to_owned()));
        set_project(None);
        assert_eq!(project(), None);
    }

    #[test]
    fn encode_matches_uri_component_escaping() {
        assert_eq!(encode("a/b c"), "a%2Fb%20c");
        assert_eq!(encode("wf-1_~"), "wf-1_~");
    }

}
