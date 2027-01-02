use serde::{Deserialize, Deserializer, Serialize};
use serde_json::Value;

use super::schema::{self, FieldOption};

pub(super) const MAX_RULE_DEPTH: usize = 3;
const HISTORY_LIMIT: usize = 100;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "UPPERCASE")]
pub(super) enum Joiner {
    #[default]
    And,
    Or,
}

impl Joiner {
    pub(super) const fn word(self) -> &'static str {
        match self {
            Self::And => "and",
            Self::Or => "or",
        }
    }

    pub(super) const fn opposite(self) -> Self {
        match self {
            Self::And => Self::Or,
            Self::Or => Self::And,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum Operator {
    Equals,
    NotEquals,
    Contains,
    NotContains,
    GreaterThan,
    LessThan,
    GreaterThanOrEqual,
    LessThanOrEqual,
    In,
    NotIn,
    Exists,
    NotExists,
    Some,
    Every,
}

impl Operator {
    pub(super) const VALUES: [Self; 12] = [
        Self::Equals,
        Self::NotEquals,
        Self::Contains,
        Self::NotContains,
        Self::GreaterThan,
        Self::LessThan,
        Self::GreaterThanOrEqual,
        Self::LessThanOrEqual,
        Self::In,
        Self::NotIn,
        Self::Exists,
        Self::NotExists,
    ];
    pub(super) const WHOLE_ARRAY: [Self; 4] = [
        Self::Contains,
        Self::NotContains,
        Self::Exists,
        Self::NotExists,
    ];
    pub(super) const ARRAY_FIELD: [Self; 6] = [
        Self::Some,
        Self::Every,
        Self::Contains,
        Self::NotContains,
        Self::Exists,
        Self::NotExists,
    ];

    pub(super) const fn label(self) -> &'static str {
        match self {
            Self::Equals => "equals",
            Self::NotEquals => "not equals",
            Self::Contains => "contains",
            Self::NotContains => "not contains",
            Self::GreaterThan => "greater than",
            Self::LessThan => "less than",
            Self::GreaterThanOrEqual => "greater than or equal",
            Self::LessThanOrEqual => "less than or equal",
            Self::In => "in",
            Self::NotIn => "not in",
            Self::Exists => "exists",
            Self::NotExists => "not exists",
            Self::Some => "any item where",
            Self::Every => "every item where",
        }
    }

    pub(super) fn parse(label: &str) -> Option<Self> {
        Self::VALUES
            .into_iter()
            .chain([Self::Some, Self::Every])
            .find(|operator| operator.label() == label)
    }

    pub(super) const fn takes_list(self) -> bool {
        matches!(self, Self::In | Self::NotIn)
    }

    pub(super) const fn quantifies(self) -> bool {
        matches!(self, Self::Some | Self::Every)
    }

    pub(super) const fn checks_existence(self) -> bool {
        matches!(self, Self::Exists | Self::NotExists)
    }
}

fn present<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Option<Value>, D::Error> {
    Value::deserialize(deserializer).map(Some)
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(super) struct Rule {
    pub(super) field: String,
    pub(super) operator: Operator,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    pub(super) value: Option<Value>,
}

impl Default for Rule {
    fn default() -> Self {
        Self {
            field: String::new(),
            operator: Operator::Equals,
            value: Some(Value::String(String::new())),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub(super) enum Node {
    Rule(Rule),
    Group(Group),
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub(super) struct Group {
    pub(super) operator: Joiner,
    pub(super) conditions: Vec<Node>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(super) struct ItemGroup {
    pub(super) operator: Joiner,
    pub(super) conditions: Vec<Rule>,
}

impl ItemGroup {
    pub(super) fn replace(&mut self, index: usize, rule: Rule) {
        if let Some(slot) = self.conditions.get_mut(index) {
            *slot = if rule.operator.quantifies() {
                Rule {
                    field: rule.field,
                    ..Rule::default()
                }
            } else {
                rule
            };
        }
    }
    pub(super) fn read(value: Option<&Value>) -> Option<Self> {
        let value = value?;
        match Self::deserialize(value) {
            Ok(group) => Some(group),
            Err(_) => None,
        }
    }

    pub(super) fn starting(items: Option<&Value>) -> Self {
        Self {
            operator: Joiner::And,
            conditions: vec![item_condition(items)],
        }
    }

    pub(super) fn into_value(self) -> Option<Value> {
        match serde_json::to_value(self) {
            Ok(value) => Some(value),
            Err(_) => None,
        }
    }
}

pub(super) fn item_condition(items: Option<&Value>) -> Rule {
    Rule {
        operator: if items.map(schema::primary_type) == Some("array") {
            Operator::Contains
        } else {
            Operator::Equals
        },
        ..Rule::default()
    }
}

impl Rule {
    pub(super) fn with_operator(self, operator: Operator, items: Option<&Value>) -> Self {
        let Self {
            field,
            operator: previous,
            value,
        } = self;
        let item_group = ItemGroup::read(value.as_ref());
        let value = if operator.checks_existence() {
            None
        } else if operator.quantifies() {
            match item_group {
                Some(group) => group.into_value(),
                None => ItemGroup::starting(items).into_value(),
            }
        } else {
            let value = value.filter(|_| item_group.is_none());
            match (operator.takes_list(), previous.takes_list()) {
                (true, false) => Some(Value::Array(value.into_iter().collect())),
                (false, true) => match value {
                    Some(Value::Array(list)) => list.into_iter().next(),
                    other => other,
                },
                _ => value,
            }
        };
        Self {
            field,
            operator,
            value,
        }
    }

    pub(super) fn with_field(self, field: String, target: Option<&FieldOption>) -> Self {
        let Self {
            operator, value, ..
        } = self;
        let moved = Self {
            field,
            operator,
            value,
        };
        match target.filter(|option| option.is_array()) {
            Some(option) if operator.quantifies() => Self {
                value: ItemGroup::starting(option.items.as_ref()).into_value(),
                ..moved
            },
            Some(_) if Operator::ARRAY_FIELD.contains(&operator) => moved,
            Some(option) => moved.with_operator(Operator::Some, option.items.as_ref()),
            None if operator.quantifies() => moved.with_operator(Operator::Equals, None),
            None => moved,
        }
    }

    pub(super) fn with_item_field(self, field: String, target: Option<&FieldOption>) -> Self {
        let to_array = target.is_some_and(FieldOption::is_array);
        if to_array && !Operator::WHOLE_ARRAY.contains(&self.operator) {
            Self {
                field,
                value: Some(Value::String(String::new())),
                ..self
            }
            .with_operator(Operator::Contains, None)
        } else {
            Self { field, ..self }
        }
    }
}

impl Node {
    pub(super) fn count(&self) -> usize {
        match self {
            Self::Rule(_) => 1,
            Self::Group(group) => group.count(),
        }
    }

    fn height(&self) -> usize {
        match self {
            Self::Rule(_) => 0,
            Self::Group(group) => {
                let tallest = match group.conditions.iter().map(Self::height).max() {
                    Some(height) => height,
                    None => 0,
                };
                1 + tallest
            }
        }
    }
}

impl Group {
    pub(super) fn starting(operator: Joiner) -> Self {
        Self {
            operator,
            conditions: vec![Node::Rule(Rule::default())],
        }
    }

    pub(super) fn count(&self) -> usize {
        self.conditions.iter().map(Node::count).sum()
    }

    pub(super) fn group(&self, path: &[usize]) -> Option<&Self> {
        match path.split_first() {
            None => Some(self),
            Some((index, rest)) => match self.conditions.get(*index)? {
                Node::Group(group) => group.group(rest),
                Node::Rule(_) => None,
            },
        }
    }

    fn group_mut(&mut self, path: &[usize]) -> Option<&mut Self> {
        match path.split_first() {
            None => Some(self),
            Some((index, rest)) => match self.conditions.get_mut(*index)? {
                Node::Group(group) => group.group_mut(rest),
                Node::Rule(_) => None,
            },
        }
    }

    pub(super) fn node(&self, path: &[usize]) -> Option<&Node> {
        let (index, parent) = path.split_last()?;
        self.group(parent)?.conditions.get(*index)
    }

    pub(super) fn replace(&mut self, path: &[usize], node: Node) {
        if let Some((index, parent)) = path.split_last()
            && let Some(slot) = self
                .group_mut(parent)
                .and_then(|group| group.conditions.get_mut(*index))
        {
            *slot = node;
        }
    }

    pub(super) fn set_joiner(&mut self, path: &[usize], operator: Joiner) {
        if let Some(group) = self.group_mut(path) {
            group.operator = operator;
        }
    }

    pub(super) fn insert(&mut self, path: &[usize], index: usize, node: Node) {
        if let Some(group) = self.group_mut(path) {
            let index = index.min(group.conditions.len());
            group.conditions.insert(index, node);
        }
    }

    pub(super) fn remove(&mut self, path: &[usize]) {
        self.take(path);
        self.prune(None);
    }

    pub(super) fn duplicate(&mut self, path: &[usize]) {
        if let Some(node) = self.node(path).cloned()
            && let Some((index, parent)) = path.split_last()
        {
            self.insert(parent, index + 1, node);
        }
    }

    fn take(&mut self, path: &[usize]) -> Option<Node> {
        let (index, parent) = path.split_last()?;
        let group = self.group_mut(parent)?;
        (*index < group.conditions.len()).then(|| group.conditions.remove(*index))
    }

    fn prune(&mut self, landed: Option<&mut Vec<usize>>) {
        let mut landed = landed;
        let mut index = 0;
        while let Some(node) = self.conditions.get_mut(index) {
            let on_path = landed
                .as_deref()
                .is_some_and(|path| path.first() == Some(&index));
            let empty = match node {
                Node::Rule(_) => false,
                Node::Group(group) => {
                    if on_path && let Some(path) = landed.as_deref_mut() {
                        let mut rest = path.split_off(1);
                        group.prune((!rest.is_empty()).then_some(&mut rest));
                        path.append(&mut rest);
                    } else {
                        group.prune(None);
                    }
                    group.conditions.is_empty()
                }
            };
            if empty {
                self.conditions.remove(index);
                if let Some(first) = landed.as_deref_mut().and_then(|path| path.first_mut())
                    && *first > index
                {
                    *first -= 1;
                }
            } else {
                index += 1;
            }
        }
    }

    pub(super) fn can_move_into(&self, path: &[usize], target: &[usize]) -> bool {
        let Some(node) = self.node(path) else {
            return false;
        };
        self.group(target).is_some()
            && !target.starts_with(path)
            && target.len() + node.height() < MAX_RULE_DEPTH
    }

    pub(super) fn moved(
        &self,
        path: &[usize],
        target: &[usize],
        index: usize,
    ) -> Option<(Self, Vec<usize>)> {
        if !self.can_move_into(path, target) {
            return None;
        }
        let (from, parent) = path.split_last()?;
        let same_group = parent == target;
        if same_group && (index == *from || index == from + 1) {
            return None;
        }
        let mut target = target.to_vec();
        if target.len() > parent.len()
            && target.starts_with(parent)
            && let Some(slot) = target.get_mut(parent.len())
            && *slot > *from
        {
            *slot -= 1;
        }
        let at = if same_group && index > *from {
            index - 1
        } else {
            index
        };
        let mut next = self.clone();
        let node = next.take(path)?;
        next.insert(&target, at, node);
        target.push(at);
        next.prune(Some(&mut target));
        Some((next, target))
    }

    pub(super) fn focus_after_removal(&self, path: &[usize]) -> Option<Vec<usize>> {
        let mut current = path;
        while let Some((index, parent)) = current.split_last() {
            if let Some(group) = self
                .group(parent)
                .filter(|group| !group.conditions.is_empty())
            {
                let mut found = parent.to_vec();
                found.push((*index).min(group.conditions.len() - 1));
                return Some(found);
            }
            current = parent;
        }
        None
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct History {
    past: Vec<Option<Group>>,
    future: Vec<Option<Group>>,
    merging: Option<String>,
}

impl History {
    pub(super) const fn can_undo(&self) -> bool {
        !self.past.is_empty()
    }

    pub(super) const fn can_redo(&self) -> bool {
        !self.future.is_empty()
    }

    pub(super) fn record(&mut self, previous: Option<Group>, merge: Option<String>) {
        let merges = merge.is_some() && merge == self.merging;
        self.merging = merge;
        if !merges {
            if self.past.len() == HISTORY_LIMIT {
                self.past.remove(0);
            }
            self.past.push(previous);
            self.future.clear();
        }
    }

    pub(super) fn undo(&mut self, current: Option<Group>) -> Option<Option<Group>> {
        let previous = self.past.pop()?;
        self.merging = None;
        self.future.push(current);
        Some(previous)
    }

    pub(super) fn redo(&mut self, current: Option<Group>) -> Option<Option<Group>> {
        let next = self.future.pop()?;
        self.merging = None;
        self.past.push(current);
        Some(next)
    }
}

pub(super) fn merge_key(path: &[usize], previous: &Rule, next: &Rule) -> Option<String> {
    if previous.field != next.field || previous.operator != next.operator {
        return None;
    }
    let (Some(before), Some(after)) = (
        ItemGroup::read(previous.value.as_ref()),
        ItemGroup::read(next.value.as_ref()),
    ) else {
        return Some(format!("value:{path:?}"));
    };
    let same_shape = before.operator == after.operator
        && before.conditions.len() == after.conditions.len()
        && before
            .conditions
            .iter()
            .zip(&after.conditions)
            .all(|(old, new)| old.field == new.field && old.operator == new.operator);
    if !same_shape {
        return None;
    }
    before
        .conditions
        .iter()
        .zip(&after.conditions)
        .position(|(old, new)| old != new)
        .map(|index| format!("value:{path:?}:{index}"))
}

pub(super) fn parse_value(text: &str) -> Value {
    let trimmed = text.trim();
    match trimmed {
        "" => return Value::String(String::new()),
        "true" => return Value::Bool(true),
        "false" => return Value::Bool(false),
        "null" => return Value::Null,
        _ => {}
    }
    if ["infinity", "-infinity", "nan"]
        .iter()
        .any(|word| trimmed.eq_ignore_ascii_case(word))
    {
        return Value::String(trimmed.to_owned());
    }
    match parse_number(trimmed) {
        Some(value) => value,
        None => Value::String(text.to_owned()),
    }
}

pub(super) fn value_problem(kind: &str, value: Option<&Value>) -> Option<&'static str> {
    let value = value?;
    if value.is_null() {
        return None;
    }
    let all = |fits: fn(&Value) -> bool| match value {
        Value::Array(list) => list.iter().all(fits),
        value => fits(value),
    };
    match kind {
        "number" | "integer" if !all(Value::is_number) => Some("Enter a valid number"),
        "boolean" if !all(Value::is_boolean) => Some("Enter true or false"),
        _ => None,
    }
}

pub(super) fn invalid_rule(group: &Group, schema: &Value) -> Option<String> {
    group.conditions.iter().find_map(|node| match node {
        Node::Rule(rule) => invalid_rule_at(rule, schema),
        Node::Group(group) => invalid_rule(group, schema),
    })
}

fn invalid_rule_at(rule: &Rule, schema: &Value) -> Option<String> {
    if rule.operator.checks_existence() {
        return None;
    }
    let field = schema::field_at(schema, &rule.field)?;
    if rule.operator.quantifies() {
        let items = field.items.as_ref()?;
        let group = ItemGroup::read(rule.value.as_ref())?;
        return invalid_items(&group, items);
    }
    value_problem(&field.kind, rule.value.as_ref())
        .map(|problem| format!("{problem} for {}", field.label))
}

fn invalid_items(group: &ItemGroup, items: &Value) -> Option<String> {
    group.conditions.iter().find_map(|rule| {
        if rule.operator.checks_existence() || rule.operator.quantifies() {
            return None;
        }
        let (kind, label) = if schema::primary_type(items) == "object" {
            let field = schema::field_at(items, &rule.field)?;
            (field.kind, field.label)
        } else {
            (schema::primary_type(items).to_owned(), "item".to_owned())
        };
        value_problem(&kind, rule.value.as_ref()).map(|problem| format!("{problem} for {label}"))
    })
}

pub(super) fn parse_number_input(text: &str) -> Value {
    parse_number(text).unwrap_or_else(|| Value::String(text.to_owned()))
}

pub(super) fn parse_number(text: &str) -> Option<Value> {
    const EXACT: f64 = 9_007_199_254_740_991.0;
    let number = match text.trim().parse::<f64>() {
        Ok(number) if number.is_finite() => number,
        _ => return None,
    };
    if number.fract() == 0.0 && number.abs() <= EXACT {
        let whole = match number.to_string().parse::<i64>() {
            Ok(whole) => whole,
            Err(_) => return None,
        };
        return Some(Value::from(whole));
    }
    serde_json::Number::from_f64(number).map(Value::Number)
}

pub(super) fn parse_list(text: &str) -> Value {
    parse_list_with(text, parse_value)
}

pub(super) fn parse_string_list(text: &str) -> Value {
    parse_list_with(text, |item| Value::String(item.to_owned()))
}

fn parse_list_with(text: &str, parse: impl Fn(&str) -> Value) -> Value {
    if text.trim().is_empty() {
        return Value::Array(Vec::new());
    }
    Value::Array(text.split(',').map(|item| parse(item.trim())).collect())
}

pub(super) fn show_value(value: Option<&Value>) -> String {
    match value {
        None => String::new(),
        Some(Value::Null) => "null".into(),
        Some(Value::String(text)) => text.clone(),
        Some(Value::Array(list)) => list
            .iter()
            .map(|item| show_value(Some(item)))
            .collect::<Vec<_>>()
            .join(", "),
        Some(other) => other.to_string(),
    }
}
