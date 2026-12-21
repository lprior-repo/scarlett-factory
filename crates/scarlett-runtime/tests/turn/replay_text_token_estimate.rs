use scarlett_runtime::turn::text_token_estimate::{
    estimate_observational_memory_text_tokens, observational_memory_text_annotation,
};
use serde_json::Value;

const TOKEN_ORACLE: &str =
    include_str!("../../../../rust/parity/om-text-token-estimate-oracle.json");
const HTTP_ORACLE: &str =
    include_str!("../../../../rust/parity/factory-live-controller-http-original.json");

#[test]
fn replays_pinned_tokenizer_and_annotation_cases() -> Result<(), Box<dyn std::error::Error>> {
    let oracle: Value = serde_json::from_str(TOKEN_ORACLE)?;
    let cases = oracle
        .get("cases")
        .and_then(Value::as_array)
        .ok_or("token oracle contains cases")?;
    assert_eq!(cases.len(), 21);
    for case in cases {
        let name = case
            .get("name")
            .and_then(Value::as_str)
            .ok_or("token case has a name")?;
        let text = case
            .get("text")
            .and_then(Value::as_str)
            .ok_or("token case has text")?;
        let expected_tokens = case.get("tokens").ok_or("token case has a count")?;
        let actual_tokens = estimate_observational_memory_text_tokens(text)?;
        assert_eq!(serde_json::json!(actual_tokens), *expected_tokens, "{name}");
        let expected_annotation = case.get("annotation").ok_or("token case has annotation")?;
        let actual_annotation = observational_memory_text_annotation(text)?.to_json_value();
        assert_eq!(&actual_annotation, expected_annotation, "{name}");
    }
    Ok(())
}

#[test]
fn reproduces_annotations_on_both_raw_http_message_views() -> Result<(), Box<dyn std::error::Error>>
{
    let original: Value = serde_json::from_str(HTTP_ORACLE)?;
    let transcript_messages = original
        .get("transcript")
        .and_then(|transcript| transcript.get("messages"))
        .ok_or("HTTP oracle contains transcript messages")?;
    let message_rows = original
        .get("storedRows")
        .ok_or("HTTP oracle contains stored message rows")?;
    for messages in [transcript_messages, message_rows] {
        let parts = annotated_text_parts(messages);
        assert_eq!(parts.len(), 2);
        for (text, expected_annotation) in parts {
            let tokens = estimate_observational_memory_text_tokens(text)?;
            assert_eq!(
                &serde_json::json!(tokens),
                expected_annotation
                    .get("tokens")
                    .ok_or("stored annotation has token count")?
            );
            let actual_annotation = observational_memory_text_annotation(text)?.to_json_value();
            assert_eq!(&actual_annotation, expected_annotation);
        }
    }
    Ok(())
}

fn annotated_text_parts(messages: &Value) -> Vec<(&str, &Value)> {
    messages
        .as_array()
        .into_iter()
        .flatten()
        .flat_map(|message| {
            message
                .get("content")
                .and_then(|content| content.get("parts"))
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(|part| {
                    let text = part.get("text")?.as_str()?;
                    let annotation = part
                        .get("providerMetadata")?
                        .get("scarlett")?
                        .get("tokenEstimate")?;
                    Some((text, annotation))
                })
        })
        .collect()
}
