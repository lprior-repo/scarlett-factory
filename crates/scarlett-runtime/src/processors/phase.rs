use crate::boards::Board;
use crate::boards::flow::board_flow;
use crate::boards::phase::PhaseKind;
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};

use crate::processors::signal::{StateSnapshot, escape_text};

pub const STATE_ID: &str = "factory-phase";
const CONFIG_VERSION: &str = "factory-self-hosted-v1";

pub fn active_snapshot(
    board: &Board,
    item: &Value,
    binding_id: &str,
    role: &str,
    runtime: Option<(&str, &str)>,
) -> Option<StateSnapshot> {
    let stages = item.get("stages")?.as_array()?;
    if stages.len() != 1 {
        return None;
    }
    let stage = stages[0].as_str()?;
    let phase = board.phase(stage)?;
    if phase.kind != PhaseKind::Working || phase.role()? != role {
        return None;
    }
    let id = item.get("id")?.as_str()?;
    let title = item.get("title")?.as_str()?;
    let revision = item.get("revision")?.as_i64()?;
    if item
        .get("linkedItems")
        .is_some_and(|items| items.as_array().is_none_or(|items| !items.is_empty()))
    {
        return None;
    }
    let board_id = board.id();
    let phase_name_text = escape_text(&phase.name);
    let stage_text = escape_text(stage);
    let mut value = json!({
        "status": "active",
        "bindingId": binding_id,
        "itemId": id,
        "revision": revision,
        "stage": stage,
        "role": role,
        "configVersion": CONFIG_VERSION,
        "board": board_id,
    });
    if let Some((model_id, thinking_level)) = runtime {
        value["modelId"] = json!(model_id);
        value["thinkingLevel"] = json!(thinking_level);
    }
    let outcomes: Vec<(&str, &str, &str)> = if phase.outcomes.is_empty() {
        phase
            .next_phases
            .iter()
            .filter(|next| next.as_str() != stage)
            .map(|next| {
                (
                    next.as_str(),
                    board
                        .phase(next)
                        .map_or(next.as_str(), |target| target.name.as_str()),
                    next.as_str(),
                )
            })
            .collect()
    } else {
        phase
            .outcomes
            .iter()
            .map(|outcome| {
                (
                    outcome.key.as_str(),
                    outcome.label.as_str(),
                    outcome.to.as_str(),
                )
            })
            .collect()
    };
    let mut cache_value = value.clone();
    cache_value["linked"] = json!([]);
    if !outcomes.is_empty() {
        cache_value["outcomes"] = json!(outcomes);
    }
    let serialized = serde_json::to_vec(&cache_value).ok()?;
    let digest = Sha256::digest(serialized);
    let cache_key = format!("{digest:x}");
    let flow = board_flow(board);
    let next_text = if phase.next_phases.is_empty() {
        "none".to_owned()
    } else {
        phase
            .next_phases
            .iter()
            .map(|key| {
                format!(
                    "{} ({})",
                    escape_text(board.phase(key).map_or(key, |target| &target.name)),
                    escape_text(key)
                )
            })
            .collect::<Vec<_>>()
            .join("; ")
    };
    let phase_name = |key: &str| escape_text(board.phase(key).map_or(key, |target| &target.name));
    let completed = flow.completed.as_ref().map(|phase| phase.phase.as_str());
    let canceled = flow
        .canceled
        .as_ref()
        .map(|phase| phase.phase.as_str())
        .filter(|phase| Some(*phase) != completed);
    let flow_parts = [
        ("rest", Some(flow.initial_phase.as_str())),
        ("triage", flow.triage.as_deref()),
        ("build", flow.build.as_deref()),
        ("self-review", flow.self_review.as_deref()),
        ("pull request review", flow.pull_request_review.as_deref()),
        ("completed", completed),
        ("canceled", canceled),
    ]
    .into_iter()
    .filter_map(|(label, key)| key.map(|key| format!("{label}: {} ({key})", phase_name(key))))
    .collect::<Vec<_>>();
    let outcomes_text = if outcomes.is_empty() {
        String::new()
    } else {
        let labels = outcomes
            .iter()
            .map(|(key, label, to)| {
                format!(
                    "{}: {} → {}",
                    escape_text(key),
                    escape_text(label),
                    phase_name(to)
                )
            })
            .collect::<Vec<_>>()
            .join("; ");
        format!(
            "Outcomes: {labels}\nReport one with factory_report_outcome when this phase's work ends. Factory moves the card once your run ends; you never move it yourself.\n"
        )
    };
    let exit_text = phase.exit_tool.as_ref().map_or_else(String::new, |tool| {
        let tool_available = board
            .tools()
            .iter()
            .any(|candidate| candidate.name == tool.id);
        let next_step = if tool_available {
            "Its result moves the card."
        } else {
            "Then report an outcome with factory_report_outcome."
        };
        format!(
            "This phase ends when {} succeeds{}; until then the card stays here. {}\n",
            escape_text(&tool.id),
            if tool.id == "submit_plan" {
                " with an approved plan"
            } else {
                ""
            },
            next_step
        )
    });
    let contents = format!(
        "Factory {board_id} phase: {phase_name_text} ({stage_text})\nWork item: {} ({id})\nRole: {}\nRevision: {revision}\nConfig: {CONFIG_VERSION}\n{}Next phases: {next_text}\nBoard phases by part: {}\n{outcomes_text}{exit_text}",
        escape_text(title),
        escape_text(role),
        runtime.map_or_else(String::new, |(model, thinking)| format!(
            "Runtime: model={}, reasoning-setting={}\n",
            escape_text(model),
            escape_text(thinking)
        )),
        flow_parts.join("; ")
    );
    let mut attributes = Map::from_iter([
        ("status".to_owned(), json!("active")),
        ("board".to_owned(), json!(board_id)),
        ("stage".to_owned(), json!(stage)),
        ("role".to_owned(), json!(role)),
        ("revision".to_owned(), json!(revision)),
    ]);
    if let Some((model_id, thinking_level)) = runtime {
        attributes.insert("modelId".to_owned(), json!(model_id));
        attributes.insert("thinkingLevel".to_owned(), json!(thinking_level));
    }
    Some(StateSnapshot {
        id: STATE_ID,
        cache_key,
        tag_name: STATE_ID,
        contents,
        value: json!({"phase":value}),
        attributes: Some(attributes),
    })
}

