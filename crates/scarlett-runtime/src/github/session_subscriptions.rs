use std::collections::HashMap;
use std::fmt;

use serde_json::{Value, json};

use crate::github::js::{js_number_string, js_to_number, js_trim};
use crate::github::subscriptions::{
    SubscribeInput, SubscriptionStore, subscribe_to_pull_request, unsubscribe_from_pull_request,
};
use crate::integration_core::subscription_session::non_empty as present;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SubscriptionSource {
    ExplicitTool,
    AutoGithubPrCreate,
}

impl SubscriptionSource {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::ExplicitTool => "explicit-tool",
            Self::AutoGithubPrCreate => "auto-gh-pr-create",
        }
    }
}

const REPOSITORY_SESSION_REQUIRED: &str =
    "GitHub subscriptions require an authenticated repository session with an active thread.";
const SESSION_NOT_BELONG: &str = "The active session does not belong to this Factory.";
const NOT_FILED_UNDER_SINGLE_REPO: &str =
    "Pass the full pull request URL: this session is not filed under a single repository.";
const NOT_NUMBER_OR_URL: &str =
    "Pull request must be a number or a canonical GitHub pull request URL.";
const NOT_IN_LINKED_REPOSITORY_PREFIX: &str = "Pull request ";
const NOT_IN_LINKED_REPOSITORY: &str = " is not in a repository linked to this Factory.";
const INSTALLATION_NOT_FOUND: &str = "Source-control installation not found for this organization.";
const INVALID_REPOSITORY: &str = "GitHub repository is invalid.";
const REPOSITORY_MISMATCH: &str =
    "Pull request repository does not match the active project repository.";
const ENVIRONMENT_LINK_SKIPPED: &str =
    "[Scarlett Factory] Environment repository link cannot be resolved; skipping it";
