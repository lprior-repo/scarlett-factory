//! Pure decision logic of the Factory MCP endpoint (`@mastra/factory` `dist/mcp/*`).
//!
//! Ported: authorization-server resolution, the stable connector session id, the bearer
//! token and tenant/organization/project admission order of the `/mcp` handler, the refusal
//! replies, the protected-resource metadata, the route table, and the visible tool list.
//!
//! Not in this crate (see `rust/MAP.md`): JWT signature verification and JWKS fetching
//! (`token.js`), the Streamable HTTP MCP server
//! (`@mastra/mcp`), the work-item/session adapters, `events.js`, and live source-session
//! creation and transport wiring.

mod caller;
mod config;
mod connector_session;
mod gate;
mod request_plan;
mod search_fetch;
mod session;
mod surface;
mod token;
mod tool_metadata;

pub use caller::{
    HttpStatus, McpCallerProfile, OrganizationMembership, OrganizationMembershipRequest,
    OrganizationMembershipStatus, WorkosMcpCaller, WorkosMcpCallerError, WorkosMcpCallerPorts,
    WorkosMcpCallerRequest, WorkosUser, resolve_workos_mcp_caller,
};
pub use config::{PLATFORM_MCP_AUTHORIZATION_SERVER, js_trim, resolve_authorization_servers};
pub use connector_session::{
    ConnectorSessionPorts, ConnectorSessionResult, SessionVisibility, SourceSessionFailure,
    SourceSessionRequest, ensure_connector_session,
};
pub use gate::{Refusal, Tenant, bearer_token, check_tenant, select_project};
pub use request_plan::{
    ActivityPlan, ActivityViewer, AuditActorProfile, FACTORY_ACTIVITY_EVENT,
    FACTORY_MCP_DESCRIPTION, FACTORY_MCP_INSTRUCTIONS, FACTORY_MCP_LEGACY_MODE, McpServerPlan,
    RequestPlan, RequestPlanError, RequestPlanInput, RequestPlanPorts, RequestProject,
    RequestScope, RequestScopeKind, VerifiedTenant, audit_actor_profile, plan_mcp_request,
};
pub use search_fetch::{FetchError, InspectExecutor, McpProjectScope, fetch, search};
pub use session::connector_session_id;
pub use surface::{
    EXCLUDED_TOOLS, FACTORY_MCP_PATH, FACTORY_MCP_SERVER_VERSION, PROTECTED_RESOURCE_PREFIX,
    ROUTES, Reply, START_SESSION_TOOL, factory_mcp_resource, protected_resource_metadata,
    visible_tool_names,
};
pub use token::{
    JwtVerificationFailure, JwtVerificationRequest, McpCallerResolverPort, McpJwtVerifier,
    McpTokenIssuerDecoder, McpTokenVerificationError, McpTokenVerifier, RequiredClaim,
    VerifiedJwtClaims,
};
pub use tool_metadata::{
    FACTORY_TOOL_ANNOTATIONS, McpToolMetadata, ToolAnnotations, tool_annotations,
    visible_tool_metadata,
};
