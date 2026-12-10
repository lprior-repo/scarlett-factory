//! Phase lookups of a defined board (`boards/define-board.js`): the role a working phase runs
//! under, and whether a phase starts on its own for a card.

use serde_json::{Map, Value};

/// The rule evaluator (`evaluateRuleGroup` in `@mastra/factory`'s factory-contract), ported as
/// [`crate::rules::ContractRules`]. Callers pass any evaluator, so tests can substitute one.
pub trait RuleEvaluator {
    /// Whether `group` matches `facts`. Only called with a group that is present.
    fn matches(&self, group: &Value, facts: &Map<String, Value>) -> bool;
}

/// `evaluateRuleGroup(group, facts)`: an absent or null group matches everything.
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

/// The phase definitions of one board, keyed by phase id.
#[derive(Debug, Clone, PartialEq)]
pub struct Board {
    phases: Map<String, Value>,
    initial_phase: Option<String>,
    /// The board's `sourceClosed.completed` phase: where a closed source completes.
    source_closed_completed: Option<String>,
}

/// Boards by id, as `boards.get(...)` reads them.
pub type Boards = std::collections::BTreeMap<String, Board>;

impl Board {
    pub fn new(phases: Map<String, Value>) -> Self {
        Self {
            phases,
            initial_phase: None,
            source_closed_completed: None,
        }
    }

    /// The board's `initialPhase`: where a card lands when moved without a named stage.
    pub fn with_initial_phase(mut self, phase: &str) -> Self {
        self.initial_phase = Some(phase.to_owned());
        self
    }

    pub fn initial_phase(&self) -> Option<&str> {
        self.initial_phase.as_deref()
    }

    /// The board's `sourceClosed.completed` phase (`sourceClosed` declares it).
    pub fn with_source_closed_completed(mut self, phase: &str) -> Self {
        self.source_closed_completed = Some(phase.to_owned());
        self
    }

    /// Where a card's source closes as completed (`sourceClosed.completed`).
    pub fn source_closed_completed(&self) -> Option<&str> {
        self.source_closed_completed.as_deref()
    }

    pub fn phases(&self) -> &Map<String, Value> {
        &self.phases
    }

    /// The phase's `kind` (`resting`, `working`, `terminal`), when it is defined.
    pub fn phase_kind(&self, phase: &str) -> Option<&str> {
        self.phases.get(phase)?.get("kind")?.as_str()
    }

    /// The role a working phase runs under: its runner's context. Other phases have none.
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

    /// Whether a working phase with `autoStart` starts on its own for these facts. An
    /// `autoStartWhen` group, when present, must match; without facts it never does.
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
