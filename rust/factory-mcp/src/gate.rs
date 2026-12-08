//! Admission order of the `/mcp` handler: bearer token, verified tenant, organization,
//! then the oldest Factory project of that organization.

use crate::config::{is_js_whitespace, js_trim};

/// A verified caller: the token's subject and, when present, its organization.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Tenant {
    pub user_id: String,
    pub org_id: Option<String>,
}

/// Why a request is refused before any MCP work happens.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refusal {
    /// No usable token (`invalid_token` false) or a token the verifier rejected (true).
    Unauthorized {
        invalid_token: bool,
    },
    OrganizationRequired,
    OrganizationForbidden,
    NotFound,
}

/// `/^Bearer\s+(.+)$/i` on the `Authorization` header, then trimmed. `None` when the header
/// does not match or the token is empty, which the handler treats the same way.
pub fn bearer_token(authorization: Option<&str>) -> Option<&str> {
    let header = authorization?;
    let bytes = header.as_bytes();
    if bytes.len() < 6 || !bytes[..6].eq_ignore_ascii_case(b"bearer") {
        return None;
    }
    let rest = &header[6..];
    let after_ws = rest.trim_start_matches(is_js_whitespace);
    if after_ws.len() == rest.len() || after_ws.contains(['\n', '\r', '\u{2028}', '\u{2029}']) {
        return None;
    }
    let token = js_trim(after_ws);
    (!token.is_empty()).then_some(token)
}

/// The verifier's answer (`None` for a token that is not valid here) must name a user; a
/// token without an organization or for another configured organization is refused.
/// `token_presented` is whether [`bearer_token`] produced a token.
pub fn check_tenant(
    tenant: Option<Tenant>,
    token_presented: bool,
    configured_org: Option<&str>,
) -> Result<Tenant, Refusal> {
    let tenant = tenant.ok_or(Refusal::Unauthorized {
        invalid_token: token_presented,
    })?;
    check_organization(tenant.org_id.as_deref(), configured_org)?;
    Ok(tenant)
}

pub(crate) fn check_organization<'a>(
    org_id: Option<&'a str>,
    configured_org: Option<&str>,
) -> Result<&'a str, Refusal> {
    let org_id = org_id
        .filter(|org_id| !org_id.is_empty())
        .ok_or(Refusal::OrganizationRequired)?;
    if configured_org.is_some_and(|expected| !expected.is_empty() && expected != org_id) {
        return Err(Refusal::OrganizationForbidden);
    }
    Ok(org_id)
}

/// The earliest-created project, keeping the first listed on a tie. `None` is `NotFound`.
pub fn select_project<P, K: Ord>(projects: &[P], created: impl Fn(&P) -> K) -> Option<&P> {
    let mut iter = projects.iter();
    let mut best = iter.next()?;
    let mut best_key = created(best);
    for next in iter {
        let key = created(next);
        if key < best_key {
            best = next;
            best_key = key;
        }
    }
    Some(best)
}
