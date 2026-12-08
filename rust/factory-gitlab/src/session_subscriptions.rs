//! Port of `integrations/gitlab/session-subscriptions.js`: subscribes and
//! unsubscribes the active repository session to GitLab merge requests, and
//! the `gitlab_subscribe_mr` / `gitlab_unsubscribe_mr` tool surface.
//!
//! Pinned source: `@mastra/factory/dist/integrations/gitlab/session-subscriptions.js`.
//!
//! Auth resolution (`getFactoryAuthUserId` / `getFactoryAuthOrgId`) is the
//! caller's job: [`SessionRequest`] carries the identities already resolved.
//! The storage and provider ports are narrow traits; see `rust/MAP.md`.

use std::fmt;
use std::future::Future;

use serde_json::Value;

use crate::subscriptions::{
    GitLabId, MergeRequestDetails, MergeRequestRef, SessionKey, SubscribeInput, SubscriptionStore,
    normalize_subscription_host, subscribe_to_merge_request, unsubscribe_from_merge_request,
};

/// `Number.MAX_SAFE_INTEGER`.
const MAX_SAFE_INTEGER: u64 = (1 << 53) - 1;
const MERGE_REQUEST_SEGMENT: &str = "/-/merge_requests/";

/// The provider-neutral tool whose successful output this module observes.
pub const CREATE_CHANGE_REQUEST_TOOL: &str = "source_control_create_change_request";
pub const SUBSCRIBE_TOOL: &str = "gitlab_subscribe_mr";
pub const UNSUBSCRIBE_TOOL: &str = "gitlab_unsubscribe_mr";

pub const SUBSCRIBE_TOOL_DESCRIPTION: &str = "Subscribe this thread to GitLab merge request activity. MRs created with source_control_create_change_request are subscribed automatically. Call this when you start working on an existing MR you did not create in this thread (reviewing it, fixing merge conflicts, addressing review comments, fixing CI, pushing to its branch), or to recover when automatic subscription did not occur. Closed or merged MRs are unsubscribed automatically. Accepts an MR IID or canonical URL for the active project.";
pub const UNSUBSCRIBE_TOOL_DESCRIPTION: &str = "Manually unsubscribe this thread from GitLab merge request activity. You usually do not need this tool because closed or merged MRs are unsubscribed automatically. Use it to stop notifications before then. Accepts an MR IID or canonical URL for the active project.";

const REPOSITORY_SESSION_REQUIRED: &str =
    "GitLab subscriptions require an authenticated repository session with an active thread.";
const SOURCE_CONTROL_UNAVAILABLE: &str = "GitLab source control is unavailable.";
const NOT_BACKED: &str = "The active session is not backed by a GitLab repository.";
const REPOSITORY_NOT_FOUND: &str = "Repository not found for this organization.";
const INSTALLATION_NOT_FOUND: &str = "Source-control installation not found for this organization.";
const INSTALLATION_HOST_MISSING: &str = "GitLab installation is missing its instance host.";
const PROJECT_MISMATCH: &str =
    "Merge request project does not match the active project repository.";

/// Where a subscription came from. Stored in the row's `source` column.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SubscriptionSource {
    ExplicitTool,
    AutoCreateChangeRequest,
}

impl SubscriptionSource {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::ExplicitTool => "explicit-tool",
            Self::AutoCreateChangeRequest => "auto-create-change-request",
        }
    }
}

/// The active session's identity, as the request context carries it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SessionRequest {
    /// `getFactoryAuthOrgId`; empty counts as absent.
    pub org_id: Option<String>,
    /// `getFactoryAuthUserId`; empty counts as absent.
    pub user_id: Option<String>,
    /// The `controller` entry; `None` when the request has no factory session.
    pub controller: Option<Controller>,
}

/// The `controller` entry: its thread, state, and session.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Controller {
    pub thread_id: Option<String>,
    pub factory_project_id: Option<String>,
    /// `getState().projectRepositoryId`. `None` is JavaScript `null`/`undefined`
    /// (triggers a session lookup); `Some("")` is kept as-is.
    pub project_repository_id: Option<String>,
    /// `controller.sessionId`: the key for `sessions.getBySessionId`.
    pub session_id: String,
    pub session: SessionInfo,
}

