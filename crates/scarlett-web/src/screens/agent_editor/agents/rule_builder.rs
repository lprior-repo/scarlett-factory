use dioxus::prelude::*;
use serde_json::{Value, json};

use super::{
    rules::{
        ARRAY_OPERATORS, Join, MAX_DEPTH, Move, OPERATORS, Rule, RuleGroup, RuleNode, is_list,
        is_quantifier, kept, parse_value, show_value, takes_value,
    },
    schema::{self, Choice},
    widgets::{Dialog, Menu, MenuItem},
};
use crate::ui::{Button, Icon};

#[derive(Clone, PartialEq)]
enum Change {
    Put(Rule),
    Join(Join),
    AddRule,
    AddGroup,
    Act(Move),
}

#[component]
pub(super) fn DisplayConditions(
    name: String,
    schema: Option<Value>,
    rules: Option<RuleGroup>,
    on_change: EventHandler<Option<RuleGroup>>,
) -> Element {
    let mut open = use_signal(|| false);
    let defined = schema
        .as_ref()
        .and_then(|schema| schema.get("properties"))
        .and_then(Value::as_object)
        .is_some_and(|fields| !fields.is_empty());
    if !defined && rules.is_none() {
        return rsx! {};
    }
    rsx! {
        button { r#type: "button", class: "action", aria_label: "Display conditions for {name}", aria_haspopup: "dialog",
            onclick: move |_| open.set(true),
            {Icon::Routing.draw()}
            if rules.is_some() { "Conditions set" } else { "Conditions" }
        }
        if open() {
            ConditionsDialog { name: name.clone(), schema, rules, on_change, on_close: move |()| open.set(false) }
        }
    }
}

#[component]
pub(super) fn ConditionsDialog(
    name: String,
    schema: Option<Value>,
    rules: Option<RuleGroup>,
    on_change: EventHandler<Option<RuleGroup>>,
    on_close: EventHandler<()>,
) -> Element {
    let mut undo = use_signal(Vec::<Option<RuleGroup>>::new);
    let mut redo = use_signal(Vec::<Option<RuleGroup>>::new);
    let fields = match schema.as_ref() {
        Some(schema) => schema::choices(schema),
        None => Vec::new(),
    };
    let current = rules.clone();
    let apply = use_callback(move |next: Option<RuleGroup>| {
        undo.write().push(current.clone());
        redo.write().clear();
        on_change.call(next);
    });
    let (past, future) = (rules.clone(), rules.clone());
    let base = rules.clone();
    rsx! {
        Dialog { title: "Display Conditions for {name}", wide: true, on_close,
            description: "Configure when this entity should be displayed based on variable values.",
            div { class: "actions",
                Button { disabled: undo.read().is_empty(),
                    onclick: move |_| {
                        let last = undo.write().pop();
                        if let Some(last) = last { redo.write().push(past.clone()); on_change.call(last); }
                    },
                    "Undo"
                }
                Button { disabled: redo.read().is_empty(),
                    onclick: move |_| {
                        let next = redo.write().pop();
                        if let Some(next) = next { undo.write().push(future.clone()); on_change.call(next); }
                    },
                    "Redo"
                }
            }
            match rules {
                None => rsx! {
                    div { class: "cms-empty",
                        p { class: "muted", "No conditions" }
                        Button { icon: Icon::Add, onclick: move |_| apply.call(Some(RuleGroup::single())), "Add rule" }
                    }
                },
                Some(group) => rsx! {
                    GroupRow { group: group.clone(), root: group, path: Vec::new(), fields,
                        on_change: move |(path, change): (Vec<usize>, Change)| {
                            if let Some(mut next) = base.clone() {
                                edit(&mut next, &path, change);
                                apply.call(kept(next));
                            }
                        },
                    }
                },
            }
        }
    }
}

fn edit(root: &mut RuleGroup, path: &[usize], change: Change) {
    match change {
        Change::Put(rule) => {
            if let Some(slot) = root.rule_mut(path) {
                *slot = rule;
            }
        }
        Change::Join(join) => {
            if let Some(group) = root.group_mut(path) {
                group.operator = join;
            }
        }
        Change::AddRule => root.add_rule(path),
        Change::AddGroup => root.add_group(path),
        Change::Act(action) => {
            root.apply(path, action);
        }
    }
}

fn below(path: &[usize], index: usize) -> Vec<usize> {
    path.iter().copied().chain([index]).collect()
}

