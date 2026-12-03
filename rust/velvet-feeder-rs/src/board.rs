use anyhow::{Result, bail};
use serde::Deserialize;
use serde_json::{Map, Value, json};

use crate::effects::{Effects, log};
use crate::model::{LEGACY, MODELS, PROJECT};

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
    default_model_id: Option<String>,
    model_scope: Option<String>,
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

pub(crate) struct Ready {
    pub models: Vec<&'static str>,
    pub default_model: Option<String>,
    pub legacy: bool,
}

pub(crate) fn reconcile(io: &Effects) -> Result<Ready> {
    let Catalog { models } = io.get("/web/config/models")?;
    let Projects { projects } = io.get("/web/factory/projects")?;
    let Some(project) = projects.iter().find(|project| project.id == PROJECT) else {
        bail!("The shared velvet-ballistics Work board does not exist");
    };
    let models: Vec<_> = MODELS
        .into_iter()
        .filter(|id| models.iter().any(|model| model.id == *id))
        .collect();
    let default = models
        .iter()
        .copied()
        .find(|id| Some(*id) == project.default_model_id.as_deref())
        .or_else(|| models.first().copied());
    if let Some(default) = default
        && (project.default_model_id.as_deref() != Some(default)
            || project.model_scope.as_deref() != Some("factory"))
    {
        io.patch(
            &path(""),
            &json!({"defaultModelId": default, "modelScope": "factory"}),
        )?;
    }
    repository(io)?;
    board(io)?;
    intake(io)?;
    Ok(Ready {
        models,
        default_model: default
            .map(str::to_owned)
            .or_else(|| project.default_model_id.clone()),
        legacy: projects.iter().any(|project| project.id == LEGACY),
    })
}

pub(crate) fn path(suffix: &str) -> String {
    format!("/web/factory/projects/{PROJECT}{suffix}")
}

fn repository(io: &Effects) -> Result<()> {
    let path = path("/environment");
    let EnvironmentResponse { environment } = io.get(&path)?;
    if environment.repositories.is_empty() {
        bail!("The shared Work board has no linked repository");
    }
    let stale: Vec<_> = environment.repositories.into_iter()
        .filter(|repo| repo.setup_command.as_deref() != Some(JJ_SETUP))
        .map(|repo| json!({"projectRepositoryId": repo.project_repository_id, "setupCommand": JJ_SETUP})).collect();
    if !stale.is_empty() {
        io.patch(&path, &json!({"repositories": stale}))?;
        log(format_args!("repository: JJ setup set on {PROJECT}"));
    }
    Ok(())
}

fn board(io: &Effects) -> Result<()> {
    let path = path("/boards/work");
    let BoardResponse { board } = io.get(&path)?;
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
            &path,
            &json!({"name": board.name, "description": board.description,
            "phases": phases, "expectedRevision": board.revision}),
        )?;
        log(format_args!("board: {PROJECT} work policy applied"));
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

fn intake(io: &Effects) -> Result<()> {
    let collection = path("/intake-routes");
    let RouteResponse { intake_routes } = io.get(&collection)?;
    for route in intake_routes.into_iter().filter(|route| {
        matches!(
            route.name.as_str(),
            "Pull requests go to Review" | "Pull requests from outside authors wait in Intake"
        )
    }) {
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
        io.patch(&format!("{collection}/{}", route.id), &body)?;
        log(format_args!(
            "intake: \"{}\" files only pull requests no Factory card opened",
            route.name
        ));
    }
    Ok(())
}
