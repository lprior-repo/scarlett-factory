//! A board's phase table as the transition rules read it. Loaded from the
//! compiled board's JSON (`boards.get`), keeping declaration order, which the
//! board-flow lookups depend on.

use serde_json::Value;

/// A phase's kind (`phase.kind`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PhaseKind {
    Resting,
    Working,
    Terminal,
}

/// One phase of a board.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Phase {
    pub kind: PhaseKind,
    pub name: String,
    /// `runner.context` of a working phase: the seat that runs it.
    pub context: Option<String>,
    /// Tools the phase grants (`tools`), in declaration order.
    pub tools: Vec<String>,
    /// The tool whose success ends a working phase (`exitTool.id`).
    pub exit_tool: Option<String>,
    /// Whether the exit tool's success is approved automatically (`exitTool.autoApprove`).
    pub exit_tool_auto_approve: bool,
    /// The rule group that gates the exit tool's automatic approval (`exitTool.autoApproveWhen`).
    pub exit_tool_auto_approve_when: Option<Value>,
    /// The skill a working phase's run invokes (`runner.skill`).
    pub skill: Option<String>,
    /// Instructions appended to the run's work-item reference (`runner.instructions`).
    pub instructions: Option<String>,
    /// The run's goal (`runner.goal`), passed through as data.
    pub goal: Option<Value>,
}

/// A board's closing phases when it names them (`sourceClosed`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SourceClosed {
    pub completed: String,
    pub canceled: String,
}

/// A board definition as the transition rules read it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TransitionBoard {
    pub id: String,
    pub name: String,
    pub initial_phase: String,
    pub phases: Vec<(String, Phase)>,
    /// Declared next phases per phase, in declaration order.
    pub transitions: Vec<(String, Vec<String>)>,
    pub source_closed: Option<SourceClosed>,
}

impl TransitionBoard {
    /// Loads a compiled board from its JSON (`id`, `name`, `initialPhase`, `phases`,
    /// `transitions`, optional `sourceClosed`).
    pub fn from_json(value: &Value) -> Result<Self, String> {
        Ok(Self {
            id: str_field(value, "id")?,
            name: str_field(value, "name")?,
            initial_phase: str_field(value, "initialPhase")?,
            phases: phases_from_json(value)?,
            transitions: transitions_from_json(value)?,
            source_closed: source_closed_from_json(value),
        })
    }

    pub fn phase(&self, key: &str) -> Option<&Phase> {
        self.phases.iter().find(|(k, _)| k == key).map(|(_, p)| p)
    }

    pub fn has_phase(&self, key: &str) -> bool {
        self.phase(key).is_some()
    }

    pub fn is_working(&self, key: &str) -> bool {
        self.phase(key)
            .is_some_and(|p| p.kind == PhaseKind::Working)
    }

    pub fn is_terminal(&self, key: &str) -> bool {
        self.phase(key)
            .is_some_and(|p| p.kind == PhaseKind::Terminal)
    }

    /// The seat a working phase runs in (`roleForPhase`); `None` for other phases.
    pub fn role_for_phase(&self, key: &str) -> Option<&str> {
        let phase = self.phase(key)?;
        match phase.kind {
            PhaseKind::Working => phase.context.as_deref(),
            PhaseKind::Resting | PhaseKind::Terminal => None,
        }
    }

    /// Whether a card may move from `from` to `to` (`allowsTransition`).
    pub fn allows_transition(&self, from: &str, to: &str) -> bool {
        if !self.has_phase(from) || !self.has_phase(to) {
            return false;
        }
        from == to || self.next_phases(from).iter().any(|next| *next == to)
    }

    /// The declared next phases from `from`, in declaration order.
    pub fn next_phases(&self, from: &str) -> &[String] {
        self.transitions
            .iter()
            .find(|(k, _)| k == from)
            .map(|(_, next)| next.as_slice())
            .unwrap_or_default()
    }
}

fn str_field(value: &Value, key: &str) -> Result<String, String> {
    value
        .get(key)
        .and_then(Value::as_str)
        .map(str::to_owned)
        .ok_or_else(|| format!("board is missing string field \"{key}\""))
}

fn phases_from_json(value: &Value) -> Result<Vec<(String, Phase)>, String> {
    let object = value
        .get("phases")
        .and_then(Value::as_object)
        .ok_or("board is missing object field \"phases\"")?;
    object
        .iter()
        .map(|(key, phase)| Ok((key.clone(), phase_from_json(phase)?)))
        .collect()
}

fn phase_from_json(phase: &Value) -> Result<Phase, String> {
    let kind = match phase.get("kind").and_then(Value::as_str) {
        Some("resting") => PhaseKind::Resting,
        Some("working") => PhaseKind::Working,
        Some("terminal") => PhaseKind::Terminal,
        other => return Err(format!("unknown phase kind {other:?}")),
    };
    Ok(Phase {
        kind,
        name: str_field(phase, "name")?,
        context: phase
            .pointer("/runner/context")
            .and_then(Value::as_str)
            .map(str::to_owned),
        tools: phase
            .get("tools")
            .and_then(Value::as_array)
            .map(|tools| {
                tools
                    .iter()
                    .filter_map(Value::as_str)
                    .map(str::to_owned)
                    .collect()
            })
            .unwrap_or_default(),
        exit_tool: phase
            .pointer("/exitTool/id")
            .and_then(Value::as_str)
            .map(str::to_owned),
        exit_tool_auto_approve: phase
            .pointer("/exitTool/autoApprove")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        exit_tool_auto_approve_when: phase.pointer("/exitTool/autoApproveWhen").cloned(),
        skill: phase
            .pointer("/runner/skill")
            .and_then(Value::as_str)
            .map(str::to_owned),
        instructions: phase
            .pointer("/runner/instructions")
            .and_then(Value::as_str)
            .map(str::to_owned),
        goal: phase.pointer("/runner/goal").cloned(),
    })
}

fn transitions_from_json(value: &Value) -> Result<Vec<(String, Vec<String>)>, String> {
    let object = value
        .get("transitions")
        .and_then(Value::as_object)
        .ok_or("board is missing object field \"transitions\"")?;
    object
        .iter()
        .map(|(from, edges)| {
            let tos = edges
                .as_array()
                .ok_or_else(|| format!("transitions of \"{from}\" are not a list"))?
                .iter()
                .map(|edge| str_field(edge, "to"))
                .collect::<Result<Vec<_>, _>>()?;
            Ok((from.clone(), tos))
        })
        .collect()
}

fn source_closed_from_json(value: &Value) -> Option<SourceClosed> {
    let closed = value.get("sourceClosed")?;
    Some(SourceClosed {
        completed: closed.get("completed")?.as_str()?.to_owned(),
        canceled: closed.get("canceled")?.as_str()?.to_owned(),
    })
}
