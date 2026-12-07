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

    pub fn phase_kind(&self, key: &str) -> Option<WorkKind> {
        match self.phases.get(key)?.get("kind")?.as_str()? {
            "working" => Some(WorkKind::Working),
            "resting" => Some(WorkKind::Resting),
            "terminal" => Some(WorkKind::Terminal),
            _ => None,
        }
    }
}
