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

const FIXTURE: &str = include_str!("fixtures/scarlett_auth_replay.json");

fn fixture() -> Value {
    serde_json::from_str(FIXTURE).unwrap_or(Value::Null)
}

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
fn replay_sanitize_return_to() {
    let fixture = fixture();
    for case in v(&fixture, "sanitize_return_to")
        .as_array()
        .map_or(&[][..], Vec::as_slice)
    {
        assert_eq!(
            sanitize_return_to(s(v(case, "input"))),
            s(v(case, "expected")),
            "sanitize_return_to({:?})",
            v(case, "input")
        );
    }
}

#[test]
fn replay_get_bearer_token() {
    let fixture = fixture();
    for case in v(&fixture, "get_bearer_token")
        .as_array()
        .map_or(&[][..], Vec::as_slice)
    {
        let input = case.get("input").and_then(Value::as_str);
        assert_eq!(
            get_bearer_token(input),
            s(v(case, "expected")),
            "get_bearer_token({input:?})"
        );
    }
}

#[test]
fn replay_bearer_token_org_claim() {
    let fixture = fixture();
    for case in v(&fixture, "bearer_token_org_claim")
        .as_array()
        .map_or(&[][..], Vec::as_slice)
    {
        let token = case.get("token").and_then(Value::as_str);
        assert_eq!(
            bearer_token_org_claim(token),
            v(case, "expected").as_str().map(str::to_owned),
            "bearer_token_org_claim({token:?})"
        );
    }
}

#[test]
fn replay_factory_identity_values() {
    let fixture = fixture();
    for case in v(&fixture, "factory_auth_user_id")
        .as_array()
        .map_or(&[][..], Vec::as_slice)
    {
        let user = v(case, "user");
        let expected = v(case, "expected").as_str().map(str::to_owned);
        assert_eq!(
            get_factory_auth_user_id_value(Some(user)),
            expected,
            "factory_auth_user_id({user})"
        );
    }
    for case in v(&fixture, "factory_auth_org_id")
        .as_array()
        .map_or(&[][..], Vec::as_slice)
    {
        let user = v(case, "user");
        assert_eq!(
            get_factory_auth_org_id_value(Some(user)),
            v(case, "expected").as_str().map(str::to_owned),
            "factory_auth_org_id({user})"
        );
    }
    for case in v(&fixture, "factory_user_org_id")
        .as_array()
        .map_or(&[][..], Vec::as_slice)
    {
        let user = v(case, "user");
        assert_eq!(
            factory_user_org_id_value(Some(user)),
            v(case, "expected").as_str().map(str::to_owned),
            "factory_user_org_id({user})"
        );
    }
    for case in v(&fixture, "factory_auth_tenant")
        .as_array()
        .map_or(&[][..], Vec::as_slice)
    {
        let user = v(case, "user");
        let tenant = factory_auth_tenant_value(Some(user));
        let expected = v(case, "expected");
        let actual = tenant.as_ref().map(|tenant| {
            json!({
                "orgId": tenant.org_id,
                "userId": tenant.user_id,
            })
        });
        assert_eq!(
            actual.as_ref(),
            if expected.is_null() {
                None
            } else {
                Some(expected)
            },
            "factory_auth_tenant({user})"
        );
    }
}

#[test]
fn replay_to_factory_auth_user() {
    let fixture = fixture();
    for case in v(&fixture, "to_factory_auth_user")
        .as_array()
        .map_or(&[][..], Vec::as_slice)
    {
        let stashed = v(case, "stashed");
        let user = if stashed.is_null() {
            None
        } else {
            to_factory_auth_user(stashed)
        };
        let decision = gate_decision(
            "/factory/projects",
            "GET",
            Some("application/json"),
            "",
            user.as_ref(),
            true,
        );
        assert!(
            gate_matches(&decision, v(case, "expected")),
            "to_factory_auth_user({:?}) expected {:?}",
            case.get("label"),
            v(case, "expected")
        );
    }
    let case = &fixture["session_shape_no_session"];
    let decision = gate_decision(
        "/factory/projects",
        "GET",
        Some("application/json"),
        "",
        None,
        true,
    );
    assert!(gate_matches(&decision, v(case, "expected")));
}

