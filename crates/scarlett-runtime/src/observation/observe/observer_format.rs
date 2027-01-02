use std::collections::{HashMap, HashSet};

use super::observer_truncate::format_tool_result_for_observer;
use super::tool_arguments::format_observer_tool_arguments;
use crate::memory::om::message::{OmMessage, ToolOutcome, tool_outcome};
use serde_json::Value;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ObserverLine<'a> {
    pub date: Option<&'a str>,
    pub time: Option<&'a str>,
    pub title: &'a str,
    pub body: &'a str,
    pub always_show_time: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ObserverLineContext {
    pub previous_date: Option<String>,
    pub previous_time: Option<String>,
}

fn part_line(
    title: &str,
    body: &str,
    time: Option<&str>,
    previous_time: Option<&str>,
    always_show_time: bool,
) -> String {
    let label = match crate::non_empty(time) {
        Some(time) if always_show_time || Some(time) != previous_time => format!("({time})"),
        _ => String::new(),
    };
    match (title.is_empty(), label.is_empty()) {
        (true, true) => body.to_owned(),
        (true, false) => format!("{label}: {body}"),
        (false, true) => format!("{title}: {body}"),
        (false, false) => format!("{title} {label}: {body}"),
    }
}

pub fn format_observer_lines(
    lines: &[ObserverLine<'_>],
    context: &ObserverLineContext,
) -> (String, ObserverLineContext) {
    let mut previous_date = context.previous_date.clone();
    let mut previous_time = context.previous_time.clone();
    let mut entries: Vec<String> = Vec::with_capacity(lines.len());
    for line in lines {
        if let Some(date) = crate::non_empty(line.date)
            && previous_date.as_deref() != Some(date)
        {
            entries.push(format!("{date}:"));
            previous_date = Some(date.to_owned());
            previous_time = None;
        }
        entries.push(part_line(
            line.title,
            line.body,
            line.time,
            previous_time.as_deref(),
            line.always_show_time,
        ));
        if let Some(time) = crate::non_empty(line.time) {
            previous_time = Some(time.to_owned());
        }
    }
    (
        entries.join("\n"),
        ObserverLineContext {
            previous_date,
            previous_time,
        },
    )
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct ToolCallKey(Option<String>);

impl ToolCallKey {
    pub fn of(invocation: &Value) -> Self {
        Self(invocation.get("toolCallId").map(Value::to_string))
    }
}

#[derive(Clone, Copy, Debug)]
pub enum ToolSignature<'a> {
    Call {
        loc: (usize, usize),
        invocation: &'a Value,
    },
    Terminal,
}

#[derive(Clone, Copy, Debug)]
pub struct ToolTerminal<'a> {
    pub loc: (usize, usize),
    pub occurrence: usize,
    pub invocation: &'a Value,
}

#[derive(Clone, Copy, Debug)]
pub struct ToolExchange<'a> {
    pub first_occurrence: usize,
    pub signature: Option<ToolSignature<'a>>,
    pub terminal: Option<ToolTerminal<'a>>,
}

#[derive(Debug)]
pub struct ObserverToolFormatting<'a> {
    pub exchanges: HashMap<ToolCallKey, ToolExchange<'a>>,
    pub occurrences: HashMap<(usize, usize), usize>,
    pub emitted_calls: HashSet<ToolCallKey>,
    pub emitted_outcomes: HashSet<ToolCallKey>,
}

fn is_call_like(state: Option<&str>) -> bool {
    matches!(
        state,
        Some("call" | "partial-call" | "approval-requested" | "approval-responded")
    )
}

fn is_terminal(state: Option<&str>) -> bool {
    matches!(state, Some("result" | "output-error" | "output-denied"))
}

