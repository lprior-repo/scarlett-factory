use super::draft::{Header, js_trim, js_whitespace};
use serde_json::Value;

const MIN_SECRET_UNITS: usize = 4;
const MAX_MODEL_ID_UNITS: usize = 256;
const MAX_DETAIL_UNITS: usize = 1_000;
const DETAIL_SCAN_UNITS: usize = 32_768;
const MAX_REPLY_UNITS: usize = 4_000;

pub(super) struct Secrets<'a> {
    redacted: Vec<String>,
    too_short: Vec<String>,
    _source: std::marker::PhantomData<&'a str>,
}

impl<'a> Secrets<'a> {
    pub(super) fn new(key: Option<&'a str>, headers: &[Header<'a>]) -> Self {
        let forms = key
            .map(js_trim)
            .filter(|value| !value.is_empty())
            .into_iter()
            .chain(
                headers
                    .iter()
                    .filter(|header| header.secret)
                    .map(|header| header.value),
            )
            .flat_map(|value| [value.to_owned(), one_line(value)]);
        let (mut redacted, mut too_short): (Vec<_>, Vec<_>) =
            forms.partition(|value| utf16_len(value) >= MIN_SECRET_UNITS);
        redacted.sort_by_cached_key(|secret| std::cmp::Reverse(utf16_len(secret)));
        redacted.dedup();
        too_short.sort();
        too_short.dedup();
        Self {
            redacted,
            too_short,
            _source: std::marker::PhantomData,
        }
    }

    pub(super) fn models<'b>(&self, body: &'b Value) -> Option<Vec<&'b str>> {
        let (entries, root_array, names_are_ids) = if let Some(entries) = body.as_array() {
            (entries.as_slice(), true, false)
        } else if let Some(entries) = body.get("data").and_then(Value::as_array) {
            (entries.as_slice(), false, false)
        } else {
            let entries = body.get("models").and_then(Value::as_array)?;
            (entries.as_slice(), false, true)
        };
        let mut ids = entries
            .iter()
            .filter_map(|entry| {
                let id = entry.as_str().filter(|_| root_array).or_else(|| {
                    entry.get("id").and_then(Value::as_str).or_else(|| {
                        if names_are_ids {
                            entry.get("name").and_then(Value::as_str)
                        } else {
                            None
                        }
                    })
                })?;
                let id = js_trim(id);
                let units = utf16_len(id);
                (units > 0
                    && units <= MAX_MODEL_ID_UNITS
                    && !id.chars().any(is_control)
                    && !self
                        .redacted
                        .iter()
                        .chain(self.too_short.iter())
                        .any(|secret| !secret.is_empty() && id.contains(secret)))
                .then_some(id)
            })
            .collect::<Vec<_>>();
        ids.sort_unstable_by(|left, right| left.encode_utf16().cmp(right.encode_utf16()));
        ids.dedup();
        if !entries.is_empty() && ids.is_empty() {
            None
        } else {
            Some(ids)
        }
    }

    pub(super) fn detail(&self, body: &str, content_type: Option<&str>) -> Option<String> {
        let redacted = redact(body, &self.redacted);
        let trimmed = js_trim(&redacted);
        if trimmed.is_empty() {
            return None;
        }
        if let Ok(value) = serde_json::from_str::<Value>(trimmed)
            && let Some(message) = json_error_message(&value)
        {
            return self.stream_detail(message);
        }
        let (head, cut) = take_utf16(trimmed, DETAIL_SCAN_UNITS);
        if content_type.is_some_and(|kind| kind.to_ascii_lowercase().contains("text/html"))
            || looks_like_html(head)
        {
            let html = if cut {
                without_trailing_partial_entity(head)
            } else {
                head
            };
            return self.finish_detail(&html_detail(html), cut);
        }
        self.finish_detail(&one_line(head), cut)
    }

    pub(super) fn stream_detail(&self, reported: &str) -> Option<String> {
        let redacted = redact(reported, &self.redacted);
        let (prefix, cut) = take_utf16(&redacted, DETAIL_SCAN_UNITS);
        self.finish_detail(&one_line(prefix), cut)
    }

    pub(super) fn safe_reply(&self, raw: &str, cut: bool) -> String {
        let redacted = redact(raw, &self.redacted);
        let (prefix, _) = take_utf16(&redacted, MAX_REPLY_UNITS);
        let clipped = self.drop_cut_secret_start(prefix, cut);
        js_trim(&clean_reply(clipped)).to_owned()
    }

    pub(super) fn message(&self, raw: &str) -> String {
        redact(raw, &self.redacted)
    }

    fn finish_detail(&self, raw: &str, cut: bool) -> Option<String> {
        let cleaned = one_line(&redact(raw, &self.redacted));
        if self
            .too_short
            .iter()
            .any(|secret| !secret.is_empty() && cleaned.contains(secret))
        {
            return None;
        }
        let (clipped, clipped_now) = take_utf16(&cleaned, MAX_DETAIL_UNITS);
        let clipped = self
            .drop_cut_secret_start(clipped, cut || clipped_now)
            .trim();
        if clipped.is_empty() {
            None
        } else {
            Some(clipped.to_owned())
        }
    }

    fn drop_cut_secret_start<'b>(&self, text: &'b str, cut: bool) -> &'b str {
        if !cut {
            return text;
        }
        let count = self
            .redacted
            .iter()
            .map(|secret| trailing_prefix_bytes(text, secret))
            .max()
            .map_or(0, |value| value);
        let safe = text
            .get(..text.len().saturating_sub(count))
            .map_or(text, |safe| safe);
        js_trim(safe)
    }
}

