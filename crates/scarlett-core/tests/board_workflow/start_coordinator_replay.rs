use std::cell::RefCell;
use std::collections::VecDeque;

use scarlett_core::board_workflow::{
    Failure, SourceControlHandle, StartConfig, StartCoordinator, StartPorts, TenantStores,
};
use serde_json::{Map, Value};

const FIXTURE: &str = include_str!("fixtures/start_coordinator_capture.json");
const CAPTURED_SCENARIOS: usize = 463;
const RETIRED_SCARLETT_CAPTURE_SCENARIOS: [&str; 2] = [
    "model_provider_default_scarlett_gateway",
    "model_gateway_credential_default",
];
const RETIRED_SCARLETT_PROVIDER: &str = "scarlett";
const RETIRED_SCARLETT_CREDENTIAL_ID: &str = "scarlett-gateway";

struct Scripted {
    journal: RefCell<VecDeque<Value>>,
    faults: RefCell<Vec<String>>,
}

impl Scripted {
    fn fault(&self, message: String) -> Failure {
        self.faults.borrow_mut().push(message.clone());
        Failure::error(format!("replay mismatch: {message}"))
    }
}

impl Scripted {
    fn text(&self, entry: &Value, key: &str) -> Result<String, Failure> {
        entry
            .get(key)
            .and_then(Value::as_str)
            .map(str::to_string)
            .ok_or_else(|| self.fault(format!("journal entry without {key}: {entry}")))
    }

    fn thrown(&self, thrown: &Value) -> Result<Failure, Failure> {
        let failure = Failure::named(&self.text(thrown, "name")?, self.text(thrown, "message")?);
        let Some(identity) = thrown.get("identity") else {
            return Ok(failure);
        };
        let identity = identity
            .as_u64()
            .and_then(|id| u32::try_from(id).ok())
            .ok_or_else(|| self.fault(format!("thrown identity is not a number: {thrown}")))?;
        Ok(failure.with_identity(identity))
    }
}

impl StartPorts for Scripted {
    fn call(&self, port: &str, args: Value) -> Result<Value, Failure> {
        let Some(entry) = self.journal.borrow_mut().pop_front() else {
            return Err(self.fault(format!("unexpected call {port} {args}")));
        };
        let name = self.text(&entry, "name")?;
        let recorded = match (entry.get("args"), entry.get("argsUndefined")) {
            (Some(args), None) => args,
            (None, Some(Value::Bool(true))) => &Value::Null,
            _ => return Err(self.fault(format!("journal entry without args: {entry}"))),
        };
        if name != port || recorded != &args {
            return Err(self.fault(format!("expected {name} {recorded}, got {port} {args}")));
        }
        match (entry.get("throw"), entry.get("ret"), entry.get("void")) {
            (Some(thrown), None, None) => Err(self.thrown(thrown)?),
            (None, Some(ret), None) => Ok(ret.clone()),
            (None, None, Some(Value::Bool(true))) => Ok(Value::Null),
            _ => Err(self.fault(format!("journal entry without one outcome: {entry}"))),
        }
    }
}

fn flag(config: &Value, key: &str) -> Result<bool, String> {
    config
        .get(key)
        .and_then(Value::as_bool)
        .ok_or_else(|| format!("config.{key} missing"))
}

fn parse_config(scenario: &Value) -> Result<StartConfig, String> {
    let config = scenario.get("config").ok_or("config missing")?;
    let source = config
        .get("sourceControl")
        .ok_or("config.sourceControl missing")?;
    let kind = source
        .get("kind")
        .and_then(Value::as_str)
        .ok_or("sourceControl.kind missing")?;
    let source_control = match kind {
        "factory" => SourceControlHandle::Factory,
        "handle" => SourceControlHandle::Handle {
            integration_id: source
                .get("integrationId")
                .and_then(Value::as_str)
                .ok_or("sourceControl.integrationId missing")?
                .to_string(),
        },
        other => return Err(format!("unknown sourceControl.kind {other}")),
    };
    let credentials = config
        .get("credentials")
        .ok_or("config.credentials missing")?;
    let providers = credentials
        .get("deploymentProviders")
        .and_then(Value::as_array)
        .ok_or("deploymentProviders missing")?
        .iter()
        .filter_map(|p| p.as_str().map(str::to_string))
        .collect();
    Ok(StartConfig {
        source_control,
        has_projects: flag(config, "hasProjects")?,
        has_model_defaults: flag(config, "hasModelDefaults")?,
        has_intake: flag(config, "hasIntake")?,
        has_board_engine: flag(config, "hasBoardEngine")?,
        has_boards: flag(config, "hasBoards")?,
        context_models: config
            .get("contextModels")
            .and_then(Value::as_object)
            .cloned(),
        credentials_registered: flag(credentials, "registered")?,
        deployment_providers: providers,
    })
}

