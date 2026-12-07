//! Port of `@mastra/code-sdk` `knowledge-scope.js` and `knowledge-scope-id.js`: the scope tags a
//! Factory session's Knowledge reads and writes with.
use crate::js::trim;

/// The org tag the built-in Knowledge writes under when the host gives no scopes.
pub const LOCAL_KNOWLEDGE_ORG_ID: &str = "local";

/// The session fields `resolveKnowledgeSessionScopes` reads. `None` means the JS value was not a
/// string; `org_unresolved` is true only for a strict boolean `true`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SessionState {
    pub factory_project_id: Option<String>,
    pub factory_org_id: Option<String>,
    pub factory_org_unresolved: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SessionScopes {
    Resolved(Vec<String>),
    Unresolved { reason: String },
}

/// `encodeKnowledgeScopeId`: escapes `%`, `/`, `#` and `:` so an id stays one scope segment.
pub fn encode_scope_id(id: &str) -> String {
    id.replace('%', "%25")
        .replace('/', "%2F")
        .replace('#', "%23")
        .replace(':', "%3A")
}

fn is_identity_tag(tag: &str) -> bool {
    tag.starts_with("resource:") || tag.starts_with("thread:")
}

/// `resolveKnowledgeSessionScopes`: the scope tags a session's runs act with, beside each run's own
/// identity tags. A Factory session (any project, org, or unresolved marker) fails closed without an
/// org, refuses host identity tags, and enforces one project per session.
pub fn resolve_session_scopes(state: &SessionState, host_scopes: &[String]) -> SessionScopes {
    let project_id = state.factory_project_id.as_deref().map(trim).unwrap_or("");
    let org_id = state.factory_org_id.as_deref().map(trim).unwrap_or("");
    if project_id.is_empty() && org_id.is_empty() && !state.factory_org_unresolved {
        return SessionScopes::Resolved(host_scopes.to_vec());
    }
    if org_id.is_empty() {
        return SessionScopes::Unresolved {
            reason: "This Factory session has no resolved organization.".to_owned(),
        };
    }
    if let Some(identity) = host_scopes.iter().find(|tag| is_identity_tag(tag)) {
        return SessionScopes::Unresolved {
            reason: format!("Scope {identity} is a run's identity and can't be a host scope."),
        };
    }
    if let Some(host_org) = host_scopes.iter().find(|tag| tag.starts_with("org:")) {
        if let Some(refused) = host_scopes.iter().find(|tag| tag.starts_with("project:")) {
            return SessionScopes::Unresolved {
                reason: format!("Scope {refused} can't be held with the host's {host_org}."),
            };
        }
        return SessionScopes::Resolved(host_scopes.to_vec());
    }
    let mut required = vec![format!("org:{}", encode_scope_id(org_id))];
    if !project_id.is_empty() {
        required.push(format!("project:{}", encode_scope_id(project_id)));
    }
    for tag in host_scopes {
        if !tag.starts_with("project:") {
            continue;
        }
        if let Some(conflict) = required
            .iter()
            .find(|required_tag| required_tag.starts_with("project:") && *required_tag != tag)
        {
            return SessionScopes::Unresolved {
                reason: format!(
                    "Scope {tag} conflicts with this Factory session's {conflict}."
                ),
            };
        }
    }
    let mut scopes = host_scopes.to_vec();
    for tag in required {
        if !host_scopes.contains(&tag) {
            scopes.push(tag);
        }
    }
    SessionScopes::Resolved(scopes)
}
