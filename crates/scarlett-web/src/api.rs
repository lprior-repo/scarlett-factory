use std::collections::{BTreeMap, BTreeSet};
use std::fmt::{self, Display};

use gloo_net::http::{Method, Request, RequestBuilder, Response};
use percent_encoding::{AsciiSet, NON_ALPHANUMERIC, utf8_percent_encode};
use serde::{Deserialize, Serialize, de::DeserializeOwned};

pub(super) const PROJECTS: &str = "/web/factory/projects";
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

pub(super) async fn thread_request<T: DeserializeOwned>(
    request: gloo_net::http::RequestBuilder,
    thread: &str,
    body: Option<&serde_json::Value>,
) -> Result<T, ApiError> {
    let request = request
        .header("accept", "application/json")
        .header("x-scarlett-thread", thread);
    let response = match body {
        Some(body) => request.json(body)?.send().await?,
        None => request.send().await?,
    };
    decode(response).await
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

pub(super) async fn patch<T: DeserializeOwned>(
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
pub(crate) struct Project {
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

// Browsers omit Origin on same-origin GETs. These private, bodyless reads
// use QUERY so the browser supplies the origin required by the server.
async fn board_read<T: DeserializeOwned>(url: &str) -> Result<T, ApiError> {
    let response = RequestBuilder::new(url)
        .method(Method::QUERY)
        .header("accept", "application/json")
        .send()
        .await?;
    decode(response).await
}

pub(crate) async fn projects() -> Result<Vec<Project>, ApiError> {
    Ok(board_read::<ProjectList>(PROJECTS).await?.projects)
}

pub(super) async fn project(id: &str) -> Result<Project, ApiError> {
    Ok(board_read::<ProjectResponse>(&project_path(id))
        .await?
        .project)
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
    board_read(&format!("{}/boards", project_path(&id))).await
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
    pub runner: Option<PhaseRunner>,
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub(super) struct PhaseRunner {
    pub context: Option<String>,
    pub skill: Option<String>,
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
    Ok(board_read::<BoardResponse>(&board_path(id, key))
        .await?
        .board)
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub(super) struct CardSession {
    pub session_id: String,
    pub thread_id: String,
}

fn deserialize_card_sessions<'de, D>(
    deserializer: D,
) -> Result<BTreeMap<String, CardSession>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let sessions = serde_json::Value::deserialize(deserializer)?;
    let Some(sessions) = sessions.as_object() else {
        return Ok(BTreeMap::new());
    };
    Ok(sessions
        .iter()
        .filter_map(|(role, value)| {
            serde_json::from_value(value.clone())
                .ok()
                .map(|session| (role.clone(), session))
        })
        .collect())
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct CardSessionView<'a> {
    pub role: &'a str,
    pub session_id: &'a str,
    pub thread_id: &'a str,
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
pub(super) struct Card {
    pub id: String,
    #[serde(rename = "workItemId")]
    pub work_item_id: Option<String>,
    pub board: Option<String>,
    pub title: String,
    pub description: Option<String>,
    pub stages: Vec<String>,
    pub revision: u64,
    #[serde(default, deserialize_with = "deserialize_card_sessions")]
    pub sessions: BTreeMap<String, CardSession>,
    #[serde(default, deserialize_with = "deserialize_or_default")]
    pub metadata: CardMetadata,
    #[serde(
        default,
        rename = "workItem",
        deserialize_with = "deserialize_or_default"
    )]
    pub work_item: CardWorkItem,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub(super) struct CardMetadata {
    pub open_pull_request_number: Option<u64>,
    pub pull_request_head_sha: Option<String>,
    pub reviewed_pull_request_number: Option<u64>,
    pub reviewed_head_sha: Option<String>,
    pub review_verdict: Option<String>,
    pub review_findings: Option<String>,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
pub(super) struct CardWorkItem {
    #[serde(default)]
    pub sources: Vec<CardSource>,
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
pub(super) struct CardSource {
    pub url: Option<String>,
    #[serde(default, deserialize_with = "deserialize_or_default")]
    pub metadata: CardSourceMetadata,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub(super) struct CardSourceMetadata {
    pub github_pull_request_number: Option<u64>,
    pub gitlab_merge_request_iid: Option<u64>,
}

fn deserialize_or_default<'de, D, T>(deserializer: D) -> Result<T, D::Error>
where
    D: serde::Deserializer<'de>,
    T: serde::de::DeserializeOwned + Default,
{
    let value = serde_json::Value::deserialize(deserializer)?;
    Ok(serde_json::from_value(value).unwrap_or_default())
}

impl Card {
    pub(super) fn session_views(&self) -> impl Iterator<Item = CardSessionView<'_>> + '_ {
        self.sessions.iter().map(|(role, session)| CardSessionView {
            role,
            session_id: &session.session_id,
            thread_id: &session.thread_id,
        })
    }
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

#[cfg(test)]
mod card_session_tests {
    use super::*;

    #[test]
    fn card_sessions_decode_native_slots_and_skip_older_entries() {
        let card: Card = serde_json::from_value(serde_json::json!({
            "id": "board-card",
            "title": "Card",
            "stages": ["planning"],
            "revision": 1,
            "sessions": {
                "work": {
                    "sessionId": "session-1",
                    "threadId": "thread-1",
                    "branch": "feature/run-start",
                    "startedBy": "local"
                },
                "review": {
                    "sessionId": "session-2",
                    "threadId": "thread-2"
                },
                "legacy": {"threadId": "thread-legacy"},
                "null-slot": null,
                "string-slot": "old"
            }
        }))
        .expect("wire card with mixed slots");

        let sessions: Vec<_> = card.session_views().collect();
        assert_eq!(sessions.len(), 2);
        assert!(sessions.iter().any(|session| {
            session.role == "work"
                && session.session_id == "session-1"
                && session.thread_id == "thread-1"
        }));
        assert!(sessions.iter().any(|session| {
            session.role == "review"
                && session.session_id == "session-2"
                && session.thread_id == "thread-2"
        }));
    }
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
    let request = RequestBuilder::new(&path)
        .method(Method::QUERY)
        .query([("cards", "true"), ("sort", sort)]);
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

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct AutomationRunResult {
    pub status: String,
    pub code: Option<String>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct StartAutomationRun<'a> {
    request_id: String,
    expected_revision: u64,
    role: &'a str,
    skill_name: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    arguments: Option<&'a str>,
}

pub(super) fn automation_request_id() -> Result<String, ApiError> {
    web_sys::window()
        .and_then(|window| window.crypto().ok())
        .map(|crypto| crypto.random_uuid())
        .ok_or(ApiError::RandomId)
}

fn automation_run_request<'a>(
    project: &str,
    work_item: &str,
    request_id: String,
    revision: u64,
    role: &'a str,
    skill: &'a str,
    arguments: &'a str,
) -> (String, StartAutomationRun<'a>) {
    (
        format!(
            "{}/work-items/{}/automation-runs",
            project_path(project),
            encode(work_item)
        ),
        StartAutomationRun {
            request_id,
            expected_revision: revision,
            role,
            skill_name: skill,
            arguments: (!arguments.is_empty()).then_some(arguments),
        },
    )
}

pub(super) async fn start_automation_run(
    project: &str,
    work_item: &str,
    request_id: String,
    revision: u64,
    role: &str,
    skill: &str,
    arguments: &str,
) -> Result<AutomationRunResult, ApiError> {
    let (path, body) = automation_run_request(
        project, work_item, request_id, revision, role, skill, arguments,
    );
    post(&path, &body).await
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct DecisionStatus {
    pub id: String,
    pub work_item_id: Option<String>,
    #[serde(rename = "type")]
    pub kind: String,
    pub status: String,
    pub failure_code: Option<String>,
    pub last_error: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct DecisionPage {
    decisions: Vec<DecisionStatus>,
    next_cursor: Option<String>,
}

const MAX_DECISION_PAGES: usize = 20;

pub(super) async fn latest_work_item_decision(
    project: &str,
    work_item_id: &str,
    automation_request_id: Option<&str>,
) -> Result<Option<DecisionStatus>, ApiError> {
    let path = format!("{}/decisions", project_path(project));
    let matches_card = |row: &DecisionStatus| {
        row.work_item_id.as_deref() == Some(work_item_id) && row.kind == "invokeSkill"
    };
    if let Some(request_id) = automation_request_id {
        let response = Request::get(&path)
            .query([("automationRequestId", request_id), ("limit", "1")])
            .header("accept", "application/json")
            .send()
            .await?;
        return Ok(decode::<DecisionPage>(response)
            .await?
            .decisions
            .into_iter()
            .find(matches_card));
    }
    let mut cursor: Option<String> = None;
    let mut seen_cursors: BTreeSet<String> = BTreeSet::new();
    let mut pages = 0usize;
    loop {
        pages += 1;
        if pages > MAX_DECISION_PAGES {
            return Ok(None);
        }
        let mut request = Request::get(&path).query([
            (
                "statuses",
                "pending,proposed,retry,leased,succeeded,failed,dismissed,superseded",
            ),
            ("limit", "50"),
        ]);
        if let Some(value) = &cursor {
            request = request.query([("before", value.as_str())]);
        }
        let page =
            decode::<DecisionPage>(request.header("accept", "application/json").send().await?)
                .await?;
        if let Some(decision) = page.decisions.into_iter().find(matches_card) {
            return Ok(Some(decision));
        }
        let Some(next) = page.next_cursor.filter(|value| !value.is_empty()) else {
            return Ok(None);
        };
        if !seen_cursors.insert(next.clone()) {
            return Ok(None);
        }
        cursor = Some(next);
    }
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

#[derive(Deserialize)]
struct WorkItemsResponse {
    #[serde(rename = "workItems")]
    work_items: Vec<Card>,
}

fn find_work_item_card(work_items: Vec<Card>, id: &str) -> Option<Card> {
    work_items
        .into_iter()
        .find(|card| card.id == id || card.work_item_id.as_deref() == Some(id))
}

pub(super) async fn card_for_route(project: &str, id: &str) -> Result<Card, ApiError> {
    let path = format!("{}/work-items", project_path(project));
    let filtered = get::<WorkItemsResponse>(&format!("{path}?workItemId={}", encode(id))).await?;
    if let Some(card) = find_work_item_card(filtered.work_items, id) {
        return Ok(card);
    }
    let all = get::<WorkItemsResponse>(&path).await?;
    if let Some(card) = find_work_item_card(all.work_items, id) {
        return Ok(card);
    }
    Err(ApiError::Http {
        status: 404,
        message: Some("Work item not found".to_owned()),
    })
}
#[cfg(test)]
mod work_item_response_tests {
    use super::{DecisionPage, WorkItemsResponse, find_work_item_card};

    #[test]
    fn decision_page_deserializes_the_server_cursor_for_following_pages() {
        let page: DecisionPage = serde_json::from_value(serde_json::json!({
            "decisions": [],
            "nextCursor": "2026-12-21T00:00:00Z"
        }))
        .unwrap();

        assert_eq!(page.next_cursor.as_deref(), Some("2026-12-21T00:00:00Z"));
    }

    #[test]
    fn card_response_keeps_work_item_id_with_card_when_resolving_route_alias() {
        let response: WorkItemsResponse = serde_json::from_value(serde_json::json!({
            "workItems": [{
                "id": "legacy-alias",
                "workItemId": "37000000-0000-4000-8000-000000000001",
                "board": "default",
                "title": "Example",
                "description": "Description",
                "stages": ["todo"],
                "revision": 4
            }]
        }))
        .unwrap();

        let resolved = find_work_item_card(response.work_items, "legacy-alias").unwrap();

        assert_eq!(resolved.id, "legacy-alias");
        assert_eq!(
            resolved.work_item_id.as_deref(),
            Some("37000000-0000-4000-8000-000000000001")
        );
    }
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
    reenter: bool,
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
    card_id: &str,
    expected_revision: u64,
    stage: &str,
    reenter: bool,
) -> Result<MoveResponse, ApiError> {
    let request_id = web_sys::window()
        .and_then(|window| window.crypto().ok())
        .ok_or(ApiError::RandomId)?
        .random_uuid();
    let path = format!(
        "{}/work-items/{}/transition",
        project_path(id),
        encode(card_id)
    );
    post(
        &path,
        &MoveCard {
            board,
            stage,
            expected_revision,
            request_id,
            cause: "Moved in Scarlett",
            reenter,
        },
    )
    .await
}

#[derive(Deserialize)]
pub(super) struct ActiveThreads {
    runs: Vec<ActiveThread>,
    #[serde(default)]
    truncated: bool,
}

#[derive(Deserialize)]
struct ActiveThread {
    #[serde(rename = "threadId")]
    thread_id: String,
}

impl ActiveThreads {
    /// A truncated list may leave the thread out, so it counts as possibly running.
    pub(super) fn may_run(&self, thread_id: &str) -> bool {
        self.truncated || self.runs.iter().any(|run| run.thread_id == thread_id)
    }
}

pub(super) async fn active_threads() -> Result<ActiveThreads, ApiError> {
    get("/api/agent-controller/code/active-runs").await
}

pub(super) async fn stop_session(session_id: &str) -> Result<(), ApiError> {
    post_bare::<serde::de::IgnoredAny>(&format!(
        "/api/agent-controller/code/sessions/{}/abort",
        encode(session_id)
    ))
    .await
    .map(|_| ())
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
mod start_automation_run_tests {
    use super::automation_run_request;

    #[test]
    fn retry_request_serializes_stable_identity_and_encodes_work_item_route() {
        let (path, body) = automation_run_request(
            "project-id",
            "work/item ?",
            "stable-request-id".to_owned(),
            12,
            "work",
            "factory-implement",
            "--safe",
        );

        assert_eq!(
            path,
            "/web/factory/projects/project-id/work-items/work%2Fitem%20%3F/automation-runs"
        );
        assert_eq!(
            serde_json::to_value(body).unwrap(),
            serde_json::json!({
                "requestId": "stable-request-id",
                "expectedRevision": 12,
                "role": "work",
                "skillName": "factory-implement",
                "arguments": "--safe"
            })
        );
    }

    #[test]
    fn retry_request_omits_empty_arguments_from_the_same_run_contract() {
        let (path, body) = automation_run_request(
            "project-id",
            "card-id",
            "stable-request-id".to_owned(),
            12,
            "work",
            "factory-implement",
            "",
        );

        assert_eq!(
            path,
            "/web/factory/projects/project-id/work-items/card-id/automation-runs"
        );
        assert_eq!(
            serde_json::to_value(body).unwrap(),
            serde_json::json!({
                "requestId": "stable-request-id",
                "expectedRevision": 12,
                "role": "work",
                "skillName": "factory-implement"
            })
        );
    }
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
