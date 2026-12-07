//! Endpoint constants, route table, refusal replies, protected-resource metadata and the
//! visible tool list of `dist/mcp/routes.js`.

use serde_json::{Value, json};

use crate::gate::Refusal;

pub const FACTORY_MCP_PATH: &str = "/mcp";
pub const PROTECTED_RESOURCE_PREFIX: &str = "/.well-known/oauth-protected-resource";
/// MCP requires a server version; the Factory versions its endpoint interface instead.
pub const FACTORY_MCP_SERVER_VERSION: &str = "1.0.0";
/// Tools an MCP client never gets: a connector session is started by a person.
pub const EXCLUDED_TOOLS: [&str; 1] = ["factory_message_origin"];
/// Hidden when the Factory has no repository to file a connector session in.
pub const START_SESSION_TOOL: &str = "factory_start_session";

/// `(method, path)` pairs registered by `buildFactoryMcpRoutes`, in registration order.
pub const ROUTES: [(&str, &str); 4] = [
    ("POST", FACTORY_MCP_PATH),
    ("GET", FACTORY_MCP_PATH),
    ("DELETE", FACTORY_MCP_PATH),
    ("GET", "/.well-known/oauth-protected-resource/mcp"),
];

/// The endpoint's public URL: the audience its access tokens must name.
pub fn factory_mcp_resource(public_origin: &str) -> String {
    format!("{public_origin}{FACTORY_MCP_PATH}")
}

/// RFC 9728 protected-resource metadata served at the well-known route.
pub fn protected_resource_metadata(public_origin: &str, authorization_servers: &[String]) -> Value {
    json!({
        "resource": factory_mcp_resource(public_origin),
        "authorization_servers": authorization_servers,
        "bearer_methods_supported": ["header"],
        "resource_name": "Mastra Factory",
    })
}

/// Tool names an MCP client sees, in the original order: the Factory tools minus excluded
/// ones (and `factory_start_session` without a persisted connector session), then `search`
/// and `fetch`.
pub fn visible_tool_names(factory_tool_names: &[&str], persisted_session: bool) -> Vec<String> {
    factory_tool_names
        .iter()
        .copied()
        .filter(|name| !EXCLUDED_TOOLS.contains(name))
        .filter(|name| persisted_session || *name != START_SESSION_TOOL)
        .map(str::to_owned)
        .chain(["search".to_owned(), "fetch".to_owned()])
        .collect()
}

/// An HTTP reply a refusal produces: status, `WWW-Authenticate` (401 only), JSON body.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Reply {
    pub status: u16,
    pub www_authenticate: Option<String>,
    pub body: Value,
}

impl Refusal {
    /// The reply the original handler sends for this refusal.
    pub fn reply(self, public_origin: &str) -> Reply {
        let error = match self {
            Refusal::Unauthorized { invalid_token } => {
                let metadata_url =
                    format!("{public_origin}{PROTECTED_RESOURCE_PREFIX}{FACTORY_MCP_PATH}");
                let (error, challenge) = if invalid_token {
                    (
                        "invalid_token",
                        format!(
                            "Bearer error=\"invalid_token\", resource_metadata=\"{metadata_url}\""
                        ),
                    )
                } else {
                    (
                        "unauthorized",
                        format!("Bearer resource_metadata=\"{metadata_url}\""),
                    )
                };
                return Reply {
                    status: 401,
                    www_authenticate: Some(challenge),
                    body: json!({ "error": error }),
                };
            }
            Refusal::OrganizationRequired => (403, "organization_required"),
            Refusal::OrganizationForbidden => (403, "organization_forbidden"),
            Refusal::NotFound => (404, "not_found"),
        };
        Reply {
            status: error.0,
            www_authenticate: None,
            body: json!({ "error": error.1 }),
        }
    }
}
