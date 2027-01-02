use std::collections::HashMap;
use std::env;
use std::io::{self, ErrorKind};
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, OnceLock, RwLock};

const DOTENV_FILES: [&str; 3] = [".env", ".env.local", ".env.development"];

static LOADED: OnceLock<HashMap<String, String>> = OnceLock::new();
static TEMPLATE_SOURCE: OnceLock<TemplateSource> = OnceLock::new();

#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct TemplateSource {
    owner: String,
    catalogue_url: String,
}

pub(crate) fn template_source() -> Option<&'static TemplateSource> {
    TEMPLATE_SOURCE.get()
}

fn parse_template_source(
    owner: Option<String>,
    catalogue_url: Option<String>,
) -> io::Result<Option<TemplateSource>> {
    if let Some(name) = &owner
        && (name.is_empty() || name.len() > 39 || name.starts_with('-') || name.ends_with('-')
            || name.contains("--") || !name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-'))
    {
        return Err(io::Error::new(ErrorKind::InvalidInput,
            "SCARLETT_TEMPLATE_OWNER must be a GitHub owner name"));
    }
    let catalogue_url = catalogue_url.map(|raw| {
        url::Url::parse(&raw).ok().filter(|url| {
            url.scheme() == "https" && url.has_host() && url.username().is_empty()
                && url.password().is_none() && raw.get(..8).is_some_and(|s| s.eq_ignore_ascii_case("https://"))
        }).map(String::from).ok_or_else(|| io::Error::new(ErrorKind::InvalidInput,
            "SCARLETT_TEMPLATE_CATALOGUE_URL must be a public HTTPS URL without credentials"))
    }).transpose()?;
    Ok(owner.zip(catalogue_url).map(|(owner, catalogue_url)| TemplateSource { owner, catalogue_url }))
}
static OVERLAY: LazyLock<RwLock<HashMap<String, String>>> =
    LazyLock::new(|| RwLock::new(HashMap::new()));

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
        .map_err(|_| io::Error::other("the launch environment is already loaded"))?;
    if let Some(source) = parse_template_source(
        operator_var("SCARLETT_TEMPLATE_OWNER"),
        operator_var("SCARLETT_TEMPLATE_CATALOGUE_URL"),
    )? {
        TEMPLATE_SOURCE.set(source).map_err(|_| io::Error::other("template source already loaded"))?;
    }
    Ok(())
}

pub(crate) fn var(name: &str) -> Option<String> {
    env::var_os(name)
        .map(|value| value.to_string_lossy().into_owned())
        .or_else(|| OVERLAY.read().ok()?.get(name).cloned())
        .or_else(|| LOADED.get()?.get(name).cloned())
}

pub(crate) fn operator_var(name: &str) -> Option<String> {
    env::var_os(name)
        .map(|value| value.to_string_lossy().into_owned())
        .or_else(|| LOADED.get()?.get(name).cloned())
}

pub(crate) fn set_overlay(values: HashMap<String, String>) {
    if let Ok(mut overlay) = OVERLAY.write() {
        *overlay = values;
    }
}

