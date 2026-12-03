//! Zod request checks followed by the runtime's shared SKILL.md metadata validation.

use serde_json::Value;

use super::factory_skill_overrides_read::{UnsupportedFrontmatter, validate_skill_markdown};
use super::factory_skill_yaml::decode;

const NAME_MAX: usize = 64;
const CONTENT_MAX: usize = 200_000;

#[derive(Debug)]
pub(super) enum ValidationError {
    Invalid(String),
    Unsupported(UnsupportedFrontmatter),
}

pub(super) fn valid_name(value: &str) -> bool {
    value.len() <= NAME_MAX && matches_name(value)
}

fn matches_name(value: &str) -> bool {
    value.split('-').all(|part| {
        !part.is_empty()
            && part
                .bytes()
                .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit())
    })
}

pub(super) fn create(body: &Value) -> Result<(&str, &str), ValidationError> {
    let Some(object) = body.as_object() else {
        return Err(invalid_type("object", Some(body)));
    };
    let mut errors = Vec::new();
    let name = string_field(body.get("name"), &mut errors, |name, errors| {
        if name.chars().nth(NAME_MAX).is_some() {
            errors.push(too_long(NAME_MAX));
        }
        if !matches_name(name) {
            errors
                .push("Invalid string: must match pattern /^[a-z0-9]+(?:-[a-z0-9]+)*$/".to_owned());
        }
    });
    let content = string_field(body.get("content"), &mut errors, check_length);
    let mut extra = object
        .keys()
        .filter(|key| !matches!(key.as_str(), "name" | "content"));
    if let Some(first) = extra.next() {
        let mut extra = extra.peekable();
        let noun = if extra.peek().is_none() {
            "key"
        } else {
            "keys"
        };
        let mut error = format!("Unrecognized {noun}: \"{first}\"");
        for key in extra {
            error.push_str(", \"");
            error.push_str(key);
            error.push('"');
        }
        errors.push(error);
    }
    match (name, content) {
        (Some(name), Some(content)) => {
            validate_document(name, content, errors)?;
            Ok((name, content))
        }
        _ => Err(ValidationError::Invalid(errors.join("\n"))),
    }
}

pub(super) fn save<'a>(body: &'a Value, path_name: &str) -> Result<&'a str, ValidationError> {
    // The HTTP route spreads body fields into a new object, even if the input
    // is not an object. The path supplies the authoritative name and project id.
    let field = body.get("content");
    let Some(content) = field.and_then(Value::as_str) else {
        return Err(invalid_type("string", field));
    };
    let mut errors = Vec::new();
    check_length(content, &mut errors);
    validate_document(path_name, content, errors)?;
    Ok(content)
}

fn invalid_type(expected: &str, value: Option<&Value>) -> ValidationError {
    ValidationError::Invalid(type_message(expected, value))
}

fn type_message(expected: &str, value: Option<&Value>) -> String {
    let received = match value {
        None => "undefined",
        Some(Value::Null) => "null",
        Some(Value::Bool(_)) => "boolean",
        Some(Value::Number(_)) => "number",
        Some(Value::String(_)) => "string",
        Some(Value::Array(_)) => "array",
        Some(Value::Object(_)) => "object",
    };
    format!("Invalid input: expected {expected}, received {received}")
}

fn string_field<'a>(
    value: Option<&'a Value>,
    errors: &mut Vec<String>,
    check: impl FnOnce(&str, &mut Vec<String>),
) -> Option<&'a str> {
    let Some(value_string) = value.and_then(Value::as_str) else {
        errors.push(type_message("string", value));
        return None;
    };
    check(value_string, errors);
    Some(value_string)
}

fn check_length(content: &str, errors: &mut Vec<String>) {
    if content.is_empty() {
        errors.push("Too small: expected string to have >=1 characters".to_owned());
    } else if content.chars().nth(CONTENT_MAX).is_some() {
        errors.push(too_long(CONTENT_MAX));
    }
}

fn too_long(maximum: usize) -> String {
    format!("Too big: expected string to have <={maximum} characters")
}

fn validate_document(
    name: &str,
    raw: &str,
    mut errors: Vec<String>,
) -> Result<(), ValidationError> {
    if let Some(message) =
        validate_skill_markdown(name, raw, &decode).map_err(ValidationError::Unsupported)?
    {
        errors.push(message);
    }
    if errors.is_empty() {
        Ok(())
    } else {
        Err(ValidationError::Invalid(errors.join("\n")))
    }
}

#[cfg(test)]
mod tests {
    use super::{CONTENT_MAX, ValidationError, create, save, valid_name};
    use serde_json::json;

    #[test]
    fn create_reports_request_and_metadata_errors_in_original_order() {
        let result = create(&json!({"name":"Bad_Name","content":"","extra":1}))
            .expect_err("invalid strict create");
        assert!(
            matches!(result, ValidationError::Invalid(message) if message ==
            "Invalid string: must match pattern /^[a-z0-9]+(?:-[a-z0-9]+)*$/\nToo small: expected string to have >=1 characters\nUnrecognized key: \"extra\"\nname: Expected string, received undefined\ndescription: Expected string, received undefined")
        );
    }

    #[test]
    fn save_uses_route_name_and_ignores_extra_body_fields() {
        let raw = "---\r\nname: factory-plan\r\ndescription: a tool\r\n---\r\n   ";
        let body = json!({"content":raw,"name":"ignored","note":true});
        assert_eq!(save(&body, "factory-plan").expect("valid save"), raw);
        let result = save(&body, "factory-build").expect_err("mismatched directory");
        assert!(
            matches!(result, ValidationError::Invalid(message) if message ==
            "Skill name \"factory-plan\" must match directory name \"factory-build\"")
        );
    }

    #[test]
    fn save_counts_astral_body_by_code_point() {
        let header = "---\nname: skilled\ndescription: valid\n---\n";
        let exact = format!("{header}{}", "😀".repeat(CONTENT_MAX - header.len()));
        let valid = json!({"content":exact});
        assert!(save(&valid, "skilled").is_ok());
        let too_long = json!({"content":format!("{exact}😀")});
        assert!(
            matches!(save(&too_long, "skilled"), Err(ValidationError::Invalid(message)) if message ==
            "Too big: expected string to have <=200000 characters")
        );
    }

    #[test]
    fn path_names_enforce_maximum_and_ascii_segments() {
        assert!(valid_name(&"a".repeat(64)));
        assert!(!valid_name(&"a".repeat(65)));
        assert!(!valid_name("runner--edit"));
    }
}
