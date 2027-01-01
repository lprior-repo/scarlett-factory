use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

use super::board_read;
use super::cards::Card;
use super::transport::{ApiError, PROJECTS, board_path, decode, get, post, project_path};
use gloo_net::http::{Method, RequestBuilder};

#[derive(Deserialize, PartialEq)]
#[serde(transparent)]
pub(crate) struct Features(BTreeMap<String, bool>);

impl Features {
    pub(crate) fn enabled(&self, key: &str) -> bool {
        self.0.get(key).copied().unwrap_or(false)
    }
}

pub(crate) async fn features() -> Result<Features, ApiError> {
    get("/web/config/features").await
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

pub(crate) async fn projects() -> Result<Vec<Project>, ApiError> {
    Ok(board_read::<ProjectList>(PROJECTS).await?.projects)
}

pub(crate) async fn project(id: &str) -> Result<Project, ApiError> {
    Ok(board_read::<ProjectResponse>(&project_path(id))
        .await?
        .project)
}

pub(crate) async fn create_project(name: &str) -> Result<Project, ApiError> {
    Ok(post::<ProjectResponse>(PROJECTS, &CreateProject { name })
        .await?
        .project)
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
pub(crate) struct BoardCatalog {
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
pub(crate) struct BoardLink {
    pub id: String,
    pub title: String,
    pub name: Option<String>,
    #[serde(default)]
    pub phases: Vec<CatalogPhase>,
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
pub(crate) struct CatalogPhase {
    pub id: String,
    pub title: String,
    pub name: Option<String>,
}

pub(crate) async fn catalog(id: String) -> Result<BoardCatalog, ApiError> {
    board_read(&format!("{}/boards", project_path(&id))).await
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
pub(crate) struct Board {
    pub name: String,
    pub description: Option<String>,
    pub phases: Vec<Phase>,
    pub problems: Vec<String>,
    pub source: BoardSource,
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq)]
#[serde(rename_all = "lowercase")]
pub(crate) enum BoardSource {
    Builtin,
    App,
    Stored,
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Phase {
    pub key: String,
    pub name: String,
    pub kind: PhaseKind,
    pub next_phases: Option<Vec<String>>,
    pub runner: Option<PhaseRunner>,
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct PhaseRunner {
    pub context: Option<String>,
    pub skill: Option<String>,
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq)]
#[serde(rename_all = "lowercase")]
pub(crate) enum PhaseKind {
    Resting,
    Working,
    Terminal,
}

#[derive(Deserialize)]
struct BoardResponse {
    board: Board,
}

pub(crate) async fn board(id: &str, key: &str) -> Result<Board, ApiError> {
    Ok(board_read::<BoardResponse>(&board_path(id, key))
        .await?
        .board)
}

#[derive(Debug, Deserialize)]
pub(crate) struct PhaseView {
    pub phase: String,
    pub total: usize,
    pub cards: Vec<CardStamp>,
}

#[derive(Debug, Deserialize)]
pub(crate) struct CardStamp {
    pub id: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct BoardView {
    pub phases: Vec<PhaseView>,
    pub board_total: usize,
    pub matching_total: usize,
    pub work_items: Vec<Card>,
}

pub(crate) async fn board_view(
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
