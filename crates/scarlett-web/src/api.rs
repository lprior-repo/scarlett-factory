use std::fmt::{self, Display};

use gloo_net::http::{Request, Response};
use percent_encoding::{AsciiSet, NON_ALPHANUMERIC, utf8_percent_encode};
use serde::{Deserialize, Serialize, de::DeserializeOwned};

pub(super) const PROJECTS: &str = "/web/factory/projects";
const URI_COMPONENT: &AsciiSet = &NON_ALPHANUMERIC.remove(b'-').remove(b'_').remove(b'~');

#[derive(Debug)]
pub(super) enum ApiError {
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

pub(super) async fn decode<T: DeserializeOwned>(response: Response) -> Result<T, ApiError> {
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

pub(super) async fn get<T: DeserializeOwned>(url: &str) -> Result<T, ApiError> {
    decode(
        Request::get(url)
            .header("accept", "application/json")
            .send()
            .await?,
    )
    .await
}

#[derive(Deserialize)]
pub(super) struct Features {
    pub knowledge: bool,
}

pub(super) async fn features() -> Result<Features, ApiError> {
    get("/web/config/features").await
}

pub(super) async fn post<T: DeserializeOwned>(
    url: &str,
    data: &impl Serialize,
) -> Result<T, ApiError> {
    decode(
        Request::post(url)
            .header("accept", "application/json")
            .json(data)?
            .send()
            .await?,
    )
    .await
}

pub(super) async fn post_bare<T: DeserializeOwned>(url: &str) -> Result<T, ApiError> {
    decode(
        Request::post(url)
            .header("accept", "application/json")
            .send()
            .await?,
    )
    .await
}

pub(super) async fn put<T: DeserializeOwned>(
    url: &str,
    data: &impl Serialize,
) -> Result<T, ApiError> {
    decode(
        Request::put(url)
            .header("accept", "application/json")
            .json(data)?
            .send()
            .await?,
    )
    .await
}

pub(super) async fn delete<T: DeserializeOwned>(url: &str) -> Result<T, ApiError> {
    decode(
        Request::delete(url)
            .header("accept", "application/json")
            .send()
            .await?,
    )
    .await
}

pub(super) fn encode(value: &str) -> impl Display + '_ {
    utf8_percent_encode(value, URI_COMPONENT)
}

pub(super) fn project_path(id: &str) -> String {
    format!("{PROJECTS}/{}", encode(id))
}

pub(super) fn board_path(id: &str, key: &str) -> String {
    format!("{}/boards/{}", project_path(id), encode(key))
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
pub(super) struct Project {
    pub id: String,
    pub name: String,
}

#[derive(Deserialize)]
struct ProjectList {
    projects: Vec<Project>,
}

#[derive(Deserialize)]
struct ProjectResponse {
    project: Project,
}

#[derive(Serialize)]
struct CreateProject<'a> {
    name: &'a str,
}

pub(super) async fn projects() -> Result<Vec<Project>, ApiError> {
    Ok(get::<ProjectList>(PROJECTS).await?.projects)
}

pub(super) async fn project(id: &str) -> Result<Project, ApiError> {
    Ok(get::<ProjectResponse>(&project_path(id)).await?.project)
}

pub(super) async fn create_project(name: &str) -> Result<Project, ApiError> {
    Ok(post::<ProjectResponse>(PROJECTS, &CreateProject { name })
        .await?
        .project)
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
pub(super) struct BoardCatalog {
    pub boards: Vec<BoardLink>,
    #[serde(default)]
    pub problems: Vec<String>,
}

impl BoardCatalog {
    pub fn work_needs_repair(&self) -> bool {
        self.problems
            .iter()
            .any(|problem| problem.starts_with("Board 'work' could not be loaded:"))
    }
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
pub(super) struct BoardLink {
    pub id: String,
    pub title: String,
    pub name: Option<String>,
    #[serde(default)]
    pub phases: Vec<CatalogPhase>,
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
pub(super) struct CatalogPhase {
    pub id: String,
    pub title: String,
    pub name: Option<String>,
}

pub(super) async fn catalog(id: String) -> Result<BoardCatalog, ApiError> {
    get(&format!("{}/boards", project_path(&id))).await
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
pub(super) struct Board {
    pub name: String,
    pub description: Option<String>,
    pub phases: Vec<Phase>,
    pub problems: Vec<String>,
    pub source: BoardSource,
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq)]
#[serde(rename_all = "lowercase")]
pub(super) enum BoardSource {
    Builtin,
    App,
    Stored,
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub(super) struct Phase {
    pub key: String,
    pub name: String,
    pub kind: PhaseKind,
    pub next_phases: Option<Vec<String>>,
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq)]
#[serde(rename_all = "lowercase")]
pub(super) enum PhaseKind {
    Resting,
    Working,
    Terminal,
}

#[derive(Deserialize)]
struct BoardResponse {
    board: Board,
}

pub(super) async fn board(id: &str, key: &str) -> Result<Board, ApiError> {
    Ok(get::<BoardResponse>(&board_path(id, key)).await?.board)
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
pub(super) struct Card {
    pub id: String,
    pub title: String,
    pub description: Option<String>,
    pub stages: Vec<String>,
    pub revision: u64,
}

#[derive(Debug, Deserialize)]
pub(super) struct PhaseView {
    pub phase: String,
    pub total: usize,
    pub cards: Vec<CardStamp>,
}

#[derive(Debug, Deserialize)]
pub(super) struct CardStamp {
    pub id: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct BoardView {
    pub phases: Vec<PhaseView>,
    pub board_total: usize,
    pub matching_total: usize,
    pub work_items: Vec<Card>,
}

pub(super) async fn board_view(
    id: &str,
    key: &str,
    query: &str,
    sort: &str,
    item: Option<&str>,
    windows: &[(String, usize)],
) -> Result<BoardView, ApiError> {
    let path = format!("{}/phases", board_path(id, key));
    let request = Request::get(&path).query([("cards", "true"), ("sort", sort)]);
    let request = if query.is_empty() {
        request
    } else {
        request.query([("q", query)])
    };
    let request = if let Some(item) = item {
        request.query([("item", item)])
    } else {
        request
    };
    let windows = windows
        .iter()
        .map(|(phase, count)| ("window", format!("{phase}:{count}")));
    decode(
        request
            .query(windows)
            .header("accept", "application/json")
            .send()
            .await?,
    )
    .await
}

#[derive(Serialize)]
struct CreateCard<'a> {
    title: &'a str,
    description: &'a str,
    board: &'a str,
}

#[derive(Deserialize)]
struct CardResponse {
    #[serde(rename = "workItem")]
    work_item: Card,
}

pub(super) async fn create_card(
    id: &str,
    board: &str,
    title: &str,
    description: &str,
) -> Result<Card, ApiError> {
    let path = format!("{}/work-items", project_path(id));
    Ok(post::<CardResponse>(
        &path,
        &CreateCard {
            title,
            description,
            board,
        },
    )
    .await?
    .work_item)
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct MoveCard<'a> {
    board: &'a str,
    stage: &'a str,
    expected_revision: u64,
    request_id: String,
    cause: &'static str,
}

#[derive(Deserialize)]
#[serde(untagged)]
pub(super) enum MoveResponse {
    Settled {
        result: MoveResult,
    },
    Pending {
        #[serde(rename = "inputId")]
        input_id: String,
    },
}

#[derive(Deserialize)]
pub(super) struct MoveResult {
    pub status: String,
    pub code: Option<String>,
    pub reason: Option<String>,
}

pub(super) async fn move_card(
    id: &str,
    board: &str,
    card: &Card,
    stage: &str,
) -> Result<MoveResponse, ApiError> {
    let request_id = web_sys::window()
        .and_then(|window| window.crypto().ok())
        .ok_or(ApiError::RandomId)?
        .random_uuid();
    let path = format!(
        "{}/work-items/{}/transition",
        project_path(id),
        encode(&card.id)
    );
    post(
        &path,
        &MoveCard {
            board,
            stage,
            expected_revision: card.revision,
            request_id,
            cause: "Moved in Scarlett",
        },
    )
    .await
}

pub(super) fn feed_path(id: &str) -> String {
    format!("{}/feed-events", project_path(id))
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct CreateSession<'a> {
    #[serde(skip_serializing_if = "Option::is_none")]
    resource_id: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    factory_project_id: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    factory_work_item_id: Option<&'a str>,
    session_id: &'a str,
    thread_id: &'a str,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct CreatedSession {
    pub(super) session_id: String,
    pub(super) thread_id: String,
}

const CREATE_SESSION_PATH: &str = "/api/agent-controller/code/sessions";

pub(super) async fn create_session(
    session_id: &str,
    thread_id: &str,
    resource_id: Option<&str>,
    factory_project_id: Option<&str>,
    factory_work_item_id: Option<&str>,
) -> Result<CreatedSession, ApiError> {
    post(
        CREATE_SESSION_PATH,
        &CreateSession {
            resource_id,
            factory_project_id,
            factory_work_item_id,
            session_id,
            thread_id,
        },
    )
    .await
}

#[cfg(test)]
mod create_session_tests {
    use super::{CREATE_SESSION_PATH, CreateSession};

    #[test]
    fn create_session_request_keeps_account_resource_and_factory_project_separate() {
        let request = CreateSession {
            resource_id: Some("account-user"),
            factory_project_id: Some("factory-project"),
            factory_work_item_id: Some("factory-card"),
            session_id: "draft-session",
            thread_id: "draft-thread",
        };

        assert_eq!(CREATE_SESSION_PATH, "/api/agent-controller/code/sessions");
        assert_eq!(
            serde_json::to_value(request).unwrap(),
            serde_json::json!({
                "resourceId": "account-user",
                "factoryProjectId": "factory-project",
                "factoryWorkItemId": "factory-card",
                "sessionId": "draft-session",
                "threadId": "draft-thread"
            })
        );
    }

    #[test]
    fn create_session_request_omits_optional_workspace_associations() {
        let request = CreateSession {
            resource_id: None,
            factory_project_id: None,
            factory_work_item_id: None,
            session_id: "draft-session",
            thread_id: "draft-thread",
        };

        assert_eq!(
            serde_json::to_value(request).unwrap(),
            serde_json::json!({
                "sessionId": "draft-session",
                "threadId": "draft-thread"
            })
        );
    }
}
