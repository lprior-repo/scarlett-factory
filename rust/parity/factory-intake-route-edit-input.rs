//! Validate the shipped strict intake rule edits and drafts before loading stored rules.

use std::collections::HashSet;

use serde_json::{Map, Value};

use super::factory_intake_order_input::{parse_keys, type_error, unrecognized_keys};
use super::factory_intake_rules::RuleTarget;
use super::factory_js_text::is_whitespace;
use super::factory_projects::is_uuid;

#[path = "factory-intake-test-input.rs"]
mod test_input;
pub(super) use test_input::{ItemKey, Test, parse_test};

const EVENTS: &[&str] = &[
    "work_item.opened",
    "work_item.reopened",
    "work_item.updated",
    "work_item.closed",
    "pull_request.opened",
    "pull_request.reopened",
    "pull_request.updated",
    "pull_request.synchronized",
    "pull_request.review_requested",
    "pull_request.merged",
    "pull_request.closed",
    "work_item.created",
];
const CHANGE_FIELDS: &[&str] = &[
    "event.labels.added",
    "event.labels.removed",
    "event.assignees.added",
    "event.assignees.removed",
];
const FIELDS: &[&str] = &[
    "item.labels",
    "item.title",
    "item.author",
    "item.key",
    "item.state",
    "item.assignees",
    "item.trusted",
    "pullRequest.trusted",
    "pullRequest.fromFactory",
    "source.kind",
    "source.integration",
    "source.provider",
    "source.repository",
    "item.pullRequest",
    "item.hasPullRequest",
    "item.hasIssue",
    "card.phase",
    "event.type",
    "event.reason",
    "event.labels.added",
    "event.labels.removed",
    "event.assignees.added",
    "event.assignees.removed",
    "pullRequest.closesIssue",
    "closedIssue.phase",
    "closedIssue.hasPullRequest",
];
const OPERATORS: &[&str] = &[
    "equals",
    "not_equals",
    "contains",
    "not_contains",
    "in",
    "not_in",
    "exists",
    "not_exists",
    "greater_than",
    "less_than",
    "greater_than_or_equal",
    "less_than_or_equal",
];
const CREATE_KEYS: &[&str] = &[
    "name",
    "enabled",
    "when",
    "target",
    "on",
    "pullRequestOpenedMovesOnly",
    "outsiderPullRequestsGated",
];
const PATCH_KEYS: &[&str] = &[
    "name",
    "enabled",
    "when",
    "target",
    "on",
    "outsiderPullRequestsGated",
    "expectedRevision",
];
const TARGET_KEYS: &[&str] = &["boardKey", "phaseKey", "joinClosedIssue", "moveToBoardKey"];
const MAX_SAFE_INTEGER: f64 = 9_007_199_254_740_991.0;

pub(super) struct Create<'a> {
    pub(super) name: &'a str,
    pub(super) enabled: bool,
    pub(super) when: Option<&'a Value>,
    pub(super) target: RuleTarget<'a>,
    pub(super) on: Option<Vec<&'a str>>,
    pub(super) moves_only: bool,
    pub(super) outsider_gated: bool,
}

pub(super) struct Patch<'a> {
    pub(super) name: Option<&'a str>,
    pub(super) enabled: Option<bool>,
    pub(super) when: Option<&'a Value>,
    pub(super) target: Option<RuleTarget<'a>>,
    pub(super) on: Option<Vec<&'a str>>,
    pub(super) ungate: bool,
    pub(super) expected_revision: i64,
}

pub(super) struct Draft<'a> {
    pub(super) boards: Option<Vec<DraftBoard<'a>>>,
    pub(super) order: Option<Vec<&'a str>>,
}

pub(super) struct DraftBoard<'a> {
    pub(super) key: &'a str,
    pub(super) rules: Vec<DraftRule<'a>>,
}

pub(super) struct DraftRule<'a> {
    pub(super) id: Option<&'a str>,
    pub(super) name: &'a str,
    pub(super) enabled: bool,
    pub(super) when: Option<&'a Value>,
    pub(super) target: RuleTarget<'a>,
    pub(super) on: Option<Vec<&'a str>>,
}

#[derive(Default)]
struct Issues {
    messages: Vec<String>,
    blocked: bool,
}

impl Issues {
    fn add(&mut self, path: &str, message: impl std::fmt::Display, blocked: bool) {
        self.messages.push(if path.is_empty() {
            message.to_string()
        } else {
            format!("{path}: {message}")
        });
        self.blocked |= blocked;
    }

