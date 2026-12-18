use anyhow::{Result, anyhow};
use serde::Deserialize;
use serde_json::{Map, Value, json};

use crate::effects::{Effects, log};
use crate::model::PROJECT;

const JJ_SETUP: &str = r#"set -e; [ -d .jj ] || jj git init --colocate >/dev/null; test "$(jj root)" = "$(git rev-parse --show-toplevel)""#;
const MAX_RUNS: u64 = 50;
const PLAN_INSTRUCTIONS: &str = concat!(
    "Load rust-contract first: model the domain types, typestates, preconditions, postconditions, invariants and ",
    "error taxonomy this bead needs. Then load test-planner and plan the unit, Given/When/Then, proptest and mutation ",
    "tests that prove that contract. Load explore to map the files, APIs and risks. Add context skills only when the ",
    "bead needs them: proof-planner then proof-plan-reviewer (Verus, Kani, Flux, Loom, fuzzing), async-rust-reviewer ",
    "(tokio), fjall (storage), scott-ddd-refactor (DDD). Write the plan with EARS requirements, the contract, atomic ",
    "phased tasks with acceptance criteria and verification commands, and the test plan. Do not run planner.nu or ",
    "create beads. Submit the plan with submit_plan."
);
const EXECUTE_INSTRUCTIONS: &str = concat!(
    "Implement the approved contract to the standard review enforces: load functional-rust and holzman-rust. Load ",
    "test-writer and write every test the plan names, each able to fail on a plausible bug. Add context skills only ",
    "when the change needs them: async-rust-reviewer, proof-to-implementation then proof-writer, verus, kani, flux-rs, ",
    "loom, miri, rust-fuzzer, fjall, moon-v2. Run every gate and verification command the plan names; follow AGENTS.md ",
    "gates. No unwrap or panic in production code. Back from review with changes requested: fix every Blocking ",
    "finding in the pull request review and push to the same branch. After opening or updating the pull request you ",
    "must report outcome \"review\"; a run that ends without it leaves the card parked."
);
const PLAN_OBJECTIVE: &str = concat!(
    "The plan is done when its plan file is written and covers this card completely: the contract ",
    "(preconditions, postconditions, invariants, error cases); EARS requirements, including at least one ",
    "unwanted-behaviour requirement; the files to change and the change to each; a test plan with unit, ",
    "Given/When/Then scenario and property tests where invariants apply, including a happy and an error path; ",
    "acceptance criteria each mapped to a test or command; phased tasks, each atomic and independently ",
    "verifiable; risks and assumptions. Continue while any of that is missing. Met once submit_plan has been ",
    "called with that file."
);
const REVIEW_INSTRUCTIONS: &str = concat!(
    "Load functional-rust and holzman-rust (the code standard), test-reviewer (tests must catch plausible bugs, not ",
    "restate the code) and black-hat-reviewer (parity with the approved contract, evidence for every claim). Add ",
    "context skills when the change needs them: async-rust-reviewer, proof-reviewer or verus-reviewer. Review the ",
    "pull request head against the approved plan and acceptance criteria; run the tests and mutate the changed logic ",
    "at least once. Request changes for any unproven claim, a test a mutation survives, unwrap or panic in production ",
    "code, or a failed gate. Record the verdict with factory_record_review_verdict on the head SHA you reviewed; that ",
    "call is required before any outcome. Request changes: record it, then report outcome \"changes\" so the card ",
    "returns to Building. Approve only when every check passes: record approve and report no outcome."
);
const REVIEW_OBJECTIVE: &str = concat!(
    "Done when this pull request head has been reviewed and factory_record_review_verdict has been called for ",
    "that head SHA. Request changes: the card was reported to Building with the outcome changes. Approve: the ",
    "verdict is approve and no outcome was reported. Continue while the verdict call is missing."
);
const PHASE_FIELDS: [&str; 11] = [
    "key",
    "name",
    "description",
    "kind",
    "runner",
    "nextPhases",
    "autoStart",
    "autoStartWhen",
    "exitTool",
    "tools",
    "outcomes",
];

