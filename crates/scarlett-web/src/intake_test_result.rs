use std::rc::Rc;

use dioxus::prelude::*;
use serde::Deserialize;

use crate::{api::BoardCatalog, dates, routes::board_route, shell::FactoryShellData};

#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub(super) struct TestResponse {
    item: TestItem,
    placement: Option<Placement>,
    reason: Option<String>,
    note: Option<String>,
    evaluator: String,
    boards: Vec<TestBoard>,
    pub(super) current: Option<CurrentPlacement>,
    moves: Vec<TestMove>,
}

impl TestResponse {
    pub(super) fn title(&self) -> &str {
        &self.item.title
    }

    pub(super) fn placement_label(&self, catalog: Option<&BoardCatalog>) -> String {
        self.placement.as_ref().map_or_else(
            || "Not routed".to_owned(),
            |placement| self.place(&placement.board_key, placement.phase.as_deref(), catalog),
        )
    }

    fn board_name<'a>(&'a self, key: &'a str) -> &'a str {
        self.boards
            .iter()
            .find(|board| board.board_key == key)
            .map_or(key, |board| board.name.as_str())
    }

    fn place(
        &self,
        board_key: &str,
        phase: Option<&str>,
        catalog: Option<&BoardCatalog>,
    ) -> String {
        let board = self.board_name(board_key);
        match phase {
            Some(phase) => {
                let name = catalog
                    .and_then(|catalog| catalog.boards.iter().find(|board| board.id == board_key))
                    .and_then(|board| board.phases.iter().find(|entry| entry.id == phase))
                    .map_or(phase, |entry| entry.name.as_deref().unwrap_or(&entry.title));
                format!("{board} › {name}")
            }
            None => board.to_owned(),
        }
    }
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
struct TestItem {
    title: String,
    url: Option<String>,
    kind: String,
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
struct Placement {
    board_key: String,
    phase: Option<String>,
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub(super) struct CurrentPlacement {
    board_key: String,
    phase: Option<String>,
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
struct TestBoard {
    board_key: String,
    name: String,
    rules: Vec<IntakeRule>,
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
struct IntakeRule {
    route_id: String,
    name: Option<String>,
    phase: String,
    outcome: String,
    #[serde(default)]
    failed: Vec<FailedCondition>,
    to: Option<RuleTarget>,
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
struct FailedCondition {
    field: String,
    operator: String,
    value: Option<serde_json::Value>,
    actual: serde_json::Value,
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
struct RuleTarget {
    board_key: String,
    route_id: String,
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
struct TestMove {
    decision_id: Option<String>,
    at: Option<String>,
    event: MoveEvent,
    outcome: String,
    to: Option<MoveTarget>,
    phase: Option<String>,
    reason: Option<String>,
    rules: Vec<MoveRule>,
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
struct MoveEvent {
    #[serde(rename = "type")]
    event_type: String,
    reason: Option<String>,
    labels: Option<ChangeSet>,
    assignees: Option<ChangeSet>,
    pull_request_trusted: Option<bool>,
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
struct ChangeSet {
    added: Vec<String>,
    removed: Vec<String>,
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
struct MoveTarget {
    board_key: String,
    phase: String,
    route_id: String,
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
struct MoveRule {
    route_id: String,
    name: Option<String>,
    outcome: String,
    #[serde(default)]
    failed: Vec<FailedCondition>,
    to: Option<RuleTarget>,
    reason: Option<String>,
}

#[component]
pub(super) fn TestResult(
    project_id: String,
    result: Rc<TestResponse>,
    can_edit: bool,
    on_edit: EventHandler<(String, String)>,
) -> Element {
    let shell = use_context::<FactoryShellData>();
    let shell = shell.read();
    let catalog = shell
        .as_ref()
        .and_then(|data| data.as_ref().ok())
        .map(|(_, catalog)| catalog);
    let rule_name = |board_key: &str, route_id: &str| {
        result
            .boards
            .iter()
            .find(|board| board.board_key == board_key)
            .and_then(|board| {
                board
                    .rules
                    .iter()
                    .find(|rule| rule.route_id == route_id)
                    .map(|rule| {
                        format!(
                            "{} › {}",
                            board.name,
                            rule.name.as_deref().unwrap_or("Unnamed rule")
                        )
                    })
            })
            .unwrap_or_else(|| result.board_name(board_key).to_owned())
    };
    let board_name = |key: &str| result.board_name(key).to_owned();
    let place = |board_key: &str, phase: Option<&str>| result.place(board_key, phase, catalog);
    let editable = |rule_id: &str| can_edit && !rule_id.starts_with("draft:");
    let kind = match result.item.kind.as_str() {
        "card" => "Card",
        "not_routed" => "Not routed item",
        "fetched" => "Read from its source, not filed",
        _ => "Item",
    };
    let reason = result.reason.as_deref().unwrap_or_default();
    rsx! {
        article { class: "intake-test-result",
            header {
                if let Some(url) = result.item.url.as_deref().filter(|url| safe_http_url(url)) {
                    p { class: "muted",
                        a { href: "{url}", target: "_blank", rel: "noreferrer", "{item_source(url)}" }
                    }
                    h2 { a { href: "{url}", target: "_blank", rel: "noreferrer", "{result.item.title}" } }
                    p { class: "muted", "{kind}" }
                } else {
                    p { class: "muted", "{kind}" }
                    h2 { "{result.item.title}" }
                }
            }
            if result.placement.is_some() {
                p { class: "intake-test-placement", "Goes to {result.placement_label(catalog)}" }
            } else {
                p { class: "notice warning", "Not routed. {reason}" }
            }
            if result.evaluator != "intake-order" {
                p { class: "notice", "This project still files new issues and pull requests with the old route list, so filing may differ from this answer until it switches to intake order." }
            }
            if let Some(note) = result.note.as_deref() { p { class: "muted", "{note}" } }
            section { aria_label: "Board rule results",
                h3 { "Board rules" }
                for board in &result.boards {
                    section { key: "{board.board_key}", class: "intake-test-board",
                        h4 { "{board.name}" }
                        if board.rules.is_empty() { p { class: "muted", "No intake rules." } }
                        for rule in &board.rules {
                            div { key: "{rule.route_id}", class: "intake-test-rule",
                                div {
                                    strong { {rule.name.as_deref().unwrap_or("Unnamed rule")} }
                                    p { class: "muted", "{rule_verdict(rule, &rule_name)}" }
                                }
                                if editable(&rule.route_id) && (rule.outcome == "took" || rule.outcome == "lost") {
                                    button {
                                        r#type: "button",
                                        aria_label: format!("Edit {}", rule.name.as_deref().unwrap_or("Unnamed rule")),
                                        onclick: {
                                            let key = board.board_key.clone();
                                            let route = rule.route_id.clone();
                                            move |_| on_edit.call((key.clone(), route.clone()))
                                        },
                                        "Edit"
                                    }
                                }
                            }
                        }
                    }
                }
            }
            if let Some(current) = result.current.as_ref() {
                section { aria_label: "Current card", class: "intake-test-card",
                    h3 { "Current card" }
                    p { "{place(&current.board_key, current.phase.as_deref())}" }
                    if !result.moves.is_empty() {
                        ul { aria_label: "Card moves",
                            for (index, movement) in result.moves.iter().enumerate() {
                                li { key: "{index}",
                                    if let Some(at) = movement.at.as_deref() {
                                        time { datetime: "{at}", class: "muted", "{dates::decision_time(at)}" }
                                    } else {
                                        strong { "Simulated event" }
                                    }
                                    p { "{event_label(&movement.event)}" }
                                    p { class: "muted", "{move_verdict(movement, &board_name)}" }
                                    for rule in &movement.rules {
                                        div { class: "intake-test-rule",
                                            div {
                                                strong { {rule.name.as_deref().unwrap_or("Unnamed rule")} }
                                                p { class: "muted", "{move_rule_verdict(rule, &movement.rules)}" }
                                            }
                                            if editable(&rule.route_id) && (rule.outcome == "took" || rule.outcome == "lost") {
                                                button {
                                                    r#type: "button",
                                                    aria_label: format!("Edit {}", rule.name.as_deref().unwrap_or("Unnamed rule")),
                                                    onclick: {
                                                        let key = current.board_key.clone();
                                                        let route = rule.route_id.clone();
                                                        move |_| on_edit.call((key.clone(), route.clone()))
                                                    },
                                                    "Edit"
                                                }
                                            }
                                        }
                                    }
                                }
                            }
                        }
                        p { class: "muted", "Replays run against the card's current phase and facts." }
                    }
                }
            }
            if let Some(placement) = result.placement.as_ref() {
                Link { to: board_route(&project_id, &placement.board_key, None), "Open {board_name(&placement.board_key)}" }
            }
        }
    }
}

fn safe_http_url(url: &str) -> bool {
    url.split_once("://").is_some_and(|(scheme, _)| {
        scheme.eq_ignore_ascii_case("https") || scheme.eq_ignore_ascii_case("http")
    })
}

fn item_source(url: &str) -> String {
    url.strip_prefix("https://")
        .or_else(|| url.strip_prefix("http://"))
        .unwrap_or(url)
        .trim_end_matches('/')
        .to_string()
}

fn failed_label(condition: &FailedCondition) -> String {
    let show = |value: &serde_json::Value| match value {
        serde_json::Value::Array(values) if values.is_empty() => "empty".to_string(),
        serde_json::Value::Array(values) => {
            values.iter().map(value_text).collect::<Vec<_>>().join(", ")
        }
        value => value_text(value),
    };
    let wanted = condition
        .value
        .as_ref()
        .map(|value| format!("{} {}", condition.operator, show(value)))
        .unwrap_or_else(|| condition.operator.clone());
    if condition.actual.is_null() {
        format!("{} has no value, wanted {}", condition.field, wanted)
    } else {
        format!(
            "{} is {}, wanted {}",
            condition.field,
            show(&condition.actual),
            wanted
        )
    }
}

fn value_text(value: &serde_json::Value) -> String {
    match value {
        serde_json::Value::String(s) => s.clone(),
        _ => value.to_string(),
    }
}

fn rule_verdict(rule: &IntakeRule, name: &impl Fn(&str, &str) -> String) -> String {
    match rule.outcome.as_str() {
        "took" => "yes".into(),
        "lost" => rule
            .to
            .as_ref()
            .map(|to| {
                format!(
                    "matched, but {} took it first",
                    name(&to.board_key, &to.route_id)
                )
            })
            .unwrap_or_else(|| "matched, but an earlier rule took it".into()),
        "phase_refuses" => format!("matched, but its phase {} can't hold this item", rule.phase),
        "disabled" => "off".into(),
        "no_match" if !rule.failed.is_empty() => format!(
            "no, {}",
            rule.failed
                .iter()
                .map(failed_label)
                .collect::<Vec<_>>()
                .join("; ")
        ),
        _ => "no".into(),
    }
}

fn changes(name: &str, change: &Option<ChangeSet>) -> Option<String> {
    let change = change.as_ref()?;
    let mut parts = change
        .added
        .iter()
        .map(|value| format!("+{value}"))
        .collect::<Vec<_>>();
    parts.extend(change.removed.iter().map(|value| format!("−{value}")));
    if parts.is_empty() {
        None
    } else {
        Some(format!("{name} {}", parts.join(" ")))
    }
}

fn event_label(event: &MoveEvent) -> String {
    let head = event
        .reason
        .as_ref()
        .map(|reason| format!("{} ({reason})", event.event_type))
        .unwrap_or_else(|| event.event_type.clone());
    let mut parts = vec![head];
    parts.extend(changes("labels", &event.labels));
    parts.extend(changes("assignees", &event.assignees));
    if event.pull_request_trusted == Some(false) {
        parts.push("from an untrusted author".into());
    }
    parts.join(", ")
}

fn move_verdict(movement: &TestMove, board_name: &impl Fn(&str) -> String) -> String {
    match movement.outcome.as_str() {
        "moves" => movement
            .to
            .as_ref()
            .map(|to| format!("moves to {} › {}", board_name(&to.board_key), to.phase))
            .unwrap_or_else(|| "moves".into()),
        "stays" => "stays where it is".into(),
        "rule_default" => movement
            .phase
            .as_ref()
            .map(|phase| format!("no rule takes it, so the integration moves it to {phase}"))
            .unwrap_or_else(|| "no rule takes it, and the integration doesn't move it".into()),
        "ignored" => movement
            .reason
            .as_ref()
            .map(|reason| format!("ignored. {reason}"))
            .unwrap_or_else(|| "ignored".into()),
        _ => movement
            .reason
            .as_ref()
            .map(|reason| format!("can't tell. {reason}"))
            .unwrap_or_else(|| "can't tell".into()),
    }
}

fn move_rule_verdict(rule: &MoveRule, rules: &[MoveRule]) -> String {
    match rule.outcome.as_str() {
        "took" => "yes".into(),
        "lost" => rule
            .to
            .as_ref()
            .map(|to| {
                let name = rules
                    .iter()
                    .find(|candidate| candidate.route_id == to.route_id)
                    .and_then(|candidate| candidate.name.as_deref())
                    .unwrap_or("another rule");
                format!("matched, but {name} took it first")
            })
            .unwrap_or_else(|| "matched, but an earlier rule took it".into()),
        "skipped" => rule
            .reason
            .as_ref()
            .map(|reason| format!("skipped, {}", reason))
            .unwrap_or_else(|| "skipped, its target can't take the card".into()),
        "disabled" => "off".into(),
        "no_match" if !rule.failed.is_empty() => format!(
            "no, {}",
            rule.failed
                .iter()
                .map(failed_label)
                .collect::<Vec<_>>()
                .join("; ")
        ),
        _ => "no".into(),
    }
}