#[test]
fn replay_get_factory_auth_user() {
    let fixture = fixture();
    let cases = v(&fixture, "get_factory_auth_user")
        .as_array()
        .map_or(&[][..], Vec::as_slice);
    let contexts = [
        json!({ FACTORY_AUTH_USER_KEY: { "id": "stashed1" } }),
        json!({ "other": 1 }),
    ];
    for (case, context) in cases.iter().zip(contexts) {
        let stashed = scarlett_runtime::auth::gate::get_factory_auth_user(Some(&context));
        let expected = v(case, "expected");
        assert_eq!(
            stashed.as_ref(),
            if expected.is_null() {
                None
            } else {
                Some(expected)
            }
        );
    }
}

#[test]
fn replay_get_factory_auth_user_from_context() {
    let fixture = fixture();
    let contexts = [
        json!({ "user": { "id": "ctx1", "workosId": "cw1", "organizationMembershipIds": [] } }),
        json!({ "user": Value::Null }),
        json!(1),
    ];
    let cases = v(&fixture, "get_factory_auth_user_from_context")
        .as_array()
        .map_or(&[][..], Vec::as_slice);
    for (case, context) in cases.iter().zip(contexts) {
        let user =
            scarlett_runtime::auth::identity::get_factory_auth_user_from_context(Some(&context));
        let serialized = user
            .as_ref()
            .and_then(|user| serde_json::to_value(user).ok());
        let expected = v(case, "expected");
        assert_eq!(
            serialized.as_ref(),
            if expected.is_null() {
                None
            } else {
                Some(expected)
            }
        );
    }
}

#[test]
fn replay_gate_decision() {
    let fixture = fixture();
    for case in v(&fixture, "gate_decision")
        .as_array()
        .map_or(&[][..], Vec::as_slice)
    {
        let path = s(v(case, "path"));
        let method = s(v(case, "method"));
        let accept = opt_str(v(case, "headers"), "accept");
        let decision = gate_decision(
            path,
            method,
            accept.as_deref(),
            &url_search(v(case, "query")),
            None,
            true,
        );
        assert!(
            gate_matches(&decision, v(case, "expected")),
            "gate_decision({method} {path}) expected {:?}",
            v(case, "expected")
        );
    }
}

#[test]
fn replay_gate_authenticated() {
    let fixture = fixture();
    for case in v(&fixture, "gate_authenticated")
        .as_array()
        .map_or(&[][..], Vec::as_slice)
    {
        let stashed = v(case, "stashed");
        let empty = json!({});
        let mut user = user_from(if stashed.is_null() { &empty } else { stashed });
        let token = get_bearer_token(opt_str(v(case, "headers"), "authorization").as_deref());
        let header = opt_str(v(case, "headers"), "x-scarlett-organization-id");
        let allowed = scarlett_runtime::auth::identity::apply_requested_organization(
            &mut user,
            &token,
            header.as_deref(),
            true,
            None,
        );
        let decision = gate_decision(
            s(v(case, "path")),
            s(v(case, "method")),
            opt_str(v(case, "headers"), "accept").as_deref(),
            "",
            Some(&user),
            allowed,
        );
        assert!(
            gate_matches(&decision, v(case, "expected")),
            "gate_authenticated({:?}) expected {:?}",
            v(case, "headers"),
            v(case, "expected")
        );
        if v(case, "expected").get("kind").and_then(Value::as_str) == Some("next") {
            let request_context = v(case, "requestContext");
            assert_eq!(
                serde_json::to_value(&user).ok().as_ref(),
                request_context.get("user")
            );
            assert_eq!(
                message_author(&user)
                    .and_then(|author| serde_json::to_value(author).ok())
                    .as_ref(),
                request_context.get(SCARLETT_MESSAGE_AUTHOR_KEY)
            );
            assert!(flag(request_context, "factoryInteractive"));
        } else {
            assert!(
                v(case, "requestContext")
                    .as_object()
                    .is_none_or(serde_json::Map::is_empty)
            );
        }
    }
}

