use dioxus::prelude::*;
use serde_json::Value;

use super::{
    menu::{MenuItem, RowMenu},
    model::Draft,
    rules::{
        Group, History, ItemGroup, Joiner, MAX_RULE_DEPTH, Node, Operator, Rule, item_condition,
        merge_key,
    },
    schema::{self, FieldLevel, FieldOption},
    values::ValueField,
    widgets::{Modal, focus_if_lost, focus_next, in_text_entry},
};
use crate::ui::{Button, Icon};

const ADD_FIRST: &str = "rule-add-first";

#[derive(Clone, Copy, PartialEq)]
struct Tree {
    draft: Signal<Draft>,
    schema: Memo<Value>,
    history: Signal<History>,
    dragging: Signal<Option<Vec<usize>>>,
    over: Signal<Option<(Vec<usize>, usize)>>,
}

fn key_of(path: &[usize]) -> String {
    path.iter()
        .map(ToString::to_string)
        .collect::<Vec<_>>()
        .join("-")
}

fn child(path: &[usize], index: usize) -> Vec<usize> {
    let mut path = path.to_vec();
    path.push(index);
    path
}

fn grip_id(path: &[usize]) -> String {
    format!("rule-grip-{}", key_of(path))
}

fn field_id(root: &Group, path: &[usize]) -> String {
    let mut path = path.to_vec();
    while let Some(Node::Group(_)) = root.node(&path) {
        path.push(0);
    }
    format!("rule-field-{}", key_of(&path))
}

impl Tree {
    fn root(self) -> Group {
        let draft = self.draft.read();
        match &draft.form.rules {
            Some(rules) => rules.clone(),
            None => Group::default(),
        }
    }

    fn commit(mut self, next: Group, merge: Option<String>, focus: Option<String>) {
        let previous = self.draft.write().form.rules.replace(next);
        self.history.write().record(previous, merge);
        if let Some(id) = focus {
            focus_next(id);
        }
    }

    fn edit(self, change: impl FnOnce(&mut Group)) {
        let mut root = self.root();
        change(&mut root);
        self.commit(root, None, None);
    }

    fn insert(self, group: &[usize], index: usize, node: Node) {
        let mut root = self.root();
        root.insert(group, index, node);
        let focus = field_id(&root, &child(group, index));
        self.commit(root, None, Some(focus));
    }

    fn duplicate(self, path: &[usize]) {
        let Some((index, parent)) = path.split_last() else {
            return;
        };
        let mut root = self.root();
        root.duplicate(path);
        let focus = field_id(&root, &child(parent, index + 1));
        self.commit(root, None, Some(focus));
    }

    fn remove(self, path: &[usize]) {
        let mut root = self.root();
        root.remove(path);
        let focus = root
            .focus_after_removal(path)
            .map_or_else(|| ADD_FIRST.to_owned(), |path| field_id(&root, &path));
        self.commit(root, None, Some(focus));
    }

    fn relocate(self, path: &[usize], target: &[usize], index: usize) {
        if let Some((root, landed)) = self.root().moved(path, target, index) {
            self.commit(root, None, Some(grip_id(&landed)));
        }
    }

    fn undo(mut self) {
        let current = self.draft.peek().form.rules.clone();
        if let Some(previous) = self.history.write().undo(current) {
            self.draft.write().form.rules = previous;
            focus_if_lost("rule-undo");
        }
    }

    fn redo(mut self) {
        let current = self.draft.peek().form.rules.clone();
        if let Some(next) = self.history.write().redo(current) {
            self.draft.write().form.rules = next;
            focus_if_lost("rule-redo");
        }
    }
}

