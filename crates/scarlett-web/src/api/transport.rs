use std::fmt::{self, Display};
#[cfg(test)]
use std::future::Future;

use gloo_net::http::{Method, Request, RequestBuilder, Response};
use percent_encoding::{AsciiSet, NON_ALPHANUMERIC, utf8_percent_encode};
use serde::{Deserialize, Serialize, de::DeserializeOwned};

use super::cards::MoveResult;

#[cfg(test)]
thread_local! {
    static TEST_TRANSPORT: std::cell::RefCell<Option<std::sync::Arc<dyn crate::screens::agent_builder::Transport>>> = const { std::cell::RefCell::new(None) };
}

#[cfg(test)]
pub(crate) fn set_test_transport(transport: Option<std::sync::Arc<dyn crate::screens::agent_builder::Transport>>) {
    TEST_TRANSPORT.with(|slot| *slot.borrow_mut() = transport);
}

#[cfg(test)]
pub(crate) fn test_request(method: &'static str, url: &str, body: Option<serde_json::Value>, project: Option<&str>) -> Option<impl Future<Output = Result<serde_json::Value, crate::screens::agent_builder::ClientError>>> {
    let transport = TEST_TRANSPORT.with(|slot| slot.borrow().clone())?;
    let request = crate::screens::agent_builder::RequestSpec { method, url: url.to_owned(), body, project_id: project.map(str::to_owned) };
    Some(transport.execute(request))
}

#[cfg(test)]
pub(crate) fn test_stream(url: &str, body: serde_json::Value, project: Option<&str>) -> Option<impl Future<Output = Result<Vec<crate::screens::agent_builder::StreamEvent>, crate::screens::agent_builder::ClientError>>> {
    let transport = TEST_TRANSPORT.with(|slot| slot.borrow().clone())?;
    Some(transport.stream(crate::screens::agent_builder::RequestSpec { method: "POST", url: url.to_owned(), body: Some(body), project_id: project.map(str::to_owned) }))
}

#[cfg(test)]
async fn test_decode<T: DeserializeOwned>(response: impl Future<Output = Result<serde_json::Value, crate::screens::agent_builder::ClientError>>) -> Result<T, ApiError> {
    let value = response.await.map_err(|error| ApiError::Http { status: error.status.unwrap_or(500), message: Some(error.message) })?;
    serde_json::from_value(value).map_err(|error| ApiError::Http { status: 500, message: Some(error.to_string()) })
}

pub(crate) const PROJECTS: &str = "/web/factory/projects";
const URI_COMPONENT: &AsciiSet = &NON_ALPHANUMERIC.remove(b'-').remove(b'_').remove(b'~');

#[derive(Debug)]
pub(crate) enum ApiError {
    Transport(gloo_net::Error),
    Http {
        status: u16,
        message: Option<String>,
    },
    RandomId,
}

impl Display for ApiError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Transport(error) => write!(f, "Could not read Factory's response: {error}"),
            Self::Http {
                status,
                message: Some(message),
            } => write!(f, "{message} ({status})"),
            Self::Http {
                status,
                message: None,
            } => write!(f, "Factory returned HTTP {status}"),
            Self::RandomId => f.write_str("The browser could not create a move ID"),
        }
    }
}

impl From<gloo_net::Error> for ApiError {
    fn from(error: gloo_net::Error) -> Self {
        Self::Transport(error)
    }
}

#[derive(Deserialize)]
struct Failure {
    message: Option<String>,
    error: Option<String>,
    result: Option<MoveResult>,
}

pub(crate) async fn decode<T: DeserializeOwned>(response: Response) -> Result<T, ApiError> {
    if response.ok() {
        return Ok(response.json().await?);
    }
    let status = response.status();
    let message = response.json::<Failure>().await.ok().and_then(|error| {
        error
            .message
            .or_else(|| {
                error
                    .result
                    .and_then(|result| result.reason.or(result.code))
            })
            .or(error.error)
    });
    Err(ApiError::Http { status, message })
}

fn scoped(request: RequestBuilder, project: Option<&str>) -> RequestBuilder {
    match project {
        Some(project) => request.header("x-scarlett-project", project),
        None => request,
    }
}

async fn send<T: DeserializeOwned>(
    request: RequestBuilder,
    project: Option<&str>,
) -> Result<T, ApiError> {
    decode(
        scoped(request.header("accept", "application/json"), project)
            .send()
            .await?,
    )
    .await
}

pub(crate) async fn get<T: DeserializeOwned>(url: &str) -> Result<T, ApiError> {
    get_for_project(url, None).await
}

pub(crate) async fn get_for_project<T: DeserializeOwned>(
    url: &str,
    project: Option<&str>,
) -> Result<T, ApiError> {
    #[cfg(test)]
    if let Some(response) = test_request("GET", url, None, project) { return test_decode(response).await; }
    send(Request::get(url), project).await
}

pub(crate) fn project_header(project_id: &str) -> Result<(&'static str, &str), ApiError> {
    if project_id.trim().is_empty() {
        return Err(ApiError::Http {
            status: 400,
            message: Some("Select a project with X-Scarlett-Project.".to_owned()),
        });
    }
    Ok(("x-scarlett-project", project_id))
}

