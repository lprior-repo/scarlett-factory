use std::fmt;

use serde_json::Value;

use crate::gitlab::subscriptions::{GitLabId, normalize_subscription_host};

const MAX_SAFE_INTEGER: u64 = (1 << 53) - 1;
const MERGE_REQUEST_SEGMENT: &str = "/-/merge_requests/";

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
    pub project_repository_id: Option<String>,
    pub session_id: String,
    pub session: SessionInfo,
}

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
    pub provider_metadata_host: Value,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RepositoryTarget {
    pub provider: String,
    pub project_id: GitLabId,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PullRequest {
    pub url: String,
}

pub trait SourceControlStorage {
    type Error;
    fn session_project_repository_id(
        &self,
        session_id: &str,
    ) -> Result<Option<String>, Self::Error>;
    fn project_repository(
        &self,
        org_id: &str,
        id: &str,
    ) -> Result<Option<ProjectRepository>, Self::Error>;
    fn connection(&self, org_id: &str, id: &str) -> Result<Option<Connection>, Self::Error>;
    fn repository(&self, org_id: &str, id: &str) -> Result<Option<Repository>, Self::Error>;
    fn installation(&self, org_id: &str, id: &str) -> Result<Option<Installation>, Self::Error>;
}

pub trait VersionControl {
    type Error;
    fn repository_target(
        &self,
        org_id: &str,
        repository_id: &str,
    ) -> Result<RepositoryTarget, Self::Error>;
    fn pull_request(
        &self,
        target: &RepositoryTarget,
        pull_request_id: &str,
    ) -> Result<Option<PullRequest>, Self::Error>;
}

pub struct SubscriptionPorts<'a, S, V, U> {
    pub storage: Option<&'a S>,
    pub version_control: &'a V,
    pub store: &'a U,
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

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MergeRequest {
    Iid(u64),
    Reference(String),
}

#[derive(Debug, PartialEq, Eq)]
pub enum ToolCall<T> {
    Rejected,
    Executed(T),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ParsedMergeRequestUrl {
    pub host: String,
    pub project_path: String,
    pub iid: u64,
}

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
    let iid = match digits.parse::<u64>() {
        Ok(iid) => iid,
        Err(_) => return None,
    };
    if !(1..=MAX_SAFE_INTEGER).contains(&iid) {
        return None;
    }
    Some(ParsedMergeRequestUrl {
        host: normalize_subscription_host(host),
        project_path: group.trim_end_matches('/').to_owned(),
        iid,
    })
}

fn strip_scheme(url: &str) -> Option<&str> {
    ["https://", "http://"].iter().find_map(|scheme| {
        url.get(..scheme.len())
            .filter(|prefix| prefix.eq_ignore_ascii_case(scheme))
            .and_then(|_| url.get(scheme.len()..))
    })
}

fn split_iid_suffix(path: &str) -> Option<(&str, &str)> {
    let body = match path.strip_suffix('/') {
        Some(body) => body,
        None => path,
    };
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

fn is_line_terminator(c: char) -> bool {
    matches!(c, '\n' | '\r' | '\u{2028}' | '\u{2029}')
}

fn js_trim(value: &str) -> &str {
    value.trim_matches(is_js_space)
}
