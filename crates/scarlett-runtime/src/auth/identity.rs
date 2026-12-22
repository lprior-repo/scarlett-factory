use std::collections::HashSet;

use serde_json::Value;
use uuid::Uuid;

pub const ORGANIZATION_ID_HEADER: &str = "X-Scarlett-Organization-Id";
pub const RETURN_TO_COOKIE: &str = "scarlett_factory_return_to";
pub const SCARLETT_MESSAGE_AUTHOR_KEY: &str = "scarlett__messageAuthor";

pub fn sanitize_return_to(raw: &str) -> String {
    if raw.is_empty() {
        return "/".to_owned();
    }
    if !raw.starts_with('/') {
        return "/".to_owned();
    }
    if raw.starts_with("//") || raw.starts_with("/\\") {
        return "/".to_owned();
    }
    raw.to_owned()
}

pub(crate) fn js_whitespace(character: char) -> bool {
    character.is_whitespace() || character == '\u{feff}'
}

pub(crate) fn is_line_terminator(character: char) -> bool {
    matches!(character, '\n' | '\r' | '\u{2028}' | '\u{2029}')
}

pub fn get_bearer_token(authorization: Option<&str>) -> String {
    let Some(value) = authorization else {
        return String::new();
    };
    if value.len() < 6 || !value[..6].eq_ignore_ascii_case("Bearer") {
        return String::new();
    }
    let characters: Vec<char> = value.chars().collect();
    let mut whitespace_end = 6;
    while whitespace_end < characters.len() && js_whitespace(characters[whitespace_end]) {
        whitespace_end += 1;
    }
    if whitespace_end == 6 {
        return String::new();
    }
    let tail: Vec<char> = characters[whitespace_end..].to_vec();
    if !tail.is_empty() {
        if tail.iter().any(|character| is_line_terminator(*character)) {
            return String::new();
        }
        return tail.into_iter().collect();
    }
    if whitespace_end - 6 < 2 {
        return String::new();
    }
    let last = characters[whitespace_end - 1];
    if is_line_terminator(last) {
        return String::new();
    }
    String::from(last)
}

#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FactoryAuthUser {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub workos_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub email: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub avatar_url: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub organization_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub organization_membership_ids: Option<Vec<String>>,
}

impl FactoryAuthUser {
    pub fn user_id(&self) -> Option<&str> {
        factory_auth_user_id(self)
    }

    pub fn org_id(&self) -> Option<&str> {
        factory_auth_org_id(self)
    }
}

pub fn factory_auth_user_id(user: &FactoryAuthUser) -> Option<&str> {
    user.workos_id.as_deref().or(user.id.as_deref())
}

pub fn factory_auth_org_id(user: &FactoryAuthUser) -> Option<&str> {
    user.organization_id.as_deref()
}

pub fn factory_user_org_id(user: &FactoryAuthUser) -> Option<String> {
    let user_id = factory_auth_user_id(user)?;
    if user_id.is_empty() {
        return None;
    }
    Some(
        factory_auth_org_id(user)
            .map(str::to_owned)
            .unwrap_or_else(|| format!("user:{user_id}")),
    )
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FactoryAuthTenant {
    pub org_id: Option<String>,
    pub user_id: String,
}

pub fn factory_auth_tenant(user: &FactoryAuthUser) -> Option<FactoryAuthTenant> {
    let user_id = factory_auth_user_id(user)?;
    if user_id.is_empty() {
        return None;
    }
    Some(FactoryAuthTenant {
        org_id: user.organization_id.clone(),
        user_id: user_id.to_owned(),
    })
}

pub fn value_str(value: Option<&Value>, field: &str) -> Option<String> {
    value
        .and_then(|value| value.get(field))
        .and_then(Value::as_str)
        .map(str::to_owned)
}

pub fn get_factory_auth_user_id_value(user: Option<&Value>) -> Option<String> {
    value_str(user, "workosId").or_else(|| value_str(user, "id"))
}

pub fn get_factory_auth_org_id_value(user: Option<&Value>) -> Option<String> {
    value_str(user, "organizationId")
}

pub fn factory_user_org_id_value(user: Option<&Value>) -> Option<String> {
    let user_id = get_factory_auth_user_id_value(user)?;
    if user_id.is_empty() {
        return None;
    }
    Some(value_str(user, "organizationId").unwrap_or_else(|| format!("user:{user_id}")))
}

pub fn factory_auth_tenant_value(user: Option<&Value>) -> Option<FactoryAuthTenant> {
    let user_id = get_factory_auth_user_id_value(user)?;
    if user_id.is_empty() {
        return None;
    }
    Some(FactoryAuthTenant {
        org_id: value_str(user, "organizationId"),
        user_id,
    })
}

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MessageAuthor {
    pub id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub avatar_url: Option<String>,
}

pub fn message_author(user: &FactoryAuthUser) -> Option<MessageAuthor> {
    let user_id = factory_auth_user_id(user)?;
    if user_id.is_empty() {
        return None;
    }
    let name = user
        .name
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .or_else(|| {
            user.email
                .as_deref()
                .map(str::trim)
                .filter(|value| !value.is_empty())
        })
        .map(str::to_owned);
    let avatar_url = user
        .avatar_url
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_owned);
    Some(MessageAuthor {
        id: user_id.to_owned(),
        name,
        avatar_url,
    })
}

