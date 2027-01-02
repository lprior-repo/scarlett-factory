use std::fmt::{self, Display};

use dioxus::prelude::*;
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::Value;

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum LoadError {
    Unauthorized,
    Forbidden,
    NotFound,
    Failed(String),
}

impl LoadError {
    pub fn message(&self) -> String {
        match self {
            Self::Unauthorized => "Your session has expired. Sign in again.".to_owned(),
            Self::Forbidden => "You do not have permission to access this resource.".to_owned(),
            Self::NotFound => "The requested resource was not found.".to_owned(),
            Self::Failed(message) => message.clone(),
        }
    }
}

impl Display for LoadError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.message())
    }
}

#[derive(Deserialize)]
struct Failure {
    message: Option<String>,
    error: Option<String>,
}

pub async fn decode<T: DeserializeOwned>(
    response: gloo_net::http::Response,
) -> Result<T, LoadError> {
    if response.ok() {
        return response
            .json()
            .await
            .map_err(|error| LoadError::Failed(error.to_string()));
    }
    Err(failure(response).await)
}

async fn failure(response: gloo_net::http::Response) -> LoadError {
    let status = response.status();
    let message = response
        .json::<Failure>()
        .await
        .ok()
        .and_then(|failure| failure.message.or(failure.error));
    classify(status, message)
}

fn classify(status: u16, message: Option<String>) -> LoadError {
    match status {
        401 => LoadError::Unauthorized,
        403 => LoadError::Forbidden,
        404 => LoadError::NotFound,
        _ => LoadError::Failed(
            message.unwrap_or_else(|| "An unexpected error occurred. Please try again.".to_owned()),
        ),
    }
}

pub async fn get<T: DeserializeOwned>(project_id: &str, url: &str) -> Result<T, LoadError> {
    let response = gloo_net::http::Request::get(url)
        .header("accept", "application/json")
        .header("x-scarlett-project", project_id)
        .send()
        .await
        .map_err(|error| LoadError::Failed(error.to_string()))?;
    decode(response).await
}

pub async fn post<T: DeserializeOwned>(
    project_id: &str,
    url: &str,
    data: &impl Serialize,
) -> Result<T, LoadError> {
    request(project_id, gloo_net::http::Request::post(url), data).await
}

pub async fn patch<T: DeserializeOwned>(
    project_id: &str,
    url: &str,
    data: &impl Serialize,
) -> Result<T, LoadError> {
    request(project_id, gloo_net::http::Request::patch(url), data).await
}

async fn request<T: DeserializeOwned>(
    project_id: &str,
    builder: gloo_net::http::RequestBuilder,
    data: &impl Serialize,
) -> Result<T, LoadError> {
    let response = builder
        .header("accept", "application/json")
        .header("x-scarlett-project", project_id)
        .json(data)
        .map_err(|error| LoadError::Failed(error.to_string()))?
        .send()
        .await
        .map_err(|error| LoadError::Failed(error.to_string()))?;
    decode(response).await
}

/// Posts a mutation and reports any 2xx as a confirmed commit.
///
/// Unlike [`post`], an unreadable success body is not an error: the server has
/// already committed, so the caller gets `Ok(None)` and decides how to report
/// the outcome instead of warning the user that the result is unknown.
pub async fn post_accepted(
    project_id: &str,
    url: &str,
    data: &impl Serialize,
) -> Result<Option<Value>, LoadError> {
    let response = gloo_net::http::Request::post(url)
        .header("accept", "application/json")
        .header("x-scarlett-project", project_id)
        .json(data)
        .map_err(|error| LoadError::Failed(error.to_string()))?
        .send()
        .await
        .map_err(|error| LoadError::Failed(error.to_string()))?;
    if response.ok() {
        return Ok(response.json::<Value>().await.ok());
    }
    Err(failure(response).await)
}

pub async fn delete(project_id: &str, url: &str) -> Result<(), LoadError> {
    let response = gloo_net::http::Request::delete(url)
        .header("accept", "application/json")
        .header("x-scarlett-project", project_id)
        .send()
        .await
        .map_err(|error| LoadError::Failed(error.to_string()))?;
    if response.ok() {
        return Ok(());
    }
    Err(failure(response).await)
}

pub async fn delete_with_body(
    project_id: &str,
    url: &str,
    data: &impl Serialize,
) -> Result<(), LoadError> {
    let response = gloo_net::http::Request::delete(url)
        .header("accept", "application/json")
        .header("x-scarlett-project", project_id)
        .json(data)
        .map_err(|error| LoadError::Failed(error.to_string()))?
        .send()
        .await
        .map_err(|error| LoadError::Failed(error.to_string()))?;
    if response.ok() {
        return Ok(());
    }
    Err(failure(response).await)
}

pub fn encode(value: &str) -> String {
    percent_encoding::utf8_percent_encode(value, percent_encoding::NON_ALPHANUMERIC).to_string()
}

pub fn path(parts: &[&str]) -> String {
    parts
        .iter()
        .map(|part| encode(part))
        .collect::<Vec<_>>()
        .join("/")
}
