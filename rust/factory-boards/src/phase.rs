//! One phase of a board: the per-phase checks of `buildBoard()` in the original's order
//! (runner, autoStart, autoStartWhen, exitTool, tools, exit-needs-next, outcomes, name).

use crate::board::{BoardResult, is_board_identifier, refuse};
use crate::decl::{Flag, OutcomeDecl, PhaseDecl};
use crate::exit_tool::{ExitTool, resolve_exit_tool};

pub(crate) const MAX_NAME_LENGTH: usize = 128;
const MAX_OUTCOMES: usize = 20;
/// The session context a working phase runs in when it names none.
const DEFAULT_PHASE_CONTEXT: &str = "work";
/// The Factory tools a working phase may list.
const FACTORY_PHASE_TOOLS: [&str; 5] = [
    "factory_record_review_verdict",
    "factory_review_source",
    "factory_plan",
    "factory_build",
    "factory_review",
];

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

    pub(crate) fn parse(value: &str) -> Option<Self> {
        match value {
            "resting" => Some(Self::Resting),
            "working" => Some(Self::Working),
            "terminal" => Some(Self::Terminal),
            _ => None,
        }
    }
}

/// One outcome of a working phase, resolved to the phase it moves the card to.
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
    pub exit_tool: Option<ExitTool>,
    pub tools: Vec<String>,
    pub outcomes: Vec<Outcome>,
}

impl Phase {
    /// The seat a working phase runs in (`runner.context`); `None` for resting and terminal phases.
    pub fn role(&self) -> Option<&str> {
        self.runner_context.as_deref()
    }
}

/// `name`, falling back to the deprecated `title`; both may be set only to the same text.
pub(crate) fn resolve_name(
    name: Option<&str>,
    title: Option<&str>,
    label: &str,
) -> BoardResult<String> {
    if let (Some(name), Some(title)) = (name, title)
        && name != title
    {
        return refuse(format!(
            "{label} sets both name and title; drop the deprecated title."
        ));
    }
    match name.or(title) {
        Some(value) if valid_text(value, MAX_NAME_LENGTH) => Ok(value.to_owned()),
        _ => refuse(format!("{label} must declare a name.")),
    }
}

/// Non-blank and at most `max` UTF-16 units, as the original measures length.
pub(crate) fn valid_text(value: &str, max: usize) -> bool {
    !value.trim().is_empty() && value.encode_utf16().count() <= max
}

/// The role check and the working-only fields of a non-working phase, in the original's order.
pub(crate) fn validate_semantics(key: &str, phase: &PhaseDecl) -> BoardResult<PhaseKind> {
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
        ("autoStartWhen", phase.auto_start_when),
        ("exitTool", phase.exit_tool.is_some()),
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

/// Resolves one phase whose kind is validated and whose targets are checked to exist.
pub(crate) fn resolve_phase(
    key: &str,
    phase: &PhaseDecl,
    kind: PhaseKind,
    next_phases: Vec<String>,
) -> BoardResult<Phase> {
    let label = format!("Phase \"{key}\"");
    let runner_context = match kind {
        PhaseKind::Working => Some(resolve_context(key, phase)?),
        _ => None,
    };
    let auto_start = kind == PhaseKind::Working && resolve_auto_start(&label, phase)?;
    let exit_tool = match &phase.exit_tool {
        Some(decl) if kind == PhaseKind::Working => Some(resolve_exit_tool(&label, decl)?),
        _ => None,
    };
    let tools = if kind == PhaseKind::Working {
        resolve_tools(&label, phase)?
    } else {
        Vec::new()
    };
    if exit_tool.is_some() && next_phases.is_empty() {
        return refuse(format!(
            "{label} exit tool needs a next phase to move the card to."
        ));
    }
    let outcomes = resolve_outcomes(key, phase, kind, &next_phases)?;
    let name = resolve_name(phase.name.as_deref(), phase.title.as_deref(), &label)?;
    Ok(Phase {
        key: key.to_owned(),
        name,
        kind,
        next_phases,
        runner_context,
        auto_start,
        exit_tool,
        tools,
        outcomes,
    })
}

/// `autoStart` must be a boolean; `autoStartWhen` needs `autoStart: true`. Its rule group is not
/// evaluated, so a declared `autoStartWhen` is refused (see rust/MAP.md).
fn resolve_auto_start(label: &str, phase: &PhaseDecl) -> BoardResult<bool> {
    let auto_start = match phase.auto_start {
        None => false,
        Some(Flag::Bool(on)) => on,
        Some(Flag::Other) => return refuse(format!("{label} autoStart must be a boolean.")),
    };
    if phase.auto_start_when && !auto_start {
        return refuse(format!("{label} autoStartWhen needs autoStart."));
    }
    if phase.auto_start_when {
        return refuse(format!(
            "{label} autoStartWhen is not ported: its rule is not evaluated (see rust/MAP.md)."
        ));
    }
    Ok(auto_start)
}

/// Each listed tool must be a Factory phase tool; duplicates collapse, first occurrence kept.
fn resolve_tools(label: &str, phase: &PhaseDecl) -> BoardResult<Vec<String>> {
    let mut tools: Vec<String> = Vec::new();
    for tool in phase.tools.iter().flatten() {
        if !FACTORY_PHASE_TOOLS.contains(&tool.as_str()) {
            return refuse(format!(
                "{label} tools: {tool} is not a Factory phase tool."
            ));
        }
        if !tools.contains(tool) {
            tools.push(tool.clone());
        }
    }
    Ok(tools)
}

/// `runner.context`, else the deprecated `role`, else the default seat. Both set and different is
/// refused, and the seat must be an identifier of at most 32 characters.
fn resolve_context(key: &str, phase: &PhaseDecl) -> BoardResult<String> {
    let label = format!("Phase \"{key}\"");
    let declared = phase
        .runner
        .as_ref()
        .and_then(|runner| runner.context.as_deref());
    if let (Some(role), Some(context)) = (phase.role.as_deref(), declared)
        && role != context
    {
        return refuse(format!(
            "{label} sets both role and runner.context; drop the deprecated role."
        ));
    }
    let context = declared
        .or(phase.role.as_deref())
        .unwrap_or(DEFAULT_PHASE_CONTEXT);
    if !is_board_identifier(context) {
        return refuse(format!(
            "Working phase \"{key}\" must declare a valid context."
        ));
    }
    Ok(context.to_owned())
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
        if !is_board_identifier(&outcome.key) {
            return refuse(format!(
                "{label} outcome key must be a valid board identifier."
            ));
        }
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
        Some(text) if valid_text(text, MAX_NAME_LENGTH) => text.clone(),
        Some(_) => {
            return refuse(format!(
                "{label} outcome \"{}\" label must be non-empty text of at most {MAX_NAME_LENGTH} characters.",
                outcome.key
            ));
        }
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
