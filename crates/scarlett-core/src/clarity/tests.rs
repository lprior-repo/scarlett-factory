use super::*;
use serde_json::json;

fn draft() -> Draft {
    let answers = QUESTIONS.into_iter().map(|(topic, _, _)| (topic, "bounded answer".to_owned())).collect();
    Draft {
        answers,
        private_notes: "do not share".to_owned(),
        tasks: vec![Task {
            requirement: "The parser rejects a malformed clause".to_owned(),
            package: "scarlett-core".to_owned(),
            test: "clarity::tests::review_rejects_missing_risk_answers_before_readback".to_owned(),
            depends_on: Vec::new(),
            choice: None,
            objective: String::new(),
            key_result: String::new(),
            expected_delta: String::new(),
        }],
        unattended: false,
    }
}

#[test]
fn review_numbers_clauses_and_keeps_private_notes_out_of_specification() -> Result<(), Box<dyn std::error::Error>> {
    let draft = draft();
    let spec = draft.review()?;
    assert!(spec.contract.clauses.iter().enumerate().all(|(index, clause)| clause.number as usize == index + 1));
    assert!(!serde_json::to_string(&spec)?.contains("do not share"));
    Ok(())
}

#[test]
fn review_rejects_missing_risk_answers_before_readback() -> Result<(), Invalid> {
    for (topic, _, prompt) in QUESTIONS {
        let mut incomplete = draft();
        incomplete.answers.remove(&topic);
        assert_eq!(incomplete.review().err().map(|e| e.0), Some(prompt));
    }
    Ok(())
}

#[test]
fn consequential_choice_stays_pending_until_explicit_answer() -> Result<(), Box<dyn std::error::Error>> {
    let choice = Choice {
        kind: DecisionKind::Conflict,
        question: "Which behavior wins?".to_owned(),
        default: "preserve safety".to_owned(),
        effect: Effect::Behavior,
    };
    let pending = choice.records("decision-1", "card-1", &Value::Null, None)?;
    assert_eq!(pending["openDecisions"][0]["status"], "needs_owner");
    let settled = choice.records("decision-1", "card-1", &Value::Null, Some("prefer availability"))?;
    assert_eq!(settled["decisionClauses"][0]["requirement"], "prefer availability");
    Ok(())
}

#[test]
fn invalid_shell_like_test_target_is_rejected() -> Result<(), Invalid> {
    let mut draft = draft();
    draft.tasks.first_mut().ok_or(Invalid("missing fixture task"))?.test = "cargo test".to_owned();
    assert!(draft.review().is_err());
    Ok(())
}

#[test]
fn command_rejects_unknown_fields() -> Result<(), serde_json::Error> {
    let command = serde_json::from_value::<Command>(json!({"action":"save","id":"x","revision":0,"draft":draft(),"private":"leak"}));
    assert!(command.is_err());
    Ok(())
}

#[test]
fn decisions_preserve_kind_and_distinguish_authority_from_routine_defaults() -> Result<(), Invalid> {
    for (kind, name, effect) in [
        (DecisionKind::Assumption, "assumption", Effect::Intent),
        (DecisionKind::Unspecified, "unspecified", Effect::Behavior),
        (DecisionKind::Ambiguity, "ambiguity", Effect::Api),
        (DecisionKind::EnvDependency, "env_dependency", Effect::Authority),
        (DecisionKind::Unverified, "unverified", Effect::Budget),
        (DecisionKind::Conflict, "conflict", Effect::Irreversible),
    ] {
        let mut choice = Choice { kind, effect, question: "Which input?".into(), default: "First".into() };
        let pending = choice.records("input", "work", &Value::Null, None)?;
        let record = &pending["openDecisions"][0];
        assert_eq!(record["kind"], name);
        assert_eq!(record["workItemId"], "work");
        assert_eq!(record["clauseId"], "decision-input");
        assert_eq!(record["impact"], "consequential");
        assert_eq!(record["status"], "needs_owner");
        assert!(choice.records("input", "work", &Value::Null, Some("  ")).is_err());
        choice.effect = Effect::Routine;
        let defaults = choice.records("input", "work", &Value::Null, None)?;
        assert_eq!(defaults["openDecisions"][0]["status"], "defaulted");
        assert_eq!(defaults["decisionClauses"][0]["requirement"], "First");
        assert!(choice.records("other", "work", &defaults["openDecisions"], None).is_err());
    }
    Ok(())
}

#[test]
fn graph_requires_unique_backward_dependencies() -> Result<(), Invalid> {
    let mut draft = draft();
    let first = draft.tasks.first().ok_or(Invalid("missing fixture task"))?;
    let second = Task { requirement: "Publish the validated clause".into(), depends_on: vec![1], ..first.clone() };
    draft.tasks.push(second);
    let spec = draft.review()?;
    assert_eq!(spec.work.last().ok_or(Invalid("missing linked task"))?.depends_on, [1]);
    for invalid in [vec![0],vec![2],vec![3],vec![1,1]] {
        draft.tasks.last_mut().ok_or(Invalid("missing linked task"))?.depends_on = invalid;
        assert!(draft.review().is_err());
    }
    Ok(())
}