    fn strict(&mut self, object: &Map<String, Value>, allowed: &[&str], path: &str) {
        if let Some(message) = unrecognized_keys(object, allowed) {
            self.add(path, message, false);
        }
    }

    fn expected(&mut self, path: &str, kind: &str, value: Option<&Value>) {
        self.add(
            path,
            value.map_or_else(
                || format!("Invalid input: expected {kind}, received undefined"),
                |value| type_error(kind, value),
            ),
            true,
        );
    }

    fn include(&mut self, other: Self) {
        self.blocked |= other.blocked;
        self.messages.extend(other.messages);
    }
}

pub(super) fn parse_draft(value: &Value) -> Result<Draft<'_>, String> {
    let Some(object) = value.as_object() else {
        return Err(type_error("object", value));
    };
    let mut issues = Issues::default();
    let draft = parse_draft_fields(object, &mut issues);
    issues.strict(object, &["boards", "order"], "");
    if issues.messages.is_empty() {
        Ok(draft)
    } else {
        Err(issues.messages.join("; "))
    }
}

fn parse_draft_fields<'a>(object: &'a Map<String, Value>, issues: &mut Issues) -> Draft<'a> {
    let boards = object.get("boards").and_then(|v| draft_boards(v, issues));
    let order = object.get("order").and_then(|v| {
        issues.blocked |= !v
            .as_array()
            .is_some_and(|keys| keys.iter().all(Value::is_string));
        parse_keys("order", v, &mut issues.messages)
    });
    Draft { boards, order }
}

fn draft_boards<'a>(value: &'a Value, issues: &mut Issues) -> Option<Vec<DraftBoard<'a>>> {
    const MAX_BOARDS: usize = 10_000;
    let Some(boards) = value.as_array() else {
        issues.expected("boards", "array", Some(value));
        return None;
    };
    let mut inner = Issues::default();
    let parsed: Vec<_> = boards
        .iter()
        .enumerate()
        .filter_map(|(index, value)| draft_board(value, &format!("boards.{index}"), &mut inner))
        .collect();
    array_limit(boards, "boards", MAX_BOARDS, &mut inner);
    if !inner.blocked {
        let mut seen = HashSet::with_capacity(parsed.len());
        if !parsed.iter().all(|board| seen.insert(board.key)) {
            inner.add("boards", "Each board may appear only once.", false);
        }
    }
    issues.include(inner);
    Some(parsed)
}

fn draft_board<'a>(value: &'a Value, path: &str, issues: &mut Issues) -> Option<DraftBoard<'a>> {
    let Some(object) = value.as_object() else {
        issues.expected(path, "object", Some(value));
        return None;
    };
    let key = board_or_phase_key(object.get("boardKey"), &format!("{path}.boardKey"), issues);
    let list_path = format!("{path}.routes");
    let rules = object.get("routes");
    let parsed = if let Some(rules) = rules.and_then(Value::as_array) {
        let parsed = rules
            .iter()
            .enumerate()
            .filter_map(|(index, value)| {
                draft_rule(value, key, &format!("{list_path}.{index}"), issues)
            })
            .collect();
        array_limit(rules, &list_path, 100, issues);
        Some(parsed)
    } else {
        issues.expected(&list_path, "array", rules);
        None
    };
    issues.strict(object, &["boardKey", "routes"], path);
    Some(DraftBoard {
        key: key?,
        rules: parsed?,
    })
}

fn draft_rule<'a>(
    value: &'a Value,
    board: Option<&'a str>,
    path: &str,
    issues: &mut Issues,
) -> Option<DraftRule<'a>> {
    let Some(object) = value.as_object() else {
        issues.expected(path, "object", Some(value));
        return None;
    };
    let mut rule = Issues::default();
    let id = object
        .get("id")
        .and_then(|value| uuid(value, "id", &mut rule));
    let name = required_name(object.get("name"), &mut rule);
    let enabled = optional_bool(object, "enabled", "enabled", &mut rule) != Some(false);
    let when = parse_when(object, &mut rule).filter(|value| !value.is_null());
    let target = draft_target(object.get("target"), board, &mut rule);
    let on = object
        .get("on")
        .and_then(|value| parse_events(value, &mut rule));
    issues.blocked |= rule.blocked;
    issues.messages.extend(
        rule.messages
            .into_iter()
            .map(|issue| format!("{path}.{issue}")),
    );
    issues.strict(
        object,
        &["id", "name", "enabled", "when", "target", "on"],
        path,
    );
    Some(DraftRule {
        id,
        name: name?,
        enabled,
        when,
        target: target?,
        on,
    })
}

