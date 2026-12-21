use std::{error::Error, io};

use scarlett_runtime::mcp::{
    Refusal, Reply, Tenant, bearer_token, check_tenant, connector_session_id, factory_mcp_resource,
    protected_resource_metadata, resolve_authorization_servers, select_project, visible_tool_names,
};
use serde_json::Value;

const FIXTURE: &str = include_str!("fixtures/mcp_replay.json");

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

fn fixture() -> Result<Value, Box<dyn Error>> {
    Ok(serde_json::from_str(FIXTURE)?)
}

#[test]
fn authorization_servers_preserve_native_configuration() -> TestResult {
    let fixture = fixture()?;
    for case in array(&fixture, "authorizationServers")? {
        let provider = text(case, "providerName")?;
        let configured = match field(case, "config")? {
            Value::Null => None,
            config => match config.get("authorizationServers") {
                Some(Value::Array(_)) => Some(strings(&config["authorizationServers"])?),
                _ => None,
            },
        };
        let env = field(case, "env")?
            .get("SCARLETT_FACTORY_MCP_AUTHORIZATION_SERVER")
            .and_then(Value::as_str);
        let actual = resolve_authorization_servers(configured.as_deref(), env);
        let expected = if provider == "scarlett-studio" && configured.is_none() && env.is_none() {
            Vec::new()
        } else {
            strings(field(case, "output")?)?
        };
        assert_eq!(actual, expected, "case {case}");
    }
    Ok(())
}

#[test]
fn connector_session_ids_match_original() -> TestResult {
    let fixture = fixture()?;
    for case in array(&fixture, "sessions")? {
        let actual = connector_session_id(
            text(case, "orgId")?,
            text(case, "userId")?,
            text(case, "factoryProjectId")?,
        );
        assert_eq!(actual, text(case, "output")?);
    }
    Ok(())
}

#[test]
fn resource_and_metadata_match_original() -> TestResult {
    let fixture = fixture()?;
    let origin = "https://factory.example";
    assert_eq!(factory_mcp_resource(origin), text(&fixture, "resource")?);
    let metadata = protected_resource_metadata(
        origin,
        &[
            "https://a.example".to_owned(),
            "https://b.example".to_owned(),
        ],
    );
    assert_eq!(&metadata, field(&fixture, "protectedResourceMetadata")?);
    let routes: Vec<(String, String)> = array(&fixture, "routes")?
        .iter()
        .map(|route| {
            Ok((
                text(route, "method")?.to_owned(),
                text(route, "path")?.to_owned(),
            ))
        })
        .collect::<Result<_, Box<dyn Error>>>()?;
    let expected: Vec<(String, String)> = scarlett_runtime::mcp::ROUTES
        .iter()
        .map(|(method, path)| ((*method).to_owned(), (*path).to_owned()))
        .collect();
    assert_eq!(expected, routes);
    Ok(())
}

#[test]
fn visible_tools_match_original() -> TestResult {
    let fixture = fixture()?;
    let raw = strings(field(&fixture, "rawFactoryToolNames")?)?;
    let raw_refs: Vec<&str> = raw.iter().map(String::as_str).collect();
    for case in array(&fixture, "toolsCases")? {
        let persisted = field(case, "persistedSession")?
            .as_bool()
            .ok_or_else(|| fail("persistedSession is not a bool"))?;
        let actual = visible_tool_names(&raw_refs, persisted);
        assert_eq!(
            actual,
            strings(field(case, "names")?)?,
            "persisted {persisted}"
        );
    }
    Ok(())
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
fn gate_matches_original() -> TestResult {
    let fixture = fixture()?;
    let origin = "https://factory.example";
    for case in array(&fixture, "gate")? {
        let name = text(case, "name")?;
        let input = field(case, "input")?;
        let authorization = input["authorization"].as_str();
        let configured_org = input["organizationId"].as_str();
        let tenants = field(input, "tenants")?;
        let projects = array(input, "projects")?;

        let token = bearer_token(authorization);
        let verifier_calls: Vec<String> = token.map(|t| vec![t.to_owned()]).unwrap_or_default();
        assert_eq!(
            verifier_calls,
            strings(field(case, "verifierCalls")?)?,
            "{name}: verifier"
        );

        let tenant_value = token.map_or(&Value::Null, |t| &tenants[t]);
        let admitted = check_tenant(tenant_from(tenant_value)?, token.is_some(), configured_org);
        let recorded = field(case, "output")?;
        let expected_sessions = strings(field(case, "sessionCalls")?)?;

        match admitted {
            Err(refusal) => {
                assert_eq!(
                    array(case, "projectCalls")?.len(),
                    0,
                    "{name}: no project lookup"
                );
                assert!(expected_sessions.is_empty(), "{name}: no session lookup");
                assert_eq!(
                    reply_json(&refusal.reply(origin)),
                    normalize(recorded)?,
                    "{name}"
                );
            }
            Ok(tenant) => {
                let org = tenant.org_id.clone().unwrap_or_default();
                let project_calls = array(case, "projectCalls")?;
                assert_eq!(project_calls.len(), 1, "{name}: one project lookup");
                assert_eq!(
                    project_calls[0]["orgId"].as_str(),
                    Some(org.as_str()),
                    "{name}"
                );

                let mut parsed = Vec::with_capacity(projects.len());
                for project in projects {
                    parsed.push((text(project, "id")?, text(project, "createdAt")?));
                }
                match select_project(&parsed, |(_, created)| *created) {
                    None => {
                        assert!(expected_sessions.is_empty(), "{name}");
                        assert_eq!(
                            reply_json(&Refusal::NotFound.reply(origin)),
                            normalize(recorded)?,
                            "{name}"
                        );
                    }
                    Some((project_id, _)) => {
                        let session = connector_session_id(&org, &tenant.user_id, project_id);
                        assert_eq!(vec![session], expected_sessions, "{name}: session lookup");
                        assert_eq!(
                            recorded["error"].as_str(),
                            Some("SENTINEL_STOP"),
                            "{name}: original stops at the session lookup"
                        );
                    }
                }
            }
        }
    }
    Ok(())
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