#[test]
fn replay_handle_auth_me() {
    let fixture = fixture();
    let custom_domain = &fixture["auth_me_custom_domain"];
    let response = handle_auth_me(PLATFORM_AUTH_PROVIDER, None, false, true, false);
    assert_eq!(response.status as u64, num(v(custom_domain, "status")));
    assert_eq!(&response.body, v(custom_domain, "body"));

    let sign_up_disabled = &fixture["auth_me_sign_up_disabled"];
    let response = handle_auth_me("sso-mock", None, true, false, false);
    assert_eq!(response.status as u64, num(v(sign_up_disabled, "status")));
    assert_eq!(&response.body, v(sign_up_disabled, "body"));

    let local_request = &fixture["handle_auth_me_local_request"];
    let user = FactoryAuthUser {
        id: Some(LOCAL_FACTORY_USER.id.to_owned()),
        name: Some(LOCAL_FACTORY_USER.name.to_owned()),
        organization_id: Some(LOCAL_FACTORY_USER.organization_id.to_owned()),
        ..FactoryAuthUser::default()
    };
    let response = handle_auth_me(LocalFactoryAuth::NAME, Some(&user), false, false, false);
    assert_eq!(response.status as u64, num(v(local_request, "status")));
    assert_eq!(&response.body, v(local_request, "body"));

    let remote_request = &fixture["handle_auth_me_remote_request"];
    let response = handle_auth_me(LocalFactoryAuth::NAME, None, false, false, false);
    assert_eq!(response.status as u64, num(v(remote_request, "status")));
    assert_eq!(&response.body, v(remote_request, "body"));

    let invalid_public_url = &fixture["auth_me_invalid_public_url"];
    assert_eq!(
        invalid_public_url.get("message").and_then(Value::as_str),
        Some("Invalid URL")
    );
    assert_eq!(callback_redirect_uri(Some("not a url")), None);
    assert!(is_platform_auth_custom_domain(PLATFORM_AUTH_PROVIDER, Some("not a url")).is_err());
}

#[test]
fn replay_auth_disabled_and_route_tables() {
    let fixture = fixture();
    let disabled = &fixture["auth_disabled_me"];
    let routes = build_auth_disabled_routes();
    let expected_routes = v(disabled, "table")
        .as_array()
        .map_or(&[][..], Vec::as_slice);
    assert_eq!(routes.len(), expected_routes.len());
    for (route, expected) in routes.iter().zip(expected_routes) {
        assert_eq!(route.path, s(v(expected, "path")));
        assert_eq!(route.method, s(v(expected, "method")));
        assert_eq!(route.requires_auth, flag(expected, "requiresAuth"));
    }
    let response = auth_disabled_me();
    assert_eq!(
        response.status as u64,
        num(v(v(disabled, "response"), "status"))
    );
    assert_eq!(&response.body, v(v(disabled, "response"), "body"));

    let sso = &fixture["auth_route_table_sso"];
    let mut routes = provider_auth_routes(false, true);
    routes.push(scarlett_runtime::auth::gate::auth_me_route());
    let expected = sso.as_array().map_or(&[][..], Vec::as_slice);
    assert_eq!(routes.len(), expected.len());
    for (route, expected) in routes.iter().zip(expected) {
        assert_eq!(route.path, s(v(expected, "path")));
        assert_eq!(route.method, s(v(expected, "method")));
        assert_eq!(route.requires_auth, flag(expected, "requiresAuth"));
    }

    let http_only = &fixture["auth_route_table_http_only"];
    let mut routes = provider_auth_routes(true, false);
    routes.push(scarlett_runtime::auth::gate::auth_me_route());
    let expected = http_only.as_array().map_or(&[][..], Vec::as_slice);
    assert_eq!(routes.len(), expected.len());
    for (route, expected) in routes.iter().zip(expected) {
        assert_eq!(route.path, s(v(expected, "path")));
        assert_eq!(route.method, s(v(expected, "method")));
        assert_eq!(route.requires_auth, flag(expected, "requiresAuth"));
    }

    let local = &fixture["auth_route_table_local"];
    let mut routes = provider_auth_routes(false, false);
    routes.push(scarlett_runtime::auth::gate::auth_me_route());
    let expected = local.as_array().map_or(&[][..], Vec::as_slice);
    assert_eq!(routes.len(), expected.len());
    for (route, expected) in routes.iter().zip(expected) {
        assert_eq!(route.path, s(v(expected, "path")));
        assert_eq!(route.method, s(v(expected, "method")));
        assert_eq!(route.requires_auth, flag(expected, "requiresAuth"));
    }
}

