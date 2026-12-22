use std::{error::Error, io};

use scarlett_runtime::mcp::{
    Refusal, Reply, Tenant, bearer_token, check_tenant, connector_session_id, factory_mcp_resource,
    protected_resource_metadata, resolve_authorization_servers, select_project, visible_tool_names,
};
use serde_json::Value;



type TestResult = Result<(), Box<dyn Error>>;

fn fail(message: impl Into<String>) -> Box<dyn Error> {
    io::Error::other(message.into()).into()
}

fn field<'a>(value: &'a Value, key: &str) -> Result<&'a Value, Box<dyn Error>> {
    value
        .get(key)
        .ok_or_else(|| fail(format!("missing field {key}")))
}

fn text<'a>(value: &'a Value, key: &str) -> Result<&'a str, Box<dyn Error>> {
    field(value, key)?
        .as_str()
        .ok_or_else(|| fail(format!("field {key} is not a string")))
}

fn array<'a>(value: &'a Value, key: &str) -> Result<&'a Vec<Value>, Box<dyn Error>> {
    field(value, key)?
        .as_array()
        .ok_or_else(|| fail(format!("field {key} is not an array")))
}

fn strings(value: &Value) -> Result<Vec<String>, Box<dyn Error>> {
    value
        .as_array()
        .ok_or_else(|| fail("expected an array of strings"))?
        .iter()
        .map(|item| {
            item.as_str()
                .map(str::to_owned)
                .ok_or_else(|| fail("expected a string"))
        })
        .collect()
}











fn tenant_from(value: &Value) -> Result<Option<Tenant>, Box<dyn Error>> {
    if value.is_null() {
        return Ok(None);
    }
    Ok(Some(Tenant {
        user_id: text(value, "userId")?.to_owned(),
        org_id: value
            .get("orgId")
            .and_then(Value::as_str)
            .map(str::to_owned),
    }))
}

fn reply_json(reply: &Reply) -> Value {
    serde_json::json!({
        "status": reply.status,
        "body": reply.body,
        "wwwAuthenticate": reply.www_authenticate,
    })
}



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

fn normalize(output: &Value) -> Result<Value, Box<dyn Error>> {
    Ok(serde_json::json!({
        "status": field(output, "status")?,
        "body": field(output, "body")?,
        "wwwAuthenticate": output.get("wwwAuthenticate").cloned().unwrap_or(Value::Null),
    }))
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
