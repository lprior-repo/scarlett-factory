use crate::mcp::config::{is_js_whitespace, js_trim};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Tenant {
    pub user_id: String,
    pub org_id: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refusal {
    Unauthorized { invalid_token: bool },
    OrganizationRequired,
    OrganizationForbidden,
    NotFound,
}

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

pub fn check_tenant(
    tenant: Option<Tenant>,
    token_presented: bool,
    configured_org: Option<&str>,
) -> Result<Tenant, Refusal> {
    let tenant = match tenant {
        Some(tenant) => tenant,
        None => {
            tracing::warn!(
                event = "mcp_request_rejected",
                reason = "unauthorized",
                token_presented
            );
            return Err(Refusal::Unauthorized {
                invalid_token: token_presented,
            });
        }
    };
    check_organization(tenant.org_id.as_deref(), configured_org)?;
    Ok(tenant)
}

pub fn check_scope(granted: Option<&str>, required: &str) -> Result<(), Refusal> {
    let allowed =
        granted.is_some_and(|scope| scope.split_ascii_whitespace().any(|item| item == required));
    if allowed {
        Ok(())
    } else {
        tracing::warn!(
            event = "mcp_request_rejected",
            reason = "insufficient_scope",
            required_scope = required
        );
        Err(Refusal::Unauthorized {
            invalid_token: false,
        })
    }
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
