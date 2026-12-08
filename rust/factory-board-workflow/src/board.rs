use mastra_contracts::factory_board_run::WorkKind;
use serde_json::{Map, Value};

/// A board's raw phase table (`phasesRaw`), keyed by phase key.
#[derive(Debug, Clone, PartialEq)]
pub struct Board {
    id: String,
    phases: Map<String, Value>,
}

impl Board {
    pub fn new(id: impl Into<String>, phases: Map<String, Value>) -> Self {
        Self {
            id: id.into(),
            phases,
        }
    }

    pub fn id(&self) -> &str {
        &self.id
    }

    pub fn phases(&self) -> &Map<String, Value> {
        &self.phases
    }

    pub fn phase_kind(&self, key: &str) -> Option<WorkKind> {
        match self.phases.get(key)?.get("kind")?.as_str()? {
            "working" => Some(WorkKind::Working),
            "resting" => Some(WorkKind::Resting),
            "terminal" => Some(WorkKind::Terminal),
            _ => None,
        }
    }

    /// The seat a working phase runs in (`roleForPhase`); `None` for other phases.
    pub fn role_for_phase(&self, key: &str) -> Option<&str> {
        if self.phase_kind(key)? != WorkKind::Working {
            return None;
        }
        self.phases.get(key)?.pointer("/runner/context")?.as_str()
    }

    /// Whether a working phase has a runner goal or an exit tool, so its run is
    /// probed again when it ends without reporting an outcome.
    pub fn can_probe(&self, key: &str) -> bool {
        if self.phase_kind(key) != Some(WorkKind::Working) {
            return false;
        }
        let Some(phase) = self.phases.get(key) else {
            return false;
        };
        let goal = phase.pointer("/runner/goal").is_some_and(truthy);
        let exit_tool = phase.get("exitTool").is_some_and(truthy);
        goal || exit_tool
    }
}

/// JavaScript truthiness of a JSON value.
fn truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(b) => *b,
        Value::Number(n) => n.as_f64().is_some_and(|x| x != 0.0),
        Value::String(s) => !s.is_empty(),
        Value::Array(_) | Value::Object(_) => true,
    }
}
