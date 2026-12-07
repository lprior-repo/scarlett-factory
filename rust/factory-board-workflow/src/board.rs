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

    /// The role the phase's runner works under (`runner.context`).
    pub fn phase_role(&self, key: &str) -> Option<&str> {
        self.phases
            .get(key)?
            .get("runner")?
            .get("context")?
            .as_str()
    }

    /// The phase's runner has a goal or an exit tool, so a run end can be probed.
    pub fn phase_can_probe(&self, key: &str) -> bool {
        let Some(runner) = self.phases.get(key).and_then(|phase| phase.get("runner")) else {
            return false;
        };
        truthy(runner.get("goal")) || truthy(runner.get("exitTool"))
    }
}

fn truthy(value: Option<&Value>) -> bool {
    match value {
        None | Some(Value::Null) | Some(Value::Bool(false)) => false,
        Some(Value::String(text)) => !text.is_empty(),
        Some(Value::Number(number)) => number.as_f64().is_some_and(|n| n != 0.0),
        Some(_) => true,
    }
}
