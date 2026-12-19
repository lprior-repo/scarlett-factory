use std::{
    error::Error,
    future::Future,
    io,
    sync::Mutex,
    task::{Context, Poll, Waker},
};

use scarlett_runtime::mcp::{
    HttpStatus, OrganizationMembership, OrganizationMembershipRequest, WorkosMcpCaller,
    WorkosMcpCallerError, WorkosMcpCallerPorts, WorkosMcpCallerRequest, WorkosUser,
    resolve_workos_mcp_caller,
};
use serde_json::{Map, Value, json};

const FIXTURE: &str = include_str!("fixtures/caller.json");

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
        .ok_or_else(|| fail(format!("{key} is not a string")))
}

fn array<'a>(value: &'a Value, key: &str) -> Result<&'a [Value], Box<dyn Error>> {
    field(value, key)?
        .as_array()
        .map(Vec::as_slice)
        .ok_or_else(|| fail(format!("{key} is not an array")))
}

fn optional_text(value: &Value, key: &str) -> Result<Option<String>, Box<dyn Error>> {
    match value.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(text)) => Ok(Some(text.clone())),
        Some(_) => Err(fail(format!("{key} is not a string or null"))),
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct ReplayError {
    name: String,
    message: String,
    status: Option<u16>,
}

impl HttpStatus for ReplayError {
    fn http_status(&self) -> Option<u16> {
        self.status
    }
}

fn replay_error(value: &Value) -> Result<ReplayError, Box<dyn Error>> {
    let status = match field(value, "status")? {
        Value::Null => None,
        Value::Number(number) => number
            .as_u64()
            .and_then(|status| u16::try_from(status).ok()),
        _ => return Err(fail("error status is not a number or null")),
    };
    Ok(ReplayError {
        name: text(value, "name")?.to_owned(),
        message: text(value, "message")?.to_owned(),
        status,
    })
}

fn optional_error(value: &Value, key: &str) -> Result<Option<ReplayError>, Box<dyn Error>> {
    match field(value, key)? {
        Value::Null => Ok(None),
        error => Ok(Some(replay_error(error)?)),
    }
}

fn user(input: &Value) -> Result<WorkosUser, Box<dyn Error>> {
    let value = field(input, "user")?;
    if value.is_null() {
        return Ok(WorkosUser {
            id: String::new(),
            first_name: None,
            last_name: None,
            email: None,
            profile_picture_url: None,
        });
    }
    Ok(WorkosUser {
        id: text(value, "id")?.to_owned(),
        first_name: optional_text(value, "firstName")?,
        last_name: optional_text(value, "lastName")?,
        email: optional_text(value, "email")?,
        profile_picture_url: optional_text(value, "profilePictureUrl")?,
    })
}

fn memberships(input: &Value) -> Result<Vec<OrganizationMembership>, Box<dyn Error>> {
    array(input, "memberships")?
        .iter()
        .map(|membership| {
            Ok(OrganizationMembership {
                organization_id: text(membership, "organizationId")?.to_owned(),
            })
        })
        .collect()
}

struct ReplayPorts {
    user: WorkosUser,
    memberships: Vec<OrganizationMembership>,
    user_error: Option<ReplayError>,
    memberships_error: Option<ReplayError>,
    calls: Mutex<Vec<Value>>,
}

impl ReplayPorts {
    fn record(&self, call: Value) -> Result<(), ReplayError> {
        match self.calls.lock() {
            Ok(mut calls) => {
                calls.push(call);
                Ok(())
            }
            Err(_) => Err(ReplayError {
                name: "Error".to_owned(),
                message: "call recorder poisoned".to_owned(),
                status: None,
            }),
        }
    }

    fn calls(&self) -> Result<Value, Box<dyn Error>> {
        let calls = self
            .calls
            .lock()
            .map_err(|_| fail("call recorder poisoned"))?;
        Ok(Value::Array(calls.clone()))
    }
}

impl WorkosMcpCallerPorts for ReplayPorts {
    type UserError = ReplayError;
    type MembershipsError = ReplayError;