const FOREIGN_URL_NOT_SUBSCRIBING: &str =
    "[GitHub] Pull request URL is not in this Factory's environment; not subscribing";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SessionRequest {
    pub org_id: Option<String>,
    pub user_id: Option<String>,
    pub controller: Option<Controller>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Controller {
    pub thread_id: Option<String>,
    pub factory_project_id: Option<String>,
    pub session_id: String,
    pub session: SessionInfo,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SessionInfo {
    pub id: String,
    pub owner_id: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SessionRow {
    pub org_id: String,
    pub factory_project_id: Option<String>,
    pub project_repository_id: Option<String>,
    pub session_id: String,
    pub branch: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProjectRepository {
    pub id: String,
    pub connection_id: String,
    pub repository_id: String,
    pub in_environment: bool,
    pub position: i64,
    pub created_at_ms: i64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Connection {
    pub id: String,
    pub integration_id: String,
    pub installation_id: String,
    pub factory_project_id: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Repository {
    pub id: String,
    pub external_id: String,
    pub slug: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Installation {
    pub id: String,
    pub external_id: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct ResolvedRepository {
    pub link: ProjectRepository,
    pub repository: Repository,
    pub connection: Connection,
}

#[derive(Clone, Debug, PartialEq)]
struct ResolvedPullRequest<'a> {
    link: &'a ProjectRepository,
    repository: &'a Repository,
    connection: &'a Connection,
    installation: Installation,
    number: f64,
}

#[derive(Clone, Debug, PartialEq)]
struct ParsedPullRequestUrl {
    slug: String,
    number: f64,
}

#[derive(Clone, Debug, PartialEq)]
pub enum PullRequest {
    Number(f64),
    Text(String),
}

pub trait Console: Send + Sync {
    fn warn(&self, message: &str, data: Value);
}

pub trait SourceControlStorage: Send + Sync {
    type Error: Send;
    fn integration_id(&self) -> &'static str;
    fn session(
        &self,
        session_id: &str,
    ) -> impl Future<Output = Result<Option<SessionRow>, Self::Error>> + Send;
    fn connections_list(
        &self,
        org_id: &str,
        factory_project_id: &str,
    ) -> impl Future<Output = Result<Vec<Connection>, Self::Error>> + Send;
    fn connections_get(
        &self,
        org_id: &str,
        id: &str,
    ) -> impl Future<Output = Result<Option<Connection>, Self::Error>> + Send;
    fn project_repositories_list_by_project(
        &self,
        org_id: &str,
        factory_project_id: &str,
    ) -> impl Future<Output = Result<Vec<ProjectRepository>, Self::Error>> + Send;
    fn project_repositories_get(
        &self,
        org_id: &str,
        id: &str,
    ) -> impl Future<Output = Result<Option<ProjectRepository>, Self::Error>> + Send;
    fn repository(
        &self,
        org_id: &str,
        id: &str,
    ) -> impl Future<Output = Result<Option<Repository>, Self::Error>> + Send;
    fn installation(
        &self,
        org_id: &str,
        id: &str,
    ) -> impl Future<Output = Result<Option<Installation>, Self::Error>> + Send;
    fn session_repositories_upsert(
        &self,
        upsert: SessionRepositoryUpsert,
    ) -> impl Future<Output = Result<(), Self::Error>> + Send;
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SessionRepositoryUpsert {
    pub session_id: String,
    pub project_repository_id: String,
    pub change_request_id: String,
    pub change_request_url: String,
    pub fallback_branch: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PullRequestView {
    pub base_repo_id: Value,
    pub head_ref: String,
}

pub trait GithubProvider: Send + Sync {
    type Error: Send;
    fn pulls_get(
        &self,
        installation_external_id: f64,
        owner: &str,
        repo: &str,
        pull_number: f64,
    ) -> impl Future<Output = Result<PullRequestView, Self::Error>> + Send;
}

pub struct SubscriptionPorts<'a, S, P, U, C> {
    pub source_control: &'a S,
    pub provider: &'a P,
    pub store: &'a U,
    pub console: &'a C,
}

#[derive(Debug, PartialEq, Eq)]
pub enum SessionSubscriptionError<E> {
    Refused(String),
    Port(E),
}

impl<E: fmt::Display> fmt::Display for SessionSubscriptionError<E> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Refused(message) => f.write_str(message),
            Self::Port(error) => error.fmt(f),
        }
    }
}

pub type SessionResult<T, E> = Result<T, SessionSubscriptionError<E>>;

pub fn is_github_project_session(request: &SessionRequest) -> bool {
    let Some(controller) = request.controller.as_ref() else {
        return false;
    };
    present(request.org_id.as_deref()).is_some()
        && present(request.user_id.as_deref()).is_some()
        && present(controller.thread_id.as_deref()).is_some()
        && present(controller.factory_project_id.as_deref()).is_some()
}

fn authenticated_session<E>(
    request: &SessionRequest,
) -> SessionResult<(&Controller, &str, &str, &str, &str), E> {
    let controller = request.controller.as_ref();
    let (Some(controller), Some(org_id), Some(user_id), Some(thread_id), Some(factory_project_id)) = (
        controller,
        present(request.org_id.as_deref()),
        present(request.user_id.as_deref()),
        controller.and_then(|c| present(c.thread_id.as_deref())),
        controller.and_then(|c| present(c.factory_project_id.as_deref())),
    ) else {
        return Err(refused(REPOSITORY_SESSION_REQUIRED));
    };
    Ok((controller, org_id, user_id, thread_id, factory_project_id))
}

struct SessionTarget<'a> {
    org_id: &'a str,
    user_id: &'a str,
    thread_id: &'a str,
    session_id: &'a str,
    owner_id: &'a str,
    session: Option<SessionRow>,
    repositories: Vec<ResolvedRepository>,
}

async fn resolve_session_target<'a, E, S, C>(
    request: &'a SessionRequest,
    storage: &S,
    console: &C,
) -> SessionResult<SessionTarget<'a>, E>
where
    S: SourceControlStorage<Error = E>,
    C: Console,
{
    let (controller, org_id, user_id, thread_id, factory_project_id) =
        authenticated_session(request)?;
    let session = storage
        .session(&controller.session_id)
        .await
        .map_err(SessionSubscriptionError::Port)?;
    if let Some(row) = &session {
        if row.org_id != org_id {
            return Err(refused(SESSION_NOT_BELONG));
        }
        if let Some(session_project) = present(row.factory_project_id.as_deref())
            && session_project != factory_project_id
        {
            return Err(refused(SESSION_NOT_BELONG));
        }
    }
    let scope = match &session {
        Some(row) => SessionScope {
            org_id: &row.org_id,
            factory_project_id: present(row.factory_project_id.as_deref()),
            project_repository_id: present(row.project_repository_id.as_deref()),
        },
        None => SessionScope {
            org_id,
            factory_project_id: Some(factory_project_id),
            project_repository_id: None,
        },
    };
    let repositories = resolve_session_repositories(storage, console, scope).await?;
    Ok(SessionTarget {
        org_id,
        user_id,
        thread_id,
        session_id: &controller.session.id,
        owner_id: &controller.session.owner_id,
        session,
        repositories,
    })
}

struct SessionScope<'a> {
    org_id: &'a str,
    factory_project_id: Option<&'a str>,
    project_repository_id: Option<&'a str>,
}

async fn resolve_session_repositories<E, S, C>(
    storage: &S,
    console: &C,
    scope: SessionScope<'_>,
) -> Result<Vec<ResolvedRepository>, SessionSubscriptionError<E>>
where
    S: SourceControlStorage<Error = E>,
    C: Console,
{
    let mut repositories = match scope.factory_project_id {
        Some(factory_project_id) => {
            resolve_environment_repositories(storage, console, scope.org_id, factory_project_id)
                .await?
        }
        None => Vec::new(),
    };
    let Some(own_id) = scope.project_repository_id else {
        return Ok(repositories);
    };
    if repositories
        .iter()
        .any(|candidate| candidate.link.id == own_id)
    {
        return Ok(repositories);
    }
    let Some(link) = storage
        .project_repositories_get(scope.org_id, own_id)
        .await
        .map_err(SessionSubscriptionError::Port)?
    else {
        return Ok(repositories);
    };
    let Some(connection) = storage
        .connections_get(scope.org_id, &link.connection_id)
        .await
        .map_err(SessionSubscriptionError::Port)?
    else {
        return Ok(repositories);
    };
    let Some(repository) = storage
        .repository(scope.org_id, &link.repository_id)
        .await
        .map_err(SessionSubscriptionError::Port)?
    else {
        return Ok(repositories);
    };
    repositories.push(ResolvedRepository {
        link,
        repository,
        connection,
    });
    Ok(repositories)
}

async fn resolve_environment_repositories<E, S, C>(
    storage: &S,
    console: &C,
    org_id: &str,
    factory_project_id: &str,
) -> Result<Vec<ResolvedRepository>, SessionSubscriptionError<E>>
where
    S: SourceControlStorage<Error = E>,
    C: Console,
{
    let integration_id = storage.integration_id();
    let connection_by_id: HashMap<String, Connection> = storage
        .connections_list(org_id, factory_project_id)
        .await
        .map_err(SessionSubscriptionError::Port)?
        .into_iter()
        .filter(|connection| connection.integration_id == integration_id)
        .map(|connection| (connection.id.clone(), connection))
        .collect();
    let mut links = storage
        .project_repositories_list_by_project(org_id, factory_project_id)
        .await
        .map_err(SessionSubscriptionError::Port)?
        .into_iter()
        .filter(|link| link.in_environment)
        .collect::<Vec<_>>();
    links.sort_by(|a, b| {
        a.position
            .cmp(&b.position)
            .then_with(|| a.created_at_ms.cmp(&b.created_at_ms))
    });
    let mut resolved = Vec::new();
    for link in links {
        let connection = connection_by_id.get(&link.connection_id).cloned();
        let repository = match &connection {
            Some(_) => storage
                .repository(org_id, &link.repository_id)
                .await
                .map_err(SessionSubscriptionError::Port)?,
            None => None,
        };
        match (connection, repository) {
            (Some(connection), Some(repository)) => resolved.push(ResolvedRepository {
                link,
                repository,
                connection,
            }),
            (connection, _) => {
                let reason = if connection.is_some() {
                    "repository"
                } else {
                    "connection"
                };
                console.warn(
                    ENVIRONMENT_LINK_SKIPPED,
                    json!({
                        "orgId": org_id,
                        "factoryProjectId": factory_project_id,
                        "projectRepositoryId": link.id,
                        "reason": reason,
                    }),
                );
            }
        }
    }
    Ok(resolved)
}

fn find_environment_repository<'a>(
    repositories: &'a [ResolvedRepository],
    slug: &str,
) -> Option<&'a ResolvedRepository> {
    let wanted = js_trim(slug).to_lowercase();
    repositories
        .iter()
        .find(|candidate| candidate.repository.slug.to_lowercase() == wanted)
}

