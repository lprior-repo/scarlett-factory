use serde_json::Value;

pub(crate) fn legacy_is_engine_pinned(snapshot: &Value) -> bool {
    snapshot.get("scarlettEngine").is_some()
}

pub(crate) fn older_status(snapshot: &Value) -> Option<&str> {
    snapshot
        .get("status")
        .and_then(Value::as_str)
        .filter(|status| !status.is_empty())
}

pub(crate) fn older_thread_id(snapshot: &Value) -> Option<&str> {
    crate::sessions::suspended_runs::memory_info(snapshot)
        .and_then(|info| info.get("threadId"))
        .and_then(Value::as_str)
        .filter(|id| !id.is_empty())
        .or_else(|| {
            snapshot
                .get("threadId")
                .and_then(Value::as_str)
                .filter(|id| !id.is_empty())
        })
}

pub(crate) fn decode_snapshot(raw: &str) -> Result<Value, serde_json::Error> {
    match serde_json::from_str(raw) {
        Ok(snapshot) => Ok(snapshot),
        Err(_) => serde_json::from_str(&repair_surrogate_escapes(raw)),
    }
}

fn repair_surrogate_escapes(raw: &str) -> String {
    let mut repaired = String::with_capacity(raw.len());
    let mut copied = 0;
    for (position, _) in raw.match_indices("\\u") {
        if position < copied {
            continue;
        }
        let slashes = raw[..position]
            .bytes()
            .rev()
            .take_while(|byte| *byte == b'\\')
            .count();
        if slashes % 2 != 0 {
            continue;
        }
        let Some(code) = unicode_escape_at(raw, position) else {
            continue;
        };
        if (0xD800..=0xDBFF).contains(&code)
            && unicode_escape_at(raw, position + 6)
                .is_some_and(|value| (0xDC00..=0xDFFF).contains(&value))
        {
            repaired.push_str(&raw[copied..position + 12]);
            copied = position + 12;
        } else if (0xD800..=0xDFFF).contains(&code) {
            repaired.push_str(&raw[copied..position]);
            repaired.push_str("\\uFFFD");
            copied = position + 6;
        }
    }
    repaired.push_str(&raw[copied..]);
    repaired
}

fn unicode_escape_at(raw: &str, position: usize) -> Option<u16> {
    let digits = raw.get(position..position + 6)?.strip_prefix("\\u")?;
    u16::from_str_radix(digits, 16).ok()
}

#[cfg(test)]
mod tests {
    use super::decode_snapshot;
    use serde_json::json;

    #[test]
    fn importer_snapshot_decoder_repairs_unpaired_surrogates() {
        let raw = r#"{"status":"suspended","value":"\uD800","emoji":"\uD83D\uDE00"}"#;
        assert_eq!(
            decode_snapshot(raw).ok(),
            Some(json!({"status":"suspended","value":"�","emoji":"😀"}))
        );
    }
}