#[component]
fn GroupRow(
    group: RuleGroup,
    root: RuleGroup,
    path: Vec<usize>,
    fields: Vec<Choice>,
    on_change: EventHandler<(Vec<usize>, Change)>,
) -> Element {
    let join = group.operator;
    let (rule_path, group_path) = (path.clone(), path.clone());
    let can_nest = path.len() + 1 < MAX_DEPTH;
    rsx! {
        div { class: "cms-rules", role: "group", aria_label: "Condition group",
            for (index, node) in group.conditions.iter().cloned().enumerate() {
                div { key: "{index}", class: "cms-rule",
                    JoinCell { index, join, path: path.clone(), on_change }
                    match node {
                        RuleNode::Rule(rule) => rsx! {
                            RuleFields { rule, fields: fields.clone(),
                                on_change: {
                                    let at = below(&path, index);
                                    move |rule| on_change.call((at.clone(), Change::Put(rule)))
                                },
                            }
                            RowMenu { root: root.clone(), path: below(&path, index), group: false, on_change }
                        },
                        RuleNode::Group(nested) => rsx! {
                            GroupRow { group: nested, root: root.clone(), path: below(&path, index), fields: fields.clone(), on_change }
                            RowMenu { root: root.clone(), path: below(&path, index), group: true, on_change }
                        },
                    }
                }
            }
            div { class: "actions",
                Button { icon: Icon::Add, onclick: move |_| on_change.call((rule_path.clone(), Change::AddRule)), "Add rule" }
                if can_nest {
                    Button { icon: Icon::Add, onclick: move |_| on_change.call((group_path.clone(), Change::AddGroup)), "Add group" }
                }
            }
        }
    }
}

#[component]
fn JoinCell(
    index: usize,
    join: Join,
    path: Vec<usize>,
    on_change: EventHandler<(Vec<usize>, Change)>,
) -> Element {
    let word = if join == Join::And { "and" } else { "or" };
    match index {
        0 => rsx! { span { class: "cms-join", "Where" } },
        1 => rsx! {
            select { class: "cms-join", aria_label: "Match all or any", value: word,
                onchange: move |event| {
                    let join = if event.value() == "or" { Join::Or } else { Join::And };
                    on_change.call((path.clone(), Change::Join(join)));
                },
                option { value: "and", selected: join == Join::And, "and" }
                option { value: "or", selected: join == Join::Or, "or" }
            }
        },
        _ => rsx! { span { class: "cms-join", "{word}" } },
    }
}

#[component]
fn RowMenu(
    root: RuleGroup,
    path: Vec<usize>,
    group: bool,
    on_change: EventHandler<(Vec<usize>, Change)>,
) -> Element {
    let name = if group {
        "Group options"
    } else {
        "Rule options"
    };
    rsx! {
        Menu { label: name,
            for action in Move::ALL {
                MenuItem { key: "{action:?}", danger: action == Move::Remove, disabled: !root.allows(&path, action),
                    onclick: { let path = path.clone(); move |()| on_change.call((path.clone(), Change::Act(action))) },
                    {action.label(group)}
                }
            }
        }
    }
}

fn operators_for(is_array: bool) -> &'static [(&'static str, &'static str)] {
    if is_array {
        &ARRAY_OPERATORS
    } else {
        &OPERATORS
    }
}

#[component]
fn VariableField(
    rule: Rule,
    fields: Vec<Choice>,
    defined: bool,
    on_change: EventHandler<Rule>,
) -> Element {
    let for_field = rule.clone();
    let arrays: Vec<String> = fields
        .iter()
        .filter(|choice| choice.kind == "array")
        .map(|choice| choice.path.clone())
        .collect();
    rsx! {
        if fields.is_empty() {
            input { aria_label: "Variable", placeholder: "Item field", value: "{rule.field}",
                oninput: move |event| {
                    let mut next = for_field.clone();
                    next.field = event.value();
                    on_change.call(next);
                },
            }
        } else {
            select { aria_label: "Variable", value: "{rule.field}",
                onchange: move |event| {
                    let mut next = for_field.clone();
                    next.field = event.value();
                    let allowed = operators_for(arrays.contains(&next.field));
                    if !allowed.iter().any(|(id, _)| *id == next.operator) {
                        match allowed.first() {
                            Some((first, _)) => next.set_operator(first),
                            None => {}
                        }
                    }
                    on_change.call(next);
                },
                option { value: "", selected: rule.field.is_empty(), "Select a variable" }
                if !rule.field.is_empty() && !defined {
                    option { value: "{rule.field}", selected: true, "{rule.field} (not defined)" }
                }
                for choice in &fields {
                    option { key: "{choice.path}", value: "{choice.path}", selected: choice.path == rule.field, "{choice.path}" }
                }
            }
        }
    }
}

#[component]
fn OperatorSelect(rule: Rule, is_array: bool, on_change: EventHandler<Rule>) -> Element {
    let for_operator = rule.clone();
    let operators = operators_for(is_array);
    rsx! {
        select { aria_label: "Comparison", value: "{rule.operator}",
            onchange: move |event| {
                let mut next = for_operator.clone();
                next.set_operator(&event.value());
                on_change.call(next);
            },
            for (id, label) in operators {
                option { key: "{id}", value: *id, selected: *id == rule.operator, "{label}" }
            }
        }
    }
}