#[test]
fn replay_login() {
    let fixture = fixture();
    let login_url = "https://idp.example/login";
    for case in v(&fixture, "login_handler")
        .as_array()
        .map_or(&[][..], Vec::as_slice)
    {
        let cross_site = flag(case, "crossSite");
        let calls = v(case, "login_calls")
            .as_array()
            .map_or(&[][..], Vec::as_slice);
        assert_eq!(calls.len(), 1);
        let call = &calls[0];
        let state_uuid = s(v(call, "state")).split('|').next().unwrap_or("");
        let decision = login_decision(
            Some("/target?a=1"),
            false,
            None,
            cross_site,
            login_url,
            &[],
            state_uuid,
        );
        assert_eq!(decision.state, s(v(call, "state")));
        assert_eq!(decision.redirect_uri, s(v(call, "redirectUri")));
        let location = format!("{login_url}?state={}", percent_encode(&decision.state));
        assert_eq!(location, s(v(v(case, "response"), "location")));
        let headers = v(case, "headers");
        if let Some(cookie) = headers.get("Set-Cookie").and_then(Value::as_str) {
            assert_eq!(last_header(&decision.headers, "Set-Cookie"), Some(cookie));
        }
    }

    let default_return = &fixture["login_handler_default_return"];
    let state_uuid = "38338ecf-32aa-429f-af57-16e238e401ed";
    let decision = login_decision(
        None,
        false,
        None,
        false,
        login_url,
        &[format!(
            "login-cookies={}",
            percent_encode(&format!("{state_uuid}|%2F"))
        )],
        state_uuid,
    );
    assert_eq!(decision.state, format!("{state_uuid}|%2F"));
    let location = format!("{login_url}?state={}", percent_encode(&decision.state));
    assert_eq!(location, s(v(v(default_return, "response"), "location")));
    let headers = v(default_return, "headers");
    if let Some(cookie) = headers.get("Set-Cookie").and_then(Value::as_str) {
        assert_eq!(last_header(&decision.headers, "Set-Cookie"), Some(cookie));
    }

    let custom_domain = &fixture["login_custom_domain"];
    let decision = login_decision(Some("/target"), true, None, false, login_url, &[], "");
    assert_eq!(
        decision.location,
        s(v(v(custom_domain, "response"), "location"))
    );
    assert!(decision.headers.is_empty());
    assert!(decision.state.is_empty());

    let http_login = &fixture["http_login"];
    assert_eq!(
        http_login_location(Some("/target")),
        s(v(http_login, "location"))
    );
}

