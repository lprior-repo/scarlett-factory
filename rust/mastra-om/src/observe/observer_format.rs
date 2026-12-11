//! Observer transcript formatting, ported from `@mastra/memory` dist (`formatObserverLines`,
//! `createObserverToolFormattingState`). Message and part values are borrowed from the caller.

use std::collections::{HashMap, HashSet};

use mastra_memory::om::message::OmMessage;
use serde_json::Value;

/// One rendered transcript line. `date` and `time` are already formatted for the thread's time zone.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ObserverLine<'a> {
    pub date: Option<&'a str>,
    pub time: Option<&'a str>,
    pub title: &'a str,
    pub body: &'a str,
    pub always_show_time: bool,
}

/// Date and time of the last rendered line, carried across messages.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ObserverLineContext {
    pub previous_date: Option<String>,
    pub previous_time: Option<String>,
}

fn truthy(value: Option<&str>) -> Option<&str> {
    value.filter(|text| !text.is_empty())
}

fn part_line(
    title: &str,
    body: &str,
    time: Option<&str>,
    previous_time: Option<&str>,
    always_show_time: bool,
) -> String {
    let label = match truthy(time) {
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

/// Renders lines as `formatObserverLines` does: a `date:` heading whenever the date changes, and
/// a `(time)` label whenever the time changes (or on every line flagged `always_show_time`).
pub fn format_observer_lines(
    lines: &[ObserverLine<'_>],
    context: &ObserverLineContext,
) -> (String, ObserverLineContext) {
    let mut previous_date = context.previous_date.clone();
    let mut previous_time = context.previous_time.clone();
    let mut entries: Vec<String> = Vec::with_capacity(lines.len());
    for line in lines {
        if let Some(date) = truthy(line.date)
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
        if let Some(time) = truthy(line.time) {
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

/// Identity of a `toolCallId` as a JS `Map` key: a missing id (`undefined`) is distinct from
/// `null`, and every other JSON value keys by its canonical serialization.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct ToolCallKey(Option<String>);

impl ToolCallKey {
    pub fn of(invocation: &Value) -> Self {
        Self(invocation.get("toolCallId").map(Value::to_string))
    }
}

/// The invocation whose `toolName` and `args` describe an exchange's call.
#[derive(Clone, Copy, Debug)]
pub enum ToolSignature<'a> {
    /// A call-like invocation at `(message, part)`.
    Call {
        loc: (usize, usize),
        invocation: &'a Value,
    },
    /// The exchange's terminal invocation (used when no call-like invocation exists, or when the
    /// terminal carries `args`).
    Terminal,
}

/// The terminal invocation (`result`, `output-error` or `output-denied`) of an exchange.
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

/// Exchange table and per-run emission state of `createObserverToolFormattingState`.
#[derive(Debug)]
pub struct ObserverToolFormatting<'a> {
    pub exchanges: HashMap<ToolCallKey, ToolExchange<'a>>,
    /// Occurrence number of every tool-invocation part, keyed by `(message, part)`.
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

/// Builds the exchange table as `createObserverToolFormattingState` does.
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
