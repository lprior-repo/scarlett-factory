//! Native check of a planner task against the `#Task` contract.
//!
//! This is the compiled form of the retired `task-schema.cue`. Like a CUE definition it is closed
//! at every level: unknown fields are rejected, missing required fields are reported, and a
//! missing list counts as an empty one (so `MinItems` bounds apply to it).

use regex::Regex;
use serde_json::Value;

enum Spec {
    /// A string, optionally non-empty and/or matching an (unanchored-by-default) pattern.
    Text {
        non_empty: bool,
        pattern: Option<&'static str>,
    },
    Choice(&'static [&'static str]),
    Number {
        min: f64,
        max: f64,
    },
    Flag,
    List {
        item: &'static Spec,
        min: usize,
    },
    Record(&'static [Field]),
    /// A record that tolerates unknown fields. CUE leaves the elements of a list that is also
    /// bounded with `list.MinItems` open, so `event_driven` and `unwanted` entries behave this way.
    OpenRecord(&'static [Field]),
}

struct Field {
    name: &'static str,
    spec: &'static Spec,
    optional: bool,
}

const fn req(name: &'static str, spec: &'static Spec) -> Field {
    Field {
        name,
        spec,
        optional: false,
    }
}

const fn opt(name: &'static str, spec: &'static Spec) -> Field {
    Field {
        name,
        spec,
        optional: true,
    }
}

const STRING: Spec = Spec::Text {
    non_empty: false,
    pattern: None,
};
const NON_EMPTY: Spec = Spec::Text {
    non_empty: true,
    pattern: None,
};
const SLUG: Spec = Spec::Text {
    non_empty: false,
    pattern: Some("^[a-z][a-z0-9-]+$"),
};
const SHALL: Spec = Spec::Text {
    non_empty: false,
    pattern: Some("^THE SYSTEM SHALL .+"),
};
const SHALL_NOT: Spec = Spec::Text {
    non_empty: false,
    pattern: Some("^THE SYSTEM SHALL NOT .+"),
};
const WHEN: Spec = Spec::Text {
    non_empty: false,
    pattern: Some("^WHEN .+"),
};
const WHILE: Spec = Spec::Text {
    non_empty: false,
    pattern: Some("^WHILE .+"),
};
const WHERE: Spec = Spec::Text {
    non_empty: false,
    pattern: Some("^WHERE .+"),
};
const IF: Spec = Spec::Text {
    non_empty: false,
    pattern: Some("^IF .+"),
};
const TYPE: Spec = Spec::Choice(&["feature", "bug", "task", "epic", "chore"]);
const EFFORT: Spec = Spec::Choice(&["15min", "30min", "1hr", "2hr", "4hr"]);
const PRIORITY: Spec = Spec::Number { min: 0.0, max: 4.0 };

const STRINGS: Spec = Spec::List {
    item: &STRING,
    min: 0,
};
const STRINGS_1: Spec = Spec::List {
    item: &STRING,
    min: 1,
};
const STRINGS_2: Spec = Spec::List {
    item: &STRING,
    min: 2,
};
const SHALL_STRINGS_1: Spec = Spec::List {
    item: &SHALL,
    min: 1,
};

const EVENT: Spec = Spec::OpenRecord(&[req("trigger", &WHEN), req("shall", &SHALL)]);
const STATE: Spec = Spec::Record(&[req("state", &WHILE), req("shall", &SHALL)]);
const CONDITION: Spec = Spec::Record(&[req("condition", &WHERE), req("shall", &SHALL)]);
const UNWANTED: Spec = Spec::OpenRecord(&[
    req("condition", &IF),
    req("shall_not", &SHALL_NOT),
    req("because", &NON_EMPTY),
]);
const COMPLEX: Spec = Spec::Record(&[
    req("state", &WHILE),
    req("trigger", &WHEN),
    req("shall", &SHALL),
]);
const FAILURE: Spec = Spec::Record(&[
    req("failure", &STRING),
    req("prevention", &STRING),
    req("test_for_it", &STRING),
]);
const READ_FIRST: Spec = Spec::Record(&[
    req("file", &STRING),
    req("must_read_first", &Spec::Flag),
    req("key_sections_to_understand", &STRINGS),
]);

const fn list_of(item: &'static Spec, min: usize) -> Spec {
    Spec::List { item, min }
}

const EARS: Spec = Spec::Record(&[
    req("ubiquitous", &SHALL_STRINGS_1),
    req("event_driven", &list_of(&EVENT, 1)),
    opt("state_driven", &list_of(&STATE, 0)),
    opt("optional", &list_of(&CONDITION, 0)),
    req("unwanted", &list_of(&UNWANTED, 1)),
    opt("complex", &list_of(&COMPLEX, 0)),
]);
const CONTRACTS: Spec = Spec::Record(&[
    req("preconditions", &STRINGS_1),
    req("postconditions", &STRINGS_1),
    req("invariants", &STRINGS_1),
]);
const TESTS: Spec = Spec::Record(&[
    req("happy", &STRINGS_2),
    req("error", &STRINGS_2),
    opt("edge", &STRINGS),
    opt("contract", &STRINGS),
]);
const RESEARCH: Spec = Spec::Record(&[
    opt("files", &STRINGS),
    opt("patterns", &STRINGS),
    opt("questions", &STRINGS),
]);
const INVERSIONS: Spec = Spec::Record(&[
    opt("security_failures", &list_of(&FAILURE, 0)),
    opt("usability_failures", &list_of(&FAILURE, 0)),
    opt("data_integrity_failures", &list_of(&FAILURE, 0)),
    opt("integration_failures", &list_of(&FAILURE, 0)),
]);
const IMPLEMENTATION: Spec = Spec::Record(&[
    opt("phase_0", &STRINGS),
    opt("phase_1", &STRINGS),
    opt("phase_2", &STRINGS),
    opt("phase_3", &STRINGS),
    opt("phase_4", &STRINGS),
]);
const CONTEXT: Spec = Spec::Record(&[
    opt("related_files", &STRINGS),
    opt("similar_implementations", &STRINGS),
    opt("similar", &STRINGS),
    opt("external_references", &STRINGS),
]);
const ANTI_HALLUCINATION: Spec = Spec::Record(&[
    opt("read_before_write", &list_of(&READ_FIRST, 0)),
    opt("apis_that_exist", &STRINGS),
    opt("apis_that_do_not_exist", &STRINGS),
    opt("no_placeholder_values", &STRINGS),
]);

const TASK: Spec = Spec::Record(&[
    req("id", &SLUG),
    req("title", &NON_EMPTY),
    req("type", &TYPE),
    req("priority", &PRIORITY),
    req("effort", &EFFORT),
    req("description", &NON_EMPTY),
    req("ears", &EARS),
    req("contracts", &CONTRACTS),
    req("tests", &TESTS),
    opt("research", &RESEARCH),
    opt("inversions", &INVERSIONS),
    opt("implementation", &IMPLEMENTATION),
    opt("context", &CONTEXT),
    opt("anti_hallucination", &ANTI_HALLUCINATION),
]);

/// Every way `task` fails the `#Task` contract, one `path: message` line each; empty when it conforms.
pub fn validate_task(task: &Value) -> Vec<String> {
    let mut errors = Vec::new();
    check(&TASK, Some(task), "", &mut errors);
    errors
}

fn type_name(value: &Value) -> &'static str {
    match value {
        Value::Null => "null",
        Value::Bool(_) => "bool",
        Value::Number(_) => "number",
        Value::String(_) => "string",
        Value::Array(_) => "list",
        Value::Object(_) => "struct",
    }
}

