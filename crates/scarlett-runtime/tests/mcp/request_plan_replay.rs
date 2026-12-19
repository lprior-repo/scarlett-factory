use std::{
    error::Error,
    future::Future,
    io,
    task::{Context, Poll, Waker},
};

use scarlett_runtime::mcp::{
    ConnectorSessionPorts, McpCallerProfile, RequestPlan, RequestPlanError, RequestPlanInput,
    RequestPlanPorts, RequestProject, RequestScopeKind, SourceSessionFailure, SourceSessionRequest,
    Tenant, VerifiedTenant, plan_mcp_request,
};
use serde_json::{Value, json};

const FIXTURE: &str = include_str!("fixtures/request_plan_replay.json");
const PUBLIC_ORIGIN: &str = "https://factory.example.test";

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

fn optional_text(value: &Value, key: &str) -> Result<Option<String>, Box<dyn Error>> {
    match field(value, key)? {
        Value::Null => Ok(None),
        Value::String(text) => Ok(Some(text.clone())),
        _ => Err(fail(format!("field {key} is not a string or null"))),
    }
}

fn array<'a>(value: &'a Value, key: &str) -> Result<&'a [Value], Box<dyn Error>> {
    field(value, key)?
        .as_array()
        .map(Vec::as_slice)
        .ok_or_else(|| fail(format!("field {key} is not an array")))
}

fn tenant_from(input: &Value) -> Result<Option<VerifiedTenant>, Box<dyn Error>> {
    let value = field(input, "tenant")?;
    if value.is_null() {
        return Ok(None);
    }
    let tenant = Tenant {
        user_id: text(value, "userId")?.to_owned(),
        org_id: optional_text(value, "orgId")?,
    };
    let profile_value = field(value, "profile")?;
    let profile = if profile_value.is_null() {
        None
    } else {
        Some(McpCallerProfile {
            name: optional_text(profile_value, "name")?,
            email: optional_text(profile_value, "email")?,
            avatar_url: optional_text(profile_value, "avatarUrl")?,
        })
    };
    Ok(Some(VerifiedTenant { tenant, profile }))
}

fn projects_from(input: &Value) -> Result<Vec<RequestProject>, Box<dyn Error>> {
    array(input, "projects")?
        .iter()
        .map(|project| {
            let created_at_ms = field(project, "createdAtMs")?
                .as_i64()
                .ok_or_else(|| fail("createdAtMs is not an integer"))?;
            let name = optional_text(project, "name")?;
            Ok(RequestProject {
                id: text(project, "id")?.to_owned(),
                name,
                created_at_ms,
            })
        })
        .collect()
}

#[derive(Debug)]
struct ReplayPorts {
    verified_tenant: Option<VerifiedTenant>,
    projects: Vec<RequestProject>,
    persisted_session: bool,
    calls: Vec<Value>,
}

impl ConnectorSessionPorts for ReplayPorts {
    type SourceControl = ();
    type Error = ();

    async fn get_by_session_id(&mut self, session_id: &str) -> Result<bool, Self::Error> {
        self.calls.push(json!({
            "method": "sessions.getBySessionId",
            "sessionId": session_id,
        }));
        Ok(self.persisted_session)
    }

    async fn ensure_factory_source_session(
        &mut self,
        _source_control: &Self::SourceControl,
        _request: SourceSessionRequest<'_>,
    ) -> Result<(), SourceSessionFailure<Self::Error>> {
        Ok(())
    }
}

impl RequestPlanPorts for ReplayPorts {
    type VerificationError = ();
    type ProjectError = ();

    async fn verify_access_token(
        &mut self,
        token: &str,
    ) -> Result<Option<VerifiedTenant>, Self::VerificationError> {
        self.calls
            .push(json!({ "method": "verifyAccessToken", "token": token }));
        Ok(self.verified_tenant.take())
    }

    async fn list_projects(
        &mut self,
        org_id: &str,
    ) -> Result<Vec<RequestProject>, Self::ProjectError> {
        self.calls.push(json!({
            "method": "projects.list",
            "input": { "orgId": org_id },
        }));
        Ok(std::mem::take(&mut self.projects))
    }
}

