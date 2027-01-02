use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

pub(crate) const MAX_DEPTH: usize = 3;

pub(crate) const OPERATORS: [(&str, &str); 12] = [
    ("equals", "equals"),
    ("not_equals", "does not equal"),
    ("contains", "contains"),
    ("not_contains", "does not contain"),
    ("greater_than", "is greater than"),
    ("less_than", "is less than"),
    ("greater_than_or_equal", "is greater than or equal to"),
    ("less_than_or_equal", "is less than or equal to"),
    ("in", "is in"),
    ("not_in", "is not in"),
    ("exists", "exists"),
    ("not_exists", "does not exist"),
];

pub(crate) const ARRAY_OPERATORS: [(&str, &str); 6] = [
    ("some", "any item where"),
    ("every", "every item where"),
    ("contains", "contains"),
    ("not_contains", "does not contain"),
    ("exists", "exists"),
    ("not_exists", "does not exist"),
];

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) enum Join {
    #[serde(rename = "AND")]
    And,
    #[serde(rename = "OR")]
    Or,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct Rule {
    pub field: String,
    pub operator: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value: Option<Value>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct RuleGroup {
    pub operator: Join,
    pub conditions: Vec<RuleNode>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub(crate) enum RuleNode {
    Group(RuleGroup),
    Rule(Rule),
}

impl Default for Rule {
    fn default() -> Self {
        Self {
            field: String::new(),
            operator: "equals".into(),
            value: Some(json!("")),
        }
    }
}

pub(crate) fn is_quantifier(operator: &str) -> bool {
    matches!(operator, "some" | "every")
}

pub(crate) fn is_list(operator: &str) -> bool {
    matches!(operator, "in" | "not_in")
}

pub(crate) fn takes_value(operator: &str) -> bool {
    !matches!(operator, "exists" | "not_exists")
}

impl Rule {
    pub(crate) fn set_operator(&mut self, operator: &str) {
        let held = self.value.take();
        self.value = if !takes_value(operator) {
            None
        } else if is_quantifier(operator) {
            match held {
                Some(Value::Object(items)) => Some(Value::Object(items)),
                _ => Some(json!({
                    "operator": "AND",
                    "conditions": [{"field": "", "operator": "equals", "value": ""}]
                })),
            }
        } else {
            let scalar = match held {
                Some(Value::Object(_)) | None => json!(""),
                Some(value) => value,
            };
            Some(match (is_list(operator), scalar) {
                (true, Value::Array(items)) => Value::Array(items),
                (true, value) if value == "" => json!([]),
                (true, value) => json!([value]),
                (false, Value::Array(items)) => match items.into_iter().next() {
                    Some(value) => value,
                    None => json!(""),
                },
                (false, value) => value,
            })
        };
        self.operator = operator.into();
    }

    pub(crate) fn items(&self) -> Option<RuleGroup> {
        let value = self
            .value
            .as_ref()
            .filter(|_| is_quantifier(&self.operator))?;
        match RuleGroup::deserialize(value) {
            Ok(group) => Some(group),
            Err(_) => None,
        }
    }

    pub(crate) fn set_items(&mut self, items: &RuleGroup) {
        self.value = match serde_json::to_value(items) {
            Ok(value) => Some(value),
            Err(_) => None,
        };
    }
}

pub(crate) fn parse_scalar(text: &str) -> Value {
    match text {
        "true" => json!(true),
        "false" => json!(false),
        "null" => Value::Null,
        _ if !text.is_empty() && text.trim() == text => match text.parse::<i64>() {
            Ok(number) => Value::from(number),
            Err(_) => match text.parse::<f64>() {
                Ok(number) if number.is_finite() => json!(number),
                _ => json!(text),
            },
        },
        _ => json!(text),
    }
}

pub(crate) fn parse_value(operator: &str, text: &str) -> Value {
    if is_list(operator) {
        text.split(',')
            .map(str::trim)
            .filter(|part| !part.is_empty())
            .map(parse_scalar)
            .collect()
    } else {
        parse_scalar(text)
    }
}

pub(crate) fn show_value(value: Option<&Value>) -> String {
    match value {
        None => String::new(),
        Some(Value::String(text)) => text.clone(),
        Some(Value::Array(items)) => items
            .iter()
            .map(|item| show_value(Some(item)))
            .collect::<Vec<_>>()
            .join(", "),
        Some(value) => value.to_string(),
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Move {
    AddAbove,
    AddBelow,
    Duplicate,
    Up,
    Down,
    IntoGroupAbove,
    OutOfGroup,
    Remove,
}

impl Move {
    pub(crate) const ALL: [Self; 8] = [
        Self::AddAbove,
        Self::AddBelow,
        Self::Duplicate,
        Self::Up,
        Self::Down,
        Self::IntoGroupAbove,
        Self::OutOfGroup,
        Self::Remove,
    ];

    pub(crate) fn label(self, group: bool) -> &'static str {
        match self {
            Self::AddAbove => "Add rule above",
            Self::AddBelow => "Add rule below",
            Self::Duplicate if group => "Duplicate group",
            Self::Duplicate => "Duplicate rule",
            Self::Up => "Move up",
            Self::Down => "Move down",
            Self::IntoGroupAbove => "Move into group above",
            Self::OutOfGroup => "Move out of group",
            Self::Remove if group => "Remove group",
            Self::Remove => "Remove rule",
        }
    }
}

impl RuleNode {
    fn depth(&self) -> usize {
        match self {
            Self::Rule(_) => 0,
            Self::Group(group) => {
                let deepest = match group.conditions.iter().map(Self::depth).max() {
                    Some(depth) => depth,
                    None => 0,
                };
                1 + deepest
            }
        }
    }
}

impl RuleGroup {
    pub(crate) fn single() -> Self {
        Self {
            operator: Join::And,
            conditions: vec![RuleNode::Rule(Rule::default())],
        }
    }

    pub(crate) fn group_mut(&mut self, path: &[usize]) -> Option<&mut Self> {
        let Some((first, rest)) = path.split_first() else {
            return Some(self);
        };
        match self.conditions.get_mut(*first)? {
            RuleNode::Group(group) => group.group_mut(rest),
            RuleNode::Rule(_) => None,
        }
    }

    pub(crate) fn rule_mut(&mut self, path: &[usize]) -> Option<&mut Rule> {
        let (last, parent) = path.split_last()?;
        match self.group_mut(parent)?.conditions.get_mut(*last)? {
            RuleNode::Rule(rule) => Some(rule),
            RuleNode::Group(_) => None,
        }
    }

    pub(crate) fn add_rule(&mut self, path: &[usize]) {
        if let Some(group) = self.group_mut(path) {
            group.conditions.push(RuleNode::Rule(Rule::default()));
        }
    }

    pub(crate) fn add_group(&mut self, path: &[usize]) {
        if path.len() + 1 < MAX_DEPTH
            && let Some(group) = self.group_mut(path)
        {
            group.conditions.push(RuleNode::Group(Self::single()));
        }
    }

    pub(crate) fn allows(&self, path: &[usize], action: Move) -> bool {
        let mut next = self.clone();
        next.apply(path, action)
    }

    pub(crate) fn apply(&mut self, path: &[usize], action: Move) -> bool {
        let Some((&index, parent)) = path.split_last() else {
            return false;
        };
        let Some(group) = self.group_mut(parent) else {
            return false;
        };
        if index >= group.conditions.len() {
            return false;
        }
        match action {
            Move::AddAbove => group
                .conditions
                .insert(index, RuleNode::Rule(Rule::default())),
            Move::AddBelow => group
                .conditions
                .insert(index + 1, RuleNode::Rule(Rule::default())),
            Move::Duplicate => {
                let Some(copy) = group.conditions.get(index).cloned() else {
                    return false;
                };
                group.conditions.insert(index + 1, copy);
            }
            Move::Up if index > 0 => group.conditions.swap(index, index - 1),
            Move::Down if index + 1 < group.conditions.len() => {
                group.conditions.swap(index, index + 1);
            }
            Move::IntoGroupAbove if index > 0 => {
                let Some(node) = group.conditions.get(index) else {
                    return false;
                };
                let fits = parent.len() + 2 + node.depth() <= MAX_DEPTH;
                if !fits || !matches!(group.conditions.get(index - 1), Some(RuleNode::Group(_))) {
                    return false;
                }
                let node = group.conditions.remove(index);
                if let Some(RuleNode::Group(above)) = group.conditions.get_mut(index - 1) {
                    above.conditions.push(node);
                }
            }
            Move::OutOfGroup => {
                let Some((&slot, outer)) = parent.split_last() else {
                    return false;
                };
                let node = group.conditions.remove(index);
                let emptied = group.conditions.is_empty();
                if let Some(outer) = self.group_mut(outer) {
                    outer.conditions.insert(slot + 1, node);
                    if emptied {
                        outer.conditions.remove(slot);
                    }
                }
            }
            Move::Remove => {
                group.conditions.remove(index);
                if group.conditions.is_empty() && !parent.is_empty() {
                    return self.apply(parent, Move::Remove);
                }
            }
            Move::Up | Move::Down | Move::IntoGroupAbove => return false,
        }
        true
    }
}

pub(crate) fn kept(group: RuleGroup) -> Option<RuleGroup> {
    (!group.conditions.is_empty()).then_some(group)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn group(value: Value) -> RuleGroup {
        serde_json::from_value(value).unwrap_or_else(|error| panic!("rules should parse: {error}"))
    }

    #[test]
    fn changing_operator_keeps_what_the_new_operator_can_use() {
        let mut rule = Rule {
            field: "tier".into(),
            operator: "equals".into(),
            value: Some(json!("gold")),
        };
        rule.set_operator("in");
        assert_eq!(rule.value, Some(json!(["gold"])));
        rule.set_operator("not_equals");
        assert_eq!(rule.value, Some(json!("gold")));
        rule.set_operator("exists");
        assert_eq!(
            serde_json::to_value(&rule).ok(),
            Some(json!({"field": "tier", "operator": "exists"}))
        );
        rule.set_operator("some");
        assert_eq!(rule.items().map(|items| items.conditions.len()), Some(1));
    }

    #[test]
    fn typed_values_match_the_upstream_parser() {
        assert_eq!(parse_value("equals", "true"), json!(true));
        assert_eq!(parse_value("equals", "12"), json!(12));
        assert_eq!(parse_value("equals", "1.5"), json!(1.5));
        assert_eq!(parse_value("equals", "gold "), json!("gold "));
        assert_eq!(parse_value("in", "a, 2,,b"), json!(["a", 2, "b"]));
    }

    #[test]
    fn nesting_never_exceeds_three_levels_and_empty_groups_disappear() {
        let leaf = json!({"field": "a", "operator": "equals", "value": 1});
        let mut rules = group(json!({"operator": "AND", "conditions": [
            {"operator": "OR", "conditions": [{"operator": "AND", "conditions": [leaf]}]},
            {"operator": "OR", "conditions": [{"operator": "AND", "conditions": [leaf]}]}
        ]}));
        rules.add_group(&[0, 0]);
        assert_eq!(
            rules.group_mut(&[0, 0]).map(|group| group.conditions.len()),
            Some(1)
        );
        assert!(!rules.allows(&[1], Move::IntoGroupAbove));
        assert!(rules.apply(&[0, 0, 0], Move::Remove));
        assert_eq!(rules.conditions.len(), 1);
    }

    #[test]
    fn moving_out_places_the_rule_after_its_old_group() {
        let a = json!({"field": "a", "operator": "exists"});
        let b = json!({"field": "b", "operator": "exists"});
        let mut rules = group(json!({"operator": "AND", "conditions": [
            {"operator": "OR", "conditions": [a, b]}, a
        ]}));
        assert!(rules.apply(&[0, 0], Move::OutOfGroup));
        assert_eq!(
            serde_json::to_value(&rules).ok(),
            Some(json!({"operator": "AND", "conditions": [
                {"operator": "OR", "conditions": [b]}, a, a
            ]}))
        );
        assert!(rules.apply(&[1], Move::IntoGroupAbove));
        assert_eq!(rules.conditions.len(), 2);
    }
}
