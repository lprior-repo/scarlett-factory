//! A board definition, validated as `buildBoard()` in `dist/boards/define-board.js` does, in the
//! same order, so the first refusal matches the original's message.

use std::error::Error;
use std::fmt;

use factory_board_engine::board::{RuleEvaluator, group_matches};
use serde_json::{Map, Value};

use crate::decl::{BoardDecl, Callable, EventRulesDecl, SourceClosedDecl, ToolRuleDecl};
use crate::notices::deprecation_notice;
use crate::phase::{
    MAX_DESCRIPTION_LENGTH, Phase, PhaseKind, resolve_name, resolve_phase, valid_text,
    validate_semantics,
};
use crate::rules::{validate_event_rules, validate_tool_rules};

/// A refusal of a board declaration, carrying the original's message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BoardDefinitionError {
    message: String,
}

impl BoardDefinitionError {
    fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
        }
    }

    pub fn message(&self) -> &str {
        &self.message
    }
}

impl fmt::Display for BoardDefinitionError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl Error for BoardDefinitionError {}

pub type BoardResult<T> = Result<T, BoardDefinitionError>;

pub(crate) fn refuse<T>(message: impl Into<String>) -> BoardResult<T> {
    Err(BoardDefinitionError::new(message))
}

/// `IDENTIFIER_RE` of the original: ASCII letters and digits, starting with one of them, then
/// letters, digits, `_` or `-`.
pub(crate) fn is_identifier(value: &str) -> bool {
    let mut bytes = value.bytes();
    let starts_alnum = bytes.next().is_some_and(|b| b.is_ascii_alphanumeric());
    starts_alnum && bytes.all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

/// A board or phase key: an identifier of at most 32 characters.
pub(crate) fn is_board_identifier(value: &str) -> bool {
    value.len() <= 32 && is_identifier(value)
}

/// A `sourceClosed` mapping: the terminal phases a closed source moves a card to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SourceClosed {
    pub completed: String,
    pub canceled: String,
}

/// A validated board: phases in declaration order plus the closure mapping, if declared.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Board {
    id: String,
    name: String,
    description: Option<String>,
    initial_phase: String,
    phases: Vec<Phase>,
    source_closed: Option<SourceClosed>,
    tools: Vec<ToolRuleDecl>,
    events: Vec<EventRulesDecl>,
    transition_policy: bool,
    notices: Vec<String>,
}

impl Board {
    /// Validates and resolves a declaration, refusing it with the original's first failing check.
    pub fn define(declared: &BoardDecl) -> BoardResult<Self> {
        let decl = &in_object_order(declared);
        if !is_board_identifier(&decl.id) {
            return refuse("Board id must be a valid board identifier.");
        }
        let name = resolve_name(
            decl.name.as_deref(),
            decl.title.as_deref(),
            &format!("Board \"{}\"", decl.id),
        )?;
        check_description(decl)?;
        if decl.transition_policy == Some(Callable::Other) {
            return refuse("Board transitionPolicy must be a function.");
        }
        validate_board_rules(decl)?;
        if decl.phases.is_empty() {
            return refuse("A board must define at least one phase.");
        }
        if !decl
            .phases
            .iter()
            .any(|(key, _)| *key == decl.initial_phase)
        {
            return refuse(format!(
                "Initial phase \"{}\" is not defined.",
                decl.initial_phase
            ));
        }
        let kinds = validate_phases(decl)?;
        let initial_kind = kinds[index_of(decl, &decl.initial_phase)];
        if initial_kind != PhaseKind::Resting {
            return refuse(format!(
                "Initial phase \"{}\" must be a resting phase.",
                decl.initial_phase
            ));
        }
        let notices = deprecation_notice(decl).into_iter().collect();
        let source_closed = match &decl.source_closed {
            Some(closed) => Some(validate_source_closed(closed, decl, &kinds)?),
            None => None,
        };
        let phases = resolve_phases(decl, kinds)?;
        Ok(Self {
            id: decl.id.clone(),
            name,
            description: decl.description.clone(),
            initial_phase: decl.initial_phase.clone(),
            phases,
            source_closed,
            tools: decl.tools.clone().unwrap_or_default(),
            events: decl.events.clone().unwrap_or_default(),
            transition_policy: decl.transition_policy.is_some(),
            notices,
        })
    }

