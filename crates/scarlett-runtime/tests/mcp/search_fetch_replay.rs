use std::{
    error::Error,
    fmt,
    future::{Future, ready},
    sync::{Arc, Mutex},
    task::{Context, Poll, Waker},
};

use scarlett_runtime::mcp::{FetchError, InspectExecutor, McpProjectScope, fetch, search};
use serde_json::{Map, Value, json};

const FIXTURE: &str = include_str!("fixtures/search_fetch.json");

type TestResult = Result<(), Box<dyn Error>>;
type Calls = Arc<Mutex<Vec<Value>>>;
type FetchOutput = Result<Value, FetchError<CapturedError>>;
type FetchCapture = Result<(FetchOutput, Calls), Box<dyn Error>>;

#[derive(Clone, Debug, Eq, PartialEq)]
struct CapturedError {
    name: String,
    message: String,
}

impl fmt::Display for CapturedError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.message)
    }
}

impl Error for CapturedError {}

struct FakeInspector {
    calls: Calls,
    details: Value,
    failure: Option<CapturedError>,
}

impl InspectExecutor<Value> for FakeInspector {
    type Error = CapturedError;

    fn execute<'a>(
        &'a self,
        work_item_id: &'a str,
        context: &'a Value,
    ) -> impl Future<Output = Result<Value, Self::Error>> + Send + 'a {
        let call = json!({
            "method": "inspect.execute",
            "input": { "workItem": work_item_id },
            "context": context
        });
        let call_result = record(&self.calls, call);
        let result = match call_result {
            Err(error) => Err(error),
            Ok(()) => match &self.failure {
                Some(error) => Err(error.clone()),
                None => Ok(self.details.clone()),
            },
        };
        ready(result)
    }
}

fn poll_ready<F: Future>(future: F) -> Result<F::Output, &'static str> {
    let mut context = Context::from_waker(Waker::noop());
    let mut future = Box::pin(future);
    match future.as_mut().poll(&mut context) {
        Poll::Ready(output) => Ok(output),
        Poll::Pending => Err("replay future did not complete on its first poll"),
    }
}

fn fail(message: impl Into<String>) -> Box<dyn Error> {
    std::io::Error::other(message.into()).into()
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

fn array(value: &Value) -> Result<&[Value], Box<dyn Error>> {
    value
        .as_array()
        .map(Vec::as_slice)
        .ok_or_else(|| fail("fixture value is not an array"))
}

fn fixture() -> Result<Value, Box<dyn Error>> {
    serde_json::from_str(FIXTURE).map_err(Into::into)
}

fn scope<'a>(input: &'a Value) -> Result<McpProjectScope<'a>, Box<dyn Error>> {
    let value = field(input, "scope")?;
    Ok(McpProjectScope {
        org_id: text(value, "orgId")?,
        factory_project_id: text(value, "factoryProjectId")?,
    })
}

fn ordered_equal(actual: &Value, expected: &Value, label: &str) -> TestResult {
    let actual = serde_json::to_string(actual)?;
    let expected = serde_json::to_string(expected)?;
    if actual == expected {
        Ok(())
    } else {
        Err(fail(format!("{label} differs from the original capture")))
    }
}

fn record(calls: &Calls, call: Value) -> Result<(), CapturedError> {
    match calls.lock() {
        Ok(mut calls) => {
            calls.push(call);
            Ok(())
        }
        Err(_) => Err(CapturedError {
            name: "Error".to_owned(),
            message: "call capture lock was poisoned".to_owned(),
        }),
    }
}

fn calls_value(calls: &Calls) -> Result<Value, Box<dyn Error>> {
    calls
        .lock()
        .map(|calls| Value::Array(calls.to_vec()))
        .map_err(|_| fail("call capture lock was poisoned"))
}

fn scoped_call(scope: McpProjectScope<'_>) -> Value {
    json!({
        "method": "listShared",
        "project": {
            "orgId": scope.org_id,
            "factoryProjectId": scope.factory_project_id
        }
    })
}