#[component]
pub(super) fn DisplayConditions(draft: Signal<Draft>, schema: Memo<Value>) -> Element {
    let mut open = use_signal(|| false);
    if !schema::has_properties(&schema.read()) {
        return rsx! {};
    }
    let count = draft.read().form.rules.as_ref().map_or(0, Group::count);
    let label = if count > 0 {
        format!("{count} rules")
    } else {
        "Display Conditions".to_owned()
    };
    rsx! {
        button {
            r#type: "button",
            class: "action prompt-conditions-button",
            title: "Display Conditions",
            "data-testid": "prompt-display-conditions",
            "data-active": (count > 0).to_string(),
            aria_haspopup: "dialog",
            onclick: move |_| open.set(true),
            {Icon::Sliders.draw()}
            "{label}"
        }
        Modal {
            open,
            id: "prompt-conditions",
            title: "Display Conditions for Prompt Block",
            description: "Configure when this entity should be displayed based on variable values.",
            RuleBuilder { draft, schema }
        }
    }
}

#[component]
fn RuleBuilder(draft: Signal<Draft>, schema: Memo<Value>) -> Element {
    let tree = Tree {
        draft,
        schema,
        history: use_signal(History::default),
        dragging: use_signal(|| None),
        over: use_signal(|| None),
    };
    let root = tree.root();
    let is_dragging = tree.dragging.read().is_some();
    let has_history = tree.history.read().can_undo() || tree.history.read().can_redo();
    rsx! {
        div {
            class: "rule-builder",
            "data-dragging": is_dragging.to_string(),
            onkeydown: move |event| {
                let modifiers = event.modifiers();
                if event.is_composing() || modifiers.alt() || !(modifiers.ctrl() || modifiers.meta()) || in_text_entry(&event) {
                    return;
                }
                let Key::Character(key) = event.key() else { return };
                match key.to_lowercase().as_str() {
                    "z" if modifiers.shift() => tree.redo(),
                    "z" => tree.undo(),
                    "y" if modifiers.ctrl() && !modifiers.meta() => tree.redo(),
                    _ => return,
                }
                event.prevent_default();
            },
            if root.conditions.is_empty() {
                div { class: "rule-empty",
                    p { class: "muted", "No conditions" }
                    if has_history { HistoryButtons { tree } }
                    button {
                        r#type: "button", class: "action", id: ADD_FIRST,
                        onclick: move |_| tree.insert(&[], 0, Node::Rule(Rule::default())),
                        {Icon::Add.draw()} "Add rule"
                    }
                }
            } else {
                GroupView { tree, group: root, path: Vec::new() }
            }
        }
    }
}

#[component]
fn HistoryButtons(tree: Tree) -> Element {
    let history = tree.history.read();
    rsx! {
        div { class: "rule-history",
            button {
                r#type: "button", class: "action", id: "rule-undo", title: "Undo (Ctrl+Z)",
                aria_disabled: (!history.can_undo()).to_string(),
                onclick: move |_| tree.undo(),
                "Undo"
            }
            button {
                r#type: "button", class: "action", id: "rule-redo", title: "Redo (Ctrl+Shift+Z)",
                aria_disabled: (!history.can_redo()).to_string(),
                onclick: move |_| tree.redo(),
                "Redo"
            }
        }
    }
}

#[component]
fn DropZone(tree: Tree, group: Vec<usize>, index: usize) -> Element {
    let mut tree = tree;
    let allowed = tree
        .dragging
        .read()
        .as_ref()
        .is_some_and(|path| tree.root().moved(path, &group, index).is_some());
    let here = (group, index);
    let is_over = allowed && tree.over.read().as_ref() == Some(&here);
    let entered = here.clone();
    rsx! {
        div {
            class: "rule-drop",
            "aria-hidden": "true",
            "data-allowed": allowed.to_string(),
            "data-over": is_over.to_string(),
            ondragover: move |event| {
                if allowed {
                    event.prevent_default();
                    event.data_transfer().set_drop_effect("move");
                    if tree.over.peek().as_ref() != Some(&entered) {
                        tree.over.set(Some(entered.clone()));
                    }
                }
            },
            ondrop: move |event| {
                event.prevent_default();
                let dragged = tree.dragging.write().take();
                tree.over.set(None);
                if let Some(path) = dragged {
                    tree.relocate(&path, &here.0, here.1);
                }
            },
        }
    }
}