#[test]
fn replay_callback() {
    let fixture = fixture();
    for case in v(&fixture, "callback_state_roundtrip")
        .as_array()
        .map_or(&[][..], Vec::as_slice)
    {
        let decision = callback_decision(
            Some("code"),
            v(case, "state").as_str(),
            None,
            None,
            None,
            CallbackOutcome::Empty,
            &[],
            false,
        );
        let expected = v(case, "expected");
        assert_eq!(decision.location, s(v(expected, "location")));
        assert_eq!(decision.location, state_return_to(s(v(case, "state"))));
    }

    let bad_state = &fixture["callback_bad_state"];
    let decision = callback_decision(
        Some("code"),
        None,
        None,
        None,
        None,
        CallbackOutcome::Empty,
        &[],
        false,
    );
    assert_eq!(decision.location, s(v(bad_state, "location")));

    let no_code = &fixture["callback_no_code"];
    let decision = callback_decision(
        None,
        Some("11111111-2222-3333-4444-555555555555|%2Fok"),
        None,
        None,
        None,
        CallbackOutcome::Empty,
        &[],
        false,
    );
    assert_eq!(decision.location, s(v(no_code, "location")));

    let provider_throws = &fixture["callback_provider_throws"];
    let decision = callback_decision(
        Some("code"),
        Some("11111111-2222-3333-4444-555555555555|%2Fok"),
        None,
        None,
        None,
        CallbackOutcome::ProviderThrew,
        &[],
        false,
    );
    assert_eq!(decision.location, s(v(provider_throws, "location")));

    let idp_error = &fixture["callback_idp_error"];
    let decision = callback_decision(
        None,
        Some("11111111-2222-3333-4444-555555555555|%2Fok"),
        None,
        Some("access_denied"),
        Some("user said no"),
        CallbackOutcome::Empty,
        &[],
        false,
    );
    assert_eq!(decision.location, s(v(idp_error, "location")));

    let cookie_wins = &fixture["callback_cookie_wins"];
    let cookie_header = "scarlett_factory_return_to=%2Ffromcookie";
    let decision = callback_decision(
        Some("code"),
        Some("11111111-2222-3333-4444-555555555555|%2Fok"),
        Some(cookie_header),
        None,
        None,
        CallbackOutcome::Empty,
        &[],
        false,
    );
    let response = v(cookie_wins, "response");
    assert_eq!(decision.location, s(v(response, "location")));
    let headers = v(cookie_wins, "headers");
    if let Some(cookie) = headers.get("Set-Cookie").and_then(Value::as_str) {
        assert_eq!(last_header(&decision.headers, "Set-Cookie"), Some(cookie));
    }

    let appended = &fixture["callback_cookie_wins_appended"];
    let decision = callback_decision(
        Some("code"),
        Some("11111111-2222-3333-4444-555555555555|%2Fok"),
        Some(cookie_header),
        None,
        None,
        CallbackOutcome::Empty,
        &[],
        false,
    );
    let expected = appended.as_array().map_or(&[][..], Vec::as_slice);
    assert_eq!(decision.headers.len(), expected.len());
    for (header, expected) in decision.headers.iter().zip(expected) {
        assert_eq!(header.0, s(&expected[0]));
        assert_eq!(header.1, s(&expected[1]));
    }

    let result_cookies = &fixture["callback_result_cookies"];
    let decision = callback_decision(
        Some("code"),
        Some("11111111-2222-3333-4444-555555555555|%2Fok"),
        None,
        None,
        None,
        CallbackOutcome::Cookies(vec!["c2=2".to_owned()]),
        &[],
        false,
    );
    let response = v(result_cookies, "response");
    assert_eq!(decision.location, s(v(response, "location")));
    let headers = v(result_cookies, "headers");
    if let Some(cookie) = headers.get("Set-Cookie").and_then(Value::as_str) {
        assert_eq!(last_header(&decision.headers, "Set-Cookie"), Some(cookie));
    }

    let legacy_clear = &fixture["callback_legacy_clear"];
    let decision = callback_decision(
        Some("code"),
        Some("11111111-2222-3333-4444-555555555555|%2Fok"),
        None,
        None,
        None,
        CallbackOutcome::Empty,
        &["legacy=; Max-Age=0".to_owned()],
        false,
    );
    let response = v(legacy_clear, "response");
    assert_eq!(decision.location, s(v(response, "location")));
    let headers = v(legacy_clear, "headers");
    if let Some(cookie) = headers.get("Set-Cookie").and_then(Value::as_str) {
        assert_eq!(last_header(&decision.headers, "Set-Cookie"), Some(cookie));
    }

    let session_branch = &fixture["callback_session_branch"];
    let decision = callback_decision(
        Some("code"),
        Some("11111111-2222-3333-4444-555555555555|%2Fok"),
        None,
        None,
        None,
        CallbackOutcome::Session {
            user_id: "sp1".to_owned(),
            tokens: json!({
                "accessToken": "at1",
                "refreshToken": "rt1",
                "expiresAt": 123,
                "organizationId": "spo1",
            }),
            session_headers: vec![
                ("Set-Cookie".to_owned(), "session=abc; Path=/".to_owned()),
                ("X-Session".to_owned(), "sess1".to_owned()),
            ],
        },
        &[],
        false,
    );
    let response = v(session_branch, "response");
    assert_eq!(decision.location, s(v(response, "location")));
    assert_eq!(decision.create_session_user_id.as_deref(), Some("sp1"));
    let calls = v(session_branch, "create_session_calls")
        .as_array()
        .map_or(&[][..], Vec::as_slice);
    assert_eq!(calls.len(), 1);
    assert_eq!(
        decision.create_session_tokens,
        Some(v(&calls[0], "tokens").clone())
    );
    let headers = v(session_branch, "headers");
    if let Some(cookie) = headers.get("Set-Cookie").and_then(Value::as_str) {
        assert_eq!(last_header(&decision.headers, "Set-Cookie"), Some(cookie));
    }
    assert_eq!(
        last_header(&decision.headers, "X-Session"),
        headers.get("X-Session").and_then(Value::as_str)
    );
}

