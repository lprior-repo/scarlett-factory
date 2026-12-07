//! The launch environment: the process environment plus the dotenv files the original's dev command loads at boot.

use std::collections::HashMap;
use std::env;
use std::io::{self, ErrorKind};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

/// Read by the original's dev command, in this order; a later file overrides an earlier one.
const DOTENV_FILES: [&str; 3] = [".env", ".env.local", ".env.development"];

#[derive(Default)]
struct Loaded {
    values: HashMap<String, String>,
    files_found: bool,
}

static LOADED: OnceLock<Loaded> = OnceLock::new();

/// Reads the dotenv files once, at boot. The original keeps its loaded configuration in memory, so
/// later edits do not change what this process serves. An existing file that cannot be read is a
/// startup failure, as the original's dev command also fails.
pub(crate) fn load(repo_root: PathBuf) -> io::Result<()> {
    let root = if repo_root.is_absolute() {
        repo_root
    } else {
        env::current_dir()?.join(repo_root)
    };
    let loaded = if skip_dotenv() {
        Loaded::default()
    } else {
        read_files(&root)?
    };
    LOADED
        .set(loaded)
        .map_err(|_| io::Error::other("the launch environment is already loaded"))
}

/// The process environment wins over the dotenv files, as the original's inherited keys do.
pub(crate) fn var(name: &str) -> Option<String> {
    env::var_os(name)
        .map(|value| value.to_string_lossy().into_owned())
        .or_else(|| LOADED.get()?.values.get(name).cloned())
}

/// Whether any dotenv file was present when the launch environment was loaded.
pub(crate) fn dotenv_files_found() -> bool {
    LOADED.get().is_some_and(|loaded| loaded.files_found)
}

fn skip_dotenv() -> bool {
    matches!(env::var("MASTRA_SKIP_DOTENV").as_deref(), Ok("true" | "1"))
}

fn read_files(root: &Path) -> io::Result<Loaded> {
    let mut loaded = Loaded::default();
    for name in DOTENV_FILES {
        match std::fs::read_to_string(root.join(name)) {
            Ok(content) => {
                loaded.files_found = true;
                parse_into(&mut loaded.values, &content);
            }
            Err(error) if error.kind() == ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
    }
    Ok(loaded)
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
    let mut index = skip_whitespace(bytes, start);
    if let Some(after) = export_prefix(bytes, index)
        && key_end(bytes, after) > after
    {
        index = after;
    }
    let key_start = index;
    let key_stop = key_end(bytes, key_start);
    if key_stop == key_start {
        return None;
    }
    let mut value_start = skip_whitespace(bytes, key_stop);
    if bytes.get(value_start) == Some(&b'=') {
        value_start += 1;
    } else if bytes.get(key_stop) == Some(&b':')
        && bytes
            .get(key_stop + 1)
            .is_some_and(|byte| is_whitespace(*byte))
    {
        value_start = key_stop + 2;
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
fn export_prefix(bytes: &[u8], index: usize) -> Option<usize> {
    let rest = bytes.get(index..)?;
    if !rest.starts_with(b"export") {
        return None;
    }
    let after = index + "export".len();
    bytes
        .get(after)
        .is_some_and(|byte| is_whitespace(*byte))
        .then(|| skip_whitespace(bytes, after))
}

/// A quoted value and the end of its line, when only a comment or whitespace follows the closing quote.
fn quoted_value(text: &str, value_start: usize) -> Option<(&str, usize)> {
    let bytes = text.as_bytes();
    let open = skip_whitespace(bytes, value_start);
    let quote = *bytes.get(open)?;
    if !matches!(quote, b'"' | b'\'' | b'`') {
        return None;
    }
    let (close, body_end) = closing_quote(bytes, open, quote)?;
    let rest = skip_spaces(bytes, close + 1);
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
    let trimmed = raw.trim();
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

fn skip_whitespace(bytes: &[u8], from: usize) -> usize {
    bytes[from..]
        .iter()
        .position(|byte| !is_whitespace(*byte))
        .map_or(bytes.len(), |offset| from + offset)
}

fn skip_spaces(bytes: &[u8], from: usize) -> usize {
    bytes[from..]
        .iter()
        .position(|byte| !matches!(byte, b' ' | b'\t'))
        .map_or(bytes.len(), |offset| from + offset)
}

fn is_whitespace(byte: u8) -> bool {
    matches!(byte, b' ' | b'\t' | b'\n' | 0x0b | 0x0c)
}