fn object_from_entries(entries: &Value) -> Result<Value, Box<dyn Error>> {
    let mut object = Map::new();
    for entry in array(entries)? {
        let pair = array(entry)?;
        let key = pair
            .first()
            .and_then(Value::as_str)
            .ok_or_else(|| fail("object entry key is not a string"))?;
        let value = pair
            .get(1)
            .ok_or_else(|| fail("object entry value is missing"))?;
        object.insert(key.to_owned(), value.clone());
    }
    Ok(Value::Object(object))
}

fn details_from_input(input: &Value) -> Result<Value, Box<dyn Error>> {
    let nested = object_from_entries(field(input, "nestedEntries")?)?;
    let mut details = object_from_entries(field(input, "detailsEntries")?)?;
    match &mut details {
        Value::Object(object) => {
            object.insert("nested".to_owned(), nested);
            Ok(details)
        }
        _ => Err(fail("details are not an object")),
    }
}

fn captured_error(value: &Value) -> Result<CapturedError, Box<dyn Error>> {
    Ok(CapturedError {
        name: text(value, "name")?.to_owned(),
        message: text(value, "message")?.to_owned(),
    })
}

fn captured_fetch_error<InspectError: fmt::Display>(error: &FetchError<InspectError>) -> Value {
    match error {
        FetchError::DetailsUnavailable => json!({
            "name": "Error",
            "message": "Work item details are unavailable."
        }),
        FetchError::Inspect(error) => json!({
            "name": "Error",
            "message": error.to_string()
        }),
        FetchError::Serialization(error) => json!({
            "name": "Error",
            "message": error.to_string()
        }),
    }
}

fn capture_fetch(input: &Value, details: Value, failure: Option<CapturedError>) -> FetchCapture {
    let calls = Arc::new(Mutex::new(Vec::new()));
    let inspector = FakeInspector {
        calls: Arc::clone(&calls),
        details,
        failure,
    };
    let scope = scope(input)?;
    let public_origin = text(input, "publicOrigin")?;
    let work_item_id = text(input, "fetchId")?;
    let context = field(input, "fetchContext")?;
    let output = poll_ready(fetch(
        scope,
        public_origin,
        work_item_id,
        context,
        Some(&inspector),
    ))
    .map_err(fail)?;
    Ok((output, calls))
}

#[test]
fn search_filters_then_limits_in_storage_order_and_keeps_shared_scope() -> TestResult {
    let fixture = fixture()?;
    let input = field(&fixture, "input")?;
    let calls = Arc::new(Mutex::new(Vec::new()));
    let cards = array(field(input, "searchItems")?)?.to_vec();
    let scope = scope(input)?;
    let public_origin = text(input, "publicOrigin")?;
    let query = text(input, "query")?;
    let list_calls = Arc::clone(&calls);
    let output = poll_ready(search(scope, public_origin, query, move |project| {
        let result = record(&list_calls, scoped_call(project)).map(|()| cards);
        ready(result)
    }))
    .map_err(fail)??;
    ordered_equal(
        &output,
        field(field(&fixture, "search")?, "result")?,
        "search result",
    )?;
    ordered_equal(
        &calls_value(&calls)?,
        field(field(&fixture, "search")?, "calls")?,
        "search calls",
    )
}

#[test]
fn search_propagates_list_shared_failure_after_one_scoped_call() -> TestResult {
    let fixture = fixture()?;
    let input = field(&fixture, "input")?;
    let expected = field(&fixture, "searchFailure")?;

    let calls = Arc::new(Mutex::new(Vec::new()));
    let list_calls = Arc::clone(&calls);
    let scope = scope(input)?;
    let public_origin = text(input, "publicOrigin")?;
    let query = text(input, "query")?;
    let list_error = captured_error(&json!({
        "name": "Error",
        "message": text(input, "listErrorMessage")?
    }))?;
    let output = poll_ready(search(scope, public_origin, query, move |project| {
        let result: Result<Vec<Value>, CapturedError> =
            record(&list_calls, scoped_call(project)).and_then(|()| Err(list_error));
        ready(result)
    }))
    .map_err(fail)?;
    let captured = match output {
        Err(error) => json!({ "name": error.name, "message": error.message }),
        Ok(_) => {
            return Err(fail(
                "search unexpectedly succeeded after listShared failed",
            ));
        }
    };
    ordered_equal(&captured, field(expected, "error")?, "search error")?;
    ordered_equal(
        &calls_value(&calls)?,
        field(expected, "calls")?,
        "search failure calls",
    )
}

