//! Replays the captured refresh and intake integration scenarios using the recorded
//! event-loop turns, store rows, fetch responses, and gates. Calls are compared as one
//! ordered journal so concurrent refreshes must match the capture at every port boundary.

#[path = "support/exec.rs"]
mod exec;

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, VecDeque};
use std::convert::TryFrom;
use std::rc::Rc;

use factory_linear::error::LinearError;
use factory_linear::intake_integration;
use factory_linear::refresh::{
    ConnectionStoreAsync, Fut, RefreshCoordinator, StoredConnection, TokenFetch,
};
use factory_linear::transport::{HttpBody, HttpRequest, HttpResponse, LinearHttp, TOKEN_URL};
use serde_json::{Map, Value, json};

const CLIENT_ID: &str = "cid";
const CLIENT_SECRET: &str = "csec";
const SETTLE_ROUNDS: usize = 400;
const FLUSH_ROUNDS: usize = 40;

type Journal = Rc<RefCell<Vec<Value>>>;
type GateBank = Rc<RefCell<HashMap<String, Rc<exec::Gate>>>>;
type TaskResult = Rc<RefCell<Option<Result<Value, LinearError>>>>;
type ScenarioRows = HashMap<String, Option<StoredConnection>>;
type ScenarioInitialState = (ScenarioRows, Vec<String>);

#[derive(Clone)]
struct ScriptedResponse {
    status: u16,
    body: Value,
    retry_after: Option<String>,
    retry_after_value: Value,
    gate: Option<String>,
}

impl ScriptedResponse {
    fn parse(value: &Value) -> Result<Self, String> {
        let status = required(value, "status")?
            .as_u64()
            .and_then(|status| u16::try_from(status).ok())
            .ok_or_else(|| "fetch response status is not a u16".to_owned())?;
        let body = required(value, "body")?.clone();
        let retry_after_value = value.get("retryAfter").map_or(Value::Null, Value::clone);
        let retry_after = string_or_number(&retry_after_value);
        Ok(Self {
            status,
            body,
            retry_after,
            retry_after_value,
            gate: None,
        })
    }

    fn journal_value(&self) -> Value {
        json!({
            "status": self.status,
            "body": self.body,
            "retryAfter": self.retry_after_value.clone(),
        })
    }

    fn http_response(&self) -> Result<HttpResponse, LinearError> {
        let body = serde_json::to_string(&self.body)
            .map_err(|error| LinearError::Transport(error.to_string()))?;
        Ok(HttpResponse {
            status: self.status,
            retry_after: self.retry_after.clone(),
            body,
        })
    }
}

struct AsyncStore {
    rows: Rc<RefCell<HashMap<String, Option<StoredConnection>>>>,
    org_ids: Vec<String>,
    loop_: Rc<exec::Loop>,
    journal: Journal,
}

impl ConnectionStoreAsync for AsyncStore {
    fn load(&self, org_id: &str) -> Fut<Result<Option<StoredConnection>, LinearError>> {
        let org_id = org_id.to_owned();
        let rows = Rc::clone(&self.rows);
        let loop_ = Rc::clone(&self.loop_);
        let journal = Rc::clone(&self.journal);
        Box::pin(async move {
            append_call(&journal, "storage.connections.get", json!([org_id]));
            loop_.tick().await;
            Ok(rows.borrow().get(&org_id).cloned().flatten())
        })
    }

    fn update(
        &self,
        org_id: &str,
        merge: Rc<dyn Fn(StoredConnection) -> StoredConnection>,
    ) -> Fut<Result<(), LinearError>> {
        let org_id = org_id.to_owned();
        let rows = Rc::clone(&self.rows);
        let loop_ = Rc::clone(&self.loop_);
        let journal = Rc::clone(&self.journal);
        Box::pin(async move {
            append_call(&journal, "storage.connections.update", json!([org_id]));
            loop_.tick().await;
            let mut rows = rows.borrow_mut();
            if let Some(slot) = rows.get_mut(&org_id)
                && let Some(row) = slot.take()
            {
                *slot = Some(merge(row));
            }
            Ok(())
        })
    }
}

struct TokenScript {
    pending: RefCell<VecDeque<ScriptedResponse>>,
    loop_: Rc<exec::Loop>,
    journal: Journal,
    gates: GateBank,
}

