use std::collections::HashMap;
use std::error::Error;

use scarlett_runtime::boards::Board;
use scarlett_runtime::boards::decl::{
    BoardDecl, ExitToolDecl, Flag, OutcomeDecl, PhaseDecl, RunnerDecl, SourceClosedDecl,
};
use scarlett_runtime::processors::js::Thrown;
use scarlett_runtime::processors::work_item::{
    SessionAddress, WorkItemInput, WorkItemRunBinding, WorkItemStore, compute_state_signal,
};
use serde_json::{Value, json};

const VECTORS: &str = include_str!("vectors/work-item-vectors.json");

fn text(value: &Value, key: &str) -> Option<String> {
    value.get(key).and_then(Value::as_str).map(str::to_owned)
}

fn rows<'a>(world: &'a Value, key: &str) -> &'a [Value] {
    world
        .get(key)
        .and_then(Value::as_array)
        .map_or(&[], Vec::as_slice)
}

fn phase(name: &str, kind: &str, next: &[&str]) -> PhaseDecl {
    PhaseDecl {
        name: Some(name.to_owned()),
        kind: kind.to_owned(),
        next_phases: next.iter().map(|key| (*key).to_owned()).collect(),
        ..PhaseDecl::default()
    }
}

fn outcome(key: &str, label: &str, to: &str) -> OutcomeDecl {
    OutcomeDecl {
        key: key.to_owned(),
        label: Some(label.to_owned()),
        to: to.to_owned(),
    }
}

fn runner(skill: &str, context: &str) -> Option<RunnerDecl> {
    Some(RunnerDecl {
        context: Some(context.to_owned()),
        skill: Some(skill.to_owned()),
        ..RunnerDecl::default()
    })
}

fn work_board() -> Result<Board, Box<dyn Error>> {
    let mut planning = phase(
        "Planning",
        "working",
        &["execute", "intake", "done", "canceled"],
    );
    planning.runner = runner("factory-plan", "work");
    planning.exit_tool = Some(ExitToolDecl {
        id: "submit_plan".to_owned(),
        auto_approve: Some(Flag::Bool(false)),
        ..ExitToolDecl::default()
    });
    planning.outcomes = Some(vec![
        outcome("advance", "Plan approved", "execute"),
        outcome("rest", "Needs a person before planning can go on", "intake"),
        outcome("done", "Already done; nothing to build", "done"),
        outcome("cancel", "Not worth doing", "canceled"),
    ]);

    let mut building = phase(
        "Building",
        "working",
        &["pr-review", "planning", "done", "canceled"],
    );
    building.runner = runner("factory-build", "work");
    building.outcomes = Some(vec![
        outcome("review", "Change request opened for review", "pr-review"),
        outcome("replan", "The plan proved wrong", "planning"),
        outcome("done", "Nothing left to change", "done"),
        outcome("cancel", "Not worth doing", "canceled"),
    ]);

    let mut review = phase(
        "Review",
        "working",
        &["intake", "planning", "execute", "done", "canceled"],
    );
    review.runner = runner("factory-review", "review");
    review.tools = Some(vec![
        "factory_record_review_verdict".to_owned(),
        "factory_review_source".to_owned(),
    ]);

    let decl = BoardDecl {
        id: "work".to_owned(),
        name: Some("Work".to_owned()),
        title: None,
        description: None,
        transition_policy: None,
        initial_phase: "intake".to_owned(),
        source_closed: Some(SourceClosedDecl {
            completed: "done".to_owned(),
            canceled: "canceled".to_owned(),
        }),
        phases: vec![
            (
                "intake".to_owned(),
                phase(
                    "Intake",
                    "resting",
                    &["planning", "pr-review", "done", "canceled"],
                ),
            ),
            ("planning".to_owned(), planning),
            ("execute".to_owned(), building),
            ("pr-review".to_owned(), review),
            ("done".to_owned(), phase("Done", "terminal", &["pr-review"])),
            (
                "canceled".to_owned(),
                phase("Canceled", "terminal", &["intake", "pr-review"]),
            ),
        ],
        tools: None,
        events: None,
    };
    Ok(Board::define(&decl)?)
}