/// `controller.session`: the session row's id and owner.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SessionInfo {
    pub id: String,
    pub owner_id: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProjectRepository {
    pub id: String,
    pub connection_id: String,
    pub repository_id: String,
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
    pub external_id: GitLabId,
    pub slug: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Installation {
    pub id: String,
    pub external_id: String,
    /// `providerMetadata.host`, unchecked: a non-string is refused by the port.
    pub provider_metadata_host: Value,
}

/// The repository-target object a provider returns. Passed to
/// [`VersionControl::pull_request`] as-is, as the original spreads it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RepositoryTarget {
    pub provider: String,
    pub project_id: GitLabId,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PullRequest {
    pub url: String,
}

/// Source-control storage reads (`sourceControlStorage.*`).
pub trait SourceControlStorage: Sync {
    type Error: Send;
    /// `sessions.getBySessionId(sessionId)?.projectRepositoryId`.
    fn session_project_repository_id(
        &self,
        session_id: &str,
    ) -> impl Future<Output = Result<Option<String>, Self::Error>> + Send;
    fn project_repository(
        &self,
        org_id: &str,
        id: &str,
    ) -> impl Future<Output = Result<Option<ProjectRepository>, Self::Error>> + Send;
    fn connection(
        &self,
        org_id: &str,
        id: &str,
    ) -> impl Future<Output = Result<Option<Connection>, Self::Error>> + Send;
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
}

/// Provider reads (`versionControl.*`).
pub trait VersionControl: Sync {
    type Error: Send;
    fn repository_target(
        &self,
        org_id: &str,
        repository_id: &str,
    ) -> impl Future<Output = Result<RepositoryTarget, Self::Error>> + Send;
    fn pull_request(
        &self,
        target: &RepositoryTarget,
        pull_request_id: &str,
    ) -> impl Future<Output = Result<Option<PullRequest>, Self::Error>> + Send;
}

/// The three ports the operations drive. `storage` is optional because the
/// original checks `gitlab.sourceControlStorage` at runtime.
pub struct SubscriptionPorts<'a, S, V, U> {
    pub storage: Option<&'a S>,
    pub version_control: &'a V,
    pub store: &'a U,
}

/// A failed operation: a refusal the original throws as `Error(message)`, or a
/// port failure passed through.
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

/// A merge request as the caller supplied it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MergeRequest {
    /// A numeric IID, passed through unchecked (the direct call path).
    Iid(u64),
    /// A digit string, or a canonical merge-request URL.
    Reference(String),
}

/// Outcome of a tool call. `Rejected` is the input-validation envelope the
/// original returns as `{ error: true, ... }` instead of throwing.
#[derive(Debug, PartialEq, Eq)]
pub enum ToolCall<T> {
    Rejected,
    Executed(T),
}

/// The tool's success payload: `{ subscribed, mergeRequestIid }`.
#[derive(Debug, PartialEq, Eq)]
pub struct ToolOutput {
    pub subscribed: bool,
    pub merge_request_iid: u64,
}

/// A parsed merge-request URL (`parseMergeRequestUrl`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ParsedMergeRequestUrl {
    pub host: String,
    pub project_path: String,
    pub iid: u64,
}

/// Whether the request is an authenticated org user on a factory session with
/// an active thread (`isRepositorySession`). Whether the session is GitLab-backed
/// is only known after a storage read.
pub fn is_repository_session(request: &SessionRequest) -> bool {
    let thread = request
        .controller
        .as_ref()
        .and_then(|c| present(c.thread_id.as_deref()));
    let project = request
        .controller
        .as_ref()
        .and_then(|c| present(c.factory_project_id.as_deref()));
    thread.is_some()
        && project.is_some()
        && present(request.org_id.as_deref()).is_some()
        && present(request.user_id.as_deref()).is_some()
}

/// Whether `createGitLabSubscriptionTools` offers the tools at all.
pub fn subscription_tools_offered(request: &SessionRequest) -> bool {
    is_repository_session(request)
}