impl TokenFetch for TokenScript {
    fn fetch_tokens(&self, form: Vec<(String, String)>) -> Fut<Result<HttpResponse, LinearError>> {
        let args = json!({ "url": TOKEN_URL, "form": form_value(&form) });
        let journal_index = append_call(&self.journal, "fetch.token", args);
        let response = self.pending.borrow_mut().pop_front();
        let loop_ = Rc::clone(&self.loop_);
        let journal = Rc::clone(&self.journal);
        let gates = Rc::clone(&self.gates);
        Box::pin(async move {
            loop_.tick().await;
            let Some(response) = response else {
                return Err(LinearError::Transport(
                    "unrecorded token request".to_owned(),
                ));
            };
            if let Some(name) = response.gate.as_deref() {
                set_journal_field(&journal, journal_index, "gate", json!(name))?;
                gate_for(&gates, name).wait().await;
            }
            set_journal_field(&journal, journal_index, "ret", response.journal_value())?;
            response.http_response()
        })
    }
}

struct GraphqlScript {
    pending: RefCell<VecDeque<ScriptedResponse>>,
    journal: Journal,
}

impl LinearHttp for GraphqlScript {
    fn post(&self, request: &HttpRequest) -> Result<HttpResponse, LinearError> {
        let HttpBody::Json(body) = &request.body else {
            return Err(LinearError::Transport(
                "expected a GraphQL JSON body".to_owned(),
            ));
        };
        let authorization = request
            .headers
            .iter()
            .find(|(name, _)| *name == "authorization")
            .map_or("", |(_, value)| value.as_str());
        let args = json!({
            "url": request.url,
            "authorization": authorization,
            "query": body.get("query").map_or(Value::Null, Value::clone),
            "variables": body.get("variables").map_or(Value::Null, Value::clone),
        });
        let journal_index = append_call(&self.journal, "fetch.graphql", args);
        let response = self.pending.borrow_mut().pop_front();
        let Some(response) = response else {
            return Err(LinearError::Transport(
                "unrecorded GraphQL request".to_owned(),
            ));
        };
        set_journal_field(
            &self.journal,
            journal_index,
            "ret",
            response.journal_value(),
        )?;
        response.http_response()
    }
}

struct Completion {
    result: TaskResult,
    settled: Cell<bool>,
}

fn required<'a>(value: &'a Value, key: &str) -> Result<&'a Value, String> {
    value
        .get(key)
        .ok_or_else(|| format!("missing fixture field {key}"))
}

fn required_text<'a>(value: &'a Value, key: &str) -> Result<&'a str, String> {
    required(value, key)?
        .as_str()
        .ok_or_else(|| format!("fixture field {key} is not a string"))
}

fn string_or_number(value: &Value) -> Option<String> {
    match value {
        Value::String(text) => Some(text.clone()),
        Value::Number(number) => Some(number.to_string()),
        _ => None,
    }
}

fn script_responses(spec: &Value, name: &str) -> Result<VecDeque<ScriptedResponse>, String> {
    let journal = required(spec, "journal")?
        .as_array()
        .ok_or_else(|| "integration journal is not an array".to_owned())?;
    journal
        .iter()
        .filter(|entry| entry.get("name").and_then(Value::as_str) == Some(name))
        .map(|entry| {
            let mut response = ScriptedResponse::parse(required(entry, "ret")?)?;
            response.gate = optional_text(entry, "gate")?;
            Ok(response)
        })
        .collect()
}

fn form_value(form: &[(String, String)]) -> Value {
    Value::Object(
        form.iter()
            .map(|(key, value)| (key.clone(), Value::String(value.clone())))
            .collect(),
    )
}

fn append_call(journal: &Journal, name: &str, args: Value) -> usize {
    let mut entries = journal.borrow_mut();
    let index = entries.len();
    entries.push(json!({ "name": name, "args": args }));
    index
}

fn set_journal_field(
    journal: &Journal,
    index: usize,
    key: &str,
    value: Value,
) -> Result<(), LinearError> {
    let mut entries = journal.borrow_mut();
    let entry = entries.get_mut(index).ok_or_else(|| {
        LinearError::Transport("recorded call disappeared from journal".to_owned())
    })?;
    let object = entry.as_object_mut().ok_or_else(|| {
        LinearError::Transport("recorded call is not a journal object".to_owned())
    })?;
    if object.insert(key.to_owned(), value).is_some() {
        return Err(LinearError::Transport(format!(
            "recorded call already has field {key}"
        )));
    }
    Ok(())
}

