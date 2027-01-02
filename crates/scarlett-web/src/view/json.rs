use dioxus::prelude::*;
use serde_json::Value;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct SyntaxError {
    pub(crate) line: usize,
    pub(crate) column: usize,
    pub(crate) offset: usize,
    pub(crate) message: String,
}

impl SyntaxError {
    pub(crate) fn describe(&self) -> String {
        format!(
            "Line {}, column {}: {}",
            self.line, self.column, self.message
        )
    }
}

pub(crate) fn parse(text: &str) -> Result<Value, SyntaxError> {
    serde_json::from_str::<Value>(text).map_err(|error| to_syntax_error(text, &error))
}

fn to_syntax_error(text: &str, error: &serde_json::Error) -> SyntaxError {
    let offset = if error.is_eof() {
        text.len()
    } else {
        offset_of(text, error.line(), error.column())
    };
    let (line, column) = position_of(text, offset);
    SyntaxError {
        line,
        column,
        offset,
        message: strip_position(&error.to_string()),
    }
}

fn offset_of(text: &str, line: usize, column: usize) -> usize {
    let line_start: usize = text
        .split_inclusive('\n')
        .take(line.saturating_sub(1))
        .map(str::len)
        .sum();
    let wanted = line_start
        .saturating_add(column.saturating_sub(1))
        .min(text.len());
    text.char_indices()
        .map(|(index, _)| index)
        .chain(std::iter::once(text.len()))
        .take_while(|index| *index <= wanted)
        .last()
        .map_or(0, |index| index)
}

pub(crate) fn position_of(text: &str, offset: usize) -> (usize, usize) {
    let before = text.get(..offset).map_or(text, |head| head);
    let line = before.matches('\n').count() + 1;
    let line_start = before.rfind('\n').map_or(0, |index| index + 1);
    let column = before
        .get(line_start..)
        .map_or(0, |tail| tail.chars().count())
        + 1;
    (line, column)
}

fn strip_position(message: &str) -> String {
    let end = message
        .rfind(" at line ")
        .map_or(message.len(), |index| index);
    String::from(message.get(..end).map_or(message, |head| head))
}

#[component]
pub(crate) fn JsonEditor(
    id: String,
    value: Signal<String>,
    #[props(default = 5)] rows: u32,
    #[props(default)] disabled: bool,
) -> Element {
    let error_id = format!("{id}-error");
    let problem = use_memo(move || {
        let text = value.read();
        if text.trim().is_empty() {
            None
        } else {
            parse(&text).err()
        }
    });
    let invalid = problem.read().is_some();
    rsx! {
        textarea {
            id: "{id}",
            rows: "{rows}",
            value: "{value}",
            disabled,
            spellcheck: "false",
            "aria-invalid": "{invalid}",
            "aria-describedby": invalid.then_some(error_id.as_str()),
            oninput: move |event| value.set(event.value()),
        }
        if let Some(error) = &*problem.read() {
            p { id: "{error_id}", class: "view-json-error", role: "status", "Invalid JSON. {error.describe()}" }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn valid_documents_parse() {
        assert_eq!(
            parse(r#"{"a": [1, 2]}"#).ok(),
            Some(serde_json::json!({"a": [1, 2]}))
        );
    }

    #[test]
    fn reports_line_and_column_of_a_mid_document_error() {
        let error = parse("{\n  \"a\": 1,\n  \"b\" 2\n}").unwrap_err();
        assert_eq!((error.line, error.column), (3, 7));
        assert_eq!(error.offset, "{\n  \"a\": 1,\n  \"b\" ".len());
        assert!(!error.message.contains(" at line "));
    }

    #[test]
    fn trailing_comma_points_at_the_closing_brace() {
        let error = parse(r#"{"a":1,}"#).unwrap_err();
        assert_eq!((error.line, error.column, error.offset), (1, 8, 7));
    }

    #[test]
    fn truncated_input_points_past_the_last_character() {
        let error = parse("{\"a\":").unwrap_err();
        assert_eq!((error.line, error.column, error.offset), (1, 6, 5));
        let empty = parse("").unwrap_err();
        assert_eq!((empty.line, empty.column, empty.offset), (1, 1, 0));
    }

    #[test]
    fn columns_count_characters_not_bytes() {
        let error = parse("{\"é\": x}").unwrap_err();
        assert_eq!(error.line, 1);
        assert_eq!(error.column, 7);
        assert!(error.offset <= "{\"é\": x}".len());
    }

    #[test]
    fn deeply_nested_input_is_an_error_not_a_crash() {
        let text = "[".repeat(10_000);
        assert!(parse(&text).is_err());
    }
}
