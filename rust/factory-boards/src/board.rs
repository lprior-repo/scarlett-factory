//! Compiled board definitions: the validation and queries of `buildBoard()` in
//! `@mastra/factory/dist/boards/define-board.js`, restricted to the fields the flow semantics read.
//! Validation runs in the same order as the original, so the first refusal matches it.

use std::error::Error;
use std::fmt;

const MAX_NAME_LENGTH: usize = 128;
const MAX_OUTCOMES: usize = 20;
/// The session context a working phase runs in when it names none.
const DEFAULT_PHASE_CONTEXT: &str = "work";

/// A board declaration the original refuses. The message is the original's, verbatim.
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

    /// The refusal text, identical to the original `BoardDefinitionError` message.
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

fn refuse<T>(message: impl Into<String>) -> BoardResult<T> {
    Err(BoardDefinitionError::new(message))
}

/// The three phase kinds a board may declare.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PhaseKind {
    Resting,
    Working,
    Terminal,
}

impl PhaseKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Resting => "resting",
            Self::Working => "working",
            Self::Terminal => "terminal",
        }
    }

    fn parse(value: &str) -> Option<Self> {
        match value {
            "resting" => Some(Self::Resting),
            "working" => Some(Self::Working),
            "terminal" => Some(Self::Terminal),
            _ => None,
        }
    }
}

/// Runner fields a working phase may declare. Only `context` is modelled.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RunnerDecl {
    pub context: Option<String>,
}

/// One outcome a working phase lists. `label` is `None` when the declaration omits it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OutcomeDecl {
    pub key: String,
    pub label: Option<String>,
    pub to: String,
}

/// A phase declaration as written. `kind` is kept as text so invalid kinds are refused, not
/// silently mapped.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PhaseDecl {
    pub name: Option<String>,
    pub kind: String,
    pub next: Option<String>,
    pub next_phases: Vec<String>,
    pub role: Option<String>,
    pub runner: Option<RunnerDecl>,
    pub auto_start: Option<bool>,
    pub tools: Option<Vec<String>>,
    pub outcomes: Option<Vec<OutcomeDecl>>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SourceClosedDecl {
    pub completed: String,
    pub canceled: String,
}

/// A board declaration. Phases keep their declaration order, which the flow semantics depend on.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BoardDecl {
    pub id: String,
    pub name: Option<String>,
    pub initial_phase: String,
    pub source_closed: Option<SourceClosedDecl>,
    pub phases: Vec<(String, PhaseDecl)>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SourceClosed {
    pub completed: String,
    pub canceled: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Outcome {
    pub key: String,
    pub label: String,
    pub to: String,
}

/// A resolved phase. `runner_context` is set only for working phases, as `role` is in the original.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Phase {
    pub key: String,
    pub name: String,
    pub kind: PhaseKind,
    pub next_phases: Vec<String>,
    pub runner_context: Option<String>,
    pub auto_start: bool,
    pub tools: Vec<String>,
    pub outcomes: Vec<Outcome>,
}

impl Phase {
    /// The seat a working phase runs in (`runner.context`); `None` for resting and terminal phases.
    pub fn role(&self) -> Option<&str> {
        self.runner_context.as_deref()
    }
}

/// A validated board: phases in declaration order plus the closure mapping, if declared.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Board {
    id: String,
    name: String,
    initial_phase: String,
    phases: Vec<Phase>,
    source_closed: Option<SourceClosed>,
}

impl Board {
    /// Validates and resolves a declaration, refusing it with the original's first failing check.
    pub fn define(decl: &BoardDecl) -> BoardResult<Self> {
        let name = required_name(decl.name.as_deref(), &format!("Board \"{}\"", decl.id))?;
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
        let mut kinds = Vec::with_capacity(decl.phases.len());
        for (key, phase) in &decl.phases {
            kinds.push(validate_phase_semantics(key, phase)?);
        }
        let initial_kind = kinds[index_of(decl, &decl.initial_phase)];
        if initial_kind != PhaseKind::Resting {
            return refuse(format!(
                "Initial phase \"{}\" must be a resting phase.",
                decl.initial_phase
            ));
        }
        let source_closed = match &decl.source_closed {
            Some(closed) => Some(validate_source_closed(closed, decl, &kinds)?),
            None => None,
        };
        let next_phases = transition_targets(decl)?;
        let phases = decl
            .phases
            .iter()
            .zip(kinds)
            .zip(next_phases)
            .map(|(((key, phase), kind), next)| resolve_phase(key, phase, kind, next))
            .collect::<BoardResult<Vec<_>>>()?;
        Ok(Self {
            id: decl.id.clone(),
            name,
            initial_phase: decl.initial_phase.clone(),
            phases,
            source_closed,
        })
    }

    pub fn id(&self) -> &str {
        &self.id
    }