fn gate_for(gates: &GateBank, name: &str) -> Rc<exec::Gate> {
    if let Some(gate) = gates.borrow().get(name).cloned() {
        return gate;
    }
    let mut gates = gates.borrow_mut();
    let gate = gates
        .entry(name.to_owned())
        .or_insert_with(|| Rc::new(exec::Gate::default()));
    Rc::clone(gate)
}

fn initial_rows(setup: &Value) -> Result<ScenarioInitialState, String> {
    let input = required(setup, "rows")?
        .as_object()
        .ok_or_else(|| "scenario setup rows is not an object".to_owned())?;
    let org_ids = input.keys().cloned().collect::<Vec<_>>();
    let rows = input
        .iter()
        .map(|(org_id, value)| {
            let row = if value.is_null() {
                None
            } else {
                Some(
                    StoredConnection::from_value(value)
                        .ok_or_else(|| format!("could not decode stored row for {org_id}"))?,
                )
            };
            Ok((org_id.clone(), row))
        })
        .collect::<Result<HashMap<_, _>, String>>()?;
    Ok((rows, org_ids))
}

fn optional_text(value: &Value, key: &str) -> Result<Option<String>, String> {
    match value.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(text)) => Ok(Some(text.clone())),
        Some(_) => Err(format!("fixture field {key} is not a string or null")),
    }
}

fn string_list(value: &Value, key: &str) -> Result<Vec<String>, String> {
    required(value, key)?
        .as_array()
        .ok_or_else(|| format!("fixture field {key} is not an array"))?
        .iter()
        .map(|item| {
            item.as_str()
                .map(str::to_owned)
                .ok_or_else(|| format!("fixture field {key} contains a non-string"))
        })
        .collect()
}

fn invoke(
    call: &Value,
    coordinator: Rc<RefreshCoordinator>,
    store: Rc<dyn ConnectionStoreAsync>,
    http: Rc<dyn LinearHttp>,
) -> Result<Fut<Result<Value, LinearError>>, String> {
    let function = required_text(call, "fn")?;
    let org_id = required_text(call, "orgId")?.to_owned();
    match function {
        "getFreshAccessToken" => {
            let connection = StoredConnection::from_value(required(call, "connection")?)
                .ok_or_else(|| "could not decode call connection".to_owned())?;
            let token = coordinator.get_fresh_access_token(&org_id, connection);
            Ok(Box::pin(async move { token.await.map(Value::String) }))
        }
        "intake.listSources" => Ok(intake_integration::list_sources_integration(
            coordinator,
            store,
            http,
            &org_id,
        )),
        "intake.listItems" => {
            let source_ids = string_list(call, "sourceIds")?;
            let attribution_source_ids = match call.get("attributionSourceIds") {
                None | Some(Value::Null) => None,
                Some(Value::Array(_)) => Some(string_list(call, "attributionSourceIds")?),
                Some(_) => {
                    return Err(
                        "fixture field attributionSourceIds is not an array or null".to_owned()
                    );
                }
            };
            let cursor = optional_text(call, "cursor")?;
            Ok(intake_integration::list_items_integration(
                coordinator,
                store,
                http,
                &org_id,
                source_ids,
                attribution_source_ids,
                cursor,
            ))
        }
        "resolveIntakeDispatch" => Ok(intake_integration::resolve_intake_dispatch_integration(
            coordinator,
            store,
            &org_id,
            required(call, "externalSource")?.clone(),
        )),
        other => Err(format!("unrecognized captured integration call {other}")),
    }
}