#[test]
fn replay_logout() {
    let fixture = fixture();
    let logout_url = "https://idp.example/logout";
    let handler = &fixture["logout_handler"];
    let decision = logout_decision(Some(logout_url), &["sess=; Max-Age=0".to_owned()]);
    assert_eq!(decision.location, s(v(v(handler, "response"), "location")));
    let headers = v(handler, "headers");
    if let Some(cookie) = headers.get("Set-Cookie").and_then(Value::as_str) {
        assert_eq!(last_header(&decision.headers, "Set-Cookie"), Some(cookie));
    }

    let no_url = &fixture["logout_handler_no_url"];
    let decision = logout_decision(None, &["sess=; Max-Age=0".to_owned()]);
    assert_eq!(decision.location, s(v(v(no_url, "response"), "location")));
    let headers = v(no_url, "headers");
    if let Some(cookie) = headers.get("Set-Cookie").and_then(Value::as_str) {
        assert_eq!(last_header(&decision.headers, "Set-Cookie"), Some(cookie));
    }

    let multi = &fixture["logout_multi_cookie"];
    let decision = logout_decision(
        Some(logout_url),
        &[
            "session-a=; Path=/".to_owned(),
            "session-b=; Path=/".to_owned(),
            "legacy-copy=; Path=/".to_owned(),
        ],
    );
    assert_eq!(decision.location, s(v(v(multi, "response"), "location")));
    let headers = v(multi, "headers");
    if let Some(cookie) = headers.get("Set-Cookie").and_then(Value::as_str) {
        assert_eq!(last_header(&decision.headers, "Set-Cookie"), Some(cookie));
    }

    let appended = &fixture["logout_multi_cookie_appended"];
    let expected = appended.as_array().map_or(&[][..], Vec::as_slice);
    assert_eq!(decision.headers.len(), expected.len());
    for (header, expected) in decision.headers.iter().zip(expected) {
        assert_eq!(header.0, s(&expected[0]));
        assert_eq!(header.1, s(&expected[1]));
    }

    let http_logout = &fixture["http_logout"];
    let decision = http_logout_decision(&["http-session=1; Path=/".to_owned()], &[]);
    assert_eq!(
        decision.location,
        s(v(v(http_logout, "response"), "location"))
    );
    let headers = v(http_logout, "headers");
    if let Some(cookie) = headers.get("Set-Cookie").and_then(Value::as_str) {
        assert_eq!(last_header(&decision.headers, "Set-Cookie"), Some(cookie));
    }
}

#[test]
fn replay_local_auth() {
    let fixture = fixture();
    let case = &fixture["local_auth"];
    assert_eq!(LocalFactoryAuth::NAME, s(v(case, "name")));
    let local_user = LocalFactoryAuth.authenticate_token(Some("http://localhost:3000/x"), None);
    let serialized = local_user
        .as_ref()
        .and_then(|user| serde_json::to_value(user).ok());
    assert_eq!(
        serialized.as_ref(),
        Some(v(case, "authenticate_token_local"))
    );
    assert!(
        LocalFactoryAuth
            .authenticate_token(Some("http://example.com/x"), None)
            .is_none()
    );
    assert!(
        LocalFactoryAuth
            .authenticate_token(Some("http://localhost:3000/x"), Some("http://example.com"))
            .is_none()
    );
    assert_eq!(
        LocalFactoryAuth.authorize_user("local"),
        flag(case, "authorize_user_local")
    );
    assert!(!LocalFactoryAuth.authorize_user("other"));
    assert_eq!(
        LocalFactoryAuth.ensure_organization("local"),
        Some(LOCAL_FACTORY_USER.organization_id)
    );
    assert_eq!(LocalFactoryAuth.ensure_organization("other"), None);
    assert!(LocalFactoryAuth.is_organization_admin("local", "local"));
    assert!(!LocalFactoryAuth.is_organization_admin("o1", "local"));
    assert!(!LocalFactoryAuth.is_organization_admin("local", "other"));
    assert_eq!(
        LocalFactoryAuth.is_organization_admin("local", "local"),
        v(case, "is_admin_local").as_bool().unwrap_or(false)
    );

    let local_factory_user = &fixture["local_factory_user"];
    assert_eq!(
        serde_json::to_value(LOCAL_FACTORY_USER).ok(),
        Some(local_factory_user.clone())
    );
}

