use dioxus::prelude::*;
use serde_json::Value;

use super::rules::{
    Operator, parse_list, parse_number, parse_number_input, parse_string_list, parse_value,
    show_value, value_problem,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Entry {
    Text,
    String,
    Number,
    List,
    StringList,
}

impl Entry {
    pub(super) fn read(self, text: &str) -> Value {
        match self {
            Self::Text => parse_value(text),
            Self::String => Value::String(text.to_owned()),
            Self::Number => parse_number_input(text),
            Self::List => parse_list(text),
            Self::StringList => parse_string_list(text),
        }
    }

    pub(super) fn show(self, value: Option<&Value>) -> String {
        match (self, value) {
            (Self::Number, Some(value)) => parse_number(&show_value(Some(value)))
                .map(|number| number.to_string())
                .unwrap_or_else(|| show_value(Some(value))),
            (_, value) => show_value(value),
        }
    }
}

const fn is_plain(value: &Value) -> bool {
    !matches!(value, Value::Array(_) | Value::Object(_))
}

pub(super) fn fixed_choices(
    kind: &str,
    choices: Option<&[Value]>,
    operator: Operator,
) -> Vec<Value> {
    if !matches!(
        operator,
        Operator::Equals | Operator::NotEquals | Operator::In | Operator::NotIn
    ) {
        return Vec::new();
    }
    match choices {
        Some(choices) => choices
            .iter()
            .filter(|value| is_plain(value))
            .cloned()
            .collect(),
        None if kind == "boolean" => vec![Value::Bool(true), Value::Bool(false)],
        None => Vec::new(),
    }
}

#[derive(Clone, Debug, PartialEq)]
pub(super) struct Choice {
    pub(super) value: Value,
    pub(super) label: String,
    pub(super) selected: bool,
}

pub(super) fn choices_shown(fixed: &[Value], value: Option<&Value>, multiple: bool) -> Vec<Choice> {
    let chosen: Vec<&Value> = match value {
        Some(Value::Array(list)) => list.iter().collect(),
        Some(value) => vec![value],
        None => Vec::new(),
    };
    let chosen: Vec<&Value> = chosen
        .into_iter()
        .filter(|value| is_plain(value))
        .filter(|value| multiple || value.as_str() != Some("") || fixed.contains(value))
        .collect();
    let mut all: Vec<&Value> = fixed.iter().collect();
    for value in &chosen {
        if !all.contains(value) {
            all.push(value);
        }
    }
    all.iter()
        .map(|value| {
            let is_ambiguous = value.as_str().is_some_and(|text| {
                all.iter()
                    .any(|other| !other.is_string() && other.to_string() == text)
            });
            let text = if is_ambiguous {
                value.to_string()
            } else {
                show_value(Some(value))
            };
            let selected = if multiple {
                chosen.contains(value)
            } else {
                chosen.first() == Some(value)
            };
            Choice {
                value: (*value).clone(),
                label: if fixed.contains(value) {
                    text
                } else {
                    format!("{text} (unavailable)")
                },
                selected,
            }
        })
        .collect()
}

#[component]
pub(super) fn ValueField(
    value: Option<Value>,
    operator: Operator,
    kind: String,
    choices: Option<Vec<Value>>,
    onchange: EventHandler<Option<Value>>,
) -> Element {
    let is_list = operator.takes_list();
    let fixed = fixed_choices(&kind, choices.as_deref(), operator);
    if fixed.is_empty() {
        let entry = if is_list && kind == "string" {
            Entry::StringList
        } else if is_list {
            Entry::List
        } else if matches!(kind.as_str(), "number" | "integer") {
            Entry::Number
        } else if kind == "string" {
            Entry::String
        } else {
            Entry::Text
        };
        return rsx! {
            for entry in [entry] {
                TypedValue { key: "{entry:?}", value: value.clone(), entry, kind: kind.clone(), onchange }
            }
        };
    }
    let shown = choices_shown(&fixed, value.as_ref(), is_list);
    if is_list {
        return rsx! {
            div { class: "rule-choices", role: "group", aria_label: "Values",
                for (index , choice) in shown.iter().cloned().enumerate() {
                    label { key: "{index}",
                        input {
                            r#type: "checkbox", checked: choice.selected,
                            onchange: {
                                let shown = shown.clone();
                                move |event: FormEvent| {
                                    let list = shown
                                        .iter()
                                        .enumerate()
                                        .filter(|(at, choice)| if *at == index { event.checked() } else { choice.selected })
                                        .map(|(_, choice)| choice.value.clone())
                                        .collect();
                                    onchange.call(Some(Value::Array(list)));
                                }
                            },
                        }
                        "{choice.label}"
                    }
                }
            }
        };
    }
    let picked = shown.clone();
    rsx! {
        select {
            aria_label: "Value",
            onchange: move |event| {
                let choice = match event.value().parse::<usize>() {
                    Ok(index) => picked.get(index),
                    Err(_) => None,
                };
                onchange.call(choice.map(|choice| choice.value.clone()));
            },
            option { value: "", disabled: true, selected: !shown.iter().any(|choice| choice.selected), "Select value" }
            for (index , choice) in shown.iter().enumerate() {
                option { key: "{index}", value: "{index}", selected: choice.selected, "{choice.label}" }
            }
        }
    }
}

#[component]
fn TypedValue(
    value: Option<Value>,
    entry: Entry,
    kind: String,
    onchange: EventHandler<Option<Value>>,
) -> Element {
    let mut typed = use_signal(|| entry.show(value.as_ref()));
    let problem = value_problem(&kind, value.as_ref());
    let shown = {
        let typed = typed();
        if value.as_ref() == Some(&entry.read(&typed))
            || (entry == Entry::Number && parse_number(&typed).is_none())
        {
            typed
        } else {
            entry.show(value.as_ref())
        }
    };
    let (label, placeholder) = match entry {
        Entry::Text | Entry::String => ("Value", "Enter value"),
        Entry::Number => ("Value", "Enter number"),
        Entry::List | Entry::StringList => ("Values", "Enter values (comma-separated)"),
    };
    rsx! {
        input {
            r#type: "text",
            inputmode: if entry == Entry::Number { "decimal" } else { "text" },
            aria_label: label,
            aria_invalid: problem.is_some().to_string(),
            placeholder,
            value: shown,
            oninput: move |event| {
                let text = event.value();
                let value = entry.read(&text);
                typed.set(text);
                onchange.call(Some(value));
            },
        }
        if let Some(problem) = problem {
            span { class: "error", role: "alert", "{problem}" }
        }
    }
}