#[component]
fn GroupView(tree: Tree, group: Group, path: Vec<usize>) -> Element {
    let is_root = path.is_empty();
    let count = group.count();
    let length = group.conditions.len();
    let joiner = group.operator;
    let removed = path.clone();
    let rule_target = path.clone();
    let group_target = path.clone();
    rsx! {
        div {
            class: "rule-group", role: "group", "data-root": is_root.to_string(),
            aria_label: "Conditions joined with {joiner.word()}",
            if !is_root {
                div { class: "rule-group-header",
                    strong { "Group" }
                    span { class: "muted", if count == 1 { "1 condition" } else { "{count} conditions" } }
                    button {
                        r#type: "button", class: "prompt-icon", aria_label: "Remove group", title: "Remove group",
                        onclick: move |_| tree.remove(&removed),
                        {Icon::Cancel.draw()}
                    }
                }
            }
            for (index , node) in group.conditions.into_iter().enumerate() {
                RuleItem { key: "{index}", tree, node, path: child(&path, index), joiner, siblings: length }
            }
            div { class: "rule-footer",
                DropZone { tree, group: path.clone(), index: length }
                Button {
                    icon: Icon::Add,
                    onclick: move |_| tree.insert(&rule_target, length, Node::Rule(Rule::default())),
                    "Add rule"
                }
                if path.len() + 1 < MAX_RULE_DEPTH {
                    Button {
                        icon: Icon::List,
                        onclick: move |_| tree.insert(&group_target, length, Node::Group(Group::starting(joiner.opposite()))),
                        "Add group"
                    }
                }
                if is_root { HistoryButtons { tree } }
            }
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum RowAction {
    InsertAt(usize),
    Duplicate,
    MoveTo(Vec<usize>, usize),
    Remove,
}

impl Tree {
    fn perform(self, path: &[usize], action: &RowAction) {
        match action {
            RowAction::InsertAt(index) => {
                if let Some((_, parent)) = path.split_last() {
                    self.insert(parent, *index, Node::Rule(Rule::default()));
                }
            }
            RowAction::Duplicate => self.duplicate(path),
            RowAction::MoveTo(target, index) => self.relocate(path, target, *index),
            RowAction::Remove => self.remove(path),
        }
    }
}

fn row_actions(
    root: &Group,
    path: &[usize],
    noun: &str,
    siblings: usize,
) -> Vec<(MenuItem, RowAction)> {
    let Some((&index, parent)) = path.split_last() else {
        return Vec::new();
    };
    let mut actions = vec![
        (MenuItem::new("Add rule above"), RowAction::InsertAt(index)),
        (
            MenuItem::new("Add rule below"),
            RowAction::InsertAt(index + 1),
        ),
        (
            MenuItem::new(format!("Duplicate {noun}")),
            RowAction::Duplicate,
        ),
        (
            MenuItem::new("Move up").disabled(index == 0),
            RowAction::MoveTo(parent.to_vec(), index.saturating_sub(1)),
        ),
        (
            MenuItem::new("Move down").disabled(index + 1 == siblings),
            RowAction::MoveTo(parent.to_vec(), index + 2),
        ),
    ];
    if let Some(above) = index.checked_sub(1).map(|above| child(parent, above))
        && let Some(Node::Group(group)) = root.node(&above)
        && root.can_move_into(path, &above)
    {
        actions.push((
            MenuItem::new("Move into group above"),
            RowAction::MoveTo(above, group.conditions.len()),
        ));
    }
    if let Some((&slot, outer)) = parent.split_last() {
        actions.push((
            MenuItem::new("Move out of group"),
            RowAction::MoveTo(outer.to_vec(), slot + 1),
        ));
    }
    actions.push((
        MenuItem::new(format!("Remove {noun}")).danger(),
        RowAction::Remove,
    ));
    actions
}

#[component]
fn RuleItem(tree: Tree, node: Node, path: Vec<usize>, joiner: Joiner, siblings: usize) -> Element {
    let mut tree = tree;
    let Some((&index, parent)) = path.split_last() else {
        return rsx! {};
    };
    let parent = parent.to_vec();
    let is_moving = tree.dragging.read().as_deref() == Some(path.as_slice());
    let (label, noun) = match node {
        Node::Rule(_) => ("Rule actions", "rule"),
        Node::Group(_) => ("Group actions", "group"),
    };
    let (items, actions): (Vec<_>, Vec<_>) = row_actions(&tree.root(), &path, noun, siblings)
        .into_iter()
        .unzip();
    let (inserted, joined, dragged, acted) =
        (parent.clone(), parent.clone(), path.clone(), path.clone());
    let (row, grip) = (key_of(&path), grip_id(&path));
    rsx! {
        div { class: "rule-row", "data-rule-row": "{row}", "data-moving": is_moving.to_string(),
            DropZone { tree, group: parent, index }
            if index > 0 {
                button {
                    r#type: "button", class: "rule-insert", tabindex: "-1", "aria-hidden": "true", title: "Add rule here",
                    onclick: move |_| tree.insert(&inserted, index, Node::Rule(Rule::default())),
                    {Icon::Add.draw()}
                }
            }
            div { class: "rule-lead",
                RowMenu {
                    id: grip,
                    label,
                    items,
                    onselect: move |index: usize| {
                        if let Some(action) = actions.get(index) {
                            tree.perform(&acted, action);
                        }
                    },
                    ondragstart: move |event: DragEvent| {
                        event.data_transfer().set_effect_allowed("move");
                        if let Err(error) = event.data_transfer().set_data("text/plain", label) {
                            tracing::warn!(error, "Could not start moving a rule");
                        }
                        tree.dragging.set(Some(dragged.clone()));
                    },
                    ondragend: move |_| {
                        tree.dragging.set(None);
                        tree.over.set(None);
                    },
                }
                Connector {
                    index, joiner,
                    onchange: move |joiner| tree.edit(|root| root.set_joiner(&joined, joiner)),
                }
            }
            match node {
                Node::Rule(rule) => rsx! { RuleRow { tree, rule, path } },
                Node::Group(group) => rsx! { GroupView { tree, group, path } },
            }
        }
    }
}

#[component]
fn Connector(index: usize, joiner: Joiner, onchange: EventHandler<Joiner>) -> Element {
    if index == 0 {
        return rsx! { span { class: "rule-connector muted", "Where" } };
    }
    rsx! {
        select {
            class: "rule-connector",
            aria_label: "Match all or any",
            title: if joiner == Joiner::And { "and: all must match" } else { "or: any can match" },
            onchange: move |event| {
                let next = if event.value() == Joiner::Or.word() { Joiner::Or } else { Joiner::And };
                if next != joiner {
                    onchange.call(next);
                }
            },
            option { value: "and", selected: joiner == Joiner::And, "and" }
            option { value: "or", selected: joiner == Joiner::Or, "or" }
        }
    }
}

#[component]
fn FieldPicker(
    schema: Value,
    value: String,
    id: Option<String>,
    onchange: EventHandler<String>,
) -> Element {
    let levels = schema::field_levels(&schema, &value);
    if levels.is_empty() {
        return rsx! { p { class: "muted", "No fields available" } };
    }
    rsx! {
        for (index , level) in levels.into_iter().enumerate() {
            span { key: "{index}", class: "rule-level",
                if index > 0 { span { class: "muted", "aria-hidden": "true", "." } }
                LevelPicker { level, is_root: index == 0, id: id.clone().filter(|_| index == 0), onchange }
            }
        }
    }
}

#[component]
fn LevelPicker(
    level: FieldLevel,
    is_root: bool,
    id: Option<String>,
    onchange: EventHandler<String>,
) -> Element {
    let is_chosen = level
        .options
        .iter()
        .any(|option| option.path == level.value);
    rsx! {
        select {
            id,
            aria_label: if is_root { "Field" } else { "Property" },
            onchange: move |event| onchange.call(event.value()),
            option { value: "", disabled: true, selected: !is_chosen,
                if is_root { "Select field" } else { "Select property" }
            }
            for option in level.options {
                option { key: "{option.path}", value: "{option.path}", selected: option.path == level.value, "{option.label}" }
            }
        }
    }
}

#[component]
fn OperatorPicker(
    value: Operator,
    operators: &'static [Operator],
    onchange: EventHandler<Operator>,
) -> Element {
    rsx! {
        select {
            aria_label: "Operator",
            onchange: move |event| {
                if let Some(operator) = Operator::parse(&event.value()) {
                    onchange.call(operator);
                }
            },
            if !operators.contains(&value) {
                option { value: value.label(), disabled: true, selected: true, "{value.label()}" }
            }
            for operator in operators.iter().copied() {
                option { key: "{operator.label()}", value: operator.label(), selected: operator == value, "{operator.label()}" }
            }
        }
    }
}

#[component]
fn RuleRow(tree: Tree, rule: Rule, path: Vec<usize>) -> Element {
    let schema = tree.schema.read();
    let field = schema::field_at(&schema, &rule.field);
    let is_array = field.as_ref().is_some_and(FieldOption::is_array);
    let is_primitive = field.as_ref().is_some_and(FieldOption::is_primitive);
    let items = field.as_ref().and_then(|field| field.items.clone());
    let quantified = (is_array && rule.operator.quantifies())
        .then(|| ItemGroup::read(rule.value.as_ref()))
        .flatten();
    let shows_value = !rule.operator.checks_existence()
        && (is_primitive || (is_array && Operator::WHOLE_ARRAY.contains(&rule.operator)));
    let id = format!("rule-field-{}", key_of(&path));
    let removed = path.clone();
    let previous = rule.clone();
    let change = use_callback(move |next: Rule| {
        let merge = merge_key(&path, &previous, &next);
        let mut root = tree.root();
        root.replace(&path, Node::Rule(next));
        tree.commit(root, merge, None);
    });
    let (fielded, operated, valued, grouped) =
        (rule.clone(), rule.clone(), rule.clone(), rule.clone());
    let operator_items = items.clone();
    rsx! {
        div { class: "rule-body",
            div { class: "rule-line",
                FieldPicker {
                    schema: schema.clone(), value: rule.field.clone(), id,
                    onchange: move |path: String| {
                        let target = schema::field_at(&tree.schema.peek(), &path);
                        change.call(fielded.clone().with_field(path, target.as_ref()));
                    },
                }
                if is_primitive || is_array {
                    OperatorPicker {
                        value: rule.operator,
                        operators: if is_array { &Operator::ARRAY_FIELD } else { &Operator::VALUES },
                        onchange: move |operator| change.call(operated.clone().with_operator(operator, operator_items.as_ref())),
                    }
                }
                if shows_value && let Some(field) = field {
                    ValueField {
                        value: rule.value, operator: rule.operator, kind: field.kind, choices: field.choices,
                        onchange: move |value| change.call(Rule { value, ..valued.clone() }),
                    }
                }
                button {
                    r#type: "button", class: "prompt-icon", aria_label: "Remove rule", title: "Remove rule",
                    onclick: move |_| tree.remove(&removed),
                    {Icon::Cancel.draw()}
                }
            }
            if let Some(group) = quantified {
                ItemConditions {
                    items, group,
                    onchange: move |group: ItemGroup| change.call(Rule { value: group.into_value(), ..grouped.clone() }),
                }
            }
        }
    }
}

#[component]
fn ItemConditions(
    items: Option<Value>,
    group: ItemGroup,
    onchange: EventHandler<ItemGroup>,
) -> Element {
    let item_kind = items.as_ref().map(schema::primary_type);
    let item_schema = items
        .as_ref()
        .filter(|items| item_kind == Some("object") && schema::has_properties(items))
        .cloned();
    let plain_kind = match item_kind {
        None | Some("object") => "string",
        Some(kind) => kind,
    }
    .to_owned();
    let choices = items
        .as_ref()
        .and_then(|items| items.get("enum"))
        .and_then(Value::as_array)
        .cloned();
    let added = group.clone();
    let changed = use_callback(move |(index, rule): (usize, Option<Rule>)| {
        let mut next = group.clone();
        match rule {
            Some(rule) => next.replace(index, rule),
            None => {
                next.conditions.remove(index);
            }
        }
        onchange.call(next);
    });
    let joined = added.clone();
    rsx! {
        div { class: "rule-items", role: "group", aria_label: "Item conditions",
            for (index , rule) in added.conditions.iter().cloned().enumerate() {
                div { key: "{index}", class: "rule-item",
                    Connector {
                        index, joiner: added.operator,
                        onchange: {
                            let joined = joined.clone();
                            move |operator| onchange.call(ItemGroup { operator, ..joined.clone() })
                        },
                    }
                    ItemRow {
                        item_schema: item_schema.clone(), plain_kind: plain_kind.clone(), choices: choices.clone(), rule,
                        onchange: move |rule| changed.call((index, Some(rule))),
                        onremove: move |()| changed.call((index, None)),
                    }
                }
            }
            Button {
                icon: Icon::Add,
                onclick: move |_| {
                    let mut next = added.clone();
                    next.conditions.push(item_condition(items.as_ref()));
                    onchange.call(next);
                },
                "Add item condition"
            }
        }
    }
}

#[component]
fn ItemRow(
    item_schema: Option<Value>,
    plain_kind: String,
    choices: Option<Vec<Value>>,
    rule: Rule,
    onchange: EventHandler<Rule>,
    onremove: EventHandler<()>,
) -> Element {
    let (kind, choices) = match &item_schema {
        Some(schema) => schema::field_at(schema, &rule.field)
            .map_or((None, None), |field| (Some(field.kind), field.choices)),
        None => (Some(plain_kind), choices),
    };
    let is_array = kind.as_deref() == Some("array");
    let is_primitive = kind.as_deref().is_some_and(schema::is_primitive);
    let shows_value = !rule.operator.checks_existence()
        && (is_primitive || (is_array && Operator::WHOLE_ARRAY.contains(&rule.operator)));
    let (fielded, operated, valued) = (rule.clone(), rule.clone(), rule.clone());
    rsx! {
        div { class: "rule-line",
            if let Some(schema) = item_schema {
                FieldPicker {
                    schema: schema.clone(), value: rule.field.clone(),
                    onchange: move |path: String| {
                        let target = schema::field_at(&schema, &path);
                        onchange.call(fielded.clone().with_item_field(path, target.as_ref()));
                    },
                }
            } else {
                span { class: "muted", "item" }
            }
            if is_primitive || is_array {
                OperatorPicker {
                    value: rule.operator,
                    operators: if is_array { &Operator::WHOLE_ARRAY } else { &Operator::VALUES },
                    onchange: move |operator| onchange.call(operated.clone().with_operator(operator, None)),
                }
            }
            if shows_value && let Some(kind) = kind {
                ValueField {
                    value: rule.value, operator: rule.operator, kind, choices,
                    onchange: move |value| onchange.call(Rule { value, ..valued.clone() }),
                }
            }
            button {
                r#type: "button", class: "prompt-icon", aria_label: "Remove item condition", title: "Remove item condition",
                onclick: move |_| onremove.call(()),
                {Icon::Cancel.draw()}
            }
        }
    }
}