#[test]
fn replay_credentials() {
    let fixture = fixture();
    let mut retired_scarlett_label_cases = 0;
    for case in v(&fixture, "credential_label")
        .as_array()
        .map_or(&[][..], Vec::as_slice)
    {
        if s(v(case, "provider")) == "scarlett"
            && s(v(case, "credentialType")) == "api_key"
            && s(v(case, "expected")) == "Scarlett Gateway API key"
        {
            retired_scarlett_label_cases += 1;
            continue;
        }
        assert_eq!(
            credential_label(s(v(case, "provider")), s(v(case, "credentialType"))),
            v(case, "expected").as_str().map(str::to_owned)
        );
    }
    assert_eq!(retired_scarlett_label_cases, 1);
    let mut retired_scarlett_id_cases = 0;
    for case in v(&fixture, "get_auth_provider_id")
        .as_array()
        .map_or(&[][..], Vec::as_slice)
    {
        if s(v(case, "provider")) == "scarlett" && s(v(case, "expected")) == "scarlett-gateway" {
            retired_scarlett_id_cases += 1;
            continue;
        }
        assert_eq!(
            get_auth_provider_id(s(v(case, "provider"))),
            s(v(case, "expected"))
        );
    }
    assert_eq!(retired_scarlett_id_cases, 1);
    for case in v(&fixture, "tenant_org_id")
        .as_array()
        .map_or(&[][..], Vec::as_slice)
    {
        let tenant = v(case, "tenant");
        assert_eq!(
            tenant_org_id(opt_str(tenant, "orgId").as_deref(), s(v(tenant, "userId"))),
            s(v(case, "expected"))
        );
    }
    for case in v(&fixture, "stored_scope_for")
        .as_array()
        .map_or(&[][..], Vec::as_slice)
    {
        assert_eq!(
            stored_scope_for(s(v(case, "runScope"))),
            s(v(case, "expected"))
        );
    }
    for case in v(&fixture, "run_scope_for")
        .as_array()
        .map_or(&[][..], Vec::as_slice)
    {
        assert_eq!(
            run_scope_for(s(v(case, "storedScope"))),
            s(v(case, "expected"))
        );
    }
    let providers = &fixture["web_oauth_providers"];
    if let Some(map) = providers.as_object() {
        for (provider, expected) in map {
            match web_oauth_provider(provider) {
                Some(entry) => {
                    assert_eq!(entry.flow, s(v(expected, "flow")));
                    assert_eq!(entry.subscription, s(v(expected, "subscription")));
                }
                None => unreachable!("web_oauth_provider({provider})"),
            }
        }
    }
    let mock_user = &fixture["mock_provider_user"];
    let mock_input = json!({
        "id": "u1",
        "email": "u1@example.com",
        "name": "User One",
        "avatarUrl": "https://a.example/v",
        "organizationId": "o1",
        "memberOrgIds": ["o1", "o2"],
    });
    assert_eq!(
        to_factory_auth_user(&mock_input).and_then(|user| serde_json::to_value(user).ok()),
        Some(mock_user.clone())
    );
}

#[test]
fn retired_scarlett_credential_alias_stays_unaliased() {
    assert_eq!(get_auth_provider_id("scarlett"), "scarlett");
    assert_eq!(
        credential_label("scarlett", "api_key").as_deref(),
        Some("Scarlett API key")
    );
}

#[test]
fn replay_provider_capabilities() {
    let fixture = fixture();
    for case in v(&fixture, "provider_capabilities")
        .as_array()
        .map_or(&[][..], Vec::as_slice)
    {
        let capabilities = match s(v(case, "label")) {
            "local" | "mock" => {
                provider_capabilities(false, false, false, false, false, false, true, true, false)
            }
            "session-shape" | "flat-memberships" => provider_capabilities(
                false, false, false, false, false, false, false, false, false,
            ),
            "sso" | "studio" => {
                provider_capabilities(true, true, false, false, false, false, false, false, false)
            }
            _ => provider_capabilities(
                false, false, false, false, false, false, false, false, false,
            ),
        };
        assert_eq!(
            capabilities.sso,
            flag(case, "sso"),
            "sso {:?}",
            case.get("label")
        );
        assert_eq!(capabilities.session, flag(case, "session"));
        assert_eq!(capabilities.user, flag(case, "user"));
        assert_eq!(capabilities.credentials, flag(case, "credentials"));
        assert_eq!(capabilities.organizations, flag(case, "organizations"));
        assert_eq!(capabilities.auth_http, flag(case, "auth_http"));
    }
}

