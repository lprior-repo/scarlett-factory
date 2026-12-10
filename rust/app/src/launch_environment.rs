//! The launch environment: the process environment plus the dotenv files the original's dev command loads at boot.

use std::collections::HashMap;
use std::env;
use std::io::{self, ErrorKind};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

/// Read by the original's dev command, in this order; a later file overrides an earlier one.
const DOTENV_FILES: [&str; 3] = [".env", ".env.local", ".env.development"];

static LOADED: OnceLock<HashMap<String, String>> = OnceLock::new();

/// Reads the dotenv files once, at boot. The original keeps its loaded configuration in memory, so
/// later edits do not change what this process serves. An existing file that cannot be read is a
/// startup failure, as the original's dev command also fails.
pub(crate) fn load(repo_root: PathBuf) -> io::Result<()> {
    let root = if repo_root.is_absolute() {
        repo_root
    } else {
        env::current_dir()?.join(repo_root)
    };
    let values = if skip_dotenv() {
        HashMap::new()
    } else {
        read_files(&root)?
    };
    LOADED
        .set(values)
        .map_err(|_| io::Error::other("the launch environment is already loaded"))
}

/// The process environment wins over the dotenv files, as the original's inherited keys do.
pub(crate) fn var(name: &str) -> Option<String> {
    env::var_os(name)
        .map(|value| value.to_string_lossy().into_owned())
        .or_else(|| LOADED.get()?.get(name).cloned())
}

fn skip_dotenv() -> bool {
    matches!(env::var("MASTRA_SKIP_DOTENV").as_deref(), Ok("true" | "1"))
}

fn read_files(root: &Path) -> io::Result<HashMap<String, String>> {
    let mut values = HashMap::new();
    for name in DOTENV_FILES {
        match std::fs::read_to_string(root.join(name)) {
            Ok(content) => parse_into(&mut values, &content),
            Err(error) if error.kind() == ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
    }
    Ok(values)
}

/// Parses one dotenv file with dotenv 17 semantics: `export` prefixes, `:` or `=` separators,
/// comments, quoted values that may span lines, and a later duplicate key overriding an earlier one.
fn parse_into(values: &mut HashMap<String, String>, source: &str) {
    let text = source.replace("\r\n", "\n").replace('\r', "\n");
    let bytes = text.as_bytes();
    let mut line = Some(0);
    while let Some(start) = line {
        let next = match match_at(&text, start) {
            Some(entry) => {
                values.insert(entry.key, entry.value);
                entry.end
            }
            None => start + 1,
        };
        line = next_line_start(bytes, next);
    }
}

struct Entry {
    key: String,
    value: String,
    end: usize,
}

fn next_line_start(bytes: &[u8], from: usize) -> Option<usize> {
    (from..=bytes.len()).find(|&position| position == 0 || bytes[position - 1] == b'\n')
}

fn match_at(text: &str, start: usize) -> Option<Entry> {
    let bytes = text.as_bytes();
    let mut index = skip_whitespace(text, start);
    if let Some(after) = export_prefix(text, index)
        && key_end(bytes, after) > after
    {
        index = after;
    }
    let key_start = index;
    let key_stop = key_end(bytes, key_start);
    if key_stop == key_start {
        return None;
    }
    let mut value_start = skip_whitespace(text, key_stop);
    if bytes.get(value_start) == Some(&b'=') {
        value_start += 1;
    } else if bytes.get(key_stop) == Some(&b':') {
        let after_colon = key_stop.checked_add(1)?;
        let separator = text.get(after_colon..)?.chars().next()?;
        if !is_dotenv_whitespace(separator) {
            return None;
        }
        value_start = after_colon.checked_add(separator.len_utf8())?;
    } else {
        return None;
    }
    let (raw, end) =
        quoted_value(text, value_start).unwrap_or_else(|| unquoted_value(text, value_start));
    Some(Entry {
        key: text[key_start..key_stop].to_owned(),
        value: finish_value(raw),
        end,
    })
}

/// `export` followed by whitespace, returning where the key starts.
fn export_prefix(text: &str, index: usize) -> Option<usize> {
    let rest = text.get(index..)?.strip_prefix("export")?;
    let after = text.len().checked_sub(rest.len())?;
    let next = skip_whitespace(text, after);
    (next > after).then_some(next)
}

/// A quoted value and the end of its line, when only a comment or whitespace follows the closing quote.
fn quoted_value(text: &str, value_start: usize) -> Option<(&str, usize)> {
    let bytes = text.as_bytes();
    let open = skip_whitespace(text, value_start);
    let quote = *bytes.get(open)?;
    if !matches!(quote, b'"' | b'\'' | b'`') {
        return None;
    }
    let (close, body_end) = closing_quote(bytes, open, quote)?;
    let rest = skip_inline_whitespace(text, close + 1);
    if !matches!(bytes.get(rest), None | Some(b'\n') | Some(b'#')) {
        return None;
    }
    Some((&text[open..=body_end], line_end(bytes, close + 1)))
}

/// The closing quote; like the original's pattern, an escaped quote at the very end gives way to a
/// literal backslash before the closing quote.
fn closing_quote(bytes: &[u8], open: usize, quote: u8) -> Option<(usize, usize)> {
    let mut index = open + 1;
    let mut last_escape = None;
    while index < bytes.len() {
        if bytes[index] == quote {
            return Some((index, index));
        }
        if bytes[index] == b'\\' && bytes.get(index + 1) == Some(&quote) {
            last_escape = Some(index + 1);
            index += 2;
        } else {
            index += 1;
        }
    }
    last_escape.map(|close| (close, close))
}

fn unquoted_value(text: &str, value_start: usize) -> (&str, usize) {
    let bytes = text.as_bytes();
    let stop = bytes[value_start..]
        .iter()
        .position(|byte| matches!(byte, b'#' | b'\n'))
        .map_or(bytes.len(), |offset| value_start + offset);
    let raw = if stop == value_start {
        ""
    } else {
        &text[value_start..stop]
    };
    (raw, line_end(bytes, stop))
}

/// Trims, strips one matching pair of quotes, and expands escapes in double-quoted values.
fn finish_value(raw: &str) -> String {
    let trimmed = raw.trim_matches(is_dotenv_whitespace);
    let double = trimmed.starts_with('"');
    let stripped = match trimmed.as_bytes() {
        [first, .., last] if first == last && matches!(first, b'"' | b'\'' | b'`') => {
            &trimmed[1..trimmed.len() - 1]
        }
        _ => trimmed,
    };
    if double {
        stripped.replace("\\n", "\n").replace("\\r", "\r")
    } else {
        stripped.to_owned()
    }
}

fn line_end(bytes: &[u8], from: usize) -> usize {
    bytes[from.min(bytes.len())..]
        .iter()
        .position(|byte| *byte == b'\n')
        .map_or(bytes.len(), |offset| from + offset)
}

fn key_end(bytes: &[u8], from: usize) -> usize {
    bytes[from..]
        .iter()
        .position(|byte| !(byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'.' | b'-')))
        .map_or(bytes.len(), |offset| from + offset)
}