pub fn create_tool_formatting_state(messages: &[OmMessage]) -> ObserverToolFormatting<'_> {
    let mut exchanges: HashMap<ToolCallKey, ToolExchange<'_>> = HashMap::new();
    let mut occurrences = HashMap::new();
    let mut occurrence = 0usize;
    for (message_index, message) in messages.iter().enumerate() {
        let Some(parts) = message.content.get("parts").and_then(Value::as_array) else {
            continue;
        };
        for (part_index, part) in parts.iter().enumerate() {
            if part.get("type").and_then(Value::as_str) != Some("tool-invocation") {
                continue;
            }
            let Some(invocation) = part.get("toolInvocation") else {
                continue;
            };
            let loc = (message_index, part_index);
            occurrences.insert(loc, occurrence);
            let state = invocation.get("state").and_then(Value::as_str);
            let call_like = is_call_like(state);
            let terminal = is_terminal(state);
            if !call_like && !terminal {
                occurrence += 1;
                continue;
            }
            let exchange = exchanges
                .entry(ToolCallKey::of(invocation))
                .or_insert(ToolExchange {
                    first_occurrence: occurrence,
                    signature: None,
                    terminal: None,
                });
            if call_like && (invocation.get("args").is_some() || exchange.signature.is_none()) {
                exchange.signature = Some(ToolSignature::Call { loc, invocation });
            }
            if terminal {
                exchange.terminal = Some(ToolTerminal {
                    loc,
                    occurrence,
                    invocation,
                });
            }
            occurrence += 1;
        }
    }
    for exchange in exchanges.values_mut() {
        match exchange.terminal {
            Some(terminal) if terminal.invocation.get("args").is_some() => {
                exchange.signature = Some(ToolSignature::Terminal);
            }
            Some(_) if exchange.signature.is_none() => {
                exchange.signature = Some(ToolSignature::Terminal);
            }
            _ => {}
        }
    }
    ObserverToolFormatting {
        exchanges,
        occurrences,
        emitted_calls: HashSet::new(),
        emitted_outcomes: HashSet::new(),
    }
}

impl ObserverToolFormatting<'_> {
    pub(super) fn render(
        &mut self,
        loc: (usize, usize),
        part: &Value,
        mut emit: impl FnMut(String, String),
    ) -> Option<()> {
        let invocation = part.get("toolInvocation")?;
        let key = ToolCallKey::of(invocation);
        let occurrence = *self.occurrences.get(&loc)?;
        let call = |signature: &Value| {
            Some((
                format!("Tool Call {}", signature.get("toolName")?.as_str()?),
                format_observer_tool_arguments(signature.get("args"), None),
            ))
        };
        let Some(exchange) = self.exchanges.get(&key) else {
            let (title, args) = call(invocation)?;
            emit(title, args);
            return Some(());
        };
        if occurrence == exchange.first_occurrence && self.emitted_calls.insert(key.clone()) {
            let signature = match exchange.signature? {
                ToolSignature::Call { invocation, .. } => invocation,
                ToolSignature::Terminal => exchange.terminal?.invocation,
            };
            let (title, args) = call(signature)?;
            emit(title, args);
        }
        if exchange
            .terminal
            .is_some_and(|terminal| terminal.occurrence == occurrence)
            && self.emitted_outcomes.insert(key)
        {
            let outcome = match tool_outcome(part) {
                Ok(outcome) => outcome,
                Err(_) => return None,
            };
            let (kind, body) = match outcome {
                ToolOutcome::Result { value, .. }
                    if super::observer_attachments::has_tool_attachments(value) =>
                {
                    return None;
                }
                ToolOutcome::Result { value, is_error } => (
                    if is_error { "Error" } else { "Result" },
                    format_tool_result_for_observer(value, None),
                ),
                ToolOutcome::Denied(reason) => ("Denied", reason.to_owned()),
                ToolOutcome::Error(error) => ("Error", error),
                ToolOutcome::Empty(text) => ("Result", text.to_owned()),
            };
            emit(
                format!("Tool {kind} {}", invocation.get("toolName")?.as_str()?),
                body,
            );
        }
        Some(())
    }
}
