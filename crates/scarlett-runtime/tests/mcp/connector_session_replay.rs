use std::{
    error::Error,
    future::Future,
    io,
    task::{Context, Poll, Waker},
};

use scarlett_runtime::mcp::{
    ConnectorSessionPorts, SourceSessionFailure, SourceSessionRequest, connector_session_id,
    ensure_connector_session,
};
use serde_json::Value;

const FIXTURE: &str = include_str!("fixtures/connector_session.json");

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

fn array<'a>(value: &'a Value, key: &str) -> Result<&'a [Value], Box<dyn Error>> {
    field(value, key)?
        .as_array()
        .map(Vec::as_slice)
        .ok_or_else(|| fail(format!("field {key} is not an array")))
}

fn optional_text(value: &Value, key: &str) -> Result<Option<String>, Box<dyn Error>> {
    match field(value, key)? {
        Value::Null => Ok(None),
        text_value => text_value
            .as_str()
            .map(str::to_owned)
            .map(Some)
            .ok_or_else(|| fail(format!("field {key} is neither null nor a string"))),
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct ReplayError {
    class_name: String,
    name: String,
    message: String,
    marker: Option<String>,
}

fn replay_error(value: &Value) -> Result<ReplayError, Box<dyn Error>> {
    Ok(ReplayError {
        class_name: text(value, "className")?.to_owned(),
        name: text(value, "name")?.to_owned(),
        message: text(value, "message")?.to_owned(),
        marker: optional_text(value, "marker")?,
    })
}

fn optional_error(value: &Value, key: &str) -> Result<Option<ReplayError>, Box<dyn Error>> {
    match field(value, key)? {
        Value::Null => Ok(None),
        error => replay_error(error).map(Some),
    }
}

#[derive(Debug)]
struct SourceControl {
    id: String,
    resolution: Option<String>,
    error: Option<ReplayError>,
}

fn source_controls(value: &Value) -> Result<Vec<SourceControl>, Box<dyn Error>> {
    array(value, "sourceControls")?
        .iter()
        .map(|control| {
            Ok(SourceControl {
                id: text(control, "id")?.to_owned(),
                resolution: optional_text(control, "resolution")?,
                error: optional_error(control, "error")?,
            })
        })
        .collect()
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct RequestRecord {
    org_id: String,
    factory_project_id: String,
    branch: String,
    attribute_to_user_id: String,
    session_id: String,
    visibility: String,
}

impl From<SourceSessionRequest<'_>> for RequestRecord {
    fn from(request: SourceSessionRequest<'_>) -> Self {
        Self {
            org_id: request.org_id.to_owned(),
            factory_project_id: request.factory_project_id.to_owned(),
            branch: request.branch.to_owned(),
            attribute_to_user_id: request.attribute_to_user_id.to_owned(),
            session_id: request.session_id.to_owned(),
            visibility: request.visibility.as_str().to_owned(),
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
enum PortCall {
    Lookup {
        session_id: String,
    },
    Ensure {
        source_control: String,
        request: RequestRecord,
    },
}

struct ReplayPorts {
    existing_session: bool,
    lookup_error: Option<ReplayError>,
    calls: Vec<PortCall>,
}

impl ConnectorSessionPorts for ReplayPorts {
    type SourceControl = SourceControl;
    type Error = ReplayError;

    async fn get_by_session_id(&mut self, session_id: &str) -> Result<bool, Self::Error> {
        self.calls.push(PortCall::Lookup {
            session_id: session_id.to_owned(),
        });
        match self.lookup_error.clone() {
            Some(error) => Err(error),
            None => Ok(self.existing_session),
        }
    }

    async fn ensure_factory_source_session(
        &mut self,
        source_control: &Self::SourceControl,
        request: SourceSessionRequest<'_>,
    ) -> Result<(), SourceSessionFailure<Self::Error>> {
        self.calls.push(PortCall::Ensure {
            source_control: source_control.id.clone(),
            request: RequestRecord::from(request),
        });
        if let Some(error) = source_control.error.clone() {
            return Err(SourceSessionFailure::Other(error));
        }
        if source_control.resolution.is_some() {
            return Err(SourceSessionFailure::Resolution);
        }
        Ok(())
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

fn original_attempts(oracle: &Value) -> Result<Vec<String>, Box<dyn Error>> {
    let mut attempts = Vec::new();
    for call in array(oracle, "calls")? {
        if text(call, "method")? != "connections.list" {
            continue;
        }
        let source_control = text(call, "sourceControl")?;
        if !attempts.iter().any(|existing| existing == source_control) {
            attempts.push(source_control.to_owned());
        }
    }
    Ok(attempts)
}

#[test]
fn connector_session_matches_original_order_and_outcomes() -> TestResult {
    let fixture: Value = serde_json::from_str(FIXTURE)?;
    let args = field(&fixture, "args")?;
    let org_id = text(args, "orgId")?;
    let user_id = text(args, "userId")?;
    let factory_project_id = text(args, "factoryProjectId")?;
    let expected_session_id = text(&fixture, "sessionId")?;
    assert_eq!(
        connector_session_id(org_id, user_id, factory_project_id),
        expected_session_id,
    );

    let typed_probe_error = field(field(&fixture, "typedResolutionProbe")?, "error")?;
    assert_eq!(
        text(typed_probe_error, "className")?,
        "FactorySourceSessionResolutionError",
    );
    assert_eq!(
        field(typed_probe_error, "isFactorySourceSessionResolutionError")?.as_bool(),
        Some(true),
    );

    let expected_branch = format!(
        "factory/mcp-{}",
        expected_session_id.chars().take(8).collect::<String>()
    );
    for case in array(&fixture, "cases")? {
        let case_name = text(case, "name")?;
        let input = field(case, "input")?;
        let oracle = field(case, "oracle")?;
        let controls = source_controls(input)?;
        let mut ports = ReplayPorts {
            existing_session: field(input, "existingSession")?
                .as_bool()
                .ok_or_else(|| fail("existingSession is not a boolean"))?,
            lookup_error: optional_error(input, "lookupError")?,
            calls: Vec::new(),
        };
        let result = poll_once(ensure_connector_session(
            &mut ports,
            org_id,
            user_id,
            factory_project_id,
            &controls,
        ))
        .map_err(fail)?;

        match (result, optional_error(oracle, "error")?) {
            (Ok(actual), None) => {
                let expected = field(oracle, "result")?;
                assert_eq!(
                    actual.session_id,
                    text(expected, "sessionId")?,
                    "{case_name}"
                );
                assert_eq!(
                    actual.persisted,
                    field(expected, "persisted")?
                        .as_bool()
                        .ok_or_else(|| fail("persisted is not a boolean"))?,
                    "{case_name}",
                );
            }
            (Err(actual), Some(expected)) => {
                assert_eq!(actual, expected, "{case_name}");
            }
            (Ok(_), Some(_)) => return Err(fail(format!("{case_name}: expected an error"))),
            (Err(_), None) => return Err(fail(format!("{case_name}: expected a result"))),
        }

        let expected_attempts = original_attempts(oracle)?;
        let actual_attempts: Vec<String> = ports
            .calls
            .iter()
            .filter_map(|call| match call {
                PortCall::Ensure { source_control, .. } => Some(source_control.clone()),
                PortCall::Lookup { .. } => None,
            })
            .collect();
        assert_eq!(actual_attempts, expected_attempts, "{case_name}");
        assert_eq!(
            ports.calls.first(),
            Some(&PortCall::Lookup {
                session_id: expected_session_id.to_owned(),
            }),
            "{case_name}: session lookup must be first",
        );
        assert_eq!(
            ports.calls.len(),
            1 + expected_attempts.len(),
            "{case_name}"
        );

        for call in &ports.calls {
            if let PortCall::Ensure { request, .. } = call {
                assert_eq!(request.org_id, org_id, "{case_name}");
                assert_eq!(
                    request.factory_project_id, factory_project_id,
                    "{case_name}"
                );
                assert_eq!(request.branch, expected_branch, "{case_name}");
                assert_eq!(request.attribute_to_user_id, user_id, "{case_name}");
                assert_eq!(request.session_id, expected_session_id, "{case_name}");
                assert_eq!(request.visibility, "private", "{case_name}");
            }
        }

        for call in array(oracle, "calls")? {
            if text(call, "method")? != "sessions.create" {
                continue;
            }
            let create = field(call, "input")?;
            assert_eq!(
                text(create, "sessionId")?,
                expected_session_id,
                "{case_name}"
            );
            assert_eq!(text(create, "branch")?, expected_branch, "{case_name}");
            assert_eq!(text(create, "userId")?, user_id, "{case_name}");
            assert_eq!(text(create, "visibility")?, "private", "{case_name}");
        }

        if case_name == "same_name_untyped_error_propagates" {
            let error = field(oracle, "error")?;
            assert_eq!(text(error, "className")?, "Error");
            assert_eq!(text(error, "name")?, "FactorySourceSessionResolutionError");
            assert_eq!(
                field(error, "isFactorySourceSessionResolutionError")?.as_bool(),
                Some(false),
            );
        }
    }
    Ok(())
}