#[test]
fn replay_organization_admin_and_ensure() {
    let fixture = fixture();
    let user = to_factory_auth_user(&fixture["mock_provider_user"]);
    for case in v(&fixture, "organization_admin")
        .as_array()
        .map_or(&[][..], Vec::as_slice)
    {
        let admin_result = match s(v(case, "label")) {
            "match" => Some(true),
            "throwing-admin" => None,
            _ => Some(true),
        };
        let organizations_provider = s(v(case, "label")) != "no-ensure-org";
        let result = is_organization_admin(
            match s(v(case, "label")) {
                "no-user" => None,
                _ => user.as_ref(),
            },
            organizations_provider,
            admin_result,
            case.get("orgId").and_then(Value::as_str),
        );
        assert_eq!(result, bool_expected(v(case, "expected")));
    }

    let ensure = &fixture["ensure_factory_auth_user"];
    let full_user = user_from(v(ensure, "stashed"));
    match scarlett_runtime::auth::gate::ensure_factory_auth_user(
        Some(full_user.clone()),
        true,
        None,
        "",
        None,
        true,
        None,
    ) {
        scarlett_runtime::auth::gate::EnsureUserOutcome::Stashed(user) => {
            assert_eq!(
                serde_json::to_value(user).ok(),
                Some(v(ensure, "stashed").clone())
            );
        }
        _ => unreachable!("stashed"),
    }
    match scarlett_runtime::auth::gate::ensure_factory_auth_user(
        None,
        true,
        Some(user_from(v(ensure, "stashed_context"))),
        "",
        None,
        true,
        None,
    ) {
        scarlett_runtime::auth::gate::EnsureUserOutcome::Stashed(user) => {
            assert_eq!(
                serde_json::to_value(user).ok(),
                Some(v(ensure, "stashed_context").clone())
            );
        }
        _ => unreachable!("stashed_context"),
    }
    match scarlett_runtime::auth::gate::ensure_factory_auth_user(
        Some(FactoryAuthUser {
            id: Some("pre-stashed".to_owned()),
            ..FactoryAuthUser::default()
        }),
        true,
        None,
        "",
        None,
        true,
        None,
    ) {
        scarlett_runtime::auth::gate::EnsureUserOutcome::Stashed(user) => {
            assert_eq!(
                serde_json::to_value(user).ok(),
                Some(v(ensure, "stashed_existing").clone())
            );
        }
        _ => unreachable!("stashed_existing"),
    }
    assert!(matches!(
        scarlett_runtime::auth::gate::ensure_factory_auth_user(
            None, false, None, "", None, true, None
        ),
        scarlett_runtime::auth::gate::EnsureUserOutcome::NoUser
    ));
    assert!(matches!(
        scarlett_runtime::auth::gate::ensure_factory_auth_user(
            None,
            true,
            Some(user_from(v(ensure, "stashed"))),
            "h.eyJvcmdfaWQiOiJvMiJ9.s",
            None,
            true,
            None,
        ),
        scarlett_runtime::auth::gate::EnsureUserOutcome::Forbidden
    ));
    let forbidden = v(ensure, "forbidden");
    assert_eq!(s(v(forbidden, "message")), "organization_forbidden");
    assert_eq!(num(v(forbidden, "status")), 403);
    assert_eq!(s(v(forbidden, "name")), "HTTPException");
}

#[test]
fn replay_hosts_and_telemetry() {
    let fixture = fixture();
    for case in v(&fixture, "is_local_request")
        .as_array()
        .map_or(&[][..], Vec::as_slice)
    {
        let url = case.get("url").and_then(Value::as_str);
        let origin = case.get("origin").and_then(Value::as_str);
        assert_eq!(
            scarlett_runtime::auth::local_auth::is_local_request(url, origin),
            bool_expected(v(case, "expected"))
        );
    }
    for hostname in [
        "localhost",
        "LOCALHOST",
        "factory.localhost",
        "127.0.0.1",
        "127.8.7.6",
        "[::1]",
    ] {
        assert!(is_platform_auth_supported_host(hostname), "{hostname}");
    }
    for hostname in [
        "scarlett.cloud",
        "app.scarlett.cloud",
        "scarlett.ai",
        "auth.scarlett.ai",
        "scarlett.cloud.evil.example",
        "evilscarlett.ai",
        "example.com",
    ] {
        assert!(!is_platform_auth_supported_host(hostname), "{hostname}");
    }
    assert_eq!(
        is_platform_auth_custom_domain(PLATFORM_AUTH_PROVIDER, Some("https://app.scarlett.ai")),
        Ok(true)
    );
    assert_eq!(
        is_platform_auth_custom_domain(PLATFORM_AUTH_PROVIDER, Some("http://127.8.7.6:3000")),
        Ok(false)
    );
    assert_eq!(
        is_platform_auth_custom_domain("operator-sso", Some("https://operator.example")),
        Ok(false)
    );
    assert_eq!(
        CUSTOM_DOMAIN_UNSUPPORTED_ERROR,
        s(v(
            &fixture["platform_auth_host"],
            "custom_domain_unsupported_error"
        ))
    );
    for case in v(&fixture, "is_factory_telemetry_enabled")
        .as_array()
        .map_or(&[][..], Vec::as_slice)
    {
        assert_eq!(
            is_factory_telemetry_enabled(
                s(v(case, "providerName")),
                case.get("disabled").and_then(Value::as_str),
            ),
            bool_expected(v(case, "expected"))
        );
    }
}
