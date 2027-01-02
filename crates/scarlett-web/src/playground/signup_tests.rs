use super::*;

#[test]
fn signup_rejects_mismatched_confirmation() {
    assert!(passwords_match("correct horse battery", "correct horse battery"));
    assert!(!passwords_match("correct horse battery", "correct horse battery!"));
}

#[test]
fn signup_policy_respects_server_configuration() {
    let enabled: Capabilities = serde_json::from_value(serde_json::json!({"login":{"credentials":true,"signUp":true,"sso":false}})).unwrap();
    let disabled: Capabilities = serde_json::from_value(serde_json::json!({"login":null})).unwrap();
    assert!(enabled.login.is_some_and(|login| login.sign_up));
    assert!(disabled.login.is_none());
    for value in [serde_json::json!({"login":{}}), serde_json::json!({"login":{"credentials":true}})] {
        let options: Capabilities = serde_json::from_value(value).unwrap();
        assert!(!options.login.unwrap().sign_up);
    }
}

#[test]
fn signup_route_keeps_internal_return_destination() {
    let route = Route::Signup { returnTo: Some("/agents?project=alpha".into()) };
    assert_eq!(route.to_string().parse::<Route>().unwrap(), route);
    assert_eq!(return_to_route(Some("https://example.com")), None);
}