fn string_field(value: &Value, field: &str) -> Option<String> {
    value.get(field).and_then(Value::as_str).map(str::to_owned)
}

pub fn to_factory_auth_user(result: &Value) -> Option<FactoryAuthUser> {
    if !result.is_object() {
        return None;
    }
    let session_shape = result.get("user").is_some_and(Value::is_object)
        && result.get("session").is_some_and(Value::is_object);
    if session_shape {
        let user = result.get("user")?;
        let session = result.get("session")?;
        let id = user.get("id").and_then(Value::as_str)?;
        return Some(FactoryAuthUser {
            id: Some(id.to_owned()),
            workos_id: string_field(user, "workosId"),
            email: string_field(user, "email"),
            name: string_field(user, "name"),
            avatar_url: string_field(user, "avatarUrl"),
            organization_id: string_field(session, "activeOrganizationId"),
            organization_membership_ids: None,
        });
    }
    let id = result.get("id").and_then(Value::as_str);
    let workos_id = result.get("workosId").and_then(Value::as_str);
    if id.unwrap_or("").is_empty() && workos_id.unwrap_or("").is_empty() {
        return None;
    }
    let mut membership_ids: Vec<String> = Vec::new();
    if let Some(memberships) = result.get("memberships").and_then(Value::as_array) {
        for membership in memberships {
            if !membership.is_object() {
                continue;
            }
            if let Some(org_id) = membership.get("organizationId").and_then(Value::as_str) {
                membership_ids.push(org_id.to_owned());
            }
        }
    }
    if let Some(member_org_ids) = result.get("memberOrgIds").and_then(Value::as_array) {
        for org_id in member_org_ids {
            if let Some(org_id) = org_id.as_str() {
                membership_ids.push(org_id.to_owned());
            }
        }
    }
    let mut seen = HashSet::new();
    let organization_membership_ids: Vec<String> = membership_ids
        .into_iter()
        .filter(|org_id| seen.insert(org_id.clone()))
        .collect();
    Some(FactoryAuthUser {
        id: id.map(str::to_owned),
        workos_id: workos_id.map(str::to_owned),
        email: string_field(result, "email"),
        name: string_field(result, "name"),
        avatar_url: string_field(result, "avatarUrl"),
        organization_id: string_field(result, "organizationId"),
        organization_membership_ids: Some(organization_membership_ids),
    })
}

fn decode_jwt_payload(payload: &str) -> Option<Value> {
    use base64::Engine;
    let decoded = base64::engine::general_purpose::URL_SAFE_NO_PAD
        .decode(payload)
        .ok()?;
    serde_json::from_slice(&decoded).ok()
}

pub fn bearer_audience(token: &str) -> Option<Value> {
    let payload = token.split('.').nth(1)?;
    let claims = decode_jwt_payload(payload)?;
    claims.get("aud").cloned()
}

pub fn bearer_token_org_claim(token: Option<&str>) -> Option<String> {
    let token = token?;
    let payload = token.split('.').nth(1)?;
    let claims = decode_jwt_payload(payload)?;
    let org_id = claims.get("org_id").and_then(Value::as_str)?;
    (!org_id.is_empty()).then(|| org_id.to_owned())
}

pub fn is_cross_site_auth(allowed_origins: Option<&str>) -> bool {
    allowed_origins
        .map(|value| !value.trim().is_empty())
        .unwrap_or(false)
}

pub fn requested_organization(token: &str, organization_header: Option<&str>) -> Option<String> {
    let header = if token.is_empty() {
        None
    } else {
        organization_header
            .map(str::trim)
            .filter(|value| !value.is_empty())
    };
    header
        .map(str::to_owned)
        .or_else(|| bearer_token_org_claim(Some(token)))
}

