
use super::super::references;
use crate::expr;
use std::collections::{BTreeMap, BTreeSet};

pub(super) const CONTEXT_ROOTS: [&str; 5] = ["nodes", "params", "env", "run", "kv"];

pub(super) const SEED_ROOTS: [&str; 6] = ["input", "nodes", "params", "env", "run", "kv"];

pub(super) struct Names<'a> {
    pub bindings: &'a [(&'a str, &'a str)],
    pub roots: &'a [&'a str],
}

const KEYWORDS: [&str; 7] = ["true", "false", "null", "and", "or", "not", "in"];

pub(super) fn compile(
    outputs: &BTreeMap<String, String>,
    names: &Names<'_>,
    text: &str,
    producers: &mut BTreeSet<String>,
) -> Result<String, String> {
    assert!(names.bindings.len() <= 8);
    if text.trim().is_empty() {
        return Err("expression must not be blank".to_owned());
    }
    if text.trim_start().starts_with("${{") {
        return Err("write the expression without ${{ }}".to_owned());
    }
    let (resolved, found) = references::resolve(text, outputs).map_err(str::to_owned)?;
    producers.extend(found.into_iter().map(str::to_owned));
    let rewritten = rewrite(&resolved, names)?;
    expr::parse(&rewritten).map_err(|error| format!("invalid expression: {error}"))?;
    Ok(rewritten)
}

pub(super) fn literal_text(value: &serde_json::Value) -> Result<String, String> {
    match value {
        serde_json::Value::String(text) => Ok(text.to_owned()),
        other => serde_json::to_string(other).map_err(|error| error.to_string()),
    }
}

pub(super) fn literal_list_len(compiled: &str) -> Option<usize> {
    match expr::parse(compiled) {
        Ok(expr::Expr::List(items)) => Some(items.len()),
        Ok(_) | Err(_) => None,
    }
}

fn rewrite(text: &str, names: &Names<'_>) -> Result<String, String> {
    let bytes = text.as_bytes();
    let mut out = String::new();
    out.try_reserve(text.len())
        .map_err(|_| "expression allocation failed".to_owned())?;
    let mut cursor = 0usize;
    while cursor < bytes.len() {
        let byte = bytes[cursor];
        let end = if byte == b'\'' || byte == b'"' {
            quoted_end(bytes, cursor)?
        } else if byte.is_ascii_digit() {
            run_end(bytes, cursor, |c| c.is_ascii_alphanumeric() || c == b'.')
        } else if byte.is_ascii_alphabetic() || byte == b'_' {
            let end = run_end(bytes, cursor, |c| c.is_ascii_alphanumeric() || c == b'_');
            let word = &text[cursor..end];
            match classify(bytes, cursor, end, word, names)? {
                Some(replacement) => {
                    out.push_str(replacement);
                    cursor = end;
                    continue;
                }
                None => end,
            }
        } else {
            cursor + text[cursor..].chars().next().map_or(1, char::len_utf8)
        };
        out.push_str(&text[cursor..end]);
        cursor = end;
    }
    Ok(out)
}

fn classify<'a>(
    bytes: &[u8],
    start: usize,
    end: usize,
    word: &str,
    names: &Names<'a>,
) -> Result<Option<&'a str>, String> {
    assert!(start < end && end <= bytes.len());
    let before = bytes[..start].iter().rev().find(|c| !c.is_ascii_whitespace());
    let after = bytes[end..].iter().find(|c| !c.is_ascii_whitespace());
    if before == Some(&b'.') || KEYWORDS.contains(&word) {
        return Ok(None);
    }
    if after == Some(&b'(') {
        return Ok(None);
    }
    if after == Some(&b':') && matches!(before, Some(b'{' | b',')) {
        return Ok(None);
    }
    if let Some((_, replacement)) = names.bindings.iter().find(|(name, _)| *name == word) {
        return Ok(Some(replacement));
    }
    if names.roots.contains(&word) {
        return Ok(None);
    }
    Err(format!("`{word}` is not available here"))
}

fn run_end(bytes: &[u8], start: usize, keep: impl Fn(u8) -> bool) -> usize {
    let mut end = start;
    while end < bytes.len() && keep(bytes[end]) {
        end += 1;
    }
    end
}

fn quoted_end(bytes: &[u8], start: usize) -> Result<usize, String> {
    let quote = bytes[start];
    let mut cursor = start + 1;
    while cursor < bytes.len() {
        match bytes[cursor] {
            b'\\' => cursor += 2,
            found if found == quote => return Ok(cursor + 1),
            _ => cursor += 1,
        }
    }
    Err("unterminated string literal".to_owned())
}

#[cfg(test)]
mod tests {
    use super::{Names, rewrite};

    const NAMES: Names<'static> = Names {
        bindings: &[("acc", "input.acc"), ("item", "input.items[input.index]")],
        roots: &["nodes"],
    };

    #[test]
    fn substitutes_bare_names_only() {
        let text = "acc + item.n + len('acc') + nodes.acc.output + {acc: 1}.acc";
        assert_eq!(
            rewrite(text, &NAMES),
            Ok("input.acc + input.items[input.index].n + len('acc') + nodes.acc.output + {acc: 1}.acc".to_owned())
        );
    }

    #[test]
    fn rejects_names_outside_the_scope() {
        assert!(rewrite("input + 1", &NAMES).is_err());
        assert!(rewrite("'open", &NAMES).is_err());
    }
}