/// Subscribes the current session to a merge request. Explicit sources
/// require a GitLab-backed session. The auto source returns `None` for
/// sessions that do not apply.
pub async fn subscribe_current_session_to_merge_request<E, S, V, U>(
    request: &SessionRequest,
    merge_request: &MergeRequest,
    source: SubscriptionSource,
    ports: &SubscriptionPorts<'_, S, V, U>,
) -> SessionResult<Option<u64>, E>
where
    S: SourceControlStorage<Error = E>,
    V: VersionControl<Error = E>,
    U: SubscriptionStore<Error = E>,
{
    if source == SubscriptionSource::AutoCreateChangeRequest {
        if !is_repository_session(request) {
            return Ok(None);
        }
        let Some(target) = resolve_session_target(request, ports.storage).await? else {
            return Ok(None);
        };
        return subscribe_target(&target, merge_request, source, ports).await.map(Some);
    }
    subscribe_current_session_explicit(request, merge_request, ports).await.map(Some)
}

/// The explicit-tool subscribe path: requires a GitLab-backed session.
pub async fn subscribe_current_session_explicit<E, S, V, U>(
    request: &SessionRequest,
    merge_request: &MergeRequest,
    ports: &SubscriptionPorts<'_, S, V, U>,
) -> SessionResult<u64, E>
where
    S: SourceControlStorage<Error = E>,
    V: VersionControl<Error = E>,
    U: SubscriptionStore<Error = E>,
{
    let target = require_session_target(request, ports.storage).await?;
    subscribe_target(
        &target,
        merge_request,
        SubscriptionSource::ExplicitTool,
        ports,
    ).await
}

/// Unsubscribes the current session from a merge request. Does not verify the
/// merge request with the provider.
pub async fn unsubscribe_current_session_from_merge_request<E, S, U>(
    request: &SessionRequest,
    merge_request: &MergeRequest,
    storage: Option<&S>,
    store: &U,
) -> SessionResult<u64, E>
where
    S: SourceControlStorage<Error = E>,
    U: SubscriptionStore<Error = E>,
{
    let target = require_session_target(request, storage).await?;
    let iid = parse_merge_request(merge_request, &target)?;
    unsubscribe_from_merge_request(
        &session_key(&target),
        &merge_request_ref(&target, iid),
        store,
    )
    .await
    .map_err(SessionSubscriptionError::Port)?;
    Ok(iid)
}

/// The `gitlab_subscribe_mr` tool. Rejected input returns [`ToolCall::Rejected`].
pub async fn run_subscribe_tool<E, S, V, U>(
    request: &SessionRequest,
    input: &Value,
    ports: &SubscriptionPorts<'_, S, V, U>,
) -> SessionResult<ToolCall<ToolOutput>, E>
where
    S: SourceControlStorage<Error = E>,
    V: VersionControl<Error = E>,
    U: SubscriptionStore<Error = E>,
{
    let Some(merge_request) = parse_tool_merge_request(input) else {
        return Ok(ToolCall::Rejected);
    };
    let iid = subscribe_current_session_explicit(request, &merge_request, ports).await?;
    Ok(ToolCall::Executed(ToolOutput {
        subscribed: true,
        merge_request_iid: iid,
    }))
}

/// The `gitlab_unsubscribe_mr` tool. Rejected input returns [`ToolCall::Rejected`].
pub async fn run_unsubscribe_tool<E, S, U>(
    request: &SessionRequest,
    input: &Value,
    storage: Option<&S>,
    store: &U,
) -> SessionResult<ToolCall<ToolOutput>, E>
where
    S: SourceControlStorage<Error = E>,
    U: SubscriptionStore<Error = E>,
{
    let Some(merge_request) = parse_tool_merge_request(input) else {
        return Ok(ToolCall::Rejected);
    };
    let iid =
        unsubscribe_current_session_from_merge_request(request, &merge_request, storage, store).await?;
    Ok(ToolCall::Executed(ToolOutput {
        subscribed: false,
        merge_request_iid: iid,
    }))
}

/// The tool input schema, `{ mergeRequest: int > 0 | string min 1 }`. A zod
/// rejection is [`ToolCall::Rejected`]; its message text is an open dependency.
fn parse_tool_merge_request(input: &Value) -> Option<MergeRequest> {
    match input.get("mergeRequest")? {
        Value::Number(number) => {
            let value = number.as_f64()?;
            (value.fract() == 0.0 && value >= 1.0 && value <= MAX_SAFE_INTEGER as f64)
                .then_some(MergeRequest::Iid(value as u64))
        }
        Value::String(text) if !text.is_empty() => Some(MergeRequest::Reference(text.clone())),
        _ => None,
    }
}

