use std::collections::BTreeMap;
use std::sync::LazyLock;

use regex::Regex;

static TAG_NAME: LazyLock<Regex> = LazyLock::new(|| {
    #[expect(
        clippy::expect_used,
        reason = "constant pattern, exercised by the vector replay"
    )]
    Regex::new(r"^[A-Za-z_][A-Za-z0-9_.-]*$").expect("constant pattern compiles")
});

const JS_WHITESPACE: &str = r"\t\n\x0B\x0C\r \x{a0}\x{1680}\x{2000}-\x{200a}\x{2028}\x{2029}\x{202f}\x{205f}\x{3000}\x{feff}";

fn escape_xml(value: &str) -> String {
    value
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

fn escape_attr(value: &str) -> String {
    escape_xml(value).replace('"', "&quot;")
}

pub fn check_name(name: &str) -> Result<(), String> {
    if TAG_NAME.is_match(name) {
        Ok(())
    } else {
        Err(format!("invalid XML name: {name:?}"))
    }
}

pub fn render(
    tag: &str,
    attributes: &BTreeMap<String, Option<String>>,
    contents: &str,
) -> Result<String, String> {
    check_name(tag)?;
    let mut open = format!("<{tag}");
    for (key, value) in attributes {
        let Some(value) = value else { continue };
        check_name(key)?;
        open.push_str(&format!(" {key}=\"{}\"", escape_attr(value)));
    }
    if contents.is_empty() {
        return Ok(format!("{open} />"));
    }
    let closing = Regex::new(&format!("(?i)</{}[{JS_WHITESPACE}]*>", regex::escape(tag)))
        .map_err(|err| err.to_string())?;
    let escaped = closing.replace_all(contents, |caps: &regex::Captures| escape_xml(&caps[0]));
    Ok(format!("{open}>{escaped}</{tag}>"))
}
