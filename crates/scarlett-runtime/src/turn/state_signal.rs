use std::collections::BTreeMap;

use crate::turn::FactoryError;

pub trait StateSignals<T> {
    fn before_call(&self, transcript: &mut T) -> Result<(), FactoryError>;
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct NoSignals;

impl<T> StateSignals<T> for NoSignals {
    fn before_call(&self, _transcript: &mut T) -> Result<(), FactoryError> {
        Ok(())
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StateSignal {
    pub tag_name: String,
    pub attributes: BTreeMap<String, String>,
    pub contents: String,
}

pub fn signal_to_xml(signal: &StateSignal) -> Result<String, FactoryError> {
    assert_xml_name(&signal.tag_name, "tag name")?;
    let mut attributes = String::new();
    for (key, value) in &signal.attributes {
        assert_xml_name(key, "attribute name")?;
        attributes.push(' ');
        attributes.push_str(key);
        attributes.push_str("=\"");
        attributes.push_str(&escape_xml(value).replace('"', "&quot;"));
        attributes.push('"');
    }
    if signal.contents.is_empty() {
        return Ok(format!("<{}{} />", signal.tag_name, attributes));
    }
    let contents = escape_xml(&signal.contents);
    Ok(format!(
        "<{}{}>{}</{}>",
        signal.tag_name, attributes, contents, signal.tag_name
    ))
}

use crate::processors::signal::escape_text as escape_xml;

fn assert_xml_name(name: &str, label: &str) -> Result<(), FactoryError> {
    let mut chars = name.chars();
    let first_ok = chars
        .next()
        .is_some_and(|c| c.is_ascii_alphabetic() || c == '_');
    let rest_ok = chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '-'));
    if first_ok && rest_ok {
        Ok(())
    } else {
        Err(FactoryError::new(format!(
            "Invalid signal XML {label}: {name}"
        )))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn body_escapes_markup_and_its_own_closing_tag() {
        let signal = StateSignal {
            tag_name: "current-task-list".to_owned(),
            attributes: BTreeMap::from([("count".to_owned(), "1".to_owned())]),
            contents: "a & <b </other> </CURRENT-TASK-LIST> c".to_owned(),
        };
        assert_eq!(
            signal_to_xml(&signal).unwrap(),
            "<current-task-list count=\"1\">a &amp; &lt;b &lt;/other&gt; &lt;/CURRENT-TASK-LIST&gt; c</current-task-list>"
        );
    }
}