/// The merge request URL a successful provider-neutral creation reported, when
/// it is a GitLab one (`parseCreatedMergeRequest`).
pub fn parse_created_merge_request(context: &Value) -> Option<String> {
    if context.get("toolName").and_then(Value::as_str) != Some(CREATE_CHANGE_REQUEST_TOOL) {
        return None;
    }
    if js_truthy(context.get("error")) {
        return None;
    }
    let url = context.get("output")?.get("url")?.as_str()?;
    parse_merge_request_url(url)?;
    let trimmed = js_trim(url);
    Some(trimmed.strip_suffix('/').unwrap_or(trimmed).to_owned())
}

/// `parseMergeRequestUrl`: `https?://<host>/<path>/-/merge_requests/<iid>/?`,
/// case-insensitive, with the JavaScript `.`/`\s` semantics.
pub fn parse_merge_request_url(url: &str) -> Option<ParsedMergeRequestUrl> {
    let rest = strip_scheme(js_trim(url))?;
    let (host, path) = rest.split_once('/')?;
    if host.is_empty() || host.chars().any(is_js_space) {
        return None;
    }
    let (group, digits) = split_iid_suffix(path)?;
    if group.is_empty() || group.chars().any(is_line_terminator) {
        return None;
    }
    let iid = digits.parse::<u64>().ok()?;
    if !(1..=MAX_SAFE_INTEGER).contains(&iid) {
        return None;
    }
    Some(ParsedMergeRequestUrl {
        host: normalize_subscription_host(host),
        project_path: group.trim_end_matches('/').to_owned(),
        iid,
    })
}

async fn subscribe_target<E, S, V, U>(
    target: &SessionTarget,
    merge_request: &MergeRequest,
    source: SubscriptionSource,
    ports: &SubscriptionPorts<'_, S, V, U>,
) -> SessionResult<u64, E>
where
    S: SourceControlStorage<Error = E>,
    V: VersionControl<Error = E>,
    U: SubscriptionStore<Error = E>,
{
    let iid = parse_merge_request(merge_request, target)?;
    verify_merge_request(ports.version_control, target, iid).await?;
    subscribe_to_merge_request(&subscribe_input(target, iid, source), ports.store)
        .await
        .map_err(SessionSubscriptionError::Port)?;
    Ok(iid)
}

/// `resolveSessionTarget`: `Ok(None)` when the session is not GitLab-backed.
async fn resolve_session_target<E, S>(
    request: &SessionRequest,
    storage: Option<&S>,
) -> SessionResult<Option<SessionTarget>, E>
where
    S: SourceControlStorage<Error = E>,
{
    let (controller, org_id, user_id, thread_id) = authenticated_session(request)?;
    let storage = storage.ok_or_else(|| refused(SOURCE_CONTROL_UNAVAILABLE))?;
    let Some((project_repository, connection)) =
        gitlab_project_connection(storage, controller, org_id).await?
    else {
        return Ok(None);
    };
    let repository = storage
        .repository(org_id, &project_repository.repository_id)
        .await
        .map_err(SessionSubscriptionError::Port)?
        .ok_or_else(|| refused(REPOSITORY_NOT_FOUND))?;
    let installation = storage
        .installation(org_id, &connection.installation_id)
        .await
        .map_err(SessionSubscriptionError::Port)?
        .ok_or_else(|| refused(INSTALLATION_NOT_FOUND))?;
    let host = installation
        .provider_metadata_host
        .as_str()
        .filter(|host| !host.is_empty())
        .ok_or_else(|| refused(INSTALLATION_HOST_MISSING))?;

    Ok(Some(SessionTarget {
        host: normalize_subscription_host(host),
        org_id: org_id.to_owned(),
        user_id: user_id.to_owned(),
        thread_id: thread_id.to_owned(),
        session: controller.session.clone(),
        project_repository,
        connection,
        installation,
        repository,
    }))
}