type Object = Map<String, Value>;

#[derive(Deserialize)]
struct Catalog {
    models: Vec<Model>,
}
#[derive(Deserialize)]
struct Model {
    id: String,
}
#[derive(Deserialize)]
struct Projects {
    projects: Vec<Project>,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Project {
    id: String,
    name: String,
    default_model_id: Option<String>,
    model_scope: Option<String>,
}
#[derive(Deserialize)]
struct Connections {
    connections: Vec<Connection>,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Connection {
    integration_id: String,
    installation_id: String,
    repositories: Option<Vec<ConnectionRepository>>,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ConnectionRepository {
    repository_id: String,
}
#[derive(Deserialize)]
struct ProjectResponse {
    project: Project,
}
#[derive(Deserialize)]
struct ConnectionResponse {
    connection: CreatedConnection,
}
#[derive(Deserialize)]
struct CreatedConnection {
    id: String,
}
#[derive(Deserialize)]
struct BoardResponse {
    board: Board,
}
#[derive(Deserialize)]
struct Board {
    name: String,
    description: Option<String>,
    revision: u64,
    phases: Vec<Object>,
}
#[derive(Deserialize)]
struct EnvironmentResponse {
    environment: Environment,
}
#[derive(Deserialize)]
struct Environment {
    repositories: Vec<Repository>,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Repository {
    project_repository_id: String,
    setup_command: Option<String>,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RouteResponse {
    intake_routes: Vec<Route>,
}
#[derive(Deserialize)]
struct Route {
    id: String,
    name: String,
    enabled: bool,
    revision: u64,
    when: Option<Value>,
}

pub(crate) struct ReadyLane {
    pub key: &'static str,
    pub project_id: String,
}

struct Lane {
    key: &'static str,
    name: &'static str,
    model_prefix: &'static str,
    files_pull_requests: bool,
}

const LANES: [Lane; 2] = [
    Lane {
        key: "5090",
        name: "velvet-ballistics",
        model_prefix: "local-5090/",
        files_pull_requests: true,
    },
    Lane {
        key: "3090",
        name: "velvet-ballistics · 3090",
        model_prefix: "local-3090/",
        files_pull_requests: false,
    },
];

const PULL_REQUEST_ROUTES: [&str; 2] = [
    "Pull requests go to Review",
    "Pull requests from outside authors wait in Intake",
];

struct BaseConnection {
    integration_id: String,
    installation_id: String,
    repository_id: String,
}

fn missing_repository_error() -> anyhow::Error {
    anyhow!("The base velvet-ballistics project has no linked repository")
}

pub(crate) fn reconcile(io: &Effects) -> Result<Vec<ReadyLane>> {
    let Catalog { models } = io.get("/web/config/models")?;
    let Projects { projects } = io.get("/web/factory/projects")?;
    let Connections { connections } = io.get(&path(PROJECT, "/source-control-connections"))?;
    let base = connections
        .iter()
        .find(|connection| {
            connection
                .repositories
                .as_ref()
                .is_some_and(|repos| !repos.is_empty())
        })
        .and_then(|connection| {
            connection
                .repositories
                .as_ref()
                .and_then(|repos| repos.first())
                .map(|repo| BaseConnection {
                    integration_id: connection.integration_id.clone(),
                    installation_id: connection.installation_id.clone(),
                    repository_id: repo.repository_id.clone(),
                })
        });
    let Some(base) = base else {
        return Err(missing_repository_error());
    };
    LANES
        .iter()
        .filter_map(|lane| {
            let model_id = models
                .iter()
                .map(|model| model.id.as_str())
                .filter(|id| id.starts_with(lane.model_prefix))
                .max();
            model_id.map(|model_id| (lane, model_id))
        })
        .map(|(lane, model_id)| {
            let project = match projects.iter().find(|project| project.name == lane.name) {
                Some(project) => {
                    if project.default_model_id.as_deref() != Some(model_id) {
                        io.patch(
                            &path(&project.id, ""),
                            &json!({"defaultModelId": model_id, "modelScope": "factory"}),
                        )?;
                        log(format_args!("lane {}: model -> {model_id}", lane.key));
                    } else if project.model_scope.as_deref() != Some("factory") {
                        io.patch(&path(&project.id, ""), &json!({"modelScope": "factory"}))?;
                        log(format_args!("lane {}: model scope -> factory", lane.key));
                    }
                    project.id.clone()
                }
                None => {
                    let ProjectResponse { project } = io.post(
                        "/web/factory/projects",
                        Some(&json!({
                            "name": lane.name,
                            "defaultModelId": model_id,
                            "modelScope": "factory"
                        })),
                    )?;
                    log(format_args!(
                        "lane {}: created project {} on {model_id}",
                        lane.key, project.id
                    ));
                    project.id
                }
            };
            repository(io, &project, &base)?;
            board(io, &project)?;
            intake(io, &project, lane)?;
            Ok(ReadyLane {
                key: lane.key,
                project_id: project,
            })
        })
        .collect()
}

pub(crate) fn path(project_id: &str, suffix: &str) -> String {
    format!("/web/factory/projects/{project_id}{suffix}")
}

fn repository(io: &Effects, project_id: &str, base: &BaseConnection) -> Result<()> {
    let environment_path = path(project_id, "/environment");
    let EnvironmentResponse { environment } = io.get(&environment_path)?;
    if environment.repositories.is_empty() {
        let ConnectionResponse { connection } = io.post(
            &path(project_id, "/source-control-connections"),
            Some(&json!({
                "integrationId": base.integration_id,
                "installationId": base.installation_id
            })),
        )?;
        io.post::<Value>(
            &path(
                project_id,
                &format!("/source-control-connections/{}/repositories", connection.id),
            ),
            Some(&json!({"repositoryId": base.repository_id, "setupCommand": JJ_SETUP})),
        )?;
        log(format_args!("repository: linked to {project_id}"));
        return Ok(());
    }
    let stale: Vec<_> = environment
        .repositories
        .into_iter()
        .filter(|repo| repo.setup_command.as_deref() != Some(JJ_SETUP))
        .map(|repo| {
            json!({"projectRepositoryId": repo.project_repository_id, "setupCommand": JJ_SETUP})
        })
        .collect();
    if !stale.is_empty() {
        io.patch(&environment_path, &json!({"repositories": stale}))?;
        log(format_args!("repository: JJ setup set on {project_id}"));
    }
    Ok(())
}
fn board(io: &Effects, project_id: &str) -> Result<()> {
    let board_path = path(project_id, "/boards/work");
    let BoardResponse { board } = io.get(&board_path)?;
    let mut changed = false;
    let phases: Vec<_> = board
        .phases
        .into_iter()
        .map(|phase| {
            let mut target = Object::new();
            for field in ["key", "kind"].into_iter().chain(PHASE_FIELDS) {
                if let Some(value) = phase.get(field).cloned() {
                    target.insert(field.into(), value);
                }
            }
            unattended(&mut target);
            changed |= PHASE_FIELDS
                .iter()
                .any(|field| target.get(*field) != phase.get(*field));
            target
        })
        .collect();
    if changed {
        io.patch(
            &board_path,
            &json!({"name": board.name, "description": board.description,
            "phases": phases, "expectedRevision": board.revision}),
        )?;
        log(format_args!("board: {project_id} work policy applied"));
    }
    Ok(())
}

fn unattended(phase: &mut Object) {
    if phase.get("kind").and_then(Value::as_str) == Some("working") {
        phase.insert("autoStart".into(), Value::Bool(true));
    }
    if let Some(tool) = phase.get_mut("exitTool").and_then(Value::as_object_mut)
        && tool.get("id").and_then(Value::as_str) == Some("submit_plan")
    {
        tool.insert("autoApprove".into(), Value::Bool(true));
    }
    let (instructions, objective) = match phase.get("key").and_then(Value::as_str) {
        Some("planning") => (PLAN_INSTRUCTIONS, Some(PLAN_OBJECTIVE)),
        Some("execute") => (EXECUTE_INSTRUCTIONS, None),
        Some("pr-review") => (REVIEW_INSTRUCTIONS, Some(REVIEW_OBJECTIVE)),
        _ => return,
    };
    let Some(runner) = phase.get_mut("runner").and_then(Value::as_object_mut) else {
        return;
    };
    runner.insert("instructions".into(), instructions.into());
    if let Some(objective) = objective {
        runner.insert(
            "goal".into(),
            json!({"objective": objective, "maxRuns": MAX_RUNS}),
        );
    } else if let Some(goal) = runner.get_mut("goal").and_then(Value::as_object_mut) {
        let limit = goal
            .get("maxRuns")
            .and_then(Value::as_u64)
            .unwrap_or_default()
            .max(MAX_RUNS);
        goal.insert("maxRuns".into(), limit.into());
    }
    if instructions == REVIEW_INSTRUCTIONS {
        phase.insert(
            "outcomes".into(),
            json!([
                {"key":"changes","label":"Changes requested: back to Building","to":"execute"},
                {"key":"rest","label":"Needs a person before review can go on","to":"intake"},
                {"key":"done","label":"Merged or closed","to":"done"},
                {"key":"cancel","label":"Not worth reviewing","to":"canceled"}
            ]),
        );
    }
}

fn intake(io: &Effects, project_id: &str, lane: &Lane) -> Result<()> {
    let collection = path(project_id, "/intake-routes");
    let RouteResponse { intake_routes } = io.get(&collection)?;
    for route in intake_routes
        .into_iter()
        .filter(|route| PULL_REQUEST_ROUTES.contains(&route.name.as_str()))
    {
        let route_path = format!("{collection}/{}", route.id);
        if !lane.files_pull_requests {
            if route.enabled {
                io.patch(
                    &route_path,
                    &json!({"enabled": false, "expectedRevision": route.revision}),
                )?;
                log(format_args!(
                    "intake: \"{}\" disabled on lane {}",
                    route.name, lane.key
                ));
            }
            continue;
        }
        let gate = json!({"field":"pullRequest.fromFactory", "operator":"equals", "value":false});
        let is_source = |node: &Value| {
            node.get("field").and_then(Value::as_str) == Some("pullRequest.fromFactory")
        };
        let and = route
            .when
            .as_ref()
            .filter(|when| when.get("operator").and_then(Value::as_str) == Some("AND"))
            .and_then(|when| when.get("conditions"))
            .and_then(Value::as_array);
        let gated = and.is_some_and(|conditions| {
            conditions.iter().filter(|node| is_source(node)).count() == 1
                && conditions.iter().any(|node| {
                    is_source(node)
                        && node.get("operator").and_then(Value::as_str) == Some("equals")
                        && node.get("value").and_then(Value::as_bool) == Some(false)
                })
        });
        if route.enabled && gated {
            continue;
        }
        let body = if gated {
            json!({"enabled": true, "expectedRevision": route.revision})
        } else {
            let mut conditions = match and {
                Some(nodes) => nodes
                    .iter()
                    .filter(|node| !is_source(node))
                    .cloned()
                    .collect(),
                None => route.when.into_iter().collect::<Vec<_>>(),
            };
            conditions.push(gate);
            json!({"enabled":true, "when":{"operator":"AND", "conditions":conditions}, "expectedRevision":route.revision})
        };
        io.patch(&route_path, &body)?;
        log(format_args!(
            "intake: \"{}\" files only pull requests no Factory card opened, on lane {}",
            route.name, lane.key
        ));
    }
    Ok(())
}

#[cfg(test)]
mod error_recording_tests {
    use super::missing_repository_error;

    #[test]
    fn missing_base_repository_matches_node_recording() -> Result<(), Box<dyn std::error::Error>> {
        let cases: serde_json::Value =
            serde_json::from_str(include_str!("../../parity/velvet-error-recordings.json"))?;
        let expected = cases["ready_lanes_no_repository"]["message"]
            .as_str()
            .ok_or_else(|| std::io::Error::other("recorded message"))?;
        assert_eq!(missing_repository_error().to_string(), expected);
        Ok(())
    }
}