fn outcome_of(result: Result<Value, Failure>) -> Value {
    let mut map = Map::new();
    match result {
        Ok(value) => map.insert("ok".to_string(), value),
        Err(failure) => map.insert("err".to_string(), failure.to_value()),
    };
    Value::Object(map)
}

fn replay_call(config: &StartConfig, stores: &TenantStores, call: &Value) -> Result<(), String> {
    let now_ms = call
        .get("nowMs")
        .and_then(Value::as_i64)
        .ok_or("nowMs missing")?;
    let request = call.get("input").ok_or("input missing")?;
    let journal = call
        .get("journal")
        .and_then(Value::as_array)
        .ok_or("journal missing")?;
    let ports = Scripted {
        journal: RefCell::new(journal.iter().cloned().collect()),
        faults: RefCell::new(Vec::new()),
    };
    let outcome =
        outcome_of(StartCoordinator::new(&ports, config, stores, now_ms).prepare(request));
    if let Some(first) = ports.faults.borrow().first() {
        return Err(first.clone());
    }
    let left = ports.journal.borrow().len();
    if left != 0 {
        return Err(format!("{left} recorded calls never made"));
    }
    let recorded = call.get("outcome").ok_or("outcome missing")?;
    if &outcome != recorded {
        return Err(format!("outcome {outcome} != recorded {recorded}"));
    }
    Ok(())
}

fn replay(scenario: &Value) -> Result<(), String> {
    let config = parse_config(scenario)?;
    let calls = scenario
        .get("calls")
        .and_then(Value::as_array)
        .ok_or("calls missing")?;
    let stores = TenantStores::default();
    for (index, call) in calls.iter().enumerate() {
        replay_call(&config, &stores, call).map_err(|why| format!("call {index}: {why}"))?;
    }
    Ok(())
}

fn captured_scenario(fixture: &Value, name: &str) -> Result<Value, String> {
    fixture
        .get("scenarios")
        .and_then(Value::as_array)
        .and_then(|scenarios| {
            scenarios
                .iter()
                .find(|scenario| scenario.get("name").and_then(Value::as_str) == Some(name))
        })
        .cloned()
        .ok_or_else(|| format!("captured scenario {name} missing"))
}

fn assert_retired_scarlett_scenario(
    scenario: &Value,
    expected_model_provider: &str,
) -> Result<(), String> {
    let calls = scenario
        .get("calls")
        .and_then(Value::as_array)
        .ok_or("calls missing")?;
    let mut gateway_records = 0;
    let mut mode_models = 0;
    for call in calls {
        let journal = call
            .get("journal")
            .and_then(Value::as_array)
            .ok_or("journal missing")?;
        for entry in journal {
            match entry.get("name").and_then(Value::as_str) {
                Some("credentials.listCredentials") => {
                    let rows = entry
                        .get("ret")
                        .and_then(Value::as_array)
                        .ok_or("credentials.listCredentials return is not an array")?;
                    gateway_records += rows
                        .iter()
                        .filter(|row| {
                            row.get("provider").and_then(Value::as_str)
                                == Some(RETIRED_SCARLETT_CREDENTIAL_ID)
                        })
                        .count();
                }
                Some("session.mode.resolve") => {
                    let model = entry
                        .get("ret")
                        .and_then(|ret| ret.get("defaultModelId"))
                        .and_then(Value::as_str)
                        .ok_or("session.mode.resolve defaultModelId missing")?;
                    let provider = model.split('/').next().unwrap_or("");
                    if provider != expected_model_provider {
                        return Err(format!(
                            "expected mode provider {expected_model_provider}, got {provider}"
                        ));
                    }
                    mode_models += 1;
                }
                _ => {}
            }
        }
    }
    if gateway_records != 1 || mode_models != 1 {
        return Err(format!(
            "expected one captured {RETIRED_SCARLETT_CREDENTIAL_ID} record and one mode model, found {gateway_records} and {mode_models}"
        ));
    }
    Ok(())
}

