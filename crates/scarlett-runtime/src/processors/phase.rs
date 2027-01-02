use crate::boards::Board;
use crate::boards::flow::{BoardFlow, board_flow};
use crate::boards::phase::{Phase, PhaseKind};
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};

use crate::processors::signal::{StateSnapshot, escape_text};

pub const STATE_ID: &str = "factory-phase";
const CONFIG_VERSION: &str = "factory-self-hosted-v1";

struct ActiveItem<'a> {
    id: &'a str,
    title: &'a str,
    revision: i64,
    stage: &'a str,
    phase: &'a Phase,
}

fn active_item<'a>(board: &'a Board, item: &'a Value, role: &str) -> Option<ActiveItem<'a>> {
    let [stage] = item.get("stages")?.as_array()?.as_slice() else {
        return None;
    };
    let stage = stage.as_str()?;
    let phase = board.phase(stage)?;
    if phase.kind != PhaseKind::Working || phase.role()? != role {
        return None;
    }
    if item
        .get("linkedItems")
        .is_some_and(|items| items.as_array().is_none_or(|items| !items.is_empty()))
    {
        return None;
    }
    Some(ActiveItem {
        id: item.get("id")?.as_str()?,
        title: item.get("title")?.as_str()?,
        revision: item.get("revision")?.as_i64()?,
        stage,
        phase,
    })
}

fn base_value(
    board_id: &str,
    item: &ActiveItem<'_>,
    binding_id: &str,
    role: &str,
    runtime: Option<(&str, &str)>,
) -> Value {
    let mut object = Map::new();
    object.insert("status".to_owned(), json!("active"));
    object.insert("bindingId".to_owned(), json!(binding_id));
    object.insert("itemId".to_owned(), json!(item.id));
    object.insert("revision".to_owned(), json!(item.revision));
    object.insert("stage".to_owned(), json!(item.stage));
    object.insert("role".to_owned(), json!(role));
    object.insert("configVersion".to_owned(), json!(CONFIG_VERSION));
    object.insert("board".to_owned(), json!(board_id));
    if let Some((model_id, thinking_level)) = runtime {
        object.insert("modelId".to_owned(), json!(model_id));
        object.insert("thinkingLevel".to_owned(), json!(thinking_level));
    }
    Value::Object(object)
}

fn set_field(value: &mut Value, key: &str, field: Value) {
    if let Some(object) = value.as_object_mut() {
        object.insert(key.to_owned(), field);
    }
}

fn outcomes_of<'a>(board: &'a Board, item: &ActiveItem<'a>) -> Vec<(&'a str, &'a str, &'a str)> {
    let phase = item.phase;
    if !phase.outcomes.is_empty() {
        return phase
            .outcomes
            .iter()
            .map(|outcome| {
                (
                    outcome.key.as_str(),
                    outcome.label.as_str(),
                    outcome.to.as_str(),
                )
            })
            .collect();
    }
    phase
        .next_phases
        .iter()
        .filter(|next| next.as_str() != item.stage)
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
}

fn cache_key_of(mut value: Value, outcomes: &[(&str, &str, &str)]) -> Option<(String, Value)> {
    set_field(&mut value, "linked", json!([]));
    if !outcomes.is_empty() {
        set_field(&mut value, "outcomes", json!(outcomes));
    }
    let mut writer = DigestWriter(Sha256::new());
    if serde_json::to_writer(&mut writer, &value).is_err() {
        return None;
    }
    let digest = writer.0.finalize();
    if let Some(object) = value.as_object_mut() {
        object.shift_remove("linked");
        object.shift_remove("outcomes");
    }
    Some((format!("{digest:x}"), value))
}

struct DigestWriter(Sha256);