fn draft_target<'a>(
    value: Option<&'a Value>,
    board: Option<&'a str>,
    issues: &mut Issues,
) -> Option<RuleTarget<'a>> {
    let Some(object) = value.and_then(Value::as_object) else {
        issues.expected("target", "object", value);
        return None;
    };
    let phase = object
        .get("phaseKey")
        .filter(|value| !value.is_null())
        .and_then(|value| board_or_phase_key(Some(value), "target.phaseKey", issues));
    let move_to = identifier(
        object,
        "moveToBoardKey",
        "target.moveToBoardKey",
        true,
        issues,
    );
    let join =
        optional_bool(object, "joinClosedIssue", "target.joinClosedIssue", issues) == Some(true);
    issues.strict(
        object,
        &["phaseKey", "moveToBoardKey", "joinClosedIssue"],
        "target",
    );
    Some(RuleTarget {
        board: board?,
        phase,
        join,
        move_to,
    })
}

fn uuid<'a>(value: &'a Value, path: &str, issues: &mut Issues) -> Option<&'a str> {
    let Some(text) = value.as_str() else {
        issues.expected(path, "string", Some(value));
        return None;
    };
    if !is_uuid(text) {
        issues.add(path, "Invalid string: must match pattern /^[0-9a-fA-F]{8}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{12}$/", false);
    }
    Some(text)
}

fn board_or_phase_key<'a>(
    value: Option<&'a Value>,
    path: &str,
    issues: &mut Issues,
) -> Option<&'a str> {
    let Some(text) = value.and_then(Value::as_str) else {
        issues.expected(path, "string", value);
        return None;
    };
    if text.is_empty() {
        issues.add(
            path,
            "Too small: expected string to have >=1 characters",
            false,
        );
    } else {
        string_limit(text, 128, path, issues);
    }
    Some(text)
}

fn array_limit(values: &[Value], path: &str, max: usize, issues: &mut Issues) {
    if values.len() > max {
        issues.add(
            path,
            format!("Too big: expected array to have <={max} items"),
            false,
        );
    }
}

pub(super) fn parse_create(value: &Value) -> Result<Create<'_>, String> {
    let Some(object) = value.as_object() else {
        return Err(type_error("object", value));
    };
    let mut issues = Issues::default();
    let name = required_name(object.get("name"), &mut issues);
    let enabled = optional_bool(object, "enabled", "enabled", &mut issues).unwrap_or(true);
    let when = parse_when(object, &mut issues).filter(|value| !value.is_null());
    let target = if let Some(target) = object.get("target") {
        parse_target(target, &mut issues)
    } else {
        issues.expected("target", "object", None);
        None
    };
    let on = object
        .get("on")
        .and_then(|value| parse_events(value, &mut issues));
    let moves_only = literal_bool(object, "pullRequestOpenedMovesOnly", true, &mut issues);
    let outsider_gated = literal_bool(object, "outsiderPullRequestsGated", true, &mut issues);
    issues.strict(object, CREATE_KEYS, "");
    match (name, target) {
        (Some(name), Some(target)) if issues.messages.is_empty() => Ok(Create {
            name,
            enabled,
            when,
            target,
            on,
            moves_only,
            outsider_gated,
        }),
        _ => Err(issues.messages.join("; ")),
    }
}

pub(super) fn parse(value: &Value) -> Result<Patch<'_>, String> {
    let Some(object) = value.as_object() else {
        return Err(type_error("object", value));
    };
    let mut issues = Issues::default();
    let name = object
        .get("name")
        .and_then(|value| required_name(Some(value), &mut issues));
    let enabled = optional_bool(object, "enabled", "enabled", &mut issues);
    let when = parse_when(object, &mut issues);
    let target = object
        .get("target")
        .and_then(|value| parse_target(value, &mut issues));
    let on = object
        .get("on")
        .and_then(|value| parse_events(value, &mut issues));
    let ungate = literal_bool(object, "outsiderPullRequestsGated", false, &mut issues);
    let expected_revision = revision(object.get("expectedRevision"), &mut issues);
    issues.strict(object, PATCH_KEYS, "");
    if !issues.blocked && !PATCH_KEYS[..6].iter().any(|key| object.contains_key(*key)) {
        issues.add("", "Change at least one field.", false);
    }
    if let Some(expected_revision) = expected_revision.filter(|_| issues.messages.is_empty()) {
        Ok(Patch {
            name,
            enabled,
            when,
            target,
            on,
            ungate,
            expected_revision,
        })
    } else {
        Err(issues.messages.join("; "))
    }
}