    pub fn name(&self) -> &str {
        &self.name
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

    /// Whether a phase starts on its own. Declarations with an `autoStartWhen` condition are not
    /// modelled (see MAP.md), so this is the unconditional `autoStart` answer.
    pub fn starts_automatically(&self, key: &str) -> bool {
        self.phase(key)
            .is_some_and(|phase| phase.kind == PhaseKind::Working && phase.auto_start)
    }
}

fn index_of(decl: &BoardDecl, key: &str) -> usize {
    decl.phases
        .iter()
        .position(|(phase_key, _)| phase_key == key)
        .unwrap_or(0)
}

/// Trimmed, non-empty, and at most the original's length limit in UTF-16 units.
fn required_name(name: Option<&str>, label: &str) -> BoardResult<String> {
    match name {
        Some(value)
            if !value.trim().is_empty() && value.encode_utf16().count() <= MAX_NAME_LENGTH =>
        {
            Ok(value.to_owned())
        }
        _ => refuse(format!("{label} must declare a name.")),
    }
}

fn validate_phase_semantics(key: &str, phase: &PhaseDecl) -> BoardResult<PhaseKind> {
    let Some(kind) = PhaseKind::parse(&phase.kind) else {
        return refuse(format!(
            "Phase \"{key}\" must declare kind 'resting', 'working', or 'terminal'."
        ));
    };
    if kind == PhaseKind::Working {
        return Ok(kind);
    }
    if phase.role.is_some() {
        return refuse(format!(
            "Phase \"{key}\" is {} and cannot declare a role.",
            kind.as_str()
        ));
    }
    let declared = [
        ("runner", phase.runner.is_some()),
        ("autoStart", phase.auto_start.is_some()),
        ("tools", phase.tools.is_some()),
    ];
    for (field, present) in declared {
        if present {
            return refuse(format!(
                "Phase \"{key}\" is {} and cannot declare {field}.",
                kind.as_str()
            ));
        }
    }
    Ok(kind)
}

fn index_position(decl: &BoardDecl, key: &str) -> Option<usize> {
    decl.phases
        .iter()
        .position(|(phase_key, _)| phase_key == key)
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
        let terminal =
            index_position(decl, target).is_some_and(|index| kinds[index] == PhaseKind::Terminal);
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

/// Each phase's declared targets (`next`, then `nextPhases`), deduplicated and checked to exist.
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
            if index_position(decl, to).is_none() {
                return refuse(format!("Phase \"{key}\" targets undefined phase \"{to}\"."));
            }
        }
        all.push(targets);
    }
    Ok(all)
}

fn resolve_phase(
    key: &str,
    phase: &PhaseDecl,
    kind: PhaseKind,
    targets: Vec<String>,
) -> BoardResult<Phase> {
    let label = format!("Phase \"{key}\"");
    let mut next_phases = phase.next_phases.clone();
    for to in targets {
        if !next_phases.contains(&to) {
            next_phases.push(to);
        }
    }
    let runner_context = if kind == PhaseKind::Working {
        Some(resolve_context(key, phase)?)
    } else {
        None
    };
    let outcomes = resolve_outcomes(key, phase, kind, &next_phases)?;
    let name = required_name(phase.name.as_deref(), &label)?;
    let tools = if kind == PhaseKind::Working {
        dedup(phase.tools.as_deref().unwrap_or_default())
    } else {
        Vec::new()
    };
    Ok(Phase {
        key: key.to_owned(),
        name,
        kind,
        next_phases,
        runner_context,
        auto_start: kind == PhaseKind::Working && phase.auto_start == Some(true),
        tools,
        outcomes,
    })
}

fn dedup(values: &[String]) -> Vec<String> {
    let mut unique: Vec<String> = Vec::with_capacity(values.len());
    for value in values {
        if !unique.contains(value) {
            unique.push(value.clone());
        }
    }
    unique
}

/// `runner.context`, else the deprecated `role`, else the default seat. Both set and different is refused.
fn resolve_context(key: &str, phase: &PhaseDecl) -> BoardResult<String> {
    let declared = phase
        .runner
        .as_ref()
        .and_then(|runner| runner.context.as_deref());
    if let (Some(role), Some(context)) = (phase.role.as_deref(), declared)
        && role != context
    {
        return refuse(format!(
            "Phase \"{key}\" sets both role and runner.context; drop the deprecated role."
        ));
    }
    Ok(declared
        .or(phase.role.as_deref())
        .unwrap_or(DEFAULT_PHASE_CONTEXT)
        .to_owned())
}

fn resolve_outcomes(
    key: &str,
    phase: &PhaseDecl,
    kind: PhaseKind,
    next_phases: &[String],
) -> BoardResult<Vec<Outcome>> {
    let Some(list) = &phase.outcomes else {
        return Ok(Vec::new());
    };
    let label = format!("Phase \"{key}\"");
    if kind != PhaseKind::Working {
        return refuse(format!(
            "{label} is {}; only a working phase lists outcomes.",
            kind.as_str()
        ));
    }
    if list.is_empty() || list.len() > MAX_OUTCOMES {
        return refuse(format!(
            "{label} outcomes must list 1 to {MAX_OUTCOMES} outcomes."
        ));
    }
    let mut seen: Vec<&str> = Vec::with_capacity(list.len());
    let mut outcomes = Vec::with_capacity(list.len());
    for outcome in list {
        if seen.contains(&outcome.key.as_str()) {
            return refuse(format!(
                "{label} declares outcome \"{}\" more than once.",
                outcome.key
            ));
        }
        seen.push(&outcome.key);
        outcomes.push(resolve_outcome(&label, outcome, next_phases)?);
    }
    Ok(outcomes)
}

fn resolve_outcome(
    label: &str,
    outcome: &OutcomeDecl,
    next_phases: &[String],
) -> BoardResult<Outcome> {
    let text = match &outcome.label {
        None => {
            return refuse(format!(
                "{label} outcome \"{}\" needs a label.",
                outcome.key
            ));
        }
        Some(text) => required_name(Some(text), "").map_err(|_| {
            BoardDefinitionError::new(format!(
                "{label} outcome \"{}\" label must be non-empty text of at most {MAX_NAME_LENGTH} characters.",
                outcome.key
            ))
        })?,
    };
    if !next_phases.contains(&outcome.to) {
        let allowed = if next_phases.is_empty() {
            "none".to_owned()
        } else {
            next_phases.join(", ")
        };
        return refuse(format!(
            "{label} outcome \"{}\" goes to \"{}\", which is not one of its nextPhases ({allowed}).",
            outcome.key, outcome.to
        ));
    }
    Ok(Outcome {
        key: outcome.key.clone(),
        label: text,
        to: outcome.to.clone(),
    })
}