fn own_repository<'a>(target: &'a SessionTarget<'_>) -> Option<&'a ResolvedRepository> {
    let own_id = present(
        target
            .session
            .as_ref()
            .and_then(|session| session.project_repository_id.as_deref()),
    )?;
    target
        .repositories
        .iter()
        .find(|candidate| candidate.link.id == own_id)
}

fn parse_pull_request_url(value: &str) -> Option<ParsedPullRequestUrl> {
    let rest = strip_github_scheme(js_trim(value))?;
    let (host, rest) = rest.split_once('/')?;
    if !host.eq_ignore_ascii_case("github.com") {
        return None;
    }
    let mut parts = rest.split('/');
    let owner = parts.next().filter(|owner| !owner.is_empty())?;
    let repo = parts.next().filter(|repo| !repo.is_empty())?;
    let segment = parts.next()?;
    if !segment.eq_ignore_ascii_case("pull") {
        return None;
    }
    let number = parts.next()?;
    if !number.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    if let Some(trailing) = parts.next()
        && !trailing.is_empty()
    {
        return None;
    }
    if parts.next().is_some() {
        return None;
    }
    Some(ParsedPullRequestUrl {
        slug: format!("{owner}/{repo}"),
        number: match number.parse() {
            Ok(number) => number,
            Err(_) => return None,
        },
    })
}