fn required_name<'a>(value: Option<&'a Value>, issues: &mut Issues) -> Option<&'a str> {
    let Some(name) = value.and_then(Value::as_str) else {
        issues.expected("name", "string", value);
        return None;
    };
    let name = name.trim_matches(is_whitespace);
    if name.is_empty() {
        issues.add(
            "name",
            "Too small: expected string to have >=1 characters",
            false,
        );
    } else {
        string_limit(name, 120, "name", issues);
    }
    Some(name)
}

fn parse_when<'a>(object: &'a Map<String, Value>, issues: &mut Issues) -> Option<&'a Value> {
    let when = object.get("when");
    if let Some(when) = when.filter(|value| !value.is_null()) {
        group(when, 1, "when", issues);
    }
    when
}

fn literal_bool(
    object: &Map<String, Value>,
    key: &str,
    expected: bool,
    issues: &mut Issues,
) -> bool {
    object.get(key).is_some_and(|value| {
        if value.as_bool() == Some(expected) {
            true
        } else {
            issues.add(
                key,
                format_args!("Invalid input: expected {expected}"),
                true,
            );
            false
        }
    })
}

fn revision(value: Option<&Value>, issues: &mut Issues) -> Option<i64> {
    const KEY: &str = "expectedRevision";
    let Some(number) = value.and_then(Value::as_f64) else {
        issues.expected(KEY, "number", value);
        return None;
    };
    if number.fract() != 0.0 {
        issues.add(KEY, "Invalid input: expected int, received number", true);
        return None;
    }
    if number > MAX_SAFE_INTEGER {
        issues.add(KEY, "Too big: expected int to be <=9007199254740991", false);
        return None;
    }
    if number < -MAX_SAFE_INTEGER {
        issues.add(
            KEY,
            "Too small: expected int to be >=-9007199254740991",
            false,
        );
    }
    if number < 1.0 {
        issues.add(KEY, "Too small: expected number to be >=1", false);
        return None;
    }
    // Safe integral JS doubles are exact in i64.
    #[allow(clippy::cast_possible_truncation)]
    Some(number as i64)
}

fn parse_target<'a>(value: &'a Value, issues: &mut Issues) -> Option<RuleTarget<'a>> {
    let Some(object) = value.as_object() else {
        issues.expected("target", "object", Some(value));
        return None;
    };
    let board = identifier(object, "boardKey", "target.boardKey", false, issues);
    let phase = identifier(object, "phaseKey", "target.phaseKey", true, issues);
    let join =
        optional_bool(object, "joinClosedIssue", "target.joinClosedIssue", issues).unwrap_or(false);
    let move_to = identifier(
        object,
        "moveToBoardKey",
        "target.moveToBoardKey",
        true,
        issues,
    );
    issues.strict(object, TARGET_KEYS, "target");
    board.map(|board| RuleTarget {
        board,
        phase,
        join,
        move_to,
    })
}

fn identifier<'a>(
    object: &'a Map<String, Value>,
    key: &str,
    path: &str,
    optional: bool,
    issues: &mut Issues,
) -> Option<&'a str> {
    let value = object.get(key);
    if optional && value.is_none_or(Value::is_null) {
        return None;
    }
    let Some(value_str) = value.and_then(Value::as_str) else {
        issues.expected(path, "string", value);
        return None;
    };
    string_limit(value_str, 128, path, issues);
    let mut bytes = value_str.bytes();
    if !bytes.next().is_some_and(|b| b.is_ascii_alphanumeric())
        || !bytes.all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
    {
        issues.add(
            path,
            "Invalid string: must match pattern /^[a-z0-9][a-z0-9_-]*$/i",
            false,
        );
    }
    Some(value_str)
}

fn optional_bool(
    object: &Map<String, Value>,
    key: &str,
    path: &str,
    issues: &mut Issues,
) -> Option<bool> {
    let value = object.get(key)?;
    let result = value.as_bool();
    if result.is_none() {
        issues.expected(path, "boolean", Some(value));
    }
    result
}

