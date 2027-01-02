use axum::extract::Request;
use axum::http::{HeaderMap, Method, header};
use sqlx::PgPool;

use super::credentials::{self, Lookup, Presented, Record};
use super::error::{ApiError, Denial, Rejection};

pub(crate) use super::credentials::{
    CredentialKind, CredentialSummary, Issued, NewCredential, issue, list, revoke,
};

pub(crate) const SESSION_COOKIE: &str = "scarlett_session";
pub(crate) const DEFAULT_PROJECT_ENV: &str = "SCARLETT_API_DEFAULT_PROJECT";
const LOCAL_ORG: &str = "local";
const LOCAL_USER: &str = "local";

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum PrincipalKind {
    Local,
    Session,
    Token,
    Worker { run: String },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Projects {
    Any,
    Only(Vec<String>),
}

impl Projects {
    pub(crate) fn names(&self, project: &str) -> bool {
        match self {
            Projects::Any => true,
            Projects::Only(list) => list.iter().any(|name| name == project),
        }
    }
}

#[derive(Clone, Debug)]
pub(crate) struct ApiPrincipal {
    org: String,
    user: String,
    projects: Projects,
    kind: PrincipalKind,
    scopes: Vec<String>,
    admin: bool,
    default_project: Option<String>,
    credential: Option<String>,
}

impl ApiPrincipal {
    fn local(default_project: Option<String>) -> Self {
        Self {
            org: LOCAL_ORG.to_owned(),
            user: LOCAL_USER.to_owned(),
            projects: Projects::Any,
            kind: PrincipalKind::Local,
            scopes: vec!["*".to_owned()],
            admin: true,
            default_project,
            credential: None,
        }
    }

    fn from_record(record: Record) -> Result<Self, ApiError> {
        let kind = match (record.kind, record.run) {
            (CredentialKind::Token, None) => PrincipalKind::Token,
            (CredentialKind::Session, None) => PrincipalKind::Session,
            (CredentialKind::Worker, Some(run)) => PrincipalKind::Worker { run },
            _ => return Err(ApiError::internal("credential record is inconsistent")),
        };
        Ok(Self {
            org: record.org,
            user: record.user,
            projects: Projects::Only(record.projects),
            kind,
            scopes: record.scopes,
            admin: record.admin,
            default_project: record.default_project,
            credential: Some(record.id),
        })
    }

    pub(crate) fn org(&self) -> &str {
        &self.org
    }

    pub(crate) fn user(&self) -> &str {
        &self.user
    }

    pub(crate) fn projects(&self) -> &Projects {
        &self.projects
    }

    pub(crate) fn kind(&self) -> &PrincipalKind {
        &self.kind
    }

    pub(crate) fn is_admin(&self) -> bool {
        self.admin
    }

    pub(crate) fn credential_id(&self) -> Option<&str> {
        self.credential.as_deref()
    }

    pub(crate) fn default_project(&self) -> Option<&str> {
        self.default_project.as_deref()
    }

    pub(crate) fn worker_run(&self) -> Option<&str> {
        match &self.kind {
            PrincipalKind::Worker { run } => Some(run),
            _ => None,
        }
    }

    pub(crate) fn permits(&self, permission: &str) -> bool {
        self.admin
            || self
                .scopes
                .iter()
                .any(|pattern| pattern_grants(pattern, permission))
    }

    pub(crate) fn require(&self, permission: &str) -> Result<(), ApiError> {
        if self.permits(permission) {
            Ok(())
        } else {
            Err(ApiError::Forbidden(Denial::Permission(
                permission.to_owned(),
            )))
        }
    }

    pub(crate) fn of(request: &Request) -> Result<&ApiPrincipal, ApiError> {
        request
            .extensions()
            .get::<ApiPrincipal>()
            .ok_or_else(|| ApiError::internal("request reached a handler without a principal"))
    }

    pub(super) fn attach(self, request: &mut Request) {
        request.extensions_mut().insert(self);
    }

    #[cfg(test)]
    pub(crate) fn for_test(
        org: &str,
        user: &str,
        projects: &[&str],
        kind: PrincipalKind,
    ) -> Self {
        Self {
            org: org.to_owned(),
            user: user.to_owned(),
            projects: Projects::Only(projects.iter().map(|name| (*name).to_owned()).collect()),
            kind,
            scopes: vec!["*".to_owned()],
            admin: false,
            default_project: None,
            credential: None,
        }
    }

    #[cfg(test)]
    pub(crate) fn with_scopes(mut self, scopes: &[&str]) -> Self {
        self.scopes = scopes.iter().map(|scope| (*scope).to_owned()).collect();
        self
    }

    #[cfg(test)]
    pub(crate) fn with_default_project(mut self, project: &str) -> Self {
        self.default_project = Some(project.to_owned());
        self
    }

    #[cfg(test)]
    pub(crate) fn attach_for_test(self, request: &mut Request) {
        self.attach(request);
    }
}

fn pattern_grants(pattern: &str, required: &str) -> bool {
    if pattern == "*" || pattern == "*:*" || pattern == required {
        return true;
    }
    match (pattern.split_once(':'), required.split_once(':')) {
        (Some((grant_resource, grant_action)), Some((resource, action))) => {
            (grant_resource == "*" || grant_resource == resource)
                && (grant_action == "*" || grant_action == action)
        }
        _ => false,
    }
}

pub(crate) struct Inputs<'a> {
    pub(crate) headers: &'a HeaderMap,
    pub(crate) method: &'a Method,
    pub(crate) loopback: bool,
    pub(crate) pool: Option<&'a PgPool>,
}