fn poll_once<F: Future>(future: F) -> Result<F::Output, &'static str> {
    let mut future = Box::pin(future);
    let mut context = Context::from_waker(Waker::noop());
    match future.as_mut().poll(&mut context) {
        Poll::Ready(output) => Ok(output),
        Poll::Pending => Err("replay ports unexpectedly returned a pending future"),
    }
}

fn reply_json(reply: scarlett_runtime::mcp::Reply) -> Value {
    json!({
        "status": reply.status,
        "body": reply.body,
        "wwwAuthenticate": reply.www_authenticate,
    })
}

fn plan_json(plan: &RequestPlan) -> Value {
    let scope = &plan.scope;
    let mut scope_json = json!({
        "orgId": scope.org_id,
        "factoryProjectId": scope.factory_project_id,
        "userId": scope.user_id,
        "sessionId": scope.session_id,
        "resourceId": scope.resource_id,
        "threadId": scope.thread_id,
        "kind": match scope.kind {
            RequestScopeKind::User => "user",
        },
        "interactive": scope.interactive,
    });
    if let Some(profile) = &scope.actor_profile {
        let mut fields = serde_json::Map::new();
        if let Some(name) = &profile.name {
            fields.insert("name".into(), json!(name));
        }
        if let Some(avatar_url) = &profile.avatar_url {
            fields.insert("avatarUrl".into(), json!(avatar_url));
        }
        scope_json["actorProfile"] = Value::Object(fields);
    }
    let server = &plan.server;
    let activity = &plan.activity;
    json!({
        "scope": scope_json,
        "persistedSession": plan.persisted_session,
        "server": {
            "id": server.id,
            "name": server.name,
            "version": server.version,
            "description": server.description,
            "instructions": server.instructions,
            "legacy": server.legacy,
        },
        "activity": {
            "eventName": activity.event_name,
            "orgId": activity.org_id,
            "factoryProjectId": activity.factory_project_id,
            "viewer": {
                "orgId": activity.viewer.org_id,
                "userId": activity.viewer.user_id,
            },
        },
    })
}

#[test]
fn request_plan_and_refusal_path_match_original() -> TestResult {
    let fixture: Value = serde_json::from_str(FIXTURE)?;
    for case in array(&fixture, "cases")? {
        let input = field(case, "input")?;
        let authorization = optional_text(input, "authorization")?;
        let configured_org = optional_text(input, "organizationId")?;
        let projects = projects_from(input)?;
        let persisted_session = field(input, "sessionExists")?
            .as_bool()
            .ok_or_else(|| fail("sessionExists is not a boolean"))?;
        let source_controls: [(); 0] = [];
        let request = RequestPlanInput {
            authorization: authorization.as_deref(),
            configured_org: configured_org.as_deref(),
            source_controls: &source_controls,
        };
        let mut ports = ReplayPorts {
            verified_tenant: tenant_from(input)?,
            projects,
            persisted_session,
            calls: Vec::new(),
        };
        let result = poll_once(plan_mcp_request(&mut ports, request)).map_err(fail)?;
        let actual_calls = Value::Array(ports.calls);
        if &actual_calls != field(case, "calls")? {
            return Err(fail(format!(
                "{}: ordered boundary calls differ",
                text(case, "name")?
            )));
        }
        let expected_result = field(case, "result")?;
        match result {
            Ok(plan) => {
                let actual = plan_json(&plan);
                if &actual != field(expected_result, "plan")? {
                    return Err(fail(format!(
                        "{}: request plan differs",
                        text(case, "name")?
                    )));
                }
            }
            Err(RequestPlanError::Refused(refusal)) => {
                let actual = reply_json(refusal.reply(PUBLIC_ORIGIN));
                if &actual != field(expected_result, "reply")? {
                    return Err(fail(format!(
                        "{}: refusal reply differs",
                        text(case, "name")?
                    )));
                }
            }
            Err(RequestPlanError::Verification(())) => {
                return Err(fail(format!(
                    "{}: unexpected verification error",
                    text(case, "name")?
                )));
            }
            Err(RequestPlanError::ProjectStore(())) => {
                return Err(fail(format!(
                    "{}: unexpected project-store error",
                    text(case, "name")?
                )));
            }
            Err(RequestPlanError::ConnectorSession(())) => {
                return Err(fail(format!(
                    "{}: unexpected connector-session error",
                    text(case, "name")?
                )));
            }
        }
    }
    Ok(())
}