fn parse_events<'a>(value: &'a Value, issues: &mut Issues) -> Option<Vec<&'a str>> {
    let Some(array) = value.as_array() else {
        issues.expected("on", "array", Some(value));
        return None;
    };
    let mut events = Vec::with_capacity(array.len().min(EVENTS.len()));
    let mut valid = true;
    let mut duplicate = false;
    for (i, value) in array.iter().enumerate() {
        if let Some(event) = value.as_str().filter(|event| EVENTS.contains(event)) {
            if events.contains(&event) {
                duplicate = true;
            } else {
                events.push(event);
            }
        } else {
            valid = false;
            let event = js_string(value);
            issues.add(&format!("on.{i}"), unknown_event(&event), true);
        }
    }
    if valid && array.is_empty() {
        issues.add("on", "`on` must name at least one event.", false);
    } else if valid && duplicate {
        issues.add("on", "`on` may name each event only once.", false);
    }
    Some(events)
}

fn unknown_event(event: &str) -> String {
    if matches!(event, "work_item.commented" | "work_item.edited") {
        format!(
            "\"{event}\" is activity, not a status change: it notifies the card's session and can't move a card, so a route can't name it."
        )
    } else {
        format!(
            "\"{event}\" is not a board event; use one of {}.",
            EVENTS.join(", ")
        )
    }
}

fn js_string(value: &Value) -> String {
    match value {
        Value::String(s) => s.clone(),
        Value::Object(_) => "[object Object]".to_owned(),
        Value::Array(values) => values
            .iter()
            .map(|v| {
                if v.is_null() {
                    String::new()
                } else {
                    js_string(v)
                }
            })
            .collect::<Vec<_>>()
            .join(","),
        Value::Number(n) => n.as_f64().map_or_else(
            || n.to_string(),
            |n| ryu_js::Buffer::new().format(n).to_owned(),
        ),
        other => other.to_string(),
    }
}

/// Shared request/storage check; a partial edit must also validate its merged events and predicate.
pub(super) fn events_problem<S: AsRef<str>>(on: &[S], when: Option<&Value>) -> Option<String> {
    if on.is_empty() {
        return Some("`on` must name at least one event.".to_owned());
    }
    if on.iter().enumerate().any(|(i, event)| {
        on[..i]
            .iter()
            .any(|previous| previous.as_ref() == event.as_ref())
    }) {
        return Some("`on` may name each event only once.".to_owned());
    }
    if let Some(event) = on
        .iter()
        .map(AsRef::as_ref)
        .find(|event| !EVENTS.contains(event))
    {
        return Some(unknown_event(event));
    }
    let when = when.filter(|value| !value.is_null())?;
    let only_arrivals = on
        .iter()
        .all(|e| matches!(e.as_ref(), "work_item.opened" | "work_item.created"));
    let message = if only_arrivals
        && names_field(when, |field| {
            field.starts_with("event.") && FIELDS.contains(&field)
        }) {
        "`event.*` filters only apply to routes that handle an event besides work_item.opened and work_item.created."
    } else if only_arrivals && names_field(when, |field| field == "card.phase") {
        "`card.phase` only applies to routes that move an existing card: a new item has no card yet."
    } else if !on
        .iter()
        .any(|e| matches!(e.as_ref(), "work_item.updated" | "pull_request.updated"))
        && names_field(when, |field| CHANGE_FIELDS.contains(&field))
    {
        "What changed (`event.labels.*`, `event.assignees.*`) only applies to routes that handle work_item.updated or pull_request.updated."
    } else if !on.iter().any(|e| e.as_ref() == "work_item.closed")
        && names_field(when, |field| field == "event.reason")
    {
        "`event.reason` only applies to routes that handle work_item.closed: no other event carries a reason."
    } else {
        return None;
    };
    Some(message.to_owned())
}

fn names_field(group: &Value, test: impl Fn(&str) -> bool + Copy) -> bool {
    group
        .get("conditions")
        .and_then(Value::as_array)
        .is_some_and(|members| {
            members.iter().any(|member| {
                if member.get("conditions").is_some() {
                    names_field(member, test)
                } else {
                    member
                        .get("field")
                        .and_then(Value::as_str)
                        .is_some_and(test)
                }
            })
        })
}

