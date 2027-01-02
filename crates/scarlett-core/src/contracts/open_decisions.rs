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
pub struct OpenDecision {
    id: String,
    kind: DecisionKind,
    question: String,
    default: String,
    impact: Impact,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct DecisionSubmission {
    id: String,
    kind: DecisionKind,
    question: String,
    default: String,
    consequences: Consequences,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Consequences {
    observable_behavior: bool,
    public_api: bool,
    budget: bool,
    costly_to_reverse: bool,
}

fn submitted(entry: &Value) -> Result<OpenDecision, serde_json::Error> {
    let DecisionSubmission {
        id,
        kind,
        question,
        default,
        consequences,
    } = DecisionSubmission::deserialize(entry)?;
    let impact = if consequences.observable_behavior
        || consequences.public_api
        || consequences.budget
        || consequences.costly_to_reverse
    {
        Impact::Consequential
    } else {
        Impact::Harmless
    };
    Ok(OpenDecision {
        id,
        kind,
        question,
        default,
        impact,
    })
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

pub fn parse_pending(value: &Value) -> Result<Vec<OpenDecision>, String> {
    parse_list(value, |entry| {
        let mut entry = entry.clone();
        let object = entry.as_object_mut().ok_or_else(|| serde::de::Error::custom("invalid pending decision"))?;
        if object.contains_key("answer") || !object.get("status").is_some_and(|status| status == "pending" || status == "needs_owner") {
            return Err(serde::de::Error::custom("decision is not pending"));
        }
        object.remove("status");
        object.remove("workItemId");
        object.remove("clauseId");
        let decision = OpenDecision::deserialize(&entry)?;
        if object_has_extra_fields(&entry) {
            return Err(serde::de::Error::custom("invalid pending decision"));
        }
        Ok(decision)
    })
}

fn object_has_extra_fields(entry: &Value) -> bool {
    entry.as_object().is_none_or(|object| object.keys().any(|key| {
        !matches!(key.as_str(), "id" | "kind" | "question" | "default" | "impact")
    }))
}

pub fn parse_submission(value: &Value) -> Result<Vec<OpenDecision>, String> {
    parse_list(value, submitted)
}

fn parse_list(
    value: &Value,
    decode: impl Fn(&Value) -> Result<OpenDecision, serde_json::Error>,
) -> Result<Vec<OpenDecision>, String> {
    let entries = value
        .as_array()
        .ok_or("openDecisions must be a list; pass [] when the request settles everything")?;
    if entries.len() > MAX_DECISIONS {
        return Err(format!(
            "openDecisions takes at most {MAX_DECISIONS} entries"
        ));
    }
    let mut ids = BTreeSet::new();
    let mut decisions = Vec::<OpenDecision>::with_capacity(entries.len());
    for entry in entries {
        let mut decision = decode(entry)
            .map_err(|_| "openDecisions has an invalid entry".to_owned())?;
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
        if decisions
            .iter()
            .any(|other| same_question(&other.question, &decision.question))
        {
            return Err("List each open question only once".into());
        }
        decisions.push(decision);
    }
    Ok(decisions)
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

fn recorded_entries(recorded: &Value) -> impl Iterator<Item = &Value> {
    recorded.as_array().into_iter().flatten()
}

fn repeated(earlier: &Value, decision: &OpenDecision) -> bool {
    recorded_entries(earlier).any(|entry| {
        entry["id"] == decision.id
            || entry["question"]
                .as_str()
                .is_some_and(|question| same_question(question, &decision.question))
    })
}

fn same_question(left: &str, right: &str) -> bool {
    let words = |text: &str| {
        let mut words: Vec<String> = text.split_whitespace()
            .map(|word| word.trim_matches(|ch: char| ch.is_ascii_punctuation()).to_ascii_lowercase())
            .filter(|word| !word.is_empty()).collect();
        if words.first().is_some_and(|word| word == "how") && words.len() > 1 {
            let first = words.remove(0);
            words.push(first);
        }
        words
    };
    words(left) == words(right)
}

pub fn pending_records(
    decisions: &[OpenDecision],
    contract: Option<(&str, &Value)>,
) -> Result<Vec<Value>, String> {
    if let Some((_, earlier)) = contract {
        check_new(earlier, decisions.iter())?;
    }
    decisions
        .iter()
        .map(|decision| {
            let mut entry = serde_json::to_value(decision).map_err(|error| error.to_string())?;
            entry["status"] = Value::from(if decision.impact == Impact::Consequential {
                "needs_owner"
            } else {
                "pending"
            });
            if let Some((card, _)) = contract {
                link(&mut entry, card, format!("decision-{}", decision.id));
            }
            Ok(entry)
        })
        .collect()
}

fn check_new<'a>(
    earlier: &Value,
    decisions: impl ExactSizeIterator<Item = &'a OpenDecision>,
) -> Result<(), String> {
    if recorded_entries(earlier).take(MAX_RECORDED + 1).count() + decisions.len() > MAX_RECORDED {
        return Err("Too many decisions; split the work item before recording more answers".into());
    }
    let entries: Vec<_> = recorded_entries(earlier).collect();
    for (index, entry) in entries.iter().enumerate() {
        if entries[..index].iter().any(|other| {
            entry.get("id").and_then(Value::as_str).is_some_and(|id| other.get("id").and_then(Value::as_str) == Some(id))
                || entry.get("question").and_then(Value::as_str).is_some_and(|question| {
                    other.get("question").and_then(Value::as_str).is_some_and(|other| same_question(question, other))
                })
        }) {
            return Err("Recorded decisions contain a duplicate id or question".into());
        }
    }
    if decisions.into_iter().any(|decision| repeated(earlier, decision)) {
        return Err("Use the recorded decision clause instead of resubmitting an answered question or reusing its id".into());
    }
    Ok(())
}

fn record(earlier: &Value, settled: &[SettledDecision]) -> Result<Value, String> {
    check_new(earlier, settled.iter().map(|entry| &entry.decision))?;
    let mut entries = recorded_entries(earlier).cloned().collect::<Vec<_>>();
    for new in settled {
        entries.push(serde_json::to_value(new).map_err(|error| error.to_string())?);
    }
    Ok(Value::Array(entries))
}

fn link(entry: &mut Value, card: &str, clause: String) {
    entry["workItemId"] = Value::from(card);
    entry["clauseId"] = Value::from(clause);
}

pub fn contract_update(card: &str, earlier: &Value, settled: &[SettledDecision]) -> Result<Value, String> {
    let mut decisions = record(earlier, settled)?;
    let mut clauses = Vec::new();
    for entry in decisions.as_array_mut().into_iter().flatten() {
        let Some(id) = entry["id"].as_str() else { continue };
        link(entry, card, format!("decision-{id}"));
        if matches!(entry["status"].as_str(), Some("answered" | "defaulted"))
            && entry["answer"].as_str().is_some_and(|answer| !answer.trim().is_empty())
        {
            clauses.push(serde_json::json!({"id":entry["clauseId"],"question":entry["question"],"requirement":entry["answer"]}));
        }
    }
    Ok(serde_json::json!({"openDecisions":decisions,"decisionClauses":clauses}))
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
#[path = "open_decision_submission_tests.rs"]
mod submission_tests;

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn decision(id: &str, impact: &str) -> Value {
        json!({"id":id,"kind":"unspecified","question":format!("What about {id}?"),
            "default":"reject it","impact":impact,"status":"pending"})
    }

    #[test]
    fn decision_kinds_survive_settlement_and_recording() {
        let mut unverified = decision("a", "harmless");
        unverified["kind"] = json!("unverified");
        let mut conflict = decision("b", "harmless");
        conflict["kind"] = json!("conflict");
        let decisions = parse_pending(&json!([unverified, conflict])).unwrap();
        let settled = settle(decisions, None).unwrap();
        let recorded = record(&Value::Null, &settled).unwrap();
        let stored = serde_json::to_vec(&recorded).unwrap();
        let restored: Value = serde_json::from_slice(&stored).unwrap();
        assert_eq!(restored[0]["kind"], "unverified");
        assert_eq!(restored[1]["kind"], "conflict");
        assert_eq!(restored[0]["id"], "a");
        assert_eq!(restored[1]["id"], "b");
    }

    #[test]
    fn planning_decision_kinds_survive_record_serialization() {
        let entries: Vec<Value> = ["assumption", "ambiguity", "env_dependency"]
            .into_iter()
            .enumerate()
            .map(|(index, kind)| {
                let mut entry = decision(&format!("choice-{index}"), "harmless");
                entry["kind"] = json!(kind);
                entry
            })
            .collect();
        let parsed = parse_pending(&json!(entries)).unwrap();
        let settled = settle(parsed, None).unwrap();
        let recorded = record(&Value::Null, &settled).unwrap();
        let restored: Value = serde_json::from_slice(&serde_json::to_vec(&recorded).unwrap()).unwrap();
        for (index, kind) in ["assumption", "ambiguity", "env_dependency"].into_iter().enumerate() {
            assert_eq!(restored[index]["kind"], kind);
            assert_eq!(restored[index]["id"], format!("choice-{index}"));
        }
    }

    #[test]
    fn only_a_consequential_decision_needs_the_owner() {
        let needs = |value| needs_owner(&parse_pending(&value).unwrap());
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
            (0..=MAX_DECISIONS)
                .map(|index| decision(&format!("d{index}"), "harmless"))
                .collect(),
        ] {
            assert!(parse_pending(&invalid).is_err(), "{invalid}");
        }
        assert!(parse_pending(&with("default", json!("é".repeat(MAX_TEXT_CHARS)))).is_ok());
        let full: Value = (0..MAX_DECISIONS)
            .map(|index| decision(&format!("d{index}"), "harmless"))
            .collect();
        assert!(parse_pending(&full).is_ok());
    }

    #[test]
    fn answers_win_and_blank_answers_take_the_default() {
        let decisions = parse_pending(&json!([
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
        let decisions = parse_pending(&json!([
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
    fn a_new_plan_keeps_prior_answers_and_defaults() {
        let settled = |entries: Value, answers: Value| {
            settle(parse_pending(&entries).unwrap(), Some(&answers)).unwrap()
        };
        let first = record(
            &Value::Null,
            &settled(
                json!([decision("a", "consequential"), decision("b", "harmless")]),
                json!({"a":"stream it"}),
            ),
        )
        .unwrap();
        let second = record(
            &first,
            &settled(json!([decision("c", "consequential")]), json!({"c":"split it"})),
        )
        .unwrap();
        assert_eq!(describe(&second).collect::<Vec<_>>(), [
            "Decided by the owner: What about a? -> stream it",
            "Default taken: What about b? -> reject it",
            "Decided by the owner: What about c? -> split it",
        ]);
    }

    #[test]
    fn revised_plans_keep_owner_clauses_and_reject_reused_ids() {
        let settle_one = |id: &str, question: &str| {
            let mut entry = decision(id, "consequential");
            entry["question"] = json!(question);
            settle(parse_pending(&json!([entry])).unwrap(), Some(&json!({(id):"stream it"}))).unwrap()
        };
        let first = contract_update("card", &Value::Null, &settle_one("size", "Large input?")).unwrap();
        let revised = contract_update("card", &first["openDecisions"], &[]).unwrap();
        assert_eq!(revised["decisionClauses"][0]["requirement"], "stream it");
        assert_eq!(revised["openDecisions"][0]["clauseId"], revised["decisionClauses"][0]["id"]);
        assert_eq!(revised["openDecisions"][0]["workItemId"], "card");
        assert!(contract_update("card", &first["openDecisions"], &settle_one("size", "Small input?")).is_err());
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