struct Fake<'a> {
    world: &'a Value,
}

impl WorkItemStore for Fake<'_> {
    fn run_binding_by_session(
        &self,
        address: &SessionAddress,
    ) -> Result<Option<WorkItemRunBinding>, Thrown> {
        Ok(rows(self.world, "runBindings")
            .iter()
            .find(|row| {
                text(row, "sessionId").as_deref() == Some(address.session_id.as_str())
                    && text(row, "threadId").as_deref() == Some(address.thread_id.as_str())
            })
            .map(|row| WorkItemRunBinding {
                id: text(row, "id").unwrap_or_default(),
                org_id: text(row, "orgId").unwrap_or_default(),
                work_item_id: text(row, "workItemId").unwrap_or_default(),
                session_id: text(row, "sessionId").unwrap_or_default(),
                thread_id: text(row, "threadId").unwrap_or_default(),
                factory_project_id: text(row, "factoryProjectId").unwrap_or_default(),
                branch: text(row, "branch").unwrap_or_default(),
                active: text(row, "status").as_deref() == Some("active"),
            }))
    }

    fn work_item(&self, org_id: &str, id: &str) -> Result<Option<Value>, Thrown> {
        Ok(rows(self.world, "workItems")
            .iter()
            .find(|row| {
                text(row, "orgId").as_deref() == Some(org_id)
                    && text(row, "id").as_deref() == Some(id)
            })
            .cloned())
    }

    fn boards(&self, _binding: &WorkItemRunBinding) -> Result<HashMap<String, Board>, Thrown> {
        let mut boards = HashMap::new();
        boards.insert("work".to_owned(), work_board().map_err(|_| Thrown)?);
        Ok(boards)
    }
}

fn same_json(got: &Value, want: &Value) -> bool {
    format!("{got}") == format!("{want}")
}

#[test]
fn work_item_vectors_match_dist() -> Result<(), Box<dyn Error>> {
    let vectors: Value = serde_json::from_str(VECTORS)?;
    let cases = vectors["cases"].as_array().ok_or("no cases")?;
    assert!(!cases.is_empty());
    for case in cases {
        let name = case["name"].as_str().unwrap_or_default();
        let fake = Fake {
            world: &case["world"],
        };
        let mut last_key: Option<String> = None;
        for call in case["calls"].as_array().ok_or("calls")? {
            let controller = &call["controller"];
            let address = if controller.is_null() {
                None
            } else {
                Some(SessionAddress {
                    factory_project_id: text(controller, "factoryProjectId").unwrap_or_default(),
                    thread_id: text(controller, "threadId").unwrap_or_default(),
                    resource_id: text(controller, "resourceId").unwrap_or_default(),
                    session_id: text(controller, "sessionId").unwrap_or_default(),
                })
            };
            let steps: &[Value] = call
                .get("steps")
                .and_then(Value::as_array)
                .map_or(&[], Vec::as_slice);
            let previous_value = last_key.clone().map(Value::String);
            let input = WorkItemInput {
                address,
                has_base: call["hasBase"].as_bool() == Some(true),
                previous: previous_value.as_ref(),
                steps,
                public_origin: None,
            };
            let got = match compute_state_signal(&fake, &input) {
                Err(_) => json!({ "threw": true }),
                Ok(None) => Value::Null,
                Ok(Some(signal)) => signal.to_json(),
            };
            if let Some(key) = got.get("cacheKey").and_then(Value::as_str) {
                last_key = Some(key.to_owned());
            }
            let want = &call["signal"];
            if !same_json(&got, want) {
                return Err(format!("{name}: got {got}\nwant {want}").into());
            }
        }
    }
    Ok(())
}
