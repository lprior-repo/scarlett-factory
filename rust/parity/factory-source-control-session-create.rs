#![allow(dead_code)] // Wired by the POST route once the concrete ConversationController lands (RunStartPrepareH).

//! Pure pieces of `POST /web/source-control/projects/{id}/sessions`.
//!
//! Original: `@mastra/factory/dist/routes/source-control-sessions.js:286-357` (handler),
//! `:19` (`UUID_PATTERN`), `sandbox/git-ref.js:7-11` (`isValidGitRef`),
//! `session/session-title.js:8-10` (`normalizeSessionTitle`), and
//! `packages/_internals/factory-contract/dist/index.js:1153-1154` (the user session branch prefix).

use serde_json::{Map, Value};

/// `USER_BRANCH_PREFIX` + `session-`.
pub(super) const USER_SESSION_BRANCH_PREFIX: &str = "user/session-";

const MAX_SESSION_TITLE_LENGTH: usize = 80;

/// `isValidGitRef` (sandbox/git-ref.js:7-11). The character class is ASCII, so bytes and UTF-16
/// units agree on the length bound.
pub(super) fn is_valid_git_ref(value: &str) -> bool {
    if value.is_empty()
        || value.len() > 255
        || !value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'.' | b'/' | b'-'))
    {
        return false;
    }
    if value.starts_with(['-', '/'])
        || value.ends_with(['/', '.'])
        || value.contains("..")
        || value.contains("//")
    {
        return false;
    }
    value.split('/').all(|component| {
        !component.starts_with('.') && !component.to_ascii_lowercase().ends_with(".lock")
    })
}

/// `UUID_PATTERN` (source-control-sessions.js:19): lowercase hex, version nibble 1-8, variant 8-b.
pub(super) fn is_session_uuid(value: &str) -> bool {
    let bytes = value.as_bytes();
    bytes.len() == 36
        && bytes.iter().enumerate().all(|(index, &byte)| match index {
            8 | 13 | 18 | 23 => byte == b'-',
            14 => matches!(byte, b'1'..=b'8'),
            19 => matches!(byte, b'8' | b'9' | b'a' | b'b'),
            _ => matches!(byte, b'0'..=b'9' | b'a'..=b'f'),
        })
}

/// The whitespace set of the JavaScript `\s` class: `char::is_whitespace` minus U+0085, plus U+FEFF.
fn is_js_space(character: char) -> bool {
    (character.is_whitespace() && character != '\u{85}') || character == '\u{feff}'
}

/// `normalizeSessionTitle` (session-title.js:8-10): collapse runs of whitespace, trim, keep the
/// first 80 code points, trim the end again, and map an empty result to `None`.
pub(super) fn normalize_session_title(title: &str) -> Option<String> {
    let collapsed = title
        .split(is_js_space)
        .filter(|word| !word.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    let clipped: String = collapsed.chars().take(MAX_SESSION_TITLE_LENGTH).collect();
    let trimmed = clipped.trim_end_matches(is_js_space);
    (!trimmed.is_empty()).then(|| trimmed.to_owned())
}

/// `isJsonObject` (source-control-sessions.js:219-221); any other parsed value is "Invalid JSON body".
pub(super) fn json_object(value: Value) -> Result<Map<String, Value>, &'static str> {
    match value {
        Value::Object(object) => Ok(object),
        _ => Err("Invalid JSON body"),
    }
}

/// The validated fields of a session create. `session_id` is the requested id, or the id the
/// caller generated (`randomUUID`) when the body named none.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct SessionDraft {
    pub requested_session_id: Option<String>,
    pub session_id: String,
    pub base_branch: String,
    pub title: Option<String>,
    pub visibility: &'static str,
    pub branch: String,
}