pub fn select_requested_organization(user: &mut FactoryAuthUser, requested: &str) -> bool {
    if user.organization_id.as_deref() == Some(requested) {
        return true;
    }
    let Some(memberships) = user.organization_membership_ids.as_ref() else {
        return false;
    };
    if !memberships.iter().any(|org_id| org_id == requested) {
        return false;
    }
    user.organization_id = Some(requested.to_owned());
    true
}

pub fn ensure_user_org(
    user: &mut FactoryAuthUser,
    organizations_provider: bool,
    ensure_result: Option<String>,
) {
    if user
        .organization_id
        .as_deref()
        .is_some_and(|value| !value.is_empty())
    {
        return;
    }
    if !organizations_provider {
        return;
    }
    let Some(user_id) = factory_auth_user_id(user) else {
        return;
    };
    if user_id.is_empty() {
        return;
    }
    if let Some(org_id) = ensure_result.filter(|value| !value.is_empty()) {
        user.organization_id = Some(org_id);
    }
}

pub fn apply_requested_organization(
    user: &mut FactoryAuthUser,
    token: &str,
    organization_header: Option<&str>,
    organizations_provider: bool,
    ensure_result: Option<String>,
) -> bool {
    let requested = requested_organization(token, organization_header);
    if let Some(requested) = requested {
        return select_requested_organization(user, &requested);
    }
    ensure_user_org(user, organizations_provider, ensure_result);
    true
}

pub fn authenticate_request(
    outcome: Result<Option<Value>, ()>,
    token: &str,
    mcp_resource: Option<&Value>,
    refuse_audience_bound: bool,
) -> Option<FactoryAuthUser> {
    let audience = bearer_audience(token);
    if let Some(mcp_resource) = mcp_resource {
        let matches = audience.as_ref().is_some_and(|audience| {
            audience == mcp_resource
                || audience
                    .as_array()
                    .is_some_and(|audiences| audiences.contains(mcp_resource))
        });
        if matches {
            return None;
        }
    }
    let result = outcome.ok()?;
    if audience.is_some() && result.is_some() && refuse_audience_bound {
        return None;
    }
    to_factory_auth_user(&result?)
}

pub fn get_factory_auth_user_from_context(context: Option<&Value>) -> Option<FactoryAuthUser> {
    let user = context?.get("user");
    to_factory_auth_user(user?)
}

pub fn percent_encode(value: &str) -> String {
    const UNRESERVED: &[u8] = b"-_.!~*'()";
    let mut out = String::with_capacity(value.len());
    for byte in value.as_bytes() {
        let ch = *byte as char;
        if ch.is_ascii_alphanumeric() || UNRESERVED.contains(byte) {
            out.push(ch);
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

pub fn percent_decode(value: &str) -> Option<String> {
    let bytes = value.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'%' {
            if index + 2 >= bytes.len() {
                return None;
            }
            let high = (bytes[index + 1] as char).to_digit(16)?;
            let low = (bytes[index + 2] as char).to_digit(16)?;
            out.push((high * 16 + low) as u8);
            index += 3;
        } else {
            out.push(bytes[index]);
            index += 1;
        }
    }
    String::from_utf8(out).ok()
}

pub fn encode_state(return_to: &str) -> String {
    format!("{}|{}", Uuid::new_v4(), percent_encode(return_to))
}

pub fn state_return_to(state: &str) -> String {
    if state.is_empty() {
        return "/".to_owned();
    }
    let Some(pipe_index) = state.find('|') else {
        return "/".to_owned();
    };
    match percent_decode(&state[pipe_index + 1..]) {
        Some(decoded) => sanitize_return_to(&decoded),
        None => "/".to_owned(),
    }
}

pub fn return_to_cookie_header(return_to: &str, cross_site: bool) -> String {
    let site = if cross_site {
        "; SameSite=None; Secure"
    } else {
        "; SameSite=Lax"
    };
    format!(
        "{RETURN_TO_COOKIE}={}; Path=/; Max-Age=600; HttpOnly{site}",
        percent_encode(return_to)
    )
}

pub fn clear_return_to_cookie_header(cross_site: bool) -> String {
    let site = if cross_site {
        "; SameSite=None; Secure"
    } else {
        "; SameSite=Lax"
    };
    format!("{RETURN_TO_COOKIE}=; Path=/; Max-Age=0; HttpOnly{site}")
}

pub fn read_return_to_cookie(cookie_header: Option<&str>) -> Option<String> {
    let header = cookie_header?;
    for part in header.split(';') {
        let mut pieces = part.trim().splitn(2, '=');
        let name = pieces.next()?;
        let rest = pieces.next().unwrap_or("");
        if name == RETURN_TO_COOKIE {
            return percent_decode(rest);
        }
    }
    None
}