fn error_view(error: &LinearError) -> Value {
    let (name, code, status, retry_after, path) = match error {
        LinearError::Graphql {
            code,
            status,
            retry_after_seconds,
            path,
            ..
        } => (
            "LinearGraphqlError",
            code.clone().map_or(Value::Null, Value::String),
            status.map_or(Value::Null, |value| json!(value)),
            retry_after_seconds.map_or(Value::Null, |value| json!(value)),
            path.clone().map_or(Value::Null, Value::Array),
        ),
        LinearError::TokenRequest { status, .. } => (
            "Error",
            Value::Null,
            json!(status),
            Value::Null,
            Value::Null,
        ),
        _ => ("Error", Value::Null, Value::Null, Value::Null, Value::Null),
    };
    json!({
        "name": name,
        "message": error.to_string(),
        "code": code,
        "status": status,
        "retryAfterSeconds": retry_after,
        "path": path,
        "isReauth": error.is_reauth(),
    })
}

fn completion_value(id: &str, result: Result<Value, LinearError>) -> Value {
    match result {
        Ok(value) => json!({ "id": id, "ok": value }),
        Err(error) => json!({ "id": id, "err": error_view(&error) }),
    }
}

fn settle(
    loop_: &Rc<exec::Loop>,
    completion: &Completion,
    scenario_name: &str,
    id: &str,
) -> Result<Result<Value, LinearError>, String> {
    let mut rounds = 0;
    while completion.result.borrow().is_none() && rounds < SETTLE_ROUNDS {
        loop_.round();
        loop_.drain();
        rounds += 1;
    }
    completion
        .result
        .borrow_mut()
        .take()
        .ok_or_else(|| format!("{scenario_name}: task {id} never settled"))
}

fn compare(name: &str, field: &str, actual: &Value, expected: &Value) -> Result<(), String> {
    if actual == expected {
        Ok(())
    } else {
        Err(format!(
            "{name}: {field} mismatch\nexpected: {expected}\nactual: {actual}"
        ))
    }
}

fn final_store(store: &AsyncStore) -> Value {
    let rows = store.rows.borrow();
    Value::Object(
        store
            .org_ids
            .iter()
            .map(|org_id| {
                let value = match rows.get(org_id) {
                    Some(Some(row)) => row.to_value(),
                    Some(None) | None => Value::Null,
                };
                (org_id.clone(), value)
            })
            .collect::<Map<_, _>>(),
    )
}

fn replay_scenario(spec: &Value) -> Result<(), String> {
    let name = required_text(spec, "name")?;
    let setup = required(spec, "setup")?;
    let now_ms = required(setup, "nowMs")?
        .as_i64()
        .ok_or_else(|| format!("{name}: setup nowMs is not an i64"))?;
    let (rows, org_ids) = initial_rows(setup)?;
    let loop_ = exec::Loop::new();
    let journal = Rc::new(RefCell::new(Vec::new()));
    let gates = Rc::new(RefCell::new(HashMap::new()));
    let store = Rc::new(AsyncStore {
        rows: Rc::new(RefCell::new(rows)),
        org_ids,
        loop_: Rc::clone(&loop_),
        journal: Rc::clone(&journal),
    });
    let store_port: Rc<dyn ConnectionStoreAsync> = store.clone();
    let token_script = Rc::new(TokenScript {
        pending: RefCell::new(script_responses(spec, "fetch.token")?),
        loop_: Rc::clone(&loop_),
        journal: Rc::clone(&journal),
        gates: Rc::clone(&gates),
    });
    let token_port: Rc<dyn TokenFetch> = token_script.clone();
    let coordinator = RefreshCoordinator::new(
        CLIENT_ID,
        CLIENT_SECRET,
        now_ms,
        token_port,
        Rc::clone(&store_port),
    );
    let graphql_script = Rc::new(GraphqlScript {
        pending: RefCell::new(script_responses(spec, "fetch.graphql")?),
        journal: Rc::clone(&journal),
    });
    let http: Rc<dyn LinearHttp> = graphql_script.clone();
    let mut tasks: HashMap<String, Completion> = HashMap::new();
    let mut results = Vec::new();
    let steps = required(spec, "steps")?
        .as_array()
        .ok_or_else(|| format!("{name}: steps is not an array"))?;
    for step in steps {
        loop_.drain();
        match required_text(step, "op")? {
            "start" => {
                let id = required_text(step, "id")?.to_owned();
                if tasks.contains_key(&id) {
                    return Err(format!("{name}: duplicate task id {id}"));
                }
                let future = invoke(
                    required(step, "call")?,
                    Rc::clone(&coordinator),
                    Rc::clone(&store_port),
                    Rc::clone(&http),
                )?;
                let result = Rc::new(RefCell::new(None));
                let task_result = Rc::clone(&result);
                match tasks.entry(id.clone()) {
                    std::collections::hash_map::Entry::Occupied(_) => {
                        return Err(format!("{name}: duplicate task id {id}"));
                    }
                    std::collections::hash_map::Entry::Vacant(entry) => {
                        entry.insert(Completion {
                            result,
                            settled: Cell::new(false),
                        });
                        loop_.spawn(async move {
                            *task_result.borrow_mut() = Some(future.await);
                        });
                    }
                }
            }
            "release" => {
                let gate = required_text(step, "gate")?;
                gate_for(&gates, gate).release();
            }
            "flush" => {
                for _ in 0..FLUSH_ROUNDS {
                    loop_.round();
                    loop_.drain();
                }
            }
            "settle" => {
                let id = required_text(step, "id")?;
                let completion = tasks
                    .get(id)
                    .ok_or_else(|| format!("{name}: missing task {id}"))?;
                let result = settle(&loop_, completion, name, id)?;
                completion.settled.set(true);
                results.push(completion_value(id, result));
            }
            other => return Err(format!("{name}: unknown step {other}")),
        }
    }
    loop_.drain();
    if let Some((id, _)) = tasks
        .iter()
        .find(|(_, completion)| !completion.settled.get())
    {
        return Err(format!(
            "{name}: task {id} was not settled by its recorded steps"
        ));
    }
    if !token_script.pending.borrow().is_empty() {
        return Err(format!("{name}: unused token fetch responses"));
    }
    if !graphql_script.pending.borrow().is_empty() {
        return Err(format!("{name}: unused GraphQL fetch responses"));
    }
    let actual_journal = Value::Array(journal.borrow().clone());
    compare(name, "journal", &actual_journal, required(spec, "journal")?)?;
    compare(
        name,
        "results",
        &Value::Array(results),
        required(spec, "results")?,
    )?;
    compare(
        name,
        "finalStore",
        &final_store(&store),
        required(spec, "finalStore")?,
    )
}