fn json_error_message(value: &Value) -> Option<&str> {
    let error = value.get("error");
    error
        .and_then(|item| item.get("message").and_then(Value::as_str))
        .or_else(|| error.and_then(Value::as_str))
        .or_else(|| value.get("message").and_then(Value::as_str))
}

fn redact(text: &str, secrets: &[String]) -> String {
    secrets.iter().fold(text.to_owned(), |value, secret| {
        value.replace(secret, "[redacted]")
    })
}

fn utf16_len(text: &str) -> usize {
    text.encode_utf16().count()
}

fn take_utf16(text: &str, limit: usize) -> (&str, bool) {
    let end = text
        .char_indices()
        .scan(0usize, |units, (index, ch)| {
            let next = *units + ch.len_utf16();
            if next <= limit {
                *units = next;
                Some(index + ch.len_utf8())
            } else {
                None
            }
        })
        .last()
        .map_or(0, |value| value);
    (&text[..end], end < text.len())
}

fn trailing_prefix_bytes(text: &str, secret: &str) -> usize {
    let length = secret.len().saturating_sub(1).min(text.len());
    let Some(pattern) = secret.as_bytes().get(..length).filter(|s| !s.is_empty()) else {
        return 0;
    };
    let mut prefixes = vec![0; pattern.len()];
    let mut count = 0;
    for (index, byte) in pattern.iter().enumerate().skip(1) {
        count = prefix_step(pattern, &prefixes, count, *byte);
        if let Some(prefix) = prefixes.get_mut(index) {
            *prefix = count;
        }
    }
    text.bytes()
        .skip(text.len().saturating_sub(length))
        .fold(0, |count, byte| {
            prefix_step(pattern, &prefixes, count, byte)
        })
}

fn prefix_step(pattern: &[u8], prefixes: &[usize], mut count: usize, byte: u8) -> usize {
    while count != 0 && pattern.get(count) != Some(&byte) {
        count = prefixes
            .get(count.saturating_sub(1))
            .copied()
            .map_or(0, |n| n);
    }
    count.saturating_add(usize::from(pattern.get(count) == Some(&byte)))
}

fn is_control(ch: char) -> bool {
    ch.is_control()
}