enum Supplied {
    Nothing,
    Bearer(String),
    Cookie(String),
}

fn supplied(headers: &HeaderMap) -> Result<Supplied, ApiError> {
    let invalid = || ApiError::Unauthorized(Rejection::Invalid);
    let mut authorization = headers.get_all(header::AUTHORIZATION).iter();
    if let Some(value) = authorization.next() {
        if authorization.next().is_some() {
            return Err(invalid());
        }
        let text = value.to_str().map_err(|_| invalid())?;
        if let Some((scheme, token)) = text.split_once(' ')
            && scheme.eq_ignore_ascii_case("bearer")
        {
            return Ok(Supplied::Bearer(token.trim().to_owned()));
        }
    }
    let mut cookie = None;
    for value in headers.get_all(header::COOKIE) {
        let text = value.to_str().map_err(|_| invalid())?;
        for pair in text.split(';') {
            if let Some((name, value)) = pair.trim().split_once('=')
                && name == SESSION_COOKIE
            {
                if cookie.is_some() {
                    return Err(invalid());
                }
                cookie = Some(value.to_owned());
            }
        }
    }
    Ok(cookie.map_or(Supplied::Nothing, Supplied::Cookie))
}

fn default_project_from_environment() -> Option<String> {
    crate::launch_environment::var(DEFAULT_PROJECT_ENV).filter(|value| !value.is_empty())
}

pub(crate) async fn resolve(inputs: Inputs<'_>) -> Result<ApiPrincipal, ApiError> {
    match supplied(inputs.headers)? {
        Supplied::Nothing if inputs.loopback => {
            Ok(ApiPrincipal::local(default_project_from_environment()))
        }
        Supplied::Nothing => Err(ApiError::Unauthorized(Rejection::Missing)),
        Supplied::Bearer(text) => authenticate(&text, false, inputs.pool).await,
        Supplied::Cookie(text) => {
            check_same_origin(inputs.headers, inputs.method)?;
            authenticate(&text, true, inputs.pool).await
        }
    }
}

async fn authenticate(
    text: &str,
    session_only: bool,
    pool: Option<&PgPool>,
) -> Result<ApiPrincipal, ApiError> {
    let presented: Presented =
        credentials::parse(text).ok_or(ApiError::Unauthorized(Rejection::Invalid))?;
    if session_only && presented.kind != CredentialKind::Session {
        return Err(ApiError::Unauthorized(Rejection::Invalid));
    }
    let pool = pool.ok_or(ApiError::Unauthorized(Rejection::Invalid))?;
    match credentials::lookup(pool, &presented).await? {
        Lookup::Found(record) => ApiPrincipal::from_record(record),
        Lookup::Unknown | Lookup::Revoked => Err(ApiError::Unauthorized(Rejection::Invalid)),
        Lookup::Expired => Err(ApiError::Unauthorized(Rejection::Expired)),
    }
}

fn check_same_origin(headers: &HeaderMap, method: &Method) -> Result<(), ApiError> {
    let refused = || ApiError::Forbidden(Denial::CrossOrigin);
    let safe = matches!(*method, Method::GET | Method::HEAD | Method::OPTIONS);
    let mut sites = headers.get_all("sec-fetch-site").iter();
    if let Some(site) = sites.next() {
        if sites.next().is_some() {
            return Err(refused());
        }
        match site.as_bytes() {
            b"same-origin" | b"none" => {}
            b"same-site" if safe => {}
            _ => return Err(refused()),
        }
    }
    let mut origins = headers.get_all(header::ORIGIN).iter();
    let Some(origin) = origins.next() else {
        return Ok(());
    };
    if origins.next().is_some() {
        return Err(refused());
    }
    let origin = origin
        .to_str()
        .ok()
        .and_then(|text| url::Url::parse(text).ok())
        .ok_or_else(refused)?;
    let mut hosts = headers.get_all(header::HOST).iter();
    let host = hosts
        .next()
        .filter(|_| hosts.next().is_none())
        .and_then(|value| value.to_str().ok())
        .and_then(|text| url::Url::parse(&format!("{}://{text}", origin.scheme())).ok())
        .ok_or_else(refused)?;
    if origin.host_str() == host.host_str()
        && origin.port_or_known_default() == host.port_or_known_default()
    {
        Ok(())
    } else {
        Err(refused())
    }
}

pub(super) fn run_segment<'a>(template: &str, path: &'a str) -> Option<&'a str> {
    let template_segments: Vec<&str> = template.split('/').collect();
    let path_segments: Vec<&str> = path.split('/').collect();
    template_segments
        .windows(2)
        .position(|pair| pair[0] == "runs" && pair[1] == "{id}")
        .and_then(|index| path_segments.get(index + 1).copied())
}

pub(crate) fn confine_worker(
    principal: &ApiPrincipal,
    template: Option<&str>,
    path: &str,
) -> Result<(), ApiError> {
    let Some(run) = principal.worker_run() else {
        return Ok(());
    };
    match template.and_then(|template| run_segment(template, path)) {
        Some(segment) if segment == run => Ok(()),
        Some(_) => Err(ApiError::Forbidden(Denial::Forbidden)),
        None => Err(ApiError::Forbidden(Denial::Forbidden)),
    }
}

#[cfg(test)]
#[path = "principal_tests.rs"]
mod tests;