#[cfg(test)]
mod tests {
    use crate::boards::{compile_stored_board, work_seed_with_triage};
    use serde_json::Value;

    use super::active_snapshot;

    #[test]
    fn captured_gitlab_authoring_phase_matches() -> Result<(), Box<dyn std::error::Error>> {
        let fixture: Value = serde_json::from_str(include_str!(
            "../../tests/processors/fixtures/gitlab-phase.json"
        ))?;
        let board = compile_stored_board(&work_seed_with_triage(), None)?;
        let snapshot = active_snapshot(
            &board,
            &fixture["item"],
            fixture["bindingId"].as_str().ok_or("missing binding id")?,
            fixture["role"].as_str().ok_or("missing role")?,
            None,
        )
        .ok_or("phase snapshot missing")?;
        assert_eq!(snapshot.to_json(), fixture["expected"]);

        let runtime_fixture: Value = serde_json::from_str(include_str!(
            "../../tests/processors/fixtures/gitlab-phase-runtime.json"
        ))?;
        let runtime_snapshot = active_snapshot(
            &board,
            &runtime_fixture["item"],
            runtime_fixture["bindingId"]
                .as_str()
                .ok_or("missing runtime binding id")?,
            runtime_fixture["role"]
                .as_str()
                .ok_or("missing runtime role")?,
            Some((
                runtime_fixture["runtime"][0]
                    .as_str()
                    .ok_or("missing runtime model")?,
                runtime_fixture["runtime"][1]
                    .as_str()
                    .ok_or("missing runtime thinking level")?,
            )),
        )
        .ok_or("runtime phase snapshot missing")?;
        assert_eq!(runtime_snapshot.to_json(), runtime_fixture["expected"]);
        Ok(())
    }
}
