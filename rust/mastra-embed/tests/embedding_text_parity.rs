//! Differential parity for embedding text against `parity/embedding_text.json`, which
//! `parity/gen-embedding-text-oracle.mjs` produced by running the original's own functions.

use mastra_embed::embedding_text::{
    Content, Message, Part, Role, extract_message_embedding_text, is_embeddable,
    is_transient_signal, remove_working_memory_tags,
};
use serde_json::Value;

type TestResult = Result<(), Box<dyn std::error::Error>>;

fn oracle() -> Result<Value, Box<dyn std::error::Error>> {
    let path = concat!(env!("CARGO_MANIFEST_DIR"), "/parity/embedding_text.json");
    Ok(serde_json::from_str(&std::fs::read_to_string(path)?)?)
}

fn units(value: &Value) -> Result<Vec<u16>, Box<dyn std::error::Error>> {
    value
        .as_array()
        .ok_or("units must be an array of code units")?
        .iter()
        .map(|n| {
            let n = n.as_u64().ok_or("code unit must be an unsigned integer")?;
            Ok(u16::try_from(n)?)
        })
        .collect()
}

fn optional_units(value: &Value) -> Result<Option<Vec<u16>>, Box<dyn std::error::Error>> {
    if value.is_null() {
        Ok(None)
    } else {
        units(value).map(Some)
    }
}

fn role(value: &Value) -> Result<Role, Box<dyn std::error::Error>> {
    Ok(match value.as_str().ok_or("role must be a string")? {
        "system" => Role::System,
        "signal" => Role::Signal,
        _ => Role::Other,
    })
}

/// Rebuilds the message the original received from its descriptor in the oracle.
fn message(desc: &Value) -> Result<Message, Box<dyn std::error::Error>> {
    let c = &desc["content"];
    let content = match c["type"].as_str().ok_or("content.type")? {
        "text" => Content::Text(units(&c["units"])?),
        "object" => {
            let parts = match &c["parts"] {
                Value::Null => None,
                Value::Array(items) => Some(
                    items
                        .iter()
                        .map(|p| match p {
                            Value::Object(_) if p["type"] == "text" => Ok(Part::Text {
                                text: optional_units(&p["text"])?,
                            }),
                            _ => Ok(Part::Other),
                        })
                        .collect::<Result<Vec<_>, Box<dyn std::error::Error>>>()?,
                ),
                _ => return Err("parts must be null or an array".into()),
            };
            Content::Object {
                content: optional_units(&c["content"])?,
                parts,
                metadata: c["metadata"].clone(),
            }
        }
        "other" => Content::Other,
        other => return Err(format!("unknown content type {other}").into()),
    };
    Ok(Message {
        role: role(&desc["role"])?,
        content,
    })
}

#[test]
fn embedding_text_matches_original_for_every_case() -> TestResult {
    let doc = oracle()?;
    let cases = doc["cases"].as_array().ok_or("cases must be an array")?;
    assert!(cases.len() > 400, "oracle must include the fuzz corpus");
    for case in cases {
        let msg = message(&case["message"])?;
        let want_transient = case["transient"].as_bool().ok_or("transient")?;
        let want_embeddable = case["embeddable"].as_bool().ok_or("embeddable")?;
        let want_text = optional_units(&case["text"])?;
        assert_eq!(is_transient_signal(&msg), want_transient, "{msg:?}");
        assert_eq!(is_embeddable(&msg), want_embeddable, "{msg:?}");
        assert_eq!(extract_message_embedding_text(&msg), want_text, "{msg:?}");
    }
    Ok(())
}

#[test]
fn remove_working_memory_tags_matches_original() -> TestResult {
    let doc = oracle()?;
    let cases = doc["remove"].as_array().ok_or("remove must be an array")?;
    assert!(cases.len() > 300, "oracle must include the fuzz corpus");
    for case in cases {
        let input = units(&case["text"])?;
        let want = units(&case["out"])?;
        assert_eq!(
            remove_working_memory_tags(&input).as_ref(),
            want.as_slice(),
            "input={input:?}"
        );
    }
    Ok(())
}