fn add_user_credential(scenario: &mut Value, provider: &str) -> Result<(), String> {
    let calls = scenario
        .get_mut("calls")
        .and_then(Value::as_array_mut)
        .ok_or("calls missing")?;
    let mut matches = 0;
    for call in calls {
        let journal = call
            .get_mut("journal")
            .and_then(Value::as_array_mut)
            .ok_or("journal missing")?;
        for entry in journal {
            if entry.get("name").and_then(Value::as_str) != Some("credentials.listCredentials") {
                continue;
            }
            entry
                .get_mut("ret")
                .and_then(Value::as_array_mut)
                .ok_or("credentials.listCredentials return is not an array")?
                .push(serde_json::json!({
                    "provider": provider,
                    "scope": "user",
                    "credential": {"type": "api_key", "key": "test-key"}
                }));
            matches += 1;
        }
    }
    if matches == 1 {
        Ok(())
    } else {
        Err(format!(
            "expected one credentials.listCredentials entry, found {matches}"
        ))
    }
}

fn rewrite_model_calls(scenario: &mut Value, expected_model: &str) -> Result<(), String> {
    let calls = scenario
        .get_mut("calls")
        .and_then(Value::as_array_mut)
        .ok_or("calls missing")?;
    let mut model_switches = 0;
    let mut subagent_models = 0;
    for call in calls {
        let journal = call
            .get_mut("journal")
            .and_then(Value::as_array_mut)
            .ok_or("journal missing")?;
        for entry in journal {
            match entry.get("name").and_then(Value::as_str) {
                Some("session.model.switch") => {
                    entry
                        .as_object_mut()
                        .ok_or("session.model.switch entry is not an object")?
                        .insert("args".to_owned(), Value::String(expected_model.to_owned()));
                    model_switches += 1;
                }
                Some("session.subagents.model.set") => {
                    entry
                        .get_mut("args")
                        .and_then(Value::as_object_mut)
                        .ok_or("session.subagents.model.set args missing")?
                        .insert(
                            "modelId".to_owned(),
                            Value::String(expected_model.to_owned()),
                        );
                    subagent_models += 1;
                }
                _ => {}
            }
        }
    }
    if model_switches != 1 || subagent_models != 3 {
        return Err(format!(
            "expected one model switch and three subagent models, found {model_switches} and {subagent_models}"
        ));
    }
    Ok(())
}

#[test]
fn scarlett_gateway_record_does_not_alias_scarlett_model_provider() -> Result<(), String> {
    let fixture: Value = serde_json::from_str(FIXTURE).map_err(|error| error.to_string())?;
    let mut scenario = captured_scenario(&fixture, "model_provider_default_scarlett_gateway")?;
    assert_retired_scarlett_scenario(&scenario, RETIRED_SCARLETT_PROVIDER)?;
    add_user_credential(&mut scenario, "anthropic")?;
    rewrite_model_calls(&mut scenario, "anthropic/claude-fable-5")?;
    replay(&scenario)
}

#[test]
fn scarlett_gateway_record_does_not_select_a_default_model() -> Result<(), String> {
    let fixture: Value = serde_json::from_str(FIXTURE).map_err(|error| error.to_string())?;
    let mut scenario = captured_scenario(&fixture, "model_gateway_credential_default")?;
    assert_retired_scarlett_scenario(&scenario, "other")?;
    rewrite_model_calls(&mut scenario, "other/model")?;
    replay(&scenario)
}

#[test]
fn captured_start_coordinator_decisions_match() -> Result<(), String> {
    let fixture: Value = serde_json::from_str(FIXTURE).map_err(|e| e.to_string())?;
    let header = fixture
        .get("capturedFrom")
        .ok_or("capturedFrom header missing")?;
    for key in ["file", "package", "version", "runtime", "driver"] {
        if header.get(key).and_then(Value::as_str).is_none() {
            return Err(format!("capturedFrom.{key} missing"));
        }
    }
    let scenarios = fixture
        .get("scenarios")
        .and_then(Value::as_array)
        .ok_or("scenarios missing")?;
    if scenarios.len() != CAPTURED_SCENARIOS {
        return Err(format!(
            "{} scenarios, expected {CAPTURED_SCENARIOS}",
            scenarios.len()
        ));
    }
    let failures: Vec<String> = scenarios
        .iter()
        .filter_map(|scenario| {
            let name = scenario.get("name").and_then(Value::as_str).unwrap_or("?");
            if RETIRED_SCARLETT_CAPTURE_SCENARIOS.contains(&name) {
                return None;
            }
            replay(scenario).err().map(|why| format!("{name}: {why}"))
        })
        .collect();
    if failures.is_empty() {
        Ok(())
    } else {
        Err(format!(
            "{} of {} scenarios diverge:\n{}",
            failures.len(),
            scenarios.len(),
            failures.join("\n")
        ))
    }
}