/// The request's controller, org, user and thread, when it is an authenticated factory session.
fn authenticated_session<E>(
    request: &SessionRequest,
) -> SessionResult<(&Controller, &str, &str, &str), E> {
    let controller = request.controller.as_ref();
    let (Some(controller), Some(org_id), Some(user_id), Some(thread_id), Some(_)) = (
        controller,
        present(request.org_id.as_deref()),
        present(request.user_id.as_deref()),
        controller.and_then(|c| present(c.thread_id.as_deref())),
        controller.and_then(|c| present(c.factory_project_id.as_deref())),
    ) else {
        return Err(refused(REPOSITORY_SESSION_REQUIRED));
    };
    Ok((controller, org_id, user_id, thread_id))
}

/// The session's project repository and connection, when it is backed by a GitLab connection.
async fn gitlab_project_connection<E, S>(
    storage: &S,
    controller: &Controller,
    org_id: &str,
) -> SessionResult<Option<(ProjectRepository, Connection)>, E>
where
    S: SourceControlStorage<Error = E>,
{
    let project_repository_id = match controller.project_repository_id.as_deref() {
        Some(id) => Some(id.to_owned()),
        None => storage
            .session_project_repository_id(&controller.session_id)
            .await
            .map_err(SessionSubscriptionError::Port)?,
    };
    let Some(project_repository_id) = project_repository_id.filter(|id| !id.is_empty()) else {
        return Ok(None);
    };
    let Some(project_repository) = storage
        .project_repository(org_id, &project_repository_id)
        .await
        .map_err(SessionSubscriptionError::Port)?
    else {
        return Ok(None);
    };
    let Some(connection) = storage
        .connection(org_id, &project_repository.connection_id)
        .await
        .map_err(SessionSubscriptionError::Port)?
    else {
        return Ok(None);
    };
    if connection.integration_id != "gitlab" {
        return Ok(None);
    }
    Ok(Some((project_repository, connection)))
}

async fn require_session_target<E, S>(
    request: &SessionRequest,
    storage: Option<&S>,
) -> SessionResult<SessionTarget, E>
where
    S: SourceControlStorage<Error = E>,
{
    resolve_session_target(request, storage).await?.ok_or_else(|| refused(NOT_BACKED))
}

/// The session's resolved GitLab target (`resolveSessionTarget`'s return).
struct SessionTarget {
    host: String,
    org_id: String,
    user_id: String,
    thread_id: String,
    session: SessionInfo,
    project_repository: ProjectRepository,
    connection: Connection,
    installation: Installation,
    repository: Repository,
}

/// `parseMergeRequest`: a number passes through unchecked; a digit string
/// parses; a URL must belong to the target's host and project.
fn parse_merge_request<E>(
    merge_request: &MergeRequest,
    target: &SessionTarget,
) -> SessionResult<u64, E> {
    let reference = match merge_request {
        MergeRequest::Iid(iid) => return Ok(*iid),
        MergeRequest::Reference(text) => text,
    };
    let belongs = || {
        refused(format!(
            "Merge request must belong to {}/{}.",
            target.host, target.repository.slug
        ))
    };
    if !reference.is_empty() && reference.bytes().all(|b| b.is_ascii_digit()) {
        return reference.parse::<u64>().map_err(|_| belongs());
    }
    let parsed = parse_merge_request_url(reference).ok_or_else(belongs)?;
    if parsed.host != target.host
        || normalize_path(&parsed.project_path) != normalize_path(&target.repository.slug)
    {
        return Err(belongs());
    }
    Ok(parsed.iid)
}

/// `verifyMergeRequest`: the provider must know the merge request, and a URL it
/// reports must point at the active project.
async fn verify_merge_request<E, V>(
    version_control: &V,
    target: &SessionTarget,
    iid: u64,
) -> SessionResult<(), E>
where
    V: VersionControl<Error = E>,
{
    let repository_target = version_control
        .repository_target(&target.org_id, &target.repository.id)
        .await
        .map_err(SessionSubscriptionError::Port)?;
    let merge_request = version_control
        .pull_request(&repository_target, &iid.to_string())
        .await
        .map_err(SessionSubscriptionError::Port)?
        .ok_or_else(|| {
            refused(format!(
                "Merge request !{iid} was not found in {}.",
                target.repository.slug
            ))
        })?;
    if let Some(parsed) = parse_merge_request_url(&merge_request.url)
        && (parsed.host != target.host
            || normalize_path(&parsed.project_path) != normalize_path(&target.repository.slug))
    {
        return Err(refused(PROJECT_MISMATCH));
    }
    Ok(())
}