fn strip_github_scheme(value: &str) -> Option<&str> {
    let prefix = value.get(..8)?;
    if prefix.eq_ignore_ascii_case("https://") {
        value.get(8..)
    } else {
        None
    }
}

pub async fn subscribe_current_session_to_pull_request<E, S, P, U, C>(
    request: &SessionRequest,
    pull_request: &PullRequest,
    source: SubscriptionSource,
    ports: &SubscriptionPorts<'_, S, P, U, C>,
) -> SessionResult<Option<f64>, E>
where
    S: SourceControlStorage<Error = E>,
    P: GithubProvider<Error = E>,
    U: SubscriptionStore<Error = E>,
    C: Console,
{
    if source == SubscriptionSource::AutoGithubPrCreate && !is_github_project_session(request) {
        return Ok(None);
    }
    let target = resolve_session_target(request, ports.source_control, ports.console).await?;
    if source == SubscriptionSource::AutoGithubPrCreate
        && let PullRequest::Text(value) = pull_request
        && let Some(parsed) = parse_pull_request_url(value)
        && find_environment_repository(&target.repositories, &parsed.slug).is_none()
    {
        ports.console.warn(
            FOREIGN_URL_NOT_SUBSCRIBING,
            json!({ "url": js_trim(value) }),
        );
        return Ok(None);
    }
    let resolved = resolve_pull_request(&target, pull_request, ports.source_control).await?;
    let head_ref = verify_pull_request(&resolved, ports.provider).await?;
    let input = subscription_input(&target, &resolved, source);
    subscribe_to_pull_request(&input, ports.store)
        .await
        .map_err(SessionSubscriptionError::Port)?;
    if let Some(session) = &target.session
        && session.branch.as_deref() == Some(head_ref.as_str())
    {
        let change_request_url = format!(
            "https://github.com/{}/pull/{}",
            resolved.repository.slug, input.change_request_id
        );
        ports
            .source_control
            .session_repositories_upsert(SessionRepositoryUpsert {
                session_id: session.session_id.clone(),
                project_repository_id: resolved.link.id.clone(),
                change_request_id: input.change_request_id,
                change_request_url,
                fallback_branch: head_ref,
            })
            .await
            .map_err(SessionSubscriptionError::Port)?;
    }
    Ok(Some(resolved.number))
}

pub async fn unsubscribe_current_session_from_pull_request<E, S, P, U, C>(
    request: &SessionRequest,
    pull_request: &PullRequest,
    ports: &SubscriptionPorts<'_, S, P, U, C>,
) -> SessionResult<f64, E>
where
    S: SourceControlStorage<Error = E>,
    P: GithubProvider<Error = E>,
    U: SubscriptionStore<Error = E>,
    C: Console,
{
    let target = resolve_session_target(request, ports.source_control, ports.console).await?;
    let resolved = resolve_pull_request(&target, pull_request, ports.source_control).await?;
    unsubscribe_from_pull_request(
        &subscription_input(&target, &resolved, SubscriptionSource::ExplicitTool),
        ports.store,
    )
    .await
    .map_err(SessionSubscriptionError::Port)?;
    Ok(resolved.number)
}

