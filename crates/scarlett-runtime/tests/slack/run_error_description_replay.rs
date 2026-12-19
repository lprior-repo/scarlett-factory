use scarlett_runtime::slack::run_error_card::{
    RunErrorButton, RunErrorCardChild, RunErrorCardInput, RunErrorRecovery, RunErrorTarget,
    run_error_card,
};
use scarlett_runtime::slack::run_error_description::{RunErrorDescription, describe_run_error};
use serde_json::{Map, Value};

const FIXTURES: &str = include_str!("fixtures/slack_run_error_description.jsonl");

fn recovery_name(value: RunErrorRecovery) -> &'static str {
    match value {
        RunErrorRecovery::Credentials => "credentials",
        RunErrorRecovery::Model => "model",
        RunErrorRecovery::MemoryModel => "memory_model",
        RunErrorRecovery::Credits => "credits",
        RunErrorRecovery::Continue => "continue",
        RunErrorRecovery::NewSession => "new_session",
    }
}

fn description_json(description: &RunErrorDescription) -> Value {
    let mut value = Map::from_iter([
        ("title".to_owned(), Value::String(description.title.clone())),
        (
            "message".to_owned(),
            Value::String(description.message.clone()),
        ),
        (
            "recoveries".to_owned(),
            Value::Array(
                description
                    .recoveries
                    .iter()
                    .map(|recovery| Value::String(recovery_name(*recovery).to_owned()))
                    .collect(),
            ),
        ),
    ]);
    if let Some(model) = &description.model {
        value.insert("model".to_owned(), Value::String(model.clone()));
    }
    Value::Object(value)
}

fn actions(
    card: &scarlett_runtime::slack::run_error_card::RunErrorCard,
) -> Result<&[RunErrorButton], String> {
    card.children
        .iter()
        .find_map(|child| match child {
            RunErrorCardChild::Actions(buttons) => Some(buttons.as_slice()),
            RunErrorCardChild::Text { .. } => None,
        })
        .ok_or_else(|| "run error actions".to_owned())
}

#[test]
fn captured_factory_descriptions_match_native_projection_and_feed_card_recoveries()
-> Result<(), Box<dyn std::error::Error>> {
    let mut cases = 0;
    for line in FIXTURES.lines().filter(|line| !line.trim().is_empty()) {
        let case: Value = serde_json::from_str(line)?;
        assert_eq!(case["kind"], "run_error_description");
        let input = &case["input"];
        let description = describe_run_error(&input["error"]);
        assert_eq!(
            description_json(&description),
            case["expected"],
            "{}",
            case["case"]
        );
        let target = RunErrorTarget {
            factory_project_id: Some("fac_replay"),
            session_url: Some("https://factory.example.test/session/replay"),
        };
        let card = run_error_card(&RunErrorCardInput {
            title: &description.title,
            message: &description.message,
            recoveries: &description.recoveries,
            model: description.model.as_deref(),
            request_id: None,
            factory_ui_origin: Some("https://factory.example.test"),
            session_model_id: None,
            credential: None,
            target: Some(&target),
        });
        assert_eq!(card.title, format!("❌ {}", description.title));
        assert!(matches!(
            card.children.first(),
            Some(RunErrorCardChild::Text { content, .. }) if content == &description.message
        ));
        let buttons = actions(&card)?;
        assert_eq!(
            buttons.iter().any(
                |button| matches!(button, RunErrorButton::Button { id, .. } if id == "run_continue")
            ),
            description.recoveries.contains(&RunErrorRecovery::Continue)
        );
        assert_eq!(
            buttons.iter().any(|button| matches!(button, RunErrorButton::LinkButton(link) if link.label == "Review credentials")),
            description.recoveries.contains(&RunErrorRecovery::Credentials)
        );
        assert_eq!(
            buttons.iter().any(|button| matches!(button, RunErrorButton::LinkButton(link) if link.label == "Change model")),
            description.recoveries.contains(&RunErrorRecovery::Model)
        );
        assert_eq!(
            buttons.iter().any(|button| matches!(button, RunErrorButton::LinkButton(link) if link.label == "Change memory model")),
            description.recoveries.contains(&RunErrorRecovery::MemoryModel)
        );
        assert_eq!(
            buttons.iter().any(|button| matches!(button, RunErrorButton::LinkButton(link) if link.label == "Open session")),
            !description.recoveries.iter().any(|recovery| matches!(recovery, RunErrorRecovery::Model | RunErrorRecovery::MemoryModel | RunErrorRecovery::Credentials))
        );
        cases += 1;
    }
    assert_eq!(cases, 25);
    Ok(())
}
