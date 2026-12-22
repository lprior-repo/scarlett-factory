use scarlett_runtime::auth::credentials::{
    credential_label, get_auth_provider_id, run_scope_for, stored_scope_for, tenant_org_id,
    web_oauth_provider,
};
use scarlett_runtime::auth::gate::{
    CallbackOutcome, FACTORY_AUTH_USER_KEY, GateDecision, auth_disabled_me,
    build_auth_disabled_routes, callback_decision, callback_redirect_uri, gate_decision,
    handle_auth_me, http_login_location, http_logout_decision, is_factory_telemetry_enabled,
    is_organization_admin, login_decision, logout_decision, provider_auth_routes,
    provider_capabilities,
};
use scarlett_runtime::auth::identity::{
    FactoryAuthUser, SCARLETT_MESSAGE_AUTHOR_KEY, bearer_token_org_claim, factory_auth_tenant_value,
    factory_user_org_id_value, get_bearer_token, get_factory_auth_org_id_value,
    get_factory_auth_user_id_value, message_author, percent_encode, sanitize_return_to,
    state_return_to, to_factory_auth_user,
};
use scarlett_runtime::auth::local_auth::{LOCAL_FACTORY_USER, LocalFactoryAuth};
use scarlett_runtime::auth::platform_auth_host::{
    CUSTOM_DOMAIN_UNSUPPORTED_ERROR, PLATFORM_AUTH_PROVIDER, is_platform_auth_custom_domain,
    is_platform_auth_supported_host,
};
use serde_json::{Value, json};





fn v<'a>(value: &'a Value, key: &str) -> &'a Value {
    value.get(key).unwrap_or(&Value::Null)
}

fn s(value: &Value) -> &str {
    value.as_str().unwrap_or("")
}

fn num(value: &Value) -> u64 {
    value.as_u64().unwrap_or(0)
}

fn flag(value: &Value, key: &str) -> bool {
    value.get(key).and_then(Value::as_bool).unwrap_or(false)
}

fn opt_str(value: &Value, key: &str) -> Option<String> {
    value.get(key).and_then(Value::as_str).map(str::to_owned)
}

fn bool_expected(value: &Value) -> bool {
    value.as_bool().unwrap_or(false)
}

fn user_from(value: &Value) -> FactoryAuthUser {
    FactoryAuthUser {
        id: opt_str(value, "id"),
        workos_id: opt_str(value, "workosId"),
        email: opt_str(value, "email"),
        name: opt_str(value, "name"),
        avatar_url: opt_str(value, "avatarUrl"),
        organization_id: opt_str(value, "organizationId"),
        organization_membership_ids: value
            .get("organizationMembershipIds")
            .and_then(Value::as_array)
            .map(|items| {
                items
                    .iter()
                    .filter_map(|item| item.as_str().map(str::to_owned))
                    .collect()
            }),
    }
}

fn gate_matches(decision: &GateDecision, expected: &Value) -> bool {
    match v(expected, "kind").as_str() {
        Some("next") => matches!(decision, GateDecision::Next),
        Some("redirect") => matches!(
            decision,
            GateDecision::Redirect { location } if location == s(v(expected, "location"))
        ),
        Some("json") => match decision {
            GateDecision::Json { status, body } => {
                *status as u64 == num(v(expected, "status")) && body == v(expected, "body")
            }
            _ => false,
        },
        _ => false,
    }
}

fn url_search(query: &Value) -> String {
    let mut parts: Vec<String> = Vec::new();
    if let Some(map) = query.as_object() {
        for (key, value) in map {
            parts.push(format!(
                "{}={}",
                key,
                percent_encode(value.as_str().unwrap_or_default())
            ));
        }
    }
    if parts.is_empty() {
        String::new()
    } else {
        format!("?{}", parts.join("&"))
    }
}

fn last_header<'a>(headers: &'a [(String, String)], name: &str) -> Option<&'a str> {
    headers
        .iter()
        .rev()
        .find(|(key, _)| key == name)
        .map(|(_, value)| value.as_str())
}

































#[test]
fn retired_scarlett_credential_alias_stays_unaliased() {
    assert_eq!(get_auth_provider_id("scarlett"), "scarlett");
    assert_eq!(
        credential_label("scarlett", "api_key").as_deref(),
        Some("Scarlett API key")
    );
}