    fn get_user<'a>(
        &'a self,
        user_id: &'a str,
    ) -> impl Future<Output = Result<WorkosUser, Self::UserError>> + Send + 'a {
        let result = match self.record(json!({
            "method": "getUser",
            "input": { "userId": user_id }
        })) {
            Err(error) => Err(error),
            Ok(()) => match self.user_error.clone() {
                Some(error) => Err(error),
                None => Ok(self.user.clone()),
            },
        };
        std::future::ready(result)
    }

    fn list_organization_memberships<'a>(
        &'a self,
        request: OrganizationMembershipRequest<'a>,
    ) -> impl Future<Output = Result<Vec<OrganizationMembership>, Self::MembershipsError>> + Send + 'a
    {
        let statuses = request
            .statuses
            .iter()
            .map(|status| status.as_str())
            .collect::<Vec<_>>();
        let result = match self.record(json!({
            "method": "listOrganizationMemberships",
            "input": {
                "userId": request.user_id,
                "organizationId": request.organization_id,
                "statuses": statuses
            }
        })) {
            Err(error) => Err(error),
            Ok(()) => match self.memberships_error.clone() {
                Some(error) => Err(error),
                None => Ok(self.memberships.clone()),
            },
        };
        std::future::ready(result)
    }
}

fn poll_once<F: Future>(future: F) -> Result<F::Output, &'static str> {
    let mut future = Box::pin(future);
    let mut context = Context::from_waker(Waker::noop());
    match future.as_mut().poll(&mut context) {
        Poll::Ready(output) => Ok(output),
        Poll::Pending => Err("replay resolver unexpectedly returned a pending future"),
    }
}

fn caller_value(caller: WorkosMcpCaller) -> Value {
    let mut profile = Map::new();
    insert_optional(&mut profile, "name", caller.profile.name);
    insert_optional(&mut profile, "email", caller.profile.email);
    insert_optional(&mut profile, "avatarUrl", caller.profile.avatar_url);

    let mut result = Map::new();
    result.insert("userId".to_owned(), Value::String(caller.user_id));
    result.insert("orgId".to_owned(), Value::String(caller.org_id));
    result.insert("profile".to_owned(), Value::Object(profile));
    Value::Object(result)
}

fn insert_optional(object: &mut Map<String, Value>, key: &str, value: Option<String>) {
    if let Some(value) = value {
        object.insert(key.to_owned(), Value::String(value));
    }
}

fn error_value(error: &ReplayError) -> Value {
    json!({
        "name": error.name,
        "message": error.message,
        "status": error.status
    })
}

#[test]
fn caller_resolution_matches_installed_workos_oracle() -> TestResult {
    let fixture: Value = serde_json::from_str(FIXTURE)?;
    let cases = array(&fixture, "cases")?;
    assert_eq!(cases.len(), 8);

    for case in cases {
        let case_name = text(case, "name")?;
        let input = field(case, "input")?;
        let oracle = field(case, "oracle")?;
        let request = field(input, "request")?;
        let ports = ReplayPorts {
            user: user(input)?,
            memberships: memberships(input)?,
            user_error: optional_error(input, "userError")?,
            memberships_error: optional_error(input, "membershipsError")?,
            calls: Mutex::new(Vec::new()),
        };
        let future = resolve_workos_mcp_caller(
            &ports,
            WorkosMcpCallerRequest {
                user_id: text(request, "userId")?,
                org_id: text(request, "orgId")?,
            },
        );
        assert_send(&future);
        let actual = poll_once(future).map_err(fail)?;

        match actual {
            Ok(Some(caller)) => {
                assert_eq!(
                    field(oracle, "result")?,
                    &caller_value(caller),
                    "{case_name}"
                );
            }
            Ok(None) => {
                assert_eq!(field(oracle, "result")?, &Value::Null, "{case_name}");
            }
            Err(WorkosMcpCallerError::User(error)) => {
                assert_eq!(field(oracle, "error")?, &error_value(&error), "{case_name}");
                assert_eq!(
                    optional_error(input, "userError")?,
                    Some(error),
                    "{case_name}"
                );
            }
            Err(WorkosMcpCallerError::Memberships(error)) => {
                assert_eq!(field(oracle, "error")?, &error_value(&error), "{case_name}");
                assert_eq!(
                    optional_error(input, "membershipsError")?,
                    Some(error),
                    "{case_name}"
                );
            }
        }

        let actual_calls = ports.calls()?;
        assert_eq!(&actual_calls, field(oracle, "calls")?, "{case_name}");
    }
    Ok(())
}

fn assert_send<F: Send>(_: &F) {}
