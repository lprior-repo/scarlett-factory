use scarlett_runtime::mcp::{Refusal, Reply, Tenant, check_tenant};

#[test]
fn empty_org_is_required_and_whitespace_is_preserved() {
    let tenant = |org_id: &str| Tenant {
        user_id: "user".to_owned(),
        org_id: Some(org_id.to_owned()),
    };
    assert_eq!(
        check_tenant(Some(tenant("")), true, Some("required")),
        Err(Refusal::OrganizationRequired)
    );
    assert_eq!(
        check_tenant(Some(tenant(" ")), true, Some(" ")),
        Ok(tenant(" "))
    );
    assert_eq!(
        check_tenant(Some(tenant(" ")), true, Some("required")),
        Err(Refusal::OrganizationForbidden)
    );
}

#[test]
fn refusal_replies_have_expected_shape() {
    let origin = "https://factory.example";
    let unauthorized: Reply = Refusal::Unauthorized {
        invalid_token: false,
    }
    .reply(origin);
    assert_eq!(unauthorized.status, 401);
    assert_eq!(
        unauthorized.www_authenticate.as_deref(),
        Some(
            "Bearer resource_metadata=\"https://factory.example/.well-known/oauth-protected-resource/mcp\""
        )
    );
    assert_eq!(
        unauthorized.body,
        serde_json::json!({ "error": "unauthorized" })
    );
}