fn one_line(text: &str) -> String {
    text.split(|ch: char| ch.is_control() || js_whitespace(ch))
        .filter(|word| !word.is_empty())
        .fold(String::new(), |mut line, word| {
            if !line.is_empty() {
                line.push(' ');
            }
            line.push_str(word);
            line
        })
}

fn clean_reply(text: &str) -> String {
    text.chars().map(|ch| if matches!(ch, '\u{0000}'..='\u{0008}' | '\u{000b}'..='\u{001f}' | '\u{007f}'..='\u{009f}') { ' ' } else { ch }).collect()
}

fn looks_like_html(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    ["<!doctype html", "<html"].iter().any(|prefix| {
        lower.strip_prefix(prefix).is_some_and(|rest| {
            rest.as_bytes()
                .first()
                .is_none_or(|ch| !ch.is_ascii_alphanumeric() && *ch != b'_')
        })
    })
}

fn html_detail(html: &str) -> String {
    let lower = html.to_ascii_lowercase();
    let title = lower
        .find("<title")
        .and_then(|start| lower[start..].find('>').map(|offset| start + offset + 1))
        .and_then(|start| {
            lower[start..]
                .find("</title")
                .map(|offset| &html[start..start + offset])
        });
    let text = strip_html_tags(html);
    let title = title
        .map(decode_entities)
        .map(|value| one_line(&value))
        .filter(|value| !value.is_empty());
    let text = one_line(&decode_entities(&text));
    match (title, text.is_empty()) {
        (Some(title), false) => format!("{title}: {text}"),
        (Some(title), true) => title,
        (None, _) => text,
    }
}

fn strip_html_tags(html: &str) -> String {
    let lower = html.to_ascii_lowercase();
    let mut cursor = 0;
    let mut output = String::with_capacity(html.len());
    while let Some(tail) = lower.get(cursor..) {
        let Some(offset) = tail.find('<') else {
            if let Some(rest) = html.get(cursor..) {
                output.push_str(rest);
            }
            break;
        };
        let start = cursor.saturating_add(offset);
        if let Some(text) = html.get(cursor..start) {
            output.push_str(text);
        }
        output.push(' ');
        let Some(tag) = lower.get(start..) else { break };
        let end = if let Some(comment) = tag.strip_prefix("<!--") {
            comment.find("-->").map(|end| end.saturating_add(7))
        } else {
            html_tag_end(tag)
        };
        let Some(end) = end else { break };
        cursor = start.saturating_add(end);
    }
    output
}

fn html_tag_end(tag: &str) -> Option<usize> {
    let name = tag
        .strip_prefix('<')?
        .split(|ch: char| !ch.is_ascii_alphanumeric())
        .next()?;
    let start = match name {
        "head" => tag.find("</head")?,
        "script" => tag.find("</script")?,
        "style" => tag.find("</style")?,
        "title" => tag.find("</title")?,
        _ => 0,
    };
    let end = tag.get(start..)?.find('>')?;
    Some(start.saturating_add(end).saturating_add(1))
}

fn decode_entities(text: &str) -> String {
    let mut output = String::with_capacity(text.len());
    let mut cursor = 0;
    while let Some(offset) = text[cursor..].find('&') {
        let start = cursor + offset;
        output.push_str(&text[cursor..start]);
        let token = text
            .as_bytes()
            .iter()
            .skip(start)
            .take(13)
            .position(|&byte| byte == b';');
        let Some(relative_end) = token else {
            output.push('&');
            cursor = start.saturating_add(1);
            continue;
        };
        let end = start.saturating_add(relative_end);
        let entity = &text[start + 1..end];
        match decode_entity(entity) {
            Some(ch) => output.push(ch),
            None => output.push_str(&text[start..=end]),
        }
        cursor = end + 1;
    }
    output.push_str(&text[cursor..]);
    output
}

