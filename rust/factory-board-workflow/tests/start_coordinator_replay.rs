//! Replays journals captured from the original start coordinator
//! (`start-coordinator.js`). The coordinator's collaborators are fakes fed
//! with the captured answers; the memory resource decisions and error
//! conditions come from this crate.

use std::cell::RefCell;

use factory_board_workflow::start_coordinator::{
    BoardEngine, BoardsLoader, CredentialsPrimer, FactoryStorage, Intake, PrepareInput,
    SessionController, SessionHydrator, SessionModelResolver, StartCoordinator,
};
use serde_json::Value;

const CAPTURE: &str = include_str!("fixtures/start_coordinator_capture.json");

/// Extract the expected memory resource from the captured createSession call.
fn expected_resource(scenario: &Value) -> Option<String> {
    for call in scenario["controllerCalls"].as_array()? {
        if call["prop"].as_str()? == "createSession" {
            return call["args"]["resourceId"].as_str().map(|s| s.to_string());
        }
    }
    None
}

/// Extract the expected error from the captured scenario.
fn expected_error(scenario: &Value) -> Option<String> {
    let error = scenario.get("error")?;
    error["message"].as_str().map(|s| s.to_string())
}

/// Fake controller that returns the captured thread result and records createSession calls.
struct FakeController {
    thread_result: Option<Value>,
    calls: RefCell<Vec<String>>,
    last_create_session: RefCell<Option<Value>>,
}

impl SessionController for FakeController {
    fn query_thread_by_id(&self, thread_id: &str) -> Result<Option<Value>, String> {
        self.calls
            .borrow_mut()
            .push(format!("queryThreadById:{}", thread_id));
        Ok(self.thread_result.clone())
    }

    fn create_session(&self, config: &Value) -> Result<Value, String> {
        self.calls
            .borrow_mut()
            .push(format!("createSession:{}", config["resourceId"]));
        *self.last_create_session.borrow_mut() = Some(config.clone());
        Ok(Value::Null)
    }
}

/// Fake storage that provides the captured session and repository data.
struct FakeStorage;

impl FactoryStorage for FakeStorage {
    fn get_session(&self, _org_id: &str, session_id: &str) -> Result<Option<Value>, String> {
        Ok(Some(serde_json::json!({
            "sessionId": session_id,
            "orgId": "org-1",
            "userId": "user-1",
            "projectRepositoryId": "repo-1",
            "branch": "main"
        })))
    }

    fn get_project_repository(&self, _org_id: &str, _id: &str) -> Result<Option<Value>, String> {
        Ok(Some(
            serde_json::json!({ "connectionId": "conn-1", "repositoryId": "gh-repo-1" }),
        ))
    }

    fn get_connection(&self, _org_id: &str, _id: &str) -> Result<Option<Value>, String> {
        Ok(Some(
            serde_json::json!({ "factoryProjectId": "project-123", "integrationId": "github" }),
        ))
    }

    fn get_repository(&self, _org_id: &str, _id: &str) -> Result<Option<Value>, String> {
        Ok(Some(serde_json::json!({ "slug": "org/repo" })))
    }

    fn get_work_item(&self, _org_id: &str, _id: &str) -> Result<Option<Value>, String> {
        Ok(None)
    }

    fn prepare_run_start(&self, _input: &Value) -> Result<Value, String> {
        Ok(serde_json::json!({
            "item": { "id": "item-1", "revision": 1, "stages": ["to-do"] },
            "binding": { "id": "binding-1" },
            "pendingStart": { "status": "pending" },
            "replayed": false
        }))
    }

    fn mark_pending_start(&self, _binding_id: &str, _status: &str) -> Result<(), String> {
        Ok(())
    }
}

/// Fake intake that provides the captured repository resolution.
struct FakeIntake;

impl Intake for FakeIntake {
    fn resolve_repository(&self, _input: &Value) -> Result<Value, String> {
        Ok(serde_json::json!({
            "status": "linked",
            "projectRepositoryId": "repo-1",
            "slug": "org/repo"
        }))
    }
}

/// Fake board engine that accepts moves.
struct FakeBoardEngine;

impl BoardEngine for FakeBoardEngine {
    fn request_move(&self, _request: &Value) -> Result<Value, String> {
        Ok(serde_json::json!({ "status": "accepted", "revision": 2 }))
    }
}

/// Fake boards loader.
struct FakeBoardsLoader;

impl BoardsLoader for FakeBoardsLoader {
    fn load(&self, _request: &Value) -> Result<Value, String> {
        Ok(serde_json::json!({}))
    }
}

/// Fake credentials primer.
struct FakeCredentialsPrimer;

impl CredentialsPrimer for FakeCredentialsPrimer {
    fn prime(&self, _input: &Value) -> Result<(), String> {
        Ok(())
    }
}

/// Fake session hydrator.
struct FakeSessionHydrator;

