
use super::super::references;
use crate::expr;
use std::collections::{BTreeMap, BTreeSet};
use std::fmt::{self, Write};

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
        return Err("expression must not be blank".into());
    }
    if text.trim_start().starts_with("${{") {
        return Err("write the expression without ${{ }}".into());
    }
    let (resolved, found) = references::resolve(text, outputs).map_err(Into::<String>::into)?;
    producers.extend(found.into_iter().map(Into::<String>::into));
    let rewritten = rewrite(&resolved, names)?;
    expr::parse(&rewritten).map_err(|error| format!("invalid expression: {error}"))?;
    Ok(rewritten)
}

pub(super) fn literal_text(value: serde_json::Value) -> Result<String, String> {
    match value {
        serde_json::Value::String(text) => Ok(text),
        other => text(format_args!("{other}")),
    }
}

pub(super) fn text(args: fmt::Arguments<'_>) -> Result<String, String> {
    let mut out = String::new();
    out.write_fmt(args)
        .map_err(|_| Into::<String>::into("text formatting failed"))?;
    Ok(out)
}

pub(super) fn literal_list_len(compiled: &str) -> Option<usize> {
    match expr::parse(compiled) {
        Ok(expr::Expr::List(items)) => Some(items.len()),
        Ok(_) | Err(_) => None,
    }
}

fn rewrite(text: &str, names: &Names<'_>) -> Result<String, String> {
    let mut out = String::new();
    out.try_reserve(text.len())
        .map_err(|_| Into::<String>::into("expression allocation failed"))?;
    let mut consumed_to = 0usize;
    for (start, ch) in text.char_indices() {
        if start < consumed_to {
            continue;
        }
        let end = token_end(text, start, ch)?;
        let token = text.get(start..end).ok_or("token outside expression")?;
        if ch.is_ascii_alphabetic() || ch == '_' {
            out.write_str(classify(text, start, token, names)?)
                .map_err(|_| Into::<String>::into("expression write failed"))?;
        } else {
            out.write_str(token)
                .map_err(|_| Into::<String>::into("expression write failed"))?;
        }
        consumed_to = end;
    }
    Ok(out)
}

fn token_end(text: &str, start: usize, ch: char) -> Result<usize, String> {
    let end = match ch {
        '\'' | '"' => quoted_end(text, start, ch)?,
        digit if digit.is_ascii_digit() => run_end(text, start, |c| c.is_ascii_alphanumeric() || c == b'.'),
        word if word.is_ascii_alphabetic() || word == '_' => {
            run_end(text, start, |c| c.is_ascii_alphanumeric() || c == b'_')
        }
        other => start + other.len_utf8(),
    };
    Ok(end)
}

fn classify<'a>(
    text: &str,
    start: usize,
    word: &'a str,
    names: &Names<'a>,
) -> Result<&'a str, String> {
    let end = start + word.len();
    assert!(end <= text.len());
    let bytes = text.as_bytes();
    let before = bytes.iter().take(start).rev().find(|c| !c.is_ascii_whitespace());
    let after = bytes.iter().skip(end).find(|c| !c.is_ascii_whitespace());
    if before == Some(&b'.') || KEYWORDS.contains(&word) {
        return Ok(word);
    }
    if after == Some(&b'(') {
        return Ok(word);
    }
    if after == Some(&b':') && matches!(before, Some(b'{' | b',')) {
        return Ok(word);
    }
    if let Some((_, replacement)) = names.bindings.iter().find(|(name, _)| *name == word) {
        return Ok(replacement);
    }
    if names.roots.contains(&word) {
        return Ok(word);
    }
    Err(format!("`{word}` is not available here"))
}

fn run_end(text: &str, start: usize, keep: impl Fn(u8) -> bool) -> usize {
    text.bytes()
        .enumerate()
        .skip(start)
        .find(|(_, byte)| !keep(*byte))
        .map_or(text.len(), |(index, _)| index)
}

fn quoted_end(text: &str, start: usize, quote: char) -> Result<usize, String> {
    let mut escaped = false;
    for (index, ch) in text.char_indices().skip_while(|(index, _)| *index <= start) {
        if escaped {
            escaped = false;
        } else if ch == '\\' {
            escaped = true;
        } else if ch == quote {
            return Ok(index + ch.len_utf8());
        }
    }
    Err("unterminated string literal".into())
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
