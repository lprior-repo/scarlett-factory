use crate::memory::org_seed::{ORG_SEED_WARNING, SessionState, has_resolved_org, seed_session_org};
use serde_json::{Map, Value};

use crate::integration_core::Failure;
use crate::integration_core::subscription_session::{
    RequestUser, SessionLookup, SessionRow, non_empty,
};

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ThreadRecord {
    pub resource_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewSession<'a> {
    pub id: &'a str,
    pub owner_id: Option<&'a str>,
    pub resource_id: &'a str,
    pub tags: &'a Map<String, Value>,
    pub thread_id: Option<&'a str>,
    pub organization_id: Option<&'a str>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RowOwnedSessionCreateArgs<'a> {
    pub session_id: &'a str,
    pub owner_resource_id: &'a str,
    pub row: &'a SessionRow,
    pub tags: &'a Map<String, Value>,
    pub thread_id: Option<&'a str>,
}

pub trait SessionController {
    type Session: ControllerSession;

    fn query_thread_by_id(&self, thread_id: &str) -> Result<Option<ThreadRecord>, Failure>;
    fn get_session(&self, session_id: &str) -> Result<Option<Self::Session>, Failure>;
    fn create_session(&self, session: NewSession<'_>) -> Result<Self::Session, Failure>;
}

pub trait ControllerSession {
    type State: SessionState<Error = Failure>;

    fn thread_id(&self) -> String;
    fn state(&mut self) -> Option<&mut Self::State>;
    fn switch_thread(&mut self, thread_id: &str, user: &RequestUser) -> Result<(), Failure>;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SubscriptionBinding<'a> {
    pub id: &'a str,
    pub session_id: Option<&'a str>,
    pub resource_id: Option<&'a str>,
    pub thread_id: Option<&'a str>,
}

#[derive(Clone, Copy)]
struct Bound<'a> {
    session_id: &'a str,
    resource_id: &'a str,
    thread_id: &'a str,
}

pub fn resolve_subscription_session<C: SessionController>(
    controller: &C,
    subscription: &SubscriptionBinding<'_>,
    label: &str,
    sessions: Option<&dyn SessionLookup>,
    run_context: &dyn Fn() -> Result<Option<RequestUser>, Failure>,
    warn: &dyn Fn(&str),
) -> Result<Option<C::Session>, Failure> {
    let (Some(session_id), Some(resource_id), Some(thread_id)) = (
        non_empty(subscription.session_id),
        non_empty(subscription.resource_id),
        non_empty(subscription.thread_id),
    ) else {
        return Err(Failure(format!(
            "{label} subscription {} is missing its session binding.",
            subscription.id
        )));
    };
    let bound = Bound {
        session_id,
        resource_id,
        thread_id,
    };
    let Some(thread) = controller.query_thread_by_id(thread_id)? else {
        return Ok(None);
    };
    let owner_resource_id = non_empty(thread.resource_id.as_deref()).unwrap_or(resource_id);

    let mut session = match controller.get_session(session_id)? {
        Some(mut live) => {
            refresh_org(&mut live, sessions, session_id, label, warn)?;
            live
        }
        None => create_row_owned(
            controller,
            sessions,
            (subscription.id, label),
            bound,
            owner_resource_id,
            warn,
        )?,
    };
    bind_thread(&mut session, (subscription.id, label), bound, run_context)?;
    Ok(Some(session))
}

pub fn create_session_as_row_owner<C: SessionController>(
    controller: &C,
    args: RowOwnedSessionCreateArgs<'_>,
    warn: &dyn Fn(&str),
) -> Result<C::Session, Failure> {
    let mut created = controller.create_session(NewSession {
        id: args.session_id,
        owner_id: args.row.user_id.as_deref(),
        resource_id: args.owner_resource_id,
        tags: args.tags,
        thread_id: non_empty(args.thread_id),
        organization_id: args.row.org_id.as_deref(),
    })?;
    seed(&mut created, args.row.org_id.as_deref(), warn);
    Ok(created)
}

fn create_row_owned<C: SessionController>(
    controller: &C,
    sessions: Option<&dyn SessionLookup>,
    (subscription_id, label): (&str, &str),
    bound: Bound<'_>,
    owner_resource_id: &str,
    warn: &dyn Fn(&str),
) -> Result<C::Session, Failure> {
    let row = match sessions {
        Some(lookup) => lookup.get_by_session_id(bound.session_id)?,
        None => None,
    }
    .ok_or_else(|| {
        Failure(format!(
            "{label} subscription {subscription_id} has no Factory session {} to run as.",
            bound.session_id
        ))
    })?;
    let mut tags = Map::new();
    tags.insert(
        "factoryProjectId".to_owned(),
        Value::String(bound.resource_id.to_owned()),
    );
    if let Some(repository) = non_empty(row.project_repository_id.as_deref()) {
        tags.insert(
            "projectRepositoryId".to_owned(),
            Value::String(repository.to_owned()),
        );
    }
    create_session_as_row_owner(
        controller,
        RowOwnedSessionCreateArgs {
            session_id: bound.session_id,
            owner_resource_id,
            row: &row,
            tags: &tags,
            thread_id: None,
        },
        warn,
    )
}

fn bind_thread<S: ControllerSession>(
    session: &mut S,
    (subscription_id, label): (&str, &str),
    bound: Bound<'_>,
    run_context: &dyn Fn() -> Result<Option<RequestUser>, Failure>,
) -> Result<(), Failure> {
    if session.thread_id() != bound.thread_id {
        let user = run_context()?.ok_or_else(|| {
            Failure(format!(
                "{label} subscription {subscription_id} has no resolvable tenant identity; not delivered."
            ))
        })?;
        session.switch_thread(bound.thread_id, &user)?;
    }
    if session.thread_id() != bound.thread_id {
        return Err(Failure(format!(
            "Session {} did not bind thread {}.",
            bound.session_id, bound.thread_id
        )));
    }
    Ok(())
}

fn refresh_org<S: ControllerSession>(
    session: &mut S,
    sessions: Option<&dyn SessionLookup>,
    session_id: &str,
    label: &str,
    warn: &dyn Fn(&str),
) -> Result<(), Failure> {
    let state = session
        .state()
        .map(|state| state.snapshot())
        .unwrap_or_default();
    let org_id = state.get("factoryOrgId").and_then(Value::as_str);
    if !has_resolved_org(org_id) {
        let looked_up = match sessions {
            Some(lookup) => lookup.get_by_session_id(session_id),
            None => Ok(None),
        };
        match looked_up {
            Ok(row) => {
                let org_id = row.and_then(|row| row.org_id);
                seed(session, org_id.as_deref(), warn);
            }
            Err(error) => {
                warn(&format!(
                    "[{label} webhook] Unable to resolve the session organization. Error: {error}"
                ));
                seed(session, None, warn);
            }
        }
    } else if state.get("factoryOrgUnresolved").and_then(Value::as_bool) == Some(true) {
        let org_id = org_id.map(str::to_owned);
        seed(session, org_id.as_deref(), warn);
    } else if state
        .get("factoryProjectId")
        .and_then(crate::non_empty_str)
        .is_none()
    {
        let looked_up = match sessions {
            Some(lookup) => lookup.get_by_session_id(session_id),
            None => Ok(None),
        };
        match looked_up {
            Ok(Some(_row)) => {}
            Ok(None) => seed(session, None, warn),
            Err(error) => {
                warn(&format!(
                    "[{label} webhook] Unable to resolve the session organization. Error: {error}"
                ));
                seed(session, None, warn);
            }
        }
    }
    Ok(())
}

fn seed<S: ControllerSession>(session: &mut S, org_id: Option<&str>, warn: &dyn Fn(&str)) {
    let Some(state) = session.state() else {
        return;
    };
    if let Err(error) = seed_session_org(state, org_id) {
        warn(&format!("{ORG_SEED_WARNING} Error: {error}"));
    }
}
