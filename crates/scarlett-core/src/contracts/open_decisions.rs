use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};
use serde_json::Value;

const MAX_DECISIONS: usize = 16;
const MAX_RECORDED: usize = 48;
const MAX_ID_CHARS: usize = 64;
const MAX_TEXT_CHARS: usize = 500;
const MAX_ANSWER_CHARS: usize = 1000;

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum DecisionKind {
    Assumption,
    Unspecified,
    Ambiguity,
    EnvDependency,
    Unverified,
    Conflict,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Impact {
    Harmless,
    Consequential,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct OpenDecision {
    id: String,
    kind: DecisionKind,
    question: String,
    default: String,
    impact: Impact,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
enum Status {
    Answered,
    Defaulted,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct SettledDecision {
    #[serde(flatten)]
    decision: OpenDecision,
    status: Status,
    answer: String,
}

pub fn parse(value: &Value) -> Result<Vec<OpenDecision>, String> {
    let entries = value
        .as_array()
        .ok_or("openDecisions must be a list; pass [] when the request settles everything")?;
    if entries.len() > MAX_DECISIONS {
        return Err(format!(
            "openDecisions takes at most {MAX_DECISIONS} entries"
        ));
    }
    let mut ids = BTreeSet::new();
    entries
        .iter()
        .map(|entry| {
            let mut decision = OpenDecision::deserialize(entry)
                .map_err(|error| format!("openDecisions has an invalid entry: {error}"))?;
            if !valid_id(&decision.id) || !ids.insert(decision.id.clone()) {
                return Err(format!(
                    "each open decision needs its own id of 1 to {MAX_ID_CHARS} letters, digits, '-' or '_'"
                ));
            }
            decision.question = one_line(&decision.question);
            decision.default = one_line(&decision.default);
            if [&decision.question, &decision.default]
                .iter()
                .any(|text| text.is_empty() || text.chars().count() > MAX_TEXT_CHARS)
            {
                return Err(format!(
                    "open decision {} needs a question and a default of 1 to {MAX_TEXT_CHARS} characters",
                    decision.id
                ));
            }
            Ok(decision)
        })
        .collect()
}

pub fn needs_owner(decisions: &[OpenDecision]) -> bool {
    decisions
        .iter()
        .any(|decision| decision.impact == Impact::Consequential)
}

pub fn valid_answers(answers: &Value) -> bool {
    answers.as_object().is_some_and(|answers| {
        answers.len() <= MAX_DECISIONS
            && answers.values().all(|answer| {
                answer
                    .as_str()
                    .is_some_and(|text| text.chars().count() <= MAX_ANSWER_CHARS)
            })
    })
}

pub fn settle(
    decisions: Vec<OpenDecision>,
    answers: Option<&Value>,
) -> Result<Vec<SettledDecision>, String> {
    let mut answers = match answers {
        None | Some(Value::Null) => BTreeMap::new(),
        Some(answers) => BTreeMap::<String, String>::deserialize(answers)
            .map_err(|_| "the answers to the open decisions are invalid".to_owned())?,
    };
    let settled = decisions
        .into_iter()
        .map(|decision| {
            let typed = answers
                .remove(&decision.id)
                .map(|answer| one_line(&answer))
                .filter(|answer| !answer.is_empty());
            let status = if typed.is_some() || decision.impact == Impact::Consequential {
                Status::Answered
            } else {
                Status::Defaulted
            };
            SettledDecision {
                answer: match typed {
                    Some(answer) => answer,
                    None => decision.default.clone(),
                },
                decision,
                status,
            }
        })
        .collect();
    match answers.keys().next() {
        Some(id) => Err(format!("the plan has no open decision {id:?}")),
        None => Ok(settled),
    }
}

pub fn settle_answered(
    mut decisions: Vec<OpenDecision>,
    answers: &Value,
) -> Result<Vec<SettledDecision>, String> {
    let mut typed = match answers.as_object() {
        Some(answers) => answers.clone(),
        None => serde_json::Map::new(),
    };
    typed.retain(|_, answer| answer.as_str().is_none_or(|text| !text.trim().is_empty()));
    decisions.retain(|decision| typed.contains_key(&decision.id));
    settle(decisions, Some(&Value::Object(typed)))
}

pub fn record(earlier: &Value, settled: &[SettledDecision]) -> Result<Value, serde_json::Error> {
    let mut entries = earlier
        .as_array()
        .into_iter()
        .flatten()
        .filter(|entry| {
            entry.get("status").and_then(Value::as_str) == Some("answered")
                && !settled.iter().any(|new| {
                    new.status == Status::Answered
                        && entry.get("question").and_then(Value::as_str)
                            == Some(new.decision.question.as_str())
                })
        })
        .cloned()
        .collect::<Vec<_>>();
    for new in settled {
        if new.status == Status::Answered
            || !entries.iter().any(|entry| {
                entry.get("question").and_then(Value::as_str)
                    == Some(new.decision.question.as_str())
            })
        {
            entries.push(serde_json::to_value(new)?);
        }
    }
    let surplus = entries.len().saturating_sub(MAX_RECORDED);
    entries.drain(..surplus);
    Ok(Value::Array(entries))
}

pub fn describe(recorded: &Value) -> impl Iterator<Item = String> + '_ {
    recorded
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|entry| {
            let question = entry.get("question")?.as_str()?;
            let answer = entry.get("answer")?.as_str()?;
            let source = if entry.get("status").and_then(Value::as_str) == Some("answered") {
                "Decided by the owner"
            } else {
                "Default taken"
            };
            Some(format!("{source}: {question} -> {answer}"))
        })
}

fn valid_id(id: &str) -> bool {
    (1..=MAX_ID_CHARS).contains(&id.len())
        && id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"-_".contains(&byte))
}

fn one_line(text: &str) -> String {
    let mut line = String::new();
    for word in text.split_whitespace() {
        if !line.is_empty() {
            line.push(' ');
        }
        line.push_str(word);
    }
    line
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn decision(id: &str, impact: &str) -> Value {
        json!({"id":id,"kind":"unspecified","question":format!("What about {id}?"),
            "default":"reject it","impact":impact})
    }

    #[test]
    fn only_a_consequential_decision_needs_the_owner() {
        let needs = |value| needs_owner(&parse(&value).unwrap());
        assert!(!needs(json!([])));
        assert!(!needs(json!([decision("a", "harmless")])));
        assert!(needs(json!([
            decision("a", "harmless"),
            decision("b", "consequential")
        ])));
    }

    #[test]
    fn incomplete_or_ambiguous_lists_are_refused() {
        let with = |field: &str, value: Value| {
            let mut entry = decision("a", "harmless");
            entry[field] = value;
            json!([entry])
        };
        for invalid in [
            Value::Null,
            json!({}),
            json!([decision("a", "harmless"), decision("a", "consequential")]),
            with("impact", json!("minor")),
            with("kind", json!("guess")),
            with("question", json!(" \n")),
            with("default", json!("x".repeat(MAX_TEXT_CHARS + 1))),
            with("id", json!("")),
            with("id", json!("a b")),
            with("status", json!("answered")),
            (0..=MAX_DECISIONS)
                .map(|index| decision(&format!("d{index}"), "harmless"))
                .collect(),
        ] {
            assert!(parse(&invalid).is_err(), "{invalid}");
        }
        assert!(parse(&with("default", json!("é".repeat(MAX_TEXT_CHARS)))).is_ok());
        let full: Value = (0..MAX_DECISIONS)
            .map(|index| decision(&format!("d{index}"), "harmless"))
            .collect();
        assert!(parse(&full).is_ok());
    }

    #[test]
    fn answers_win_and_blank_answers_take_the_default() {
        let decisions = parse(&json!([
            decision("a", "consequential"),
            decision("b", "consequential"),
            decision("c", "harmless")
        ]))
        .unwrap();
        let settled = settle(decisions.clone(), Some(&json!({"a":"stream\nit","b":"  "}))).unwrap();
        let recorded = record(&Value::Null, &settled).unwrap();
        assert_eq!(
            describe(&recorded).collect::<Vec<_>>(),
            [
                "Decided by the owner: What about a? -> stream it",
                "Decided by the owner: What about b? -> reject it",
                "Default taken: What about c? -> reject it",
            ]
        );
        assert!(settle(decisions, Some(&json!({"gone":"yes"}))).is_err());
    }

    #[test]
    fn a_refused_plan_settles_only_what_the_owner_typed() {
        let decisions = parse(&json!([
            decision("a", "consequential"),
            decision("b", "consequential"),
            decision("c", "harmless")
        ]))
        .unwrap();
        let settled =
            settle_answered(decisions.clone(), &json!({"a":"stream it","b":" "})).unwrap();
        assert_eq!(
            describe(&record(&Value::Null, &settled).unwrap()).collect::<Vec<_>>(),
            ["Decided by the owner: What about a? -> stream it"]
        );
        assert!(
            settle_answered(decisions.clone(), &Value::Null)
                .unwrap()
                .is_empty()
        );
        assert!(settle_answered(decisions, &json!({"gone":"yes"})).is_err());
    }

    #[test]
    fn a_new_plan_keeps_earlier_answers_but_not_earlier_defaults() {
        let settled = |entries: Value, answers: Value| {
            settle(parse(&entries).unwrap(), Some(&answers)).unwrap()
        };
        let first = record(
            &Value::Null,
            &settled(
                json!([
                    decision("a", "consequential"),
                    decision("b", "consequential"),
                    decision("c", "harmless")
                ]),
                json!({"a":"stream it"}),
            ),
        )
        .unwrap();
        let second = record(
            &first,
            &settled(
                json!([decision("b", "consequential")]),
                json!({"b":"split it"}),
            ),
        )
        .unwrap();
        assert_eq!(
            describe(&second).collect::<Vec<_>>(),
            [
                "Decided by the owner: What about a? -> stream it",
                "Decided by the owner: What about b? -> split it",
            ]
        );
        let third = record(
            &second,
            &settled(json!([decision("a", "harmless")]), json!({})),
        )
        .unwrap();
        assert_eq!(third, second);
    }

    #[test]
    fn answers_must_be_bounded_text() {
        assert!(valid_answers(&json!({})));
        assert!(valid_answers(&json!({"a":"x".repeat(MAX_ANSWER_CHARS)})));
        for invalid in [
            json!([]),
            json!({"a":1}),
            json!({"a":"x".repeat(MAX_ANSWER_CHARS + 1)}),
        ] {
            assert!(!valid_answers(&invalid));
        }
    }
}
