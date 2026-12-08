//! Port of `resolveSubscriptionSession` and `createSessionAsRowOwner` in
//! `integrations/subscription-session.js`: the live session a provider-triggered
//! run is bound to, or the session created as its row owner.
//!
//! The controller, session and thread runtime are narrow async traits here. Their
//! effects are replayed from the original in `tests/session_resolve_replay.rs`.

use mastra_memory::js::truthy;
use mastra_memory::org_seed::{SessionState, has_resolved_org, seed_session_org_best_effort};
use serde_json::Value;

use crate::subscription_session::{RequestUser, SessionLookup, non_empty};
use crate::{BoxFuture, Failure};

/// The `console.warn` sink. `Sync` because the resolver awaits across it.
pub type Warn<'a> = &'a (dyn Fn(&str) + Sync);

/// The thread fields the resolver reads (`queryThreadById` result).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ThreadRecord {
    pub resource_id: Option<String>,
}

/// The `createSession` arguments `createSessionAsRowOwner` passes. The request
/// user is the session row's owner, so `owner_id` is also the user's `workosId`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewSession<'a> {
    pub id: &'a str,
    pub owner_id: Option<&'a str>,
    pub resource_id: &'a str,
    pub factory_project_id: &'a str,
    pub project_repository_id: Option<&'a str>,
    pub organization_id: Option<&'a str>,
}

/// The session controller (`controller.queryThreadById`, `getSession`, `createSession`).
pub trait SessionController: Sync {
    type Session: ControllerSession;

    fn query_thread_by_id<'a>(
        &'a self,
        thread_id: &'a str,
    ) -> BoxFuture<'a, Option<ThreadRecord>>;
    fn get_session<'a>(&'a self, session_id: &'a str) -> BoxFuture<'a, Option<Self::Session>>;
    fn create_session<'a>(&'a self, session: NewSession<'a>) -> BoxFuture<'a, Self::Session>;
}

/// A live session: its thread, its state object and its thread switch.
pub trait ControllerSession: Send {
    type State: SessionState<Error = Failure>;

    /// `session.thread.getId()`.
    fn thread_id(&self) -> String;
    /// `session.state`; `None` when the session has no state object.
    fn state(&mut self) -> Option<&mut Self::State>;
    /// `session.thread.switch({ threadId, emitEvent: false, requestContext })`.
    fn switch_thread<'a>(
        &'a mut self,
        thread_id: &'a str,
        user: &'a RequestUser,
    ) -> BoxFuture<'a, ()>;
}

/// The request user a run executes under, resolved only when the session must
/// switch thread (the JS lazy `runContext` option).
pub trait RunContext: Sync {
    fn request_user(&self) -> BoxFuture<'_, Option<RequestUser>>;
}

/// The subscription fields the resolver reads. A missing or empty field is a
/// binding error, as the JavaScript falsy checks treat it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SubscriptionBinding<'a> {
    pub id: &'a str,
    pub session_id: Option<&'a str>,
    pub resource_id: Option<&'a str>,
    pub thread_id: Option<&'a str>,
}

/// The ids a resolution is bound to, after the presence checks.
#[derive(Clone, Copy)]
struct Bound<'a> {
    session_id: &'a str,
    resource_id: &'a str,
    thread_id: &'a str,
}

/// Port of `resolveSubscriptionSession`. `Ok(None)` means the bound thread no
/// longer exists. `warn` receives the messages the JS writes with `console.warn`.
pub async fn resolve_subscription_session<C: SessionController>(
    controller: &C,
    subscription: &SubscriptionBinding<'_>,
    label: &str,
    sessions: Option<&dyn SessionLookup>,
    run_context: &dyn RunContext,
    warn: Warn<'_>,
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
    let Some(thread) = controller.query_thread_by_id(thread_id).await? else {
        return Ok(None);
    };
    let owner_resource_id = non_empty(thread.resource_id.as_deref()).unwrap_or(resource_id);

    let mut session = match controller.get_session(session_id).await? {
        Some(mut live) => {
            refresh_org(&mut live, sessions, session_id, label, warn).await?;
            live
        }
        None => {
            create_row_owned(
                controller,
                sessions,
                (subscription.id, label),
                bound,
                owner_resource_id,
                warn,
            )
            .await?
        }
    };
    bind_thread(&mut session, (subscription.id, label), bound, run_context).await?;
    Ok(Some(session))
}

/// The session created as the row owner when the live session is missing.
async fn create_row_owned<C: SessionController>(
    controller: &C,
    sessions: Option<&dyn SessionLookup>,
    (subscription_id, label): (&str, &str),
    bound: Bound<'_>,
    owner_resource_id: &str,
    warn: Warn<'_>,
) -> Result<C::Session, Failure> {
    let row = match sessions {
        Some(lookup) => lookup.get_by_session_id(bound.session_id).await?,
        None => None,
    }
    .ok_or_else(|| {
        Failure(format!(
            "{label} subscription {subscription_id} has no Factory session {} to run as.",
            bound.session_id
        ))
    })?;
    let mut created = controller
        .create_session(NewSession {
            id: bound.session_id,
            owner_id: row.user_id.as_deref(),
            resource_id: owner_resource_id,
            factory_project_id: bound.resource_id,
            project_repository_id: non_empty(row.project_repository_id.as_deref()),
            organization_id: row.org_id.as_deref(),
        })
        .await?;
    seed(&mut created, row.org_id.as_deref(), warn);
    Ok(created)
}

/// Switches the session to the bound thread when it is on another one, then
/// checks that the switch took.
async fn bind_thread<S: ControllerSession>(
    session: &mut S,
    (subscription_id, label): (&str, &str),
    bound: Bound<'_>,
    run_context: &dyn RunContext,
) -> Result<(), Failure> {
    if session.thread_id() != bound.thread_id {
        let user = run_context.request_user().await?.ok_or_else(|| {
            Failure(format!(
                "{label} subscription {subscription_id} has no resolvable tenant identity; not delivered."
            ))
        })?;
        session.switch_thread(bound.thread_id, &user).await?;
    }
    if session.thread_id() != bound.thread_id {
        return Err(Failure(format!(
            "Session {} did not bind thread {}.",
            bound.session_id, bound.thread_id
        )));
    }
    Ok(())
}

/// The organization checks on a live session: an unresolved session looks its
/// row up again; a session with a marker and a resolved org clears the marker.
async fn refresh_org<S: ControllerSession>(
    session: &mut S,
    sessions: Option<&dyn SessionLookup>,
    session_id: &str,
    label: &str,
    warn: Warn<'_>,
) -> Result<(), Failure> {
    let state = session
        .state()
        .map(|state| state.snapshot())
        .unwrap_or_default();
    let org_id = state.get("factoryOrgId").and_then(Value::as_str);
    if !has_resolved_org(org_id) {
        let looked_up = match sessions {
            Some(lookup) => lookup.get_by_session_id(session_id).await,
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
    } else if truthy(state.get("factoryOrgUnresolved")) {
        let org_id = org_id.map(str::to_owned);
        seed(session, org_id.as_deref(), warn);
    }
    Ok(())
}

/// `seedSessionOrg`: best-effort, and a session without a state object is left alone.
fn seed<S: ControllerSession>(session: &mut S, org_id: Option<&str>, warn: Warn<'_>) {
    let Some(state) = session.state() else {
        return;
    };
    if let Some(message) = seed_session_org_best_effort(state, org_id) {
        warn(message);
    }
}