#[component]
fn RuleValue(
    rule: Rule,
    options: Vec<Value>,
    item_fields: Vec<Choice>,
    on_change: EventHandler<Rule>,
) -> Element {
    let (for_items, for_value) = (rule.clone(), rule.clone());
    rsx! {
        if is_quantifier(&rule.operator) {
            if let Some(items) = rule.items() {
                ItemConditions { items, fields: item_fields,
                    on_change: move |items: RuleGroup| {
                        let mut next = for_items.clone();
                        next.set_items(&items);
                        on_change.call(next);
                    },
                }
            }
        } else if takes_value(&rule.operator) {
            ValueInput { operator: rule.operator.clone(), value: rule.value.clone(), options,
                on_change: move |value| {
                    let mut next = for_value.clone();
                    next.value = Some(value);
                    on_change.call(next);
                },
            }
        }
    }
}

#[component]
fn RuleFields(rule: Rule, fields: Vec<Choice>, on_change: EventHandler<Rule>) -> Element {
    let chosen = fields
        .iter()
        .find(|choice| choice.path == rule.field)
        .cloned();
    let is_array = chosen.as_ref().is_some_and(|choice| choice.kind == "array");
    let options = match &chosen {
        Some(choice) => choice.options.clone(),
        None => Vec::new(),
    };
    let item_fields = match &chosen {
        Some(choice) => schema::choices(&choice.items),
        None => Vec::new(),
    };
    rsx! {
        div { class: "cms-rule-fields",
            VariableField { rule: rule.clone(), fields, defined: chosen.is_some(), on_change }
            OperatorSelect { rule: rule.clone(), is_array, on_change }
            RuleValue { rule, options, item_fields, on_change }
        }
    }
}

#[component]
fn ItemConditions(
    items: RuleGroup,
    fields: Vec<Choice>,
    on_change: EventHandler<RuleGroup>,
) -> Element {
    let adding = items.clone();
    let several = items.conditions.len() > 1;
    rsx! {
        div { class: "cms-rules", role: "group", aria_label: "Item conditions",
            for (index, node) in items.conditions.iter().cloned().enumerate() {
                if let RuleNode::Rule(rule) = node {
                    div { key: "{index}", class: "cms-rule",
                        JoinCell { index, join: items.operator, path: Vec::new(),
                            on_change: {
                                let items = items.clone();
                                move |(_, change): (Vec<usize>, Change)| if let Change::Join(operator) = change {
                                    on_change.call(RuleGroup { operator, ..items.clone() });
                                }
                            },
                        }
                        RuleFields { rule, fields: fields.clone(),
                            on_change: {
                                let items = items.clone();
                                move |rule| {
                                    let mut next = items.clone();
                                    next.conditions[index] = RuleNode::Rule(rule);
                                    on_change.call(next);
                                }
                            },
                        }
                        if several {
                            button { r#type: "button", class: "cms-icon", aria_label: "Remove item condition",
                                onclick: {
                                    let items = items.clone();
                                    move |_| {
                                        let mut next = items.clone();
                                        next.conditions.remove(index);
                                        on_change.call(next);
                                    }
                                },
                                {Icon::Cancel.draw()}
                            }
                        }
                    }
                }
            }
            Button { icon: Icon::Add,
                onclick: move |_| {
                    let mut next = adding.clone();
                    next.conditions.push(RuleNode::Rule(Rule::default()));
                    on_change.call(next);
                },
                "Add item condition"
            }
        }
    }
}

#[component]
fn ValueInput(
    operator: String,
    value: Option<Value>,
    options: Vec<Value>,
    on_change: EventHandler<Value>,
) -> Element {
    let mut typed = use_signal(|| show_value(value.as_ref()));
    let held = match value.clone() {
        Some(value) => value,
        None => json!(""),
    };
    if !options.is_empty() && !is_list(&operator) {
        let current = show_value(value.as_ref());
        let listed = options.clone();
        return rsx! {
            select { aria_label: "Value", value: "{current}",
                onchange: move |event| {
                    let picked = event.value();
                    let value = listed.iter().find(|option| show_value(Some(option)) == picked).cloned();
                    let value = match value {
                        Some(value) => value,
                        None => json!(""),
                    };
                    on_change.call(value);
                },
                option { value: "", selected: current.is_empty(), "Select a value" }
                for option in &options {
                    option { key: "{option}", value: show_value(Some(option)), selected: show_value(Some(option)) == current,
                        {show_value(Some(option))}
                    }
                }
            }
        };
    }
    let shown = if parse_value(&operator, &typed.read()) == held {
        typed()
    } else {
        show_value(value.as_ref())
    };
    let label = if is_list(&operator) {
        "Values, separated by commas"
    } else {
        "Value"
    };
    rsx! {
        input { aria_label: label, placeholder: label, value: "{shown}",
            oninput: move |event| {
                typed.set(event.value());
                on_change.call(parse_value(&operator, &event.value()));
            },
        }
    }
}