impl std::io::Write for DigestWriter {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0.update(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

fn phase_name(board: &Board, key: &str) -> String {
    escape_text(board.phase(key).map_or(key, |target| &target.name))
}

fn next_text(board: &Board, phase: &Phase) -> String {
    if phase.next_phases.is_empty() {
        return "none".to_owned();
    }
    phase
        .next_phases
        .iter()
        .map(|key| format!("{} ({})", phase_name(board, key), escape_text(key)))
        .collect::<Vec<_>>()
        .join("; ")
}

fn flow_parts(board: &Board, flow: &BoardFlow) -> Vec<String> {
    let completed = flow.completed.as_ref().map(|phase| phase.phase.as_str());
    let canceled = flow
        .canceled
        .as_ref()
        .map(|phase| phase.phase.as_str())
        .filter(|phase| Some(*phase) != completed);
    [
        ("rest", Some(flow.initial_phase.as_str())),
        ("triage", flow.triage.as_deref()),
        ("build", flow.build.as_deref()),
        ("self-review", flow.self_review.as_deref()),
        ("pull request review", flow.pull_request_review.as_deref()),
        ("completed", completed),
        ("canceled", canceled),
    ]
    .into_iter()
    .filter_map(|(label, key)| {
        key.map(|key| format!("{label}: {} ({key})", phase_name(board, key)))
    })
    .collect()
}

fn outcomes_text(board: &Board, outcomes: &[(&str, &str, &str)]) -> String {
    if outcomes.is_empty() {
        return String::new();
    }
    let labels = outcomes
        .iter()
        .map(|(key, label, to)| {
            format!(
                "{}: {} → {}",
                escape_text(key),
                escape_text(label),
                phase_name(board, to)
            )
        })
        .collect::<Vec<_>>()
        .join("; ");
    format!(
        "Outcomes: {labels}\nReport one with factory_report_outcome when this phase's work ends. Factory moves the card once your run ends; you never move it yourself.\n"
    )
}

fn exit_text(board: &Board, phase: &Phase) -> String {
    let Some(tool) = phase.exit_tool.as_ref() else {
        return String::new();
    };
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
}

fn runtime_text(runtime: Option<(&str, &str)>) -> String {
    match runtime {
        Some((model, thinking)) => format!(
            "Runtime: model={}, reasoning-setting={}\n",
            escape_text(model),
            escape_text(thinking)
        ),
        None => String::new(),
    }
}

fn contents_of(
    board: &Board,
    item: &ActiveItem<'_>,
    role: &str,
    runtime: Option<(&str, &str)>,
    outcomes: &[(&str, &str, &str)],
) -> String {
    let board_id = board.id();
    let flow = board_flow(board);
    format!(
        "Factory {board_id} phase: {} ({})\nWork item: {} ({})\nRole: {}\nRevision: {}\nConfig: {CONFIG_VERSION}\n{}Next phases: {}\nBoard phases by part: {}\n{}{}",
        escape_text(&item.phase.name),
        escape_text(item.stage),
        escape_text(item.title),
        item.id,
        escape_text(role),
        item.revision,
        runtime_text(runtime),
        next_text(board, item.phase),
        flow_parts(board, &flow).join("; "),
        outcomes_text(board, outcomes),
        exit_text(board, item.phase),
    )
}

fn attributes_of(
    board_id: &str,
    item: &ActiveItem<'_>,
    role: &str,
    runtime: Option<(&str, &str)>,
) -> Map<String, Value> {
    let mut attributes = Map::from_iter([
        ("status".to_owned(), json!("active")),
        ("board".to_owned(), json!(board_id)),
        ("stage".to_owned(), json!(item.stage)),
        ("role".to_owned(), json!(role)),
        ("revision".to_owned(), json!(item.revision)),
    ]);
    if let Some((model_id, thinking_level)) = runtime {
        attributes.insert("modelId".to_owned(), json!(model_id));
        attributes.insert("thinkingLevel".to_owned(), json!(thinking_level));
    }
    attributes
}

pub fn active_snapshot(
    board: &Board,
    item: &Value,
    binding_id: &str,
    role: &str,
    runtime: Option<(&str, &str)>,
) -> Option<StateSnapshot> {
    let item = active_item(board, item, role)?;
    let board_id = board.id();
    let value = base_value(board_id, &item, binding_id, role, runtime);
    let outcomes = outcomes_of(board, &item);
    let (cache_key, value) = cache_key_of(value, &outcomes)?;
    Some(StateSnapshot {
        id: STATE_ID,
        cache_key,
        tag_name: STATE_ID,
        contents: contents_of(board, &item, role, runtime, &outcomes),
        value: json!({"phase":value}),
        attributes: Some(attributes_of(board_id, &item, role, runtime)),
    })
}

pub fn ended_snapshot(binding_id: &str, moved_to: Option<(&str, &str)>) -> StateSnapshot {
    let (suffix, contents) = moved_to.map_or_else(
        || (String::new(), "\n".to_owned()),
        |(stage, name)| {
            (
                format!(":{stage}"),
                format!(
                    "This session no longer works its Factory card; the card is now in {}. Your part is done: do not continue its work here. Answer questions only.\n",
                    escape_text(name)
                ),
            )
        },
    );
    StateSnapshot {
        id: STATE_ID,
        cache_key: format!("factory:none:{binding_id}{suffix}"),
        tag_name: STATE_ID,
        contents,
        value: json!({"phase":{"status":"none"}}),
        attributes: Some(Map::from_iter([("status".to_owned(), json!("none"))])),
    }
}