impl SessionHydrator for FakeSessionHydrator {
    fn hydrate(&self, _session: &Value, _input: &Value) -> Result<(), String> {
        Ok(())
    }
}

/// Fake model resolver.
struct FakeModelResolver;

impl SessionModelResolver for FakeModelResolver {
    fn resolve(&self, _input: &Value) -> Result<Value, String> {
        Ok(serde_json::json!({
            "modelScope": "project",
            "modelId": "claude-3-sonnet"
        }))
    }
}

/// Run a captured scenario through the Rust coordinator and check the result.
fn run_scenario(scenario: &Value) -> Result<(), String> {
    let name = scenario["name"].as_str().unwrap_or("unknown");
    let thread_result = scenario["threadResult"]
        .as_object()
        .map(|o| serde_json::to_value(o).unwrap_or(Value::Null));

    // Map JS thread results to Rust format
    let rust_thread_result = match thread_result {
        Some(Value::Object(ref obj)) => {
            if obj.contains_key("resourceId") {
                Some(serde_json::json!({
                    "resourceId": obj["resourceId"]
                }))
            } else {
                None
            }
        }
        Some(Value::Null) => None,
        _ => None,
    };

    let controller = FakeController {
        thread_result: rust_thread_result,
        calls: RefCell::new(vec![]),
        last_create_session: RefCell::new(None),
    };

    let coordinator = StartCoordinator {
        controller: &controller,
        storage: &FakeStorage,
        board_engine: Some(&FakeBoardEngine),
        intake: &FakeIntake,
        boards_loader: Some(&FakeBoardsLoader),
        credentials_primer: &FakeCredentialsPrimer,
        session_hydrator: &FakeSessionHydrator,
        model_resolver: Some(&FakeModelResolver),
        context_models: None,
    };

    // Build input from captured scenario
    let input = match scenario["input"].as_object() {
        Some(obj) => PrepareInput {
            org_id: obj["orgId"].as_str().unwrap_or("org-1").to_string(),
            user_id: obj["userId"].as_str().unwrap_or("user-1").to_string(),
            factory_project_id: obj["factoryProjectId"]
                .as_str()
                .unwrap_or("project-123")
                .to_string(),
            session_id: obj["sessionId"]
                .as_str()
                .unwrap_or("session-test")
                .to_string(),
            work_item: scenario["input"]["workItem"].clone(),
            role: obj["role"].as_str().unwrap_or("develop").to_string(),
            model_scope: obj["modelScope"].as_str().unwrap_or("project").to_string(),
            default_model_id: obj["defaultModelId"]
                .as_str()
                .unwrap_or("claude-3-sonnet")
                .to_string(),
            thread_title: obj["threadTitle"]
                .as_str()
                .unwrap_or("Test thread")
                .to_string(),
            kickoff_key: obj["kickoffKey"]
                .as_str()
                .unwrap_or("kickoff-1")
                .to_string(),
            destination_stage: obj["destinationStage"].as_str().map(|s| s.to_string()),
            started_by: obj["startedBy"].as_str().map(|s| s.to_string()),
            request_context: None,
        },
        None => {
            return Err(format!("scenario {} has no input", name));
        }
    };

    let result = coordinator.prepare(&input);

    // Check expected error
    if let Some(expected_err) = expected_error(scenario) {
        match result {
            Err(actual_err) => {
                if !actual_err.contains(&expected_err) {
                    return Err(format!(
                        "scenario {}: expected error containing '{}' but got '{}'",
                        name, expected_err, actual_err
                    ));
                }
            }
            Ok(_) => {
                return Err(format!("scenario {}: expected error but got success", name));
            }
        }
    } else if let Some(expected_resource) = expected_resource(scenario) {
        match result {
            Ok(output) => {
                if output.resource_id != expected_resource {
                    return Err(format!(
                        "scenario {}: expected resource '{}' but got '{}'",
                        name, expected_resource, output.resource_id
                    ));
                }
            }
            Err(err) => {
                return Err(format!(
                    "scenario {}: expected success but got error: {}",
                    name, err
                ));
            }
        }
    }

    Ok(())
}

#[test]
fn captured_memory_resource_decisions_match() -> Result<(), String> {
    let scenarios: Vec<Value> =
        serde_json::from_str(CAPTURE).map_err(|e| format!("failed to parse capture: {}", e))?;

    let mut passed = 0;
    let mut failed = 0;

    for scenario in scenarios {
        let name = scenario["name"].as_str().unwrap_or("unknown");
        match run_scenario(&scenario) {
            Ok(()) => {
                passed += 1;
            }
            Err(err) => {
                failed += 1;
                eprintln!("FAILED {}: {}", name, err);
            }
        }
    }

    println!("Captured scenarios: {} passed, {} failed", passed, failed);

    if failed > 0 {
        return Err(format!("{} scenarios failed", failed));
    }

    Ok(())
}