fn expected_type(spec: &Spec) -> &'static str {
    match spec {
        Spec::Text { .. } | Spec::Choice(_) => "string",
        Spec::Number { .. } => "number",
        Spec::Flag => "bool",
        Spec::List { .. } => "list",
        Spec::Record(_) | Spec::OpenRecord(_) => "struct",
    }
}

fn describe(spec: &Spec) -> String {
    match spec {
        Spec::Text {
            pattern: Some(pattern),
            ..
        } => format!("=~\"{pattern}\""),
        Spec::Text {
            non_empty: true, ..
        } => "!=\"\"".to_owned(),
        Spec::Text { .. } => "string".to_owned(),
        Spec::Choice(options) => options
            .iter()
            .map(|option| format!("\"{option}\""))
            .collect::<Vec<_>>()
            .join("|"),
        Spec::Number { min, max } => format!(">={min} & <={max}"),
        Spec::Flag => "bool".to_owned(),
        Spec::List { .. } => "[...]".to_owned(),
        Spec::Record(_) | Spec::OpenRecord(_) => "{...}".to_owned(),
    }
}

fn join(path: &str, segment: &str) -> String {
    if path.is_empty() {
        segment.to_owned()
    } else {
        format!("{path}.{segment}")
    }
}

fn report(errors: &mut Vec<String>, path: &str, message: String) {
    errors.push(if path.is_empty() {
        message
    } else {
        format!("{path}: {message}")
    });
}