/// Validates the create body in the handler's order. A key that is present must have the right
/// type, so an explicit `null` is refused exactly like a wrong type. The returned `&str` is the
/// `error` text the original sends with a 400.
pub(super) fn parse_create_body(
    body: &Map<String, Value>,
    default_branch: &str,
    generate_session_id: impl FnOnce() -> String,
) -> Result<SessionDraft, &'static str> {
    let base_branch = match body.get("baseBranch") {
        None => default_branch.to_owned(),
        Some(Value::String(branch)) => branch.clone(),
        Some(_) => return Err("Invalid baseBranch"),
    };
    if !is_valid_git_ref(&base_branch) {
        return Err("Invalid baseBranch");
    }

    let requested_session_id = match body.get("sessionId") {
        None => None,
        Some(Value::String(id)) if is_session_uuid(id) => Some(id.clone()),
        Some(_) => return Err("Invalid sessionId"),
    };
    let session_id = requested_session_id
        .clone()
        .unwrap_or_else(generate_session_id);

    let title = match body.get("title") {
        None => None,
        Some(Value::String(title)) => normalize_session_title(title),
        Some(_) => return Err("Invalid title"),
    };

    let visibility = match body.get("visibility") {
        None => "org",
        Some(Value::String(value)) if value == "private" => "private",
        Some(Value::String(value)) if value == "org" => "org",
        Some(_) => return Err("visibility must be 'private' or 'org'"),
    };

    let branch = match body.get("branch") {
        None => format!("{USER_SESSION_BRANCH_PREFIX}{session_id}"),
        Some(Value::String(branch)) if is_valid_git_ref(branch) => branch.clone(),
        Some(_) => return Err("Invalid branch"),
    };

    Ok(SessionDraft {
        requested_session_id,
        session_id,
        base_branch,
        title,
        visibility,
        branch,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn parse(body: Value) -> Result<SessionDraft, &'static str> {
        let object = json_object(body).expect("object body");
        parse_create_body(&object, "main", || "generated-id".to_owned())
    }

    #[test]
    fn git_ref_rules_match_the_original() {
        assert!(is_valid_git_ref("main"));
        assert!(is_valid_git_ref("user/session-x.y_z-1"));
        assert!(!is_valid_git_ref(""));
        assert!(!is_valid_git_ref("-main"));
        assert!(!is_valid_git_ref("/main"));
        assert!(!is_valid_git_ref("main/"));
        assert!(!is_valid_git_ref("main."));
        assert!(!is_valid_git_ref("a..b"));
        assert!(!is_valid_git_ref("a//b"));
        assert!(!is_valid_git_ref("a/.hidden"));
        assert!(!is_valid_git_ref("a/b.LOCK"));
        assert!(!is_valid_git_ref("a b"));
        assert!(!is_valid_git_ref("é"));
        assert!(!is_valid_git_ref(&"a".repeat(256)));
        assert!(is_valid_git_ref(&"a".repeat(255)));
    }

    #[test]
    fn session_uuid_is_lowercase_with_version_and_variant_nibbles() {
        assert!(is_session_uuid("e1000000-0000-4000-8000-000000000001"));
        assert!(is_session_uuid("e1000000-0000-4000-b000-000000000001"));
        assert!(!is_session_uuid("E1000000-0000-4000-8000-000000000001"));
        assert!(!is_session_uuid("e1000000-0000-0000-8000-000000000001"));
        assert!(!is_session_uuid("e1000000-0000-4000-c000-000000000001"));
        assert!(!is_session_uuid("e10000000000400080000000000000001"));
    }

    #[test]
    fn title_collapses_whitespace_and_clips_to_80_code_points() {
        assert_eq!(
            normalize_session_title("  a \t b\n"),
            Some("a b".to_owned())
        );
        assert_eq!(normalize_session_title(" \u{feff} \u{3000} "), None);
        let long = "é".repeat(90);
        assert_eq!(
            normalize_session_title(&long).map(|t| t.chars().count()),
            Some(80)
        );
        let clipped_then_space = format!("{} tail", "x".repeat(79));
        assert_eq!(
            normalize_session_title(&clipped_then_space),
            Some("x".repeat(79))
        );
    }

    #[test]
    fn empty_body_takes_defaults_and_a_generated_id() {
        let draft = parse(json!({})).expect("valid");
        assert_eq!(draft.requested_session_id, None);
        assert_eq!(draft.session_id, "generated-id");
        assert_eq!(draft.base_branch, "main");
        assert_eq!(draft.branch, "user/session-generated-id");
        assert_eq!(draft.visibility, "org");
        assert_eq!(draft.title, None);
    }

    #[test]
    fn explicit_null_is_refused_like_a_wrong_type() {
        assert_eq!(
            parse(json!({"baseBranch": null})),
            Err("Invalid baseBranch")
        );
        assert_eq!(parse(json!({"title": null})), Err("Invalid title"));
        assert_eq!(parse(json!({"branch": null})), Err("Invalid branch"));
        assert_eq!(
            parse(json!({"visibility": null})),
            Err("visibility must be 'private' or 'org'")
        );
        assert_eq!(parse(json!({"sessionId": null})), Err("Invalid sessionId"));
    }

    #[test]
    fn fields_are_checked_in_the_original_order() {
        let bad_all = json!({"baseBranch": "", "sessionId": "x", "title": 1, "visibility": "x", "branch": "-"});
        assert_eq!(parse(bad_all), Err("Invalid baseBranch"));
        let bad_session = json!({"sessionId": "x", "title": 1});
        assert_eq!(parse(bad_session), Err("Invalid sessionId"));
    }

    #[test]
    fn non_object_bodies_are_invalid_json() {
        assert_eq!(json_object(json!([])).unwrap_err(), "Invalid JSON body");
        assert_eq!(json_object(json!(null)).unwrap_err(), "Invalid JSON body");
        assert_eq!(json_object(json!("x")).unwrap_err(), "Invalid JSON body");
    }
}