fn validate_capture(fixture: &Value, expected_count: usize) -> Result<&[Value], String> {
    let metadata = required(fixture, "capturedFrom")?;
    ["file", "package", "version", "runtime", "driver"]
        .iter()
        .try_for_each(|field| {
            required(metadata, field)?
                .as_str()
                .filter(|text| !text.is_empty())
                .map(|_| ())
                .ok_or_else(|| format!("capturedFrom.{field} is empty or not a string"))
        })?;
    if required_text(metadata, "driver")? != "tests/capture_linear.mjs" {
        return Err("integration capture uses an unexpected driver".to_owned());
    }
    let scenarios = required(fixture, "scenarios")?
        .as_array()
        .ok_or_else(|| "integration scenarios is not an array".to_owned())?;
    let declared = required(fixture, "scenarioCount")?
        .as_u64()
        .and_then(|count| usize::try_from(count).ok())
        .ok_or_else(|| "integration scenarioCount is not a usize".to_owned())?;
    if declared != scenarios.len() || declared != expected_count {
        return Err(format!(
            "integration fixture declares {declared} scenarios, contains {}, expected {expected_count}",
            scenarios.len()
        ));
    }
    Ok(scenarios)
}

#[test]
fn recorded_integration_scenarios_match_calls_results_and_rows() -> Result<(), String> {
    let fixture: Value = serde_json::from_str(include_str!("fixtures/linear-integration.json"))
        .map_err(|error| error.to_string())?;
    validate_capture(&fixture, 16)?
        .iter()
        .try_for_each(replay_scenario)
}

#[test]
fn concurrent_callers_share_one_rotated_refresh() -> Result<(), String> {
    let fixture: Value = serde_json::from_str(include_str!("fixtures/linear-integration.json"))
        .map_err(|error| error.to_string())?;
    let scenario = validate_capture(&fixture, 16)?
        .iter()
        .find(|scenario| {
            scenario.get("name").and_then(Value::as_str)
                == Some("concurrent_refresh_two_callers_share_one_exchange")
        })
        .ok_or_else(|| "captured concurrent refresh scenario is missing".to_owned())?;
    replay_scenario(scenario)
}