/// Check `value` (absent when `None`) against `spec`.
fn check(spec: &Spec, value: Option<&Value>, path: &str, errors: &mut Vec<String>) {
    let Some(value) = value else {
        match spec {
            Spec::List { .. } => check(spec, Some(&Value::Array(Vec::new())), path, errors),
            Spec::Record(_) | Spec::OpenRecord(_) => {
                check(spec, Some(&Value::Object(Default::default())), path, errors);
            }
            _ => report(errors, path, format!("incomplete value {}", describe(spec))),
        }
        return;
    };
    if type_name(value) != expected_type(spec) {
        report(
            errors,
            path,
            format!(
                "conflicting values {value} and {} (mismatched types {} and {})",
                describe(spec),
                type_name(value),
                expected_type(spec)
            ),
        );
        return;
    }
    match (spec, value) {
        (Spec::Text { non_empty, pattern }, Value::String(text)) => {
            if *non_empty && text.is_empty() {
                report(
                    errors,
                    path,
                    format!("invalid value {value} (out of bound !=\"\")"),
                );
            }
            if let Some(pattern) = pattern {
                let matches = Regex::new(pattern).is_ok_and(|re| re.is_match(text));
                if !matches {
                    report(
                        errors,
                        path,
                        format!("invalid value {value} (out of bound =~\"{pattern}\")"),
                    );
                }
            }
        }
        (Spec::Choice(options), Value::String(text)) if !options.contains(&text.as_str()) => {
            report(
                errors,
                path,
                format!(
                    "{} errors in empty disjunction: invalid value {value} (not one of {})",
                    options.len(),
                    describe(spec)
                ),
            );
        }
        (Spec::Number { min, max }, Value::Number(number)) => {
            let number = number.as_f64().unwrap_or(f64::NAN);
            if number < *min {
                report(
                    errors,
                    path,
                    format!("invalid value {value} (out of bound >={min})"),
                );
            } else if number.is_nan() || number > *max {
                report(
                    errors,
                    path,
                    format!("invalid value {value} (out of bound <={max})"),
                );
            }
        }
        (Spec::List { item, min }, Value::Array(items)) => {
            if items.len() < *min {
                report(
                    errors,
                    path,
                    format!(
                        "invalid value {value} (does not satisfy list.MinItems({min})): len(list) < MinItems({min}) ({} < {min})",
                        items.len()
                    ),
                );
            }
            for (index, element) in items.iter().enumerate() {
                check(item, Some(element), &join(path, &index.to_string()), errors);
            }
        }
        (Spec::Record(fields) | Spec::OpenRecord(fields), Value::Object(object)) => {
            if matches!(spec, Spec::Record(_)) {
                for key in object.keys() {
                    if !fields.iter().any(|field| field.name == key) {
                        report(errors, &join(path, key), "field not allowed".to_owned());
                    }
                }
            }
            for field in *fields {
                match object.get(field.name) {
                    None if field.optional => {}
                    found => check(field.spec, found, &join(path, field.name), errors),
                }
            }
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn good() -> Value {
        json!({
            "id": "task-001", "title": "t", "type": "bug", "priority": 1, "effort": "1hr",
            "description": "d",
            "ears": {
                "ubiquitous": ["THE SYSTEM SHALL x"],
                "event_driven": [{"trigger": "WHEN a", "shall": "THE SYSTEM SHALL b"}],
                "unwanted": [{"condition": "IF z", "shall_not": "THE SYSTEM SHALL NOT q", "because": "w"}]
            },
            "contracts": {"preconditions": ["a"], "postconditions": ["b"], "invariants": ["c"]},
            "tests": {"happy": ["a", "b"], "error": ["a", "b"]}
        })
    }

    fn with(edit: impl FnOnce(&mut Value)) -> Vec<String> {
        let mut task = good();
        edit(&mut task);
        validate_task(&task)
    }

    #[test]
    fn a_complete_task_conforms() {
        assert!(validate_task(&good()).is_empty());
    }

    #[test]
    fn missing_scalars_are_incomplete_and_missing_lists_are_too_short() {
        let errors = with(|task| {
            task.as_object_mut().map(|o| o.remove("title"));
            task.as_object_mut().map(|o| o.remove("tests"));
        });
        assert_eq!(errors[0], "title: incomplete value !=\"\"");
        assert!(
            errors[1].starts_with("tests.happy: invalid value []"),
            "{errors:?}"
        );
        assert_eq!(errors.len(), 3, "{errors:?}");
    }

    #[test]
    fn every_level_is_closed() {
        assert_eq!(with(|t| t["zzz"] = json!(1)), ["zzz: field not allowed"]);
        assert_eq!(
            with(|t| t["tests"]["zzz"] = json!([])),
            ["tests.zzz: field not allowed"]
        );
        let mut task = good();
        task["ears"]["state_driven"] =
            json!([{"state": "WHILE a", "shall": "THE SYSTEM SHALL b", "extra": 1}]);
        assert_eq!(
            validate_task(&task),
            ["ears.state_driven.0.extra: field not allowed"]
        );
        // CUE leaves entries of MinItems-bounded lists open; the contract keeps that quirk.
        assert!(with(|t| t["ears"]["event_driven"][0]["extra"] = json!(1)).is_empty());
        assert!(with(|t| t["ears"]["unwanted"][0]["extra"] = json!(1)).is_empty());
    }

    #[test]
    fn patterns_follow_re2_dot_and_anchor_rules() {
        assert!(with(|t| t["ears"]["ubiquitous"][0] = json!("THE SYSTEM SHALL x\ny")).is_empty());
        assert_eq!(
            with(|t| t["ears"]["ubiquitous"][0] = json!("THE SYSTEM SHALL ")).len(),
            1
        );
        assert_eq!(with(|t| t["id"] = json!("a")).len(), 1);
        assert_eq!(with(|t| t["id"] = json!("Ab-c")).len(), 1);
        assert_eq!(
            with(|t| t["ears"]["unwanted"][0]["shall_not"] = json!("THE SYSTEM SHALL do")).len(),
            1
        );
    }

    #[test]
    fn priority_is_any_number_between_zero_and_four() {
        assert!(with(|t| t["priority"] = json!(1.5)).is_empty());
        assert!(with(|t| t["priority"] = json!(4)).is_empty());
        assert_eq!(with(|t| t["priority"] = json!(5)).len(), 1);
        assert_eq!(with(|t| t["priority"] = json!(-1)).len(), 1);
        assert_eq!(with(|t| t["priority"] = json!("1")).len(), 1);
    }

    #[test]
    fn null_is_not_an_absent_optional_field() {
        assert_eq!(with(|t| t["research"] = Value::Null).len(), 1);
        assert_eq!(with(|t| t["research"] = json!({"files": null})).len(), 1);
    }

    #[test]
    fn a_task_that_is_not_an_object_is_rejected() {
        assert_eq!(validate_task(&json!([1])).len(), 1);
    }
}