fn skip_dotenv() -> bool {
    matches!(
        env::var("SCARLETT_SKIP_DOTENV").as_deref(),
        Ok("true" | "1")
    )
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

fn parse_into(values: &mut HashMap<String, String>, source: &str) {
    let text = source.replace("\r\n", "\n").replace('\r', "\n");
    let mut line = Some(0);
    while let Some(start) = line {
        let next = match match_at(&text, start) {
            Some(entry) => {
                values.insert(entry.key, entry.value);
                entry.end
            }
            None => start + 1,
        };
        line = next_line_start(&text, next);
    }
}

struct Entry {
    key: String,
    value: String,
    end: usize,
}

fn next_line_start(text: &str, from: usize) -> Option<usize> {
    let mut start = from;
    while start < text.len() && !text.is_char_boundary(start) {
        start += 1;
    }
    if start == 0 || text.get(..start)?.ends_with(is_dotenv_line_break) {
        return Some(start);
    }
    let suffix = text.get(start..)?;
    let offset = suffix.find(is_dotenv_line_break)?;
    Some(start + offset + suffix[offset..].chars().next()?.len_utf8())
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

fn export_prefix(text: &str, index: usize) -> Option<usize> {
    let rest = text.get(index..)?.strip_prefix("export")?;
    let after = text.len().checked_sub(rest.len())?;
    let next = skip_whitespace(text, after);
    (next > after).then_some(next)
}

fn quoted_value(text: &str, value_start: usize) -> Option<(&str, usize)> {
    let bytes = text.as_bytes();
    let open = skip_whitespace(text, value_start);
    let quote = *bytes.get(open)?;
    if !matches!(quote, b'"' | b'\'' | b'`') {
        return None;
    }
    let (close, body_end) = closing_quote(bytes, open, quote)?;
    let rest = skip_inline_whitespace(text, close + 1);
    if !text[rest..].starts_with(|ch| ch == '#' || is_dotenv_line_break(ch)) && rest != text.len() {
        return None;
    }
    Some((&text[open..=body_end], line_end(text, close + 1)))
}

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
    (raw, line_end(text, stop))
}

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

fn line_end(text: &str, from: usize) -> usize {
    text[from..]
        .find(is_dotenv_line_break)
        .map_or(text.len(), |offset| from + offset)
}

fn is_dotenv_line_break(character: char) -> bool {
    matches!(character, '\n' | '\u{2028}' | '\u{2029}')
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
    fn startup_rejects_invalid_template_settings_even_when_the_other_is_missing() {
        for name in ["", "-org", "org-", "org--name", "org/repo", "org_name", &"a".repeat(40)] {
            assert!(parse_template_source(Some(name.into()), None).is_err());
        }
        for url in ["http://catalog.test", "file:///tmp/catalog", "https://", "https://user:pass@catalog.test"] {
            assert!(parse_template_source(None, Some(url.into())).is_err());
        }
        let owner = Some("team-42".to_owned());
        assert!(parse_template_source(owner.clone(), None).unwrap().is_none());
        let source = parse_template_source(owner, Some("https://catalog.test/list".into())).unwrap();
        assert_eq!(serde_json::to_value(source).unwrap(), serde_json::json!({
            "owner": "team-42", "catalogueUrl": "https://catalog.test/list"
        }));
    }

    #[test]
    fn dotenv_supplies_named_vector_store_and_limits() {
        use crate::units::vector_pg::VectorPgConfig;

        let mut values = HashMap::new();
        parse_into(
            &mut values,
            concat!(
                "SCARLETT_VECTOR_STORE_NAME=factory-vectors\n",
                "SCARLETT_VECTOR_SCHEMA=owned_vectors\n",
                "SCARLETT_VECTOR_NAMESPACE=local\n",
                "SCARLETT_VECTOR_MAX_ROWS=17\n",
            ),
        );
        let config = VectorPgConfig::from_env(|key| values.get(key).cloned())
            .expect("valid launch settings")
            .expect("dotenv enables the named store");
        assert_eq!(config.store_name, "factory-vectors");
        assert_eq!(config.schema, "owned_vectors");
        assert_eq!(config.namespace, "local");
        assert_eq!(config.max_rows, 17);
    }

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

    #[test]
    fn dotenv_line_separators_match_quoted_and_comment_boundaries() {
        for separator in ['\u{2028}', '\u{2029}'] {
            for quote in ['"', '\'', '`'] {
                let fixture = format!(
                    "COLOR={quote}x#y{separator}z{quote}{separator}COUNT=3 # note{separator}END=4"
                );
                let mut values = HashMap::new();
                parse_into(&mut values, &fixture);
                assert_eq!(
                    values,
                    HashMap::from([
                        ("COLOR".into(), format!("x#y{separator}z")),
                        ("COUNT".into(), "3".into()),
                        ("END".into(), "4".into()),
                    ])
                );
            }
            let mut values = HashMap::new();
            parse_into(&mut values, &format!("COLOR=value{separator}COUNT=3"));
            assert_eq!(
                values,
                HashMap::from([("COLOR".into(), format!("value{separator}COUNT=3"))])
            );
        }
    }
}
