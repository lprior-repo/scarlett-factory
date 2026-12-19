use scarlett_runtime::slack::run_error_card::{
    RunErrorButton, RunErrorButtonStyle, RunErrorCard, RunErrorCardChild, RunErrorCardInput,
    RunErrorCredential, RunErrorRecovery, RunErrorTarget, RunErrorTextStyle, run_error_card,
};
use serde_json::{Value, json};

const FIXTURES: &str = include_str!("fixtures/slack_run_error_card.jsonl");

fn recovery(value: &Value) -> Result<RunErrorRecovery, String> {
    Ok(match value.as_str().ok_or("recovery name")? {
        "credentials" => RunErrorRecovery::Credentials,
        "model" => RunErrorRecovery::Model,
        "memory_model" => RunErrorRecovery::MemoryModel,
        "credits" => RunErrorRecovery::Credits,
        "continue" => RunErrorRecovery::Continue,
        "new_session" => RunErrorRecovery::NewSession,
        other => return Err(format!("unknown recovery {other}")),
    })
}

fn string_field<'a>(value: &'a Value, name: &str) -> Option<&'a str> {
    value.get(name).and_then(Value::as_str)
}

fn card_json(card: &RunErrorCard) -> Value {
    let children: Vec<Value> = card
        .children
        .iter()
        .map(|child| match child {
            RunErrorCardChild::Text { content, style } => match style {
                Some(RunErrorTextStyle::Muted) => {
                    json!({"type": "text", "content": content, "style": "muted"})
                }
                None => json!({"type": "text", "content": content}),
            },
            RunErrorCardChild::Actions(buttons) => {
                let buttons: Vec<Value> = buttons
                    .iter()
                    .map(|button| match button {
                        RunErrorButton::Button { id, label, style } => match style {
                            RunErrorButtonStyle::Primary => {
                                json!({"type": "button", "id": id, "label": label, "style": "primary"})
                            }
                        },
                        RunErrorButton::LinkButton(button) => {
                            json!({"type": "link-button", "url": button.url, "label": button.label})
                        }
                    })
                    .collect();
                json!({"type": "actions", "children": buttons})
            }
        })
        .collect();
    json!({"type": "card", "title": card.title, "children": children})
}

#[test]
fn captured_run_error_cards_match_installed_slack_export() -> Result<(), Box<dyn std::error::Error>>
{
    let mut cases = 0;
    for line in FIXTURES.lines().filter(|line| !line.trim().is_empty()) {
        let case: Value = serde_json::from_str(line)?;
        assert_eq!(case["kind"], "card");
        let input = &case["input"];
        let recoveries = input["recoveries"]
            .as_array()
            .ok_or("recovery list")?
            .iter()
            .map(recovery)
            .collect::<Result<Vec<_>, _>>()?;
        let credential = if input["credential"].is_null() {
            None
        } else {
            Some(RunErrorCredential {
                label: string_field(&input["credential"], "label").ok_or("credential label")?,
                owner_id: string_field(&input["credential"], "owner_id"),
            })
        };
        let target = input["target"].as_object().map(|_| RunErrorTarget {
            factory_project_id: string_field(&input["target"], "factory_project_id"),
            session_url: string_field(&input["target"], "session_url"),
        });
        let card = run_error_card(&RunErrorCardInput {
            title: string_field(input, "title").ok_or("card title")?,
            message: string_field(input, "message").ok_or("card message")?,
            recoveries: &recoveries,
            model: string_field(input, "model"),
            request_id: string_field(input, "request_id"),
            factory_ui_origin: string_field(input, "factory_ui_origin"),
            session_model_id: string_field(input, "session_model_id"),
            credential: credential.as_ref(),
            target: target.as_ref(),
        });
        assert_eq!(
            card_json(&card),
            case["expected"]["card"],
            "card for {}",
            case["name"].as_str().ok_or("case name")?
        );
        cases += 1;
    }
    assert_eq!(cases, 9);
    Ok(())
}
