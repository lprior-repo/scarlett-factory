use crate::mcp::{
    ConnectorSessionPorts, McpCallerProfile, Refusal, Tenant, bearer_token,
    ensure_connector_session, gate::check_organization, select_project,
};

pub const FACTORY_MCP_DESCRIPTION: &str =
    "Manage work items, sessions and decisions in a Scarlett Factory.";
pub const FACTORY_MCP_OLDER_MODE: &str = "stateless";
pub const FACTORY_ACTIVITY_EVENT: &str = "factory.activity";
pub const FACTORY_MCP_INSTRUCTIONS: &str = concat!(
    "A Scarlett Factory tracks software work as work items on a board; agent sessions plan and build them. ",
    "Start with `factory_list_attention` for what needs a person, or `search` and `fetch` to find a work item. ",
    "Work item tools file, update, move and follow items; session tools start, message and follow the agent sessions working on them. ",
    "Every call runs as the signed-in user. When the Factory has a repository, session tools act from a private connector session of theirs."
);

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VerifiedTenant {
    pub tenant: Tenant,
    pub profile: Option<McpCallerProfile>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RequestProject {
    pub id: String,
    pub name: Option<String>,
    pub created_at_ms: i64,
}

pub struct RequestPlanInput<'a, SourceControl> {
    pub authorization: Option<&'a str>,
    pub configured_org: Option<&'a str>,
    pub source_controls: &'a [SourceControl],
}

pub trait RequestPlanPorts: ConnectorSessionPorts {
    type VerificationError: Send;
    type ProjectError: Send;

    fn verify_access_token<'a>(
        &'a mut self,
        token: &'a str,
    ) -> impl Future<Output = Result<Option<VerifiedTenant>, Self::VerificationError>> + Send + 'a;

    fn list_projects<'a>(
        &'a mut self,
        org_id: &'a str,
    ) -> impl Future<Output = Result<Vec<RequestProject>, Self::ProjectError>> + Send + 'a;
}

#[derive(Debug, PartialEq, Eq)]
pub enum RequestPlanError<VerificationError, ProjectError, SessionError> {
    Refused(Refusal),
    Verification(VerificationError),
    ProjectStore(ProjectError),
    ConnectorSession(SessionError),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AuditActorProfile {
    pub name: Option<String>,
    pub avatar_url: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RequestScopeKind {
    User,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RequestScope {
    pub org_id: String,
    pub factory_project_id: String,
    pub user_id: String,
    pub session_id: String,
    pub resource_id: String,
    pub thread_id: String,
    pub kind: RequestScopeKind,
    pub interactive: bool,
    pub actor_profile: Option<AuditActorProfile>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct McpServerPlan {
    pub id: String,
    pub name: String,
    pub version: &'static str,
    pub description: &'static str,
    pub instructions: &'static str,
    pub older_data: &'static str,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ActivityPlan {
    pub event_name: &'static str,
    pub org_id: String,
    pub factory_project_id: String,
    pub viewer: ActivityViewer,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ActivityViewer {
    pub org_id: String,
    pub user_id: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RequestPlan {
    pub scope: RequestScope,
    pub persisted_session: bool,
    pub server: McpServerPlan,
    pub activity: ActivityPlan,
}

pub fn audit_actor_profile(input: Option<&McpCallerProfile>) -> Option<AuditActorProfile> {
    let name = input
        .and_then(|profile| profile.name.as_deref())
        .map(crate::mcp::js_trim)
        .filter(|name| !name.is_empty())
        .or_else(|| {
            input
                .and_then(|profile| profile.email.as_deref())
                .map(crate::mcp::js_trim)
                .filter(|email| !email.is_empty())
        })
        .map(str::to_owned);
    let avatar_url = input
        .and_then(|profile| profile.avatar_url.as_deref())
        .map(crate::mcp::js_trim)
        .filter(|avatar_url| !avatar_url.is_empty())
        .map(str::to_owned);
    if name.is_none() && avatar_url.is_none() {
        None
    } else {
        Some(AuditActorProfile { name, avatar_url })
    }
}

pub async fn plan_mcp_request<P: RequestPlanPorts>(
    ports: &mut P,
    input: RequestPlanInput<'_, P::SourceControl>,
) -> Result<RequestPlan, RequestPlanError<P::VerificationError, P::ProjectError, P::Error>> {
    let token = bearer_token(input.authorization).ok_or(RequestPlanError::Refused(
        Refusal::Unauthorized {
            invalid_token: false,
        },
    ))?;
    let caller = ports
        .verify_access_token(token)
        .await
        .map_err(RequestPlanError::Verification)?
        .ok_or(RequestPlanError::Refused(Refusal::Unauthorized {
            invalid_token: true,
        }))?;
    let tenant = caller.tenant;
    let org_id = check_organization(tenant.org_id.as_deref(), input.configured_org)
        .map_err(RequestPlanError::Refused)?;
    let projects = ports
        .list_projects(org_id)
        .await
        .map_err(RequestPlanError::ProjectStore)?;
    let project = select_project(&projects, |project| project.created_at_ms)
        .ok_or(RequestPlanError::Refused(Refusal::NotFound))?;
    let connector_session = ensure_connector_session(
        ports,
        org_id,
        &tenant.user_id,
        &project.id,
        input.source_controls,
    )
    .await
    .map_err(RequestPlanError::ConnectorSession)?;
    let actor_profile = audit_actor_profile(caller.profile.as_ref());
    let session_id = connector_session.session_id;
    let user_id = tenant.user_id;
    let factory_project_id = project.id.clone();
    let scope = RequestScope {
        org_id: org_id.to_owned(),
        factory_project_id: factory_project_id.clone(),
        user_id: user_id.clone(),
        session_id: session_id.clone(),
        resource_id: user_id.clone(),
        thread_id: session_id,
        kind: RequestScopeKind::User,
        interactive: true,
        actor_profile,
    };
    let display_name = project.name.as_deref().unwrap_or("Scarlett");
    let server = McpServerPlan {
        id: format!("factory-{factory_project_id}"),
        name: format!("{display_name} Factory"),
        version: crate::mcp::FACTORY_MCP_SERVER_VERSION,
        description: FACTORY_MCP_DESCRIPTION,
        instructions: FACTORY_MCP_INSTRUCTIONS,
        older_data: FACTORY_MCP_OLDER_MODE,
    };
    let activity = ActivityPlan {
        event_name: FACTORY_ACTIVITY_EVENT,
        org_id: org_id.to_owned(),
        factory_project_id,
        viewer: ActivityViewer {
            org_id: org_id.to_owned(),
            user_id,
        },
    };
    Ok(RequestPlan {
        scope,
        persisted_session: connector_session.persisted,
        server,
        activity,
    })
}