fn decode_entity(entity: &str) -> Option<char> {
    match entity.to_ascii_lowercase().as_str() {
        "amp" => Some('&'),
        "lt" => Some('<'),
        "gt" => Some('>'),
        "quot" => Some('"'),
        "apos" => Some('\''),
        "nbsp" => Some(' '),
        value if value.starts_with("#x") => u32::from_str_radix(&value[2..], 16)
            .ok()
            .and_then(char::from_u32),
        value if value.starts_with('#') => value[1..].parse::<u32>().ok().and_then(char::from_u32),
        _ => None,
    }
}

fn without_trailing_partial_entity(text: &str) -> &str {
    let Some(start) = text.rfind('&') else {
        return text;
    };
    let tail = &text[start..];
    if tail.len() <= 12
        && tail
            .chars()
            .skip(1)
            .all(|ch| ch.is_ascii_alphanumeric() || ch == '#' || ch == 'x')
    {
        &text[..start]
    } else {
        text
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn secrets<'a>(key: Option<&'a str>, headers: &[Header<'a>]) -> Secrets<'a> {
        Secrets::new(key, headers)
    }

    #[test]
    fn model_lists_are_shape_aware_sorted_deduplicated_and_secret_free() {
        let headers = [Header {
            name: "x-token",
            value: "hidden-value",
            secret: true,
        }];
        let secret = secrets(Some("key-value"), &headers);
        let body =
            serde_json::json!({"data":[{"id":" z "},{"id":"a"},{"id":"a"},{"id":"hidden-value"}]});
        assert_eq!(secret.models(&body), Some(vec!["a", "z"]));
        assert_eq!(
            secret.models(&serde_json::json!({"data":[{"id":"hidden-value"}]})),
            None
        );
        assert_eq!(
            secret.models(&serde_json::json!({"models":[{"name":"fallback"}]})),
            Some(vec!["fallback"])
        );
        assert_eq!(
            secret.models(&serde_json::json!(["\u{e000}", {"id":"\u{10000}"}, "alpha"])),
            Some(vec!["alpha", "\u{10000}", "\u{e000}"])
        );
    }

    #[test]
    fn model_lists_omit_ids_overlapping_short_configured_secrets() {
        let headers = [Header {
            name: "x-token",
            value: "xy",
            secret: true,
        }];
        let secret = secrets(Some("k"), &headers);
        assert_eq!(
            secret.models(&serde_json::json!({"data":[{"id":"xylophone"},{"id":"public"}]})),
            Some(vec!["public"])
        );
        assert_eq!(
            secret.models(&serde_json::json!({"data":[{"id":"k"},{"id":"xy"}]})),
            None
        );
        assert_eq!(secret.models(&serde_json::json!({"data":[]})), Some(vec![]));
    }

    #[test]
    fn details_decode_json_and_html_then_redact_and_drop_short_secret() {
        let secret = secrets(Some("abcdef"), &[]);
        assert_eq!(
            secret.detail(r#"{"error":{"message":"Oops abc\u0064ef"}}"#, None),
            Some("Oops [redacted]".to_owned())
        );
        assert_eq!(
            secret.detail(
                "<html><head><title>Bad &amp; abc&#100;ef</title></head><body>nope</body></html>",
                Some("text/html")
            ),
            Some("Bad & [redacted]: nope".to_owned())
        );
        assert_eq!(secrets(Some("xy"), &[]).detail("bad xy error", None), None);
    }

    #[test]
    fn replies_redact_before_utf16_cap_and_trim_a_secret_prefix() {
        let secret = secrets(Some("long-secret"), &[]);
        assert_eq!(
            secret.safe_reply("hello long-secret!", false),
            "hello [redacted]!"
        );
        assert_eq!(
            secret.safe_reply(&format!("{}long-sec", "x".repeat(3_998)), true),
            "x".repeat(3_998)
        );
        assert_eq!(
            secret.stream_detail("provider long-secret error"),
            Some("provider [redacted] error".to_owned())
        );
    }
}