fn skip_whitespace(text: &str, from: usize) -> usize {
    skip_matching(text, from, is_dotenv_whitespace)
}

fn skip_inline_whitespace(text: &str, from: usize) -> usize {
    skip_matching(text, from, |character| {
        !matches!(character, '\n' | '\r' | '\u{2028}' | '\u{2029}')
            && is_dotenv_whitespace(character)
    })
}

fn skip_matching(text: &str, from: usize, predicate: impl FnMut(char) -> bool) -> usize {
    let Some(suffix) = text.get(from..) else {
        return from;
    };
    match text
        .len()
        .checked_sub(suffix.trim_start_matches(predicate).len())
    {
        Some(position) => position,
        None => from,
    }
}

/// The whitespace set used by JavaScript's regular expressions and String.trim.
fn is_dotenv_whitespace(character: char) -> bool {
    matches!(
        character,
        '\u{0009}'..='\u{000d}'
            | ' '
            | '\u{00a0}'
            | '\u{1680}'
            | '\u{2000}'..='\u{200a}'
            | '\u{2028}'
            | '\u{2029}'
            | '\u{202f}'
            | '\u{205f}'
            | '\u{3000}'
            | '\u{feff}'
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dotenv_recognizes_ecmascript_whitespace_outside_quotes() {
        let mut values = HashMap::new();
        parse_into(
            &mut values,
            concat!(
                "\u{feff}BOM=one\n",
                "\u{00a0}INDENT=two\n",
                "SEP\u{2003}=three\n",
                "COLON:\u{00a0}four\n",
                "export\u{202f}EXPORTED=five\n",
                "QUOTED=\u{00a0}\"six\"\u{00a0}# comment\n",
                "INSIDE=\"\u{00a0} seven \u{00a0}\"\n",
                "NEL=\u{0085}eight\u{0085}\n",
                "AFTER=nine\n",
            ),
        );
        let expected = HashMap::from([
            ("AFTER".into(), "nine".into()),
            ("BOM".into(), "one".into()),
            ("COLON".into(), "four".into()),
            ("EXPORTED".into(), "five".into()),
            ("INDENT".into(), "two".into()),
            ("INSIDE".into(), "\u{00a0} seven \u{00a0}".into()),
            ("NEL".into(), "\u{0085}eight\u{0085}".into()),
            ("QUOTED".into(), "six".into()),
            ("SEP".into(), "three".into()),
        ]);
        assert_eq!(values, expected);
    }
}
