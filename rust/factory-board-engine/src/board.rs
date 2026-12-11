use serde_json::{Map, Value};

pub trait RuleEvaluator {
    fn matches(&self, group: &Value, facts: &Map<String, Value>) -> bool;
}

pub fn group_matches<R: RuleEvaluator>(
    group: Option<&Value>,
    facts: &Map<String, Value>,
    rules: &R,
) -> bool {
    match group {
        None | Some(Value::Null) => true,
        Some(group) => rules.matches(group, facts),
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Board {
    phases: Map<String, Value>,
    initial_phase: Option<String>,
    source_closed_completed: Option<String>,
}

pub type Boards = std::collections::BTreeMap<String, Board>;

impl Board {
    pub fn new(phases: Map<String, Value>) -> Self {
        Self {
            phases,
            initial_phase: None,
            source_closed_completed: None,
        }
    }

    pub fn with_initial_phase(mut self, phase: &str) -> Self {
        self.initial_phase = Some(phase.to_owned());
        self
    }

    pub fn initial_phase(&self) -> Option<&str> {
        self.initial_phase.as_deref()
    }

    pub fn with_source_closed_completed(mut self, phase: &str) -> Self {
        self.source_closed_completed = Some(phase.to_owned());
        self
    }

    pub fn source_closed_completed(&self) -> Option<&str> {
        self.source_closed_completed.as_deref()
    }

    pub fn phases(&self) -> &Map<String, Value> {
        &self.phases
    }

    pub fn phase_kind(&self, phase: &str) -> Option<&str> {
        self.phases.get(phase)?.get("kind")?.as_str()
    }

    pub fn role_for_phase(&self, phase: &str) -> Option<&str> {
        if self.phase_kind(phase)? != "working" {
            return None;
        }
        self.phases
            .get(phase)?
            .get("runner")?
            .get("context")?
            .as_str()
    }

    pub fn starts_automatically<R: RuleEvaluator>(
        &self,
        phase: &str,
        facts: Option<&Map<String, Value>>,
        rules: &R,
    ) -> bool {
        let Some(definition) = self.phases.get(phase) else {
            return false;
        };
        if self.phase_kind(phase) != Some("working")
            || definition.get("autoStart") != Some(&Value::Bool(true))
        {
            return false;
        }
        match (definition.get("autoStartWhen"), facts) {
            (None | Some(Value::Null), _) => true,
            (Some(group), Some(facts)) => rules.matches(group, facts),
            (Some(_), None) => false,
        }
    }
}