async fn resolve_pull_request<'a, E, S>(
    target: &'a SessionTarget<'_>,
    value: &PullRequest,
    storage: &S,
) -> SessionResult<ResolvedPullRequest<'a>, E>
where
    S: SourceControlStorage<Error = E>,
{
    let (repository, number) = match value {
        PullRequest::Number(number) => (
            own_repository(target).ok_or_else(|| refused(NOT_FILED_UNDER_SINGLE_REPO))?,
            *number,
        ),
        PullRequest::Text(text) => {
            if is_digit_string(text) {
                (
                    own_repository(target).ok_or_else(|| refused(NOT_FILED_UNDER_SINGLE_REPO))?,
                    js_to_number(text),
                )
            } else {
                let parsed =
                    parse_pull_request_url(text).ok_or_else(|| refused(NOT_NUMBER_OR_URL))?;
                let repository = find_environment_repository(&target.repositories, &parsed.slug)
                    .ok_or_else(|| {
                        refused(format!(
                            "{NOT_IN_LINKED_REPOSITORY_PREFIX}{}{NOT_IN_LINKED_REPOSITORY}",
                            js_trim(text)
                        ))
                    })?;
                (repository, parsed.number)
            }
        }
    };
    let installation = storage
        .installation(target.org_id, &repository.connection.installation_id)
        .await
        .map_err(SessionSubscriptionError::Port)?;
    let Some(installation) = installation else {
        return Err(refused(INSTALLATION_NOT_FOUND));
    };
    Ok(ResolvedPullRequest {
        link: &repository.link,
        repository: &repository.repository,
        connection: &repository.connection,
        installation,
        number,
    })
}

async fn verify_pull_request<E, P>(
    pull_request: &ResolvedPullRequest<'_>,
    provider: &P,
) -> SessionResult<String, E>
where
    P: GithubProvider<Error = E>,
{
    let mut segments = pull_request.repository.slug.split('/');
    let owner = segments
        .next()
        .filter(|segment| !segment.is_empty())
        .ok_or_else(|| refused(INVALID_REPOSITORY))?;
    let repo = segments
        .next()
        .filter(|segment| !segment.is_empty())
        .ok_or_else(|| refused(INVALID_REPOSITORY))?;
    let view = provider
        .pulls_get(
            js_to_number(&pull_request.installation.external_id),
            owner,
            repo,
            pull_request.number,
        )
        .await
        .map_err(SessionSubscriptionError::Port)?;
    if js_string(&view.base_repo_id) != pull_request.repository.external_id {
        return Err(refused(REPOSITORY_MISMATCH));
    }
    Ok(view.head_ref)
}

fn subscription_input(
    target: &SessionTarget<'_>,
    pull_request: &ResolvedPullRequest<'_>,
    source: SubscriptionSource,
) -> SubscribeInput {
    SubscribeInput {
        org_id: target.org_id.to_owned(),
        installation_external_id: pull_request.installation.external_id.clone(),
        project_repository_id: pull_request.link.id.clone(),
        repository_external_id: pull_request.repository.external_id.clone(),
        repository_slug: pull_request.repository.slug.clone(),
        change_request_id: js_number_string(pull_request.number),
        session_id: target.session_id.to_owned(),
        owner_id: target.owner_id.to_owned(),
        resource_id: pull_request.connection.factory_project_id.clone(),
        thread_id: target.thread_id.to_owned(),
        source: source.as_str().to_owned(),
        subscribed_by_user_id: Some(target.user_id.to_owned()),
    }
}

fn is_digit_string(value: &str) -> bool {
    let trimmed = js_trim(value);
    !trimmed.is_empty() && trimmed.bytes().all(|byte| byte.is_ascii_digit())
}

fn js_string(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        Value::Number(number) => number
            .as_f64()
            .map_or_else(|| "null".to_owned(), js_number_string),
        Value::Bool(flag) => flag.to_string(),
        Value::Null => "null".to_owned(),
        other => other.to_string(),
    }
}

fn refused<E>(message: impl Into<String>) -> SessionSubscriptionError<E> {
    SessionSubscriptionError::Refused(message.into())
}