    pub fn id(&self) -> &str {
        &self.id
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn description(&self) -> Option<&str> {
        self.description.as_deref()
    }

    /// The board's tool rules as declared (`tools`); empty when it declares none.
    pub fn tools(&self) -> &[ToolRuleDecl] {
        &self.tools
    }

    /// The board's event rules as declared (`events`), one entry per integration.
    pub fn events(&self) -> &[EventRulesDecl] {
        &self.events
    }

    /// Whether the board declares a `transitionPolicy` function.
    pub fn has_transition_policy(&self) -> bool {
        self.transition_policy
    }

    pub fn initial_phase(&self) -> &str {
        &self.initial_phase
    }

    pub fn phases(&self) -> &[Phase] {
        &self.phases
    }

    pub fn source_closed(&self) -> Option<&SourceClosed> {
        self.source_closed.as_ref()
    }

    /// The deprecation warning the original prints for this board; empty when it uses none.
    pub fn notices(&self) -> &[String] {
        &self.notices
    }

    pub fn phase(&self, key: &str) -> Option<&Phase> {
        self.phases.iter().find(|phase| phase.key == key)
    }

    pub fn phase_kind(&self, key: &str) -> Option<PhaseKind> {
        self.phase(key).map(|phase| phase.kind)
    }

    pub fn is_working(&self, key: &str) -> bool {
        self.phase_kind(key) == Some(PhaseKind::Working)
    }

    pub fn is_terminal(&self, key: &str) -> bool {
        self.phase_kind(key) == Some(PhaseKind::Terminal)
    }

    /// Whether a card may move between phases: any known phase to itself, else along a declared edge.
    pub fn allows_transition(&self, from: &str, to: &str) -> bool {
        let (Some(source), Some(_)) = (self.phase(from), self.phase(to)) else {
            return false;
        };
        from == to || source.next_phases.iter().any(|next| next == to)
    }

    pub fn role_for_phase(&self, key: &str) -> Option<&str> {
        self.phase(key).and_then(Phase::role)
    }

    /// The first working phase that runs in `role`, in declaration order.
    pub fn phase_for_role(&self, role: &str) -> Option<&str> {
        self.phases
            .iter()
            .find(|phase| phase.kind == PhaseKind::Working && phase.role() == Some(role))
            .map(|phase| phase.key.as_str())
    }

    /// Whether a working phase starts on its own for these facts. A declared rule group must match.
    pub fn starts_automatically<R: RuleEvaluator>(
        &self,
        key: &str,
        facts: Option<&Map<String, Value>>,
        rules: &R,
    ) -> bool {
        let Some(phase) = self.phase(key) else {
            return false;
        };
        if phase.kind != PhaseKind::Working || !phase.auto_start {
            return false;
        }
        match (&phase.auto_start_when, facts) {
            (None, _) => true,
            (Some(_), None) => false,
            (Some(group), Some(facts)) => group_matches(Some(group), facts, rules),
        }
    }
}

/// The array-index value of a property key (canonical digits below 2^32 - 1), as JS orders object keys.
fn array_index(key: &str) -> Option<u64> {
    let canonical = key == "0" || key.starts_with(|c: char| ('1'..='9').contains(&c));
    if !canonical || !key.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    key.parse::<u64>()
        .ok()
        .filter(|index| *index < u64::from(u32::MAX))
}

/// The declaration with its phases in the order the original's `phases` object iterates: array-index
/// keys ascending, then the rest in declaration order.
fn in_object_order(decl: &BoardDecl) -> BoardDecl {
    let mut phases = decl.phases.clone();
    phases.sort_by_key(|(key, _)| array_index(key).map_or((1u8, 0u64), |index| (0, index)));
    BoardDecl {
        phases,
        ..decl.clone()
    }
}

/// Board-level phase checks in the original's order: id, then role and working-only fields.
fn validate_phases(decl: &BoardDecl) -> BoardResult<Vec<PhaseKind>> {
    let mut kinds = Vec::with_capacity(decl.phases.len());
    for (key, phase) in &decl.phases {
        if !is_board_identifier(key) {
            return refuse("Phase id must be a valid board identifier.");
        }
        kinds.push(validate_semantics(key, phase)?);
    }
    Ok(kinds)
}

fn index_of(decl: &BoardDecl, key: &str) -> usize {
    decl.phases
        .iter()
        .position(|(phase_key, _)| phase_key == key)
        .unwrap_or(0)
}

fn validate_source_closed(
    closed: &SourceClosedDecl,
    decl: &BoardDecl,
    kinds: &[PhaseKind],
) -> BoardResult<SourceClosed> {
    for (role, target) in [
        ("completed", &closed.completed),
        ("canceled", &closed.canceled),
    ] {
        let terminal = decl
            .phases
            .iter()
            .position(|(key, _)| key == target)
            .is_some_and(|index| kinds[index] == PhaseKind::Terminal);
        if !terminal {
            return refuse(format!(
                "Board sourceClosed.{role} \"{target}\" must name a terminal phase."
            ));
        }
    }
    Ok(SourceClosed {
        completed: closed.completed.clone(),
        canceled: closed.canceled.clone(),
    })
}

/// Each phase's targets: the deprecated `next`, then `nextPhases`, deduplicated and checked to exist.
fn transition_targets(decl: &BoardDecl) -> BoardResult<Vec<Vec<String>>> {
    let mut all = Vec::with_capacity(decl.phases.len());
    for (key, phase) in &decl.phases {
        let mut targets: Vec<String> = Vec::new();
        for to in phase.next.iter().chain(phase.next_phases.iter()) {
            if !targets.contains(to) {
                targets.push(to.clone());
            }
        }
        for to in &targets {
            if !decl.phases.iter().any(|(phase_key, _)| phase_key == to) {
                return refuse(format!("Phase \"{key}\" targets undefined phase \"{to}\"."));
            }
        }
        all.push(targets);
    }
    Ok(all)
}

/// `description`, when declared, is non-blank text of at most `MAX_DESCRIPTION_LENGTH`.
fn check_description(decl: &BoardDecl) -> BoardResult<()> {
    match &decl.description {
        Some(text) if !valid_text(text, MAX_DESCRIPTION_LENGTH) => refuse(format!(
            "Board \"{}\" description must be non-empty text of at most {MAX_DESCRIPTION_LENGTH} characters.",
            decl.id
        )),
        _ => Ok(()),
    }
}

/// Tool rules, then event rules, checked in the original's order.
fn validate_board_rules(decl: &BoardDecl) -> BoardResult<()> {
    validate_tool_rules(decl.tools.as_deref())?;
    validate_event_rules(decl.events.as_deref())
}

/// Each phase resolved with its kind and its targets.
fn resolve_phases(decl: &BoardDecl, kinds: Vec<PhaseKind>) -> BoardResult<Vec<Phase>> {
    let targets = transition_targets(decl)?;
    decl.phases
        .iter()
        .zip(kinds)
        .zip(targets)
        .map(|(((key, phase), kind), next)| resolve_phase(key, phase, kind, next))
        .collect()
}
