use std::collections::HashMap;
use std::io::{self, BufRead, Read, Write};

use anyhow::{Result, ensure};
use scarlett_core::contracts::js_json::{parse_js_json, write_js_string, write_js_value};
use regex::{Captures, Regex};
use serde_json::{Value, value::RawValue};
use sha2::{Digest, Sha256};

fn canonical(raw: &str, depth: u8) -> Result<String> {
    ensure!(depth < 128, "stream record too deep");
    let raw = raw.trim_matches([' ', '\r', '\n', '\t']);
    match raw.as_bytes().first() {
        Some(b'{') => {
            let map: HashMap<String, &RawValue> = serde_json::from_str(raw)?;
            let mut entries: Vec<_> = map.into_iter().collect();
            entries.sort_unstable_by(|a, b| a.0.encode_utf16().cmp(b.0.encode_utf16()));
            let mut output = String::from("{");
            for (i, (key, value)) in entries.into_iter().enumerate() {
                if i > 0 {
                    output.push(',');
                }
                write_js_string(&key, &mut output);
                output.push(':');
                output.push_str(&canonical(value.get(), depth + 1)?);
            }
            output.push('}');
            Ok(output)
        }
        Some(b'[') => {
            let items: Vec<&RawValue> = serde_json::from_str(raw)?;
            let values = items
                .into_iter()
                .map(|item| canonical(item.get(), depth + 1))
                .collect::<Result<Vec<_>>>()?;
            Ok(format!("[{}]", values.join(",")))
        }
        _ => Ok(raw.to_owned()),
    }
}

fn normalize_line(line: &str) -> String {
    if let Some(data) = line.strip_prefix("data: ")
        && data.trim_start().starts_with(['[', '{'])
        && let Ok(text) = canonical(data, 0)
    {
        return format!(
            "data: {text}{}",
            if line.ends_with('\r') { "\r" } else { "" }
        );
    }
    line.to_owned()
}

fn normalize(input: impl BufRead, mut out: impl Write) -> Result<()> {
    let ids = Regex::new(r"(?-u:\b)(msg|resp)_[A-Za-z0-9]+")?;
    let mut seen = HashMap::new();
    let mut counts = [0, 0];
    for line in input.lines() {
        let mut record = parse_js_json(&line?)?;
        if record["headers"]["content-type"]
            .as_str()
            .is_some_and(|v| v.starts_with("text/event-stream"))
            && let Some(body) = record["body"].as_str()
        {
            record["body"] = body
                .split('\n')
                .map(normalize_line)
                .collect::<Vec<_>>()
                .join("\n")
                .into();
        }
        let mut json = String::new();
        write_js_value(&record, &mut json);
        let text = canonical(&json, 0)?;
        let stable = ids.replace_all(&text, |captures: &Captures<'_>| {
            seen.entry(captures[0].to_owned())
                .or_insert_with(|| {
                    let kind = &captures[1];
                    let count = &mut counts[usize::from(kind == "resp")];
                    *count += 1;
                    format!("{kind}_{count}")
                })
                .clone()
        });
        writeln!(out, "{stable}")?;
    }
    Ok(())
}

fn verify(part: &Value, source: &mut String) -> Result<()> {
    if part["type"] == "error"
        && let Some(key) = part["providerMetadata"]["scarlett"]["tokenEstimate"]["key"]
            .as_str()
            .filter(|key| key.starts_with("part-error:"))
    {
        ensure!(
            part["createdAt"]
                .as_f64()
                .is_some_and(|t| t.fract() == 0. && t.abs() < 9007199254740992.),
            "invalid error part timestamp"
        );
        let mut payload = part.clone();
        for (parent, field) in [
            ("/providerMetadata/scarlett", "tokenEstimate"),
            ("/providerMetadata", "scarlett"),
            ("", "providerMetadata"),
        ] {
            let Some(map) = payload.pointer_mut(parent).and_then(Value::as_object_mut) else {
                break;
            };
            map.shift_remove(field);
            if !map.is_empty() {
                break;
            }
        }
        let mut encoded = String::new();
        write_js_value(&payload, &mut encoded);
        ensure!(
            key == format!("part-error:{:x}", Sha256::digest(encoded)),
            "error token estimate key mismatch"
        );
        *source = source.replace(
            &format!(r#""key":"{key}""#),
            r#""key":"part-error:<verified>""#,
        );
    }
    match part {
        Value::Array(items) => items.iter().try_for_each(|child| verify(child, source)),
        Value::Object(map) => map.values().try_for_each(|child| verify(child, source)),
        _ => Ok(()),
    }
}

fn verified(mut source: String) -> Result<String> {
    if source.contains(r#""key":"part-error:"#) {
        verify(&parse_js_json(&source)?, &mut source)?;
    }
    Ok(source)
}

fn verify_estimates(source: String) -> Result<String> {
    if !source.starts_with("data: ") {
        return verified(source);
    }
    let mut output = String::new();
    for line in source.split_inclusive('\n') {
        if let Some(data) = line.strip_prefix("data: ") {
            output.push_str("data: ");
            output.push_str(&verified(data.to_owned())?);
        } else {
            output.push_str(line);
        }
    }
    Ok(output)
}

fn main() -> Result<()> {
    match std::env::args().nth(1).as_deref() {
        None => normalize(io::stdin().lock(), io::stdout().lock()),
        Some("--verify-error-estimates") => {
            let mut source = String::new();
            io::stdin().read_to_string(&mut source)?;
            io::stdout().write_all(verify_estimates(source)?.as_bytes())?;
            Ok(())
        }
        Some(arg) => anyhow::bail!("unknown option {arg}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_recorded_scalar_spelling_and_id_order() -> Result<()> {
        let mut out = Vec::new();
        normalize(
            &include_bytes!("../../tests/fixtures/agent-stream.jsonl")[..],
            &mut out,
        )?;
        assert_eq!(
            out,
            include_bytes!("../../tests/fixtures/agent-stream-normalized.jsonl")
        );
        Ok(())
    }

    #[test]
    fn checks_digest_before_masking_error_key() -> Result<()> {
        let error = include_str!("../../tests/fixtures/agent-error.jsonl");
        let expected = include_str!("../../tests/fixtures/agent-error-verified.jsonl");
        assert_eq!(verify_estimates(error.into())?, expected);
        assert_eq!(
            verify_estimates(format!("data: {error}\ndata: [DONE]"))?,
            format!("data: {expected}\ndata: [DONE]")
        );
        assert!(verify_estimates(error.replace("bad", "changed")).is_err());
        assert!(verify_estimates(error.replace("1700000000000", "1.1")).is_err());
        Ok(())
    }
}