fn session_key(target: &SessionTarget) -> SessionKey {
    SessionKey {
        org_id: target.org_id.clone(),
        session_id: Some(target.session.id.clone()),
        resource_id: target.connection.factory_project_id.clone(),
        thread_id: target.thread_id.clone(),
    }
}

fn merge_request_ref(target: &SessionTarget, iid: u64) -> MergeRequestRef {
    MergeRequestRef {
        host: target.host.clone(),
        project_id: target.repository.external_id.clone(),
        change_request_id: GitLabId::Text(iid.to_string()),
    }
}

fn subscribe_input(target: &SessionTarget, iid: u64, source: SubscriptionSource) -> SubscribeInput {
    SubscribeInput {
        session: session_key(target),
        mr: merge_request_ref(target, iid),
        details: MergeRequestDetails {
            project_path: target.repository.slug.clone(),
            project_repository_id: target.project_repository.id.clone(),
            installation_external_id: target.installation.external_id.clone(),
            owner_id: target.session.owner_id.clone(),
            source: source.as_str().to_owned(),
        },
        subscribed_by_user_id: Some(target.user_id.clone()),
    }
}

fn refused<E>(message: impl Into<String>) -> SessionSubscriptionError<E> {
    SessionSubscriptionError::Refused(message.into())
}

/// A JavaScript truthy string: `None` for the empty string.
fn present(value: Option<&str>) -> Option<&str> {
    value.filter(|text| !text.is_empty())
}

/// JavaScript truthiness of an optional JSON value.
fn js_truthy(value: Option<&Value>) -> bool {
    match value {
        None | Some(Value::Null) => false,
        Some(Value::Bool(flag)) => *flag,
        Some(Value::Number(number)) => number.as_f64().is_some_and(|n| n != 0.0 && !n.is_nan()),
        Some(Value::String(text)) => !text.is_empty(),
        Some(_) => true,
    }
}

/// `value.replace(/^\/+|\/+$/g, "").toLowerCase()`.
fn normalize_path(value: &str) -> String {
    value.trim_matches('/').to_lowercase()
}

/// Strips `https://` or `http://`, case-insensitively.
fn strip_scheme(url: &str) -> Option<&str> {
    ["https://", "http://"].iter().find_map(|scheme| {
        url.get(..scheme.len())
            .filter(|prefix| prefix.eq_ignore_ascii_case(scheme))
            .and_then(|_| url.get(scheme.len()..))
    })
}

/// Splits `<group>/-/merge_requests/<digits>/?` (case-insensitive) into the
/// group and the digits. The digits are the maximal trailing run.
fn split_iid_suffix(path: &str) -> Option<(&str, &str)> {
    let body = path.strip_suffix('/').unwrap_or(path);
    let digit_count = body.bytes().rev().take_while(u8::is_ascii_digit).count();
    if digit_count == 0 {
        return None;
    }
    let (head, digits) = body.split_at(body.len() - digit_count);
    let cut = head.len().checked_sub(MERGE_REQUEST_SEGMENT.len())?;
    if !head.get(cut..)?.eq_ignore_ascii_case(MERGE_REQUEST_SEGMENT) {
        return None;
    }
    Some((head.get(..cut)?, digits))
}

/// JavaScript `\s`, which `trim` also removes.
fn is_js_space(c: char) -> bool {
    matches!(
        c,
        '\t' | '\n' | '\u{b}' | '\u{c}' | '\r' | ' ' | '\u{a0}' | '\u{1680}' | '\u{2000}'
            ..='\u{200a}'
                | '\u{2028}'
                | '\u{2029}'
                | '\u{202f}'
                | '\u{205f}'
                | '\u{3000}'
                | '\u{feff}'
    )
}

/// The characters JavaScript's `.` does not match.
fn is_line_terminator(c: char) -> bool {
    matches!(c, '\n' | '\r' | '\u{2028}' | '\u{2029}')
}

fn js_trim(value: &str) -> &str {
    value.trim_matches(is_js_space)
}