#[test]
fn fetch_preserves_inspect_context_pretty_json_url_and_metadata() -> TestResult {
    let fixture = fixture()?;
    let input = field(&fixture, "input")?;
    let details = details_from_input(input)?;
    let (output, calls) = capture_fetch(input, details, None)?;
    let output = output.map_err(|error| fail(error.to_string()))?;
    ordered_equal(
        &output,
        field(field(&fixture, "fetch")?, "result")?,
        "fetch result",
    )?;
    ordered_equal(
        &calls_value(&calls)?,
        field(field(&fixture, "fetch")?, "calls")?,
        "fetch calls",
    )
}

#[test]
fn fetch_uses_empty_and_missing_titles_without_falsey_fallback() -> TestResult {
    let fixture = fixture()?;
    let input = field(&fixture, "input")?;
    for name in ["emptyTitleDetails", "missingTitleDetails"] {
        let details = field(input, name)?.clone();
        let (output, calls) = capture_fetch(input, details, None)?;
        let output = output.map_err(|error| fail(error.to_string()))?;
        let case = if name == "emptyTitleDetails" {
            "emptyTitleFetch"
        } else {
            "missingTitleFetch"
        };
        ordered_equal(&output, field(field(&fixture, case)?, "result")?, case)?;
        ordered_equal(
            &calls_value(&calls)?,
            field(field(&fixture, case)?, "calls")?,
            &format!("{case} calls"),
        )?;
    }
    Ok(())
}

#[test]
fn fetch_propagates_inspect_failure_without_relabeling_it() -> TestResult {
    let fixture = fixture()?;
    let input = field(&fixture, "input")?;
    let expected = field(&fixture, "inspectFailure")?;
    let failure = captured_error(&json!({
        "name": "TypeError",
        "message": text(input, "inspectErrorMessage")?
    }))?;
    let (output, calls) = capture_fetch(input, Value::Null, Some(failure))?;
    let error = match output {
        Err(FetchError::Inspect(error)) => json!({
            "name": error.name,
            "message": error.message
        }),
        Err(error) => captured_fetch_error(&error),
        Ok(_) => return Err(fail("fetch unexpectedly succeeded after inspect failed")),
    };
    ordered_equal(&error, field(expected, "error")?, "inspect error")?;
    ordered_equal(
        &calls_value(&calls)?,
        field(expected, "calls")?,
        "inspect failure calls",
    )
}

#[test]
fn fetch_reports_unavailable_details_before_any_inspect_call() -> TestResult {
    let fixture = fixture()?;
    let input = field(&fixture, "input")?;
    let expected = field(&fixture, "unavailableFetch")?;
    let calls = Arc::new(Mutex::new(Vec::new()));

    let output = poll_ready(fetch(
        scope(input)?,
        text(input, "publicOrigin")?,
        text(input, "fetchId")?,
        field(input, "fetchContext")?,
        None::<&FakeInspector>,
    ))
    .map_err(fail)?;
    let error = match output {
        Err(error) => captured_fetch_error(&error),
        Ok(_) => return Err(fail("fetch unexpectedly succeeded without an inspect tool")),
    };
    ordered_equal(&error, field(expected, "error")?, "unavailable fetch error")?;
    ordered_equal(
        &calls_value(&calls)?,
        field(expected, "calls")?,
        "unavailable fetch calls",
    )?;

    Ok(())
}