pub(crate) async fn get_project<T: DeserializeOwned>(
    url: &str,
    project_id: &str,
) -> Result<T, ApiError> {
    let (name, value) = project_header(project_id)?;
    #[cfg(test)]
    if let Some(response) = test_request("GET", url, None, Some(project_id)) { return test_decode(response).await; }
    decode(
        Request::get(url)
            .header("accept", "application/json")
            .header(name, value)
            .send()
            .await?,
    )
    .await
}

pub(crate) async fn post_project<T: DeserializeOwned>(
    url: &str,
    project_id: &str,
    data: &impl Serialize,
) -> Result<T, ApiError> {
    let (name, value) = project_header(project_id)?;
    #[cfg(test)]
    if let Some(response) = test_request("POST", url, serde_json::to_value(data).ok(), Some(project_id)) { return test_decode(response).await; }
    decode(
        Request::post(url)
            .header("accept", "application/json")
            .header(name, value)
            .json(data)?
            .send()
            .await?,
    )
    .await
}

pub(crate) async fn post<T: DeserializeOwned>(
    url: &str,
    data: &impl Serialize,
) -> Result<T, ApiError> {
    post_for_project(url, data, None).await
}

pub(crate) async fn post_for_project<T: DeserializeOwned>(
    url: &str,
    data: &impl Serialize,
    project: Option<&str>,
) -> Result<T, ApiError> {
    #[cfg(test)]
    if let Some(response) = test_request("POST", url, serde_json::to_value(data).ok(), project) { return test_decode(response).await; }
    let request = scoped(
        Request::post(url).header("accept", "application/json"),
        project,
    )
    .json(data)?;
    decode(request.send().await?).await
}

pub(crate) async fn thread_request<T: DeserializeOwned>(
    request: gloo_net::http::RequestBuilder,
    project: &str,
    thread: &str,
    body: Option<&serde_json::Value>,
) -> Result<T, ApiError> {
    let (name, project) = project_header(project)?;
    let request = request
        .header(name, project)
        .header("accept", "application/json")
        .header("x-scarlett-thread", thread);
    let response = match body {
        Some(body) => request.json(body)?.send().await?,
        None => request.send().await?,
    };
    decode(response).await
}

pub(crate) async fn post_bare<T: DeserializeOwned>(url: &str) -> Result<T, ApiError> {
    post_bare_for_project(url, None).await
}

pub(crate) async fn post_bare_for_project<T: DeserializeOwned>(
    url: &str,
    project: Option<&str>,
) -> Result<T, ApiError> {
    send(Request::post(url), project).await
}

pub(crate) async fn put<T: DeserializeOwned>(
    url: &str,
    data: &impl Serialize,
) -> Result<T, ApiError> {
    put_for_project(url, data, None).await
}

pub(crate) async fn put_for_project<T: DeserializeOwned>(
    url: &str,
    data: &impl Serialize,
    project: Option<&str>,
) -> Result<T, ApiError> {
    #[cfg(test)]
    if let Some(response) = test_request("PUT", url, serde_json::to_value(data).ok(), project) {
        return test_decode(response).await;
    }
    decode(
        scoped(Request::put(url), project)
            .header("accept", "application/json")
            .json(data)?
            .send()
            .await?,
    )
    .await
}

pub(crate) async fn patch<T: DeserializeOwned>(
    url: &str,
    data: &impl Serialize,
) -> Result<T, ApiError> {
    decode(
        Request::patch(url)
            .header("accept", "application/json")
            .json(data)?
            .send()
            .await?,
    )
    .await
}

pub(crate) async fn delete<T: DeserializeOwned>(url: &str) -> Result<T, ApiError> {
    delete_for_project(url, None).await
}

pub(crate) async fn delete_for_project<T: DeserializeOwned>(
    url: &str,
    project: Option<&str>,
) -> Result<T, ApiError> {
    send(Request::delete(url), project).await
}

pub(crate) fn encode(value: &str) -> impl Display + '_ {
    utf8_percent_encode(value, URI_COMPONENT)
}

pub(crate) fn project_path(id: &str) -> String {
    format!("{PROJECTS}/{}", encode(id))
}

pub(crate) fn board_path(id: &str, key: &str) -> String {
    format!("{}/boards/{}", project_path(id), encode(key))
}

pub(crate) async fn board_read<T: DeserializeOwned>(url: &str) -> Result<T, ApiError> {
    #[cfg(test)]
    if let Some(response) = test_request("QUERY", url, None, None) { return test_decode(response).await; }
    let response = RequestBuilder::new(url)
        .method(Method::QUERY)
        .header("accept", "application/json")
        .send()
        .await?;
    decode(response).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn project_header_carries_the_selected_project() {
        let project = "a1000000-0000-4000-8000-000000000001";
        assert_eq!(
            project_header(project).unwrap(),
            ("x-scarlett-project", project)
        );
    }

    #[test]
    fn project_header_rejects_missing_selection_before_transport() {
        for project in ["", "  "] {
            assert!(matches!(
                project_header(project),
                Err(ApiError::Http {
                    status: 400,
                    message: Some(message)
                }) if message == "Select a project with X-Scarlett-Project."
            ));
        }
    }
}