fn group(value: &Value, depth: usize, path: &str, issues: &mut Issues) {
    let Some(object) = value.as_object() else {
        issues.expected(path, "object", Some(value));
        return;
    };
    enum_string(
        object.get("operator"),
        &["AND", "OR"],
        &format!("{path}.operator"),
        issues,
    );
    let list_path = format!("{path}.conditions");
    match object.get("conditions").and_then(Value::as_array) {
        Some(items) if items.len() > 20 => issues.add(
            &list_path,
            "Too big: expected array to have <=20 items",
            true,
        ),
        Some(items) if items.is_empty() => issues.add(
            &list_path,
            "Too small: expected array to have >=1 items",
            false,
        ),
        Some(items) => {
            for (i, value) in items.iter().enumerate() {
                let path = format!("{list_path}.{i}");
                if depth == 3 {
                    leaf(value, &path, issues);
                    continue;
                }
                // The leaf/group union forwards only the sole branch with continuable issues.
                let mut leaf_issues = Issues::default();
                leaf(value, &path, &mut leaf_issues);
                if leaf_issues.messages.is_empty() {
                    continue;
                }
                let mut group_issues = Issues::default();
                group(value, depth + 1, &path, &mut group_issues);
                if group_issues.messages.is_empty() {
                    continue;
                }
                match (leaf_issues.blocked, group_issues.blocked) {
                    (false, true) => issues.include(leaf_issues),
                    (true, false) => issues.include(group_issues),
                    _ => issues.add(&path, "Invalid input", true),
                }
            }
        }
        None => issues.expected(&list_path, "array", object.get("conditions")),
    }
    issues.strict(object, &["operator", "conditions"], path);
}

fn leaf(value: &Value, path: &str, issues: &mut Issues) {
    let Some(object) = value.as_object() else {
        issues.expected(path, "object", Some(value));
        return;
    };
    let mut inner = Issues::default();
    let field = object.get("field");
    if field.and_then(Value::as_str) != Some("author.trusted") {
        enum_string(field, FIELDS, &format!("{path}.field"), &mut inner);
    }
    let operator = enum_string(
        object.get("operator"),
        OPERATORS,
        &format!("{path}.operator"),
        &mut inner,
    );
    let value = object.get("value");
    let value_path = format!("{path}.value");
    if let Some(value) = value {
        condition_value(value, &value_path, &mut inner);
    }
    inner.strict(object, &["field", "operator", "value"], path);
    if let Some(op) = operator.filter(|_| !inner.blocked) {
        if matches!(op, "exists" | "not_exists") {
            if value.is_some() {
                inner.add(&value_path, format!("'{op}' takes no value."), false);
            }
        } else if let Some(value) = value {
            let list = matches!(op, "in" | "not_in");
            if list != value.is_array() {
                let kind = if list { "list" } else { "single" };
                inner.add(&value_path, format!("'{op}' needs a {kind} value."), false);
            }
            if matches!(
                op,
                "greater_than" | "less_than" | "greater_than_or_equal" | "less_than_or_equal"
            ) && !value.is_number()
            {
                inner.add(&value_path, format!("'{op}' needs a number."), false);
            }
        } else {
            inner.add(&value_path, format!("'{op}' needs a value."), false);
        }
    }
    issues.include(inner);
}

fn condition_value(value: &Value, path: &str, issues: &mut Issues) {
    match value {
        Value::String(text) => string_limit(text, 500, path, issues),
        Value::Number(_) | Value::Bool(_) => {}
        Value::Array(items)
            if items.len() <= 100
                && items
                    .iter()
                    .all(|v| v.is_string() || v.is_number() || v.is_boolean()) =>
        {
            for (i, value) in items.iter().enumerate() {
                if let Some(text) = value
                    .as_str()
                    .filter(|value| value.chars().take(501).count() > 500)
                {
                    string_limit(text, 500, &format!("{path}.{i}"), issues);
                }
            }
        }
        _ => issues.add(path, "Invalid input", true),
    }
}

fn enum_string<'a>(
    value: Option<&'a Value>,
    options: &[&str],
    path: &str,
    issues: &mut Issues,
) -> Option<&'a str> {
    if let Some(text) = value
        .and_then(Value::as_str)
        .filter(|text| options.contains(text))
    {
        Some(text)
    } else {
        issues.add(
            path,
            format!(
                "Invalid option: expected one of \"{}\"",
                options.join("\"|\"")
            ),
            true,
        );
        None
    }
}

fn string_limit(text: &str, maximum: usize, path: &str, issues: &mut Issues) {
    if text.chars().take(maximum + 1).count() > maximum {
        issues.add(
            path,
            format!("Too big: expected string to have <={maximum} characters"),
            false,
        );
    }
}
