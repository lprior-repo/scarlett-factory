//! Pure GitLab review/comment projections.
//!
//! Pinned behavior: `@mastra/factory/dist/integrations/gitlab/version-control.js`,
//! `toCommentReview` through `mergeRequestUrl` (425–465), `discussionPosition`
//! (518–520), `toPullRequestComment` and `displayName` (579–590), and
//! `packDiscussionId`/`packDiscussionNoteId` (482–487).

use serde_json::{Map, Value};

/// Projection failure with the source GitLab API status and exact message.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GitLabReviewProjectionError {
    status: u16,
    message: &'static str,
}

impl GitLabReviewProjectionError {
    /// HTTP-like status returned by the source integration.
    pub const fn status(self) -> u16 {
        self.status
    }

    /// Exact source error message.
    pub const fn message(self) -> &'static str {
        self.message
    }
}

/// Selects the first note position, preserving the source's truthy-position check.
pub fn discussion_position(notes: &[Value]) -> Option<&Value> {
    notes.iter().find_map(|note| {
        let position = note.get("position")?;
        js_truthy(position).then_some(position)
    })
}

/// Projects a GitLab note as a consumer-facing comment review.
pub fn to_comment_review(
    host: &str,
    source_id: &str,
    merge_request_iid: &str,
    note: &Value,
) -> Result<Value, GitLabReviewProjectionError> {
    let mut result = Map::new();
    result.insert(
        "id".into(),
        Value::String(format!(
            "{merge_request_iid}:comment:{}",
            js_string(note.get("id"))
        )),
    );
    result.insert(
        "url".into(),
        Value::String(comment_url(host, source_id, merge_request_iid, note)?),
    );
    result.insert("author".into(), display_name(note.get("author")));
    copy_present(&mut result, "body", note.get("body"));
    result.insert("state".into(), Value::String("commented".into()));
    result.insert("commitId".into(), Value::Null);
    copy_present(&mut result, "submittedAt", note.get("created_at"));
    Ok(Value::Object(result))
}

/// Projects a GitLab approval actor as a consumer-facing approved review.
pub fn to_approval_review(
    host: &str,
    source_id: &str,
    merge_request_iid: &str,
    user: &Value,
) -> Result<Value, GitLabReviewProjectionError> {
    let identity = user
        .get("id")
        .filter(|id| !id.is_null())
        .or_else(|| user.get("username"));
    let mut result = Map::new();
    result.insert(
        "id".into(),
        Value::String(format!(
            "{merge_request_iid}:approval:{}",
            js_string(identity)
        )),
    );
    result.insert(
        "url".into(),
        Value::String(merge_request_url(host, source_id, merge_request_iid)?),
    );
    result.insert("author".into(), display_name(Some(user)));
    result.insert("body".into(), Value::Null);
    result.insert("state".into(), Value::String("approved".into()));
    result.insert("commitId".into(), Value::Null);
    result.insert("submittedAt".into(), Value::Null);
    Ok(Value::Object(result))
}

/// Projects a positioned discussion note as a review comment.
pub fn to_review_comment(
    host: &str,
    source_id: &str,
    merge_request_iid: &str,
    discussion_id: &str,
    note: &Value,
    reply_to_id: Option<&Value>,
    fallback_position: Option<&Value>,
) -> Result<Value, GitLabReviewProjectionError> {
    let position = note
        .get("position")
        .filter(|value| !value.is_null())
        .or(fallback_position)
        .filter(|value| js_truthy(value))
        .ok_or(GitLabReviewProjectionError {
            status: 502,
            message: "GitLab review comment is missing its diff position.",
        })?;
    let right = position.get("new_line").is_some_and(|line| !line.is_null());
    let mut result = match to_pull_request_comment(host, source_id, merge_request_iid, note)? {
        Value::Object(fields) => fields,
        _ => Map::new(),
    };
    result.insert(
        "id".into(),
        Value::String(pack_discussion_note_id(
            merge_request_iid,
            discussion_id,
            note.get("id"),
        )?),
    );
    copy_present(
        &mut result,
        "path",
        position.get(if right { "new_path" } else { "old_path" }),
    );
    result.insert(
        "line".into(),
        clone_field(position, if right { "new_line" } else { "old_line" }),
    );
    result.insert(
        "side".into(),
        Value::String(if right { "right" } else { "left" }.into()),
    );
    copy_present(&mut result, "commitId", position.get("head_sha"));
    copy_present(&mut result, "replyToId", reply_to_id);
    Ok(Value::Object(result))
}

/// Builds the canonical web URL for a GitLab merge request.
pub fn merge_request_url(
    host: &str,
    source_id: &str,
    merge_request_iid: &str,
) -> Result<String, GitLabReviewProjectionError> {
    Ok(format!(
        "{}/{}/-/merge_requests/{merge_request_iid}",
        host,
        source_path(source_id)?
    ))
}

fn to_pull_request_comment(
    host: &str,
    source_id: &str,
    iid: &str,
    note: &Value,
) -> Result<Value, GitLabReviewProjectionError> {
    let id = js_string(note.get("id"));
    let mut result = Map::new();
    result.insert("id".into(), Value::String(format!("{iid}:{id}")));
    result.insert(
        "url".into(),
        Value::String(format!(
            "{}#note_{id}",
            merge_request_url(host, source_id, iid)?
        )),
    );
    result.insert("author".into(), display_name(note.get("author")));
    let created = note.get("created_at");
    copy_present(&mut result, "body", note.get("body"));
    copy_present(&mut result, "createdAt", created);
    copy_present(
        &mut result,
        "updatedAt",
        note.get("updated_at")
            .filter(|value| !value.is_null())
            .or(created),
    );
    Ok(Value::Object(result))
}

fn comment_url(
    host: &str,
    source_id: &str,
    iid: &str,
    note: &Value,
) -> Result<String, GitLabReviewProjectionError> {
    let id = js_string(note.get("id"));
    Ok(format!(
        "{}#note_{id}",
        merge_request_url(host, source_id, iid)?
    ))
}

fn pack_discussion_note_id(
    iid: &str,
    discussion_id: &str,
    note_id: Option<&Value>,
) -> Result<String, GitLabReviewProjectionError> {
    if discussion_id.is_empty() || discussion_id.contains(':') {
        return Err(GitLabReviewProjectionError {
            status: 400,
            message: "GitLab discussion id is invalid.",
        });
    }
    Ok(format!("{iid}:{discussion_id}:{}", js_string(note_id)))
}

fn source_path(source_id: &str) -> Result<&str, GitLabReviewProjectionError> {
    let path = source_id
        .split_once(':')
        .filter(|(prefix, _)| {
            !prefix.is_empty() && prefix.bytes().all(|byte| byte.is_ascii_digit())
        })
        .map_or(source_id, |(_, path)| path);
    let slug = path.trim_matches('/');
    if slug.is_empty()
        || slug.split('/').any(|part| {
            part.is_empty()
                || part == "."
                || part == ".."
                || !part
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'.' | b'-'))
        })
    {
        return Err(GitLabReviewProjectionError {
            status: 400,
            message: "GitLab repository slug is invalid.",
        });
    }
    Ok(slug)
}

fn display_name(user: Option<&Value>) -> Value {
    let username = user
        .and_then(|value| value.get("username"))
        .filter(|value| js_truthy(value));
    if let Some(name) = username {
        return name.clone();
    }
    user.and_then(|value| value.get("name"))
        .and_then(Value::as_str)
        .map(|name| {
            name.trim_matches(|ch: char| (ch.is_whitespace() && ch != '\u{85}') || ch == '\u{feff}')
        })
        .filter(|name| !name.is_empty())
        .map(|name| Value::String(name.to_owned()))
        .unwrap_or(Value::Null)
}

fn clone_field(object: &Value, key: &str) -> Value {
    object.get(key).cloned().unwrap_or(Value::Null)
}

fn copy_present(target: &mut Map<String, Value>, key: &str, value: Option<&Value>) {
    if let Some(value) = value {
        target.insert(key.into(), value.clone());
    }
}

fn js_truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(value) => *value,
        Value::Number(value) => value.as_f64().is_some_and(|number| number != 0.0),
        Value::String(value) => !value.is_empty(),
        Value::Array(_) | Value::Object(_) => true,
    }
}

fn js_string(value: Option<&Value>) -> String {
    match value {
        None => "undefined".into(),
        Some(Value::Null) => "null".into(),
        Some(Value::String(value)) => value.clone(),
        Some(Value::Bool(value)) => value.to_string(),
        Some(Value::Number(value)) => value.to_string(),
        Some(Value::Array(values)) => values
            .iter()
            .map(|value| {
                if value.is_null() {
                    String::new()
                } else {
                    js_string(Some(value))
                }
            })
            .collect::<Vec<_>>()
            .join(","),
        Some(Value::Object(_)) => "[object Object]".into(),
    }
}

#[cfg(test)]
mod tests {
    use super::{
        discussion_position, merge_request_url, to_approval_review, to_comment_review,
        to_review_comment,
    };
    use serde_json::json;

    #[test]
    fn comment_review_preserves_comment_fields_and_nested_project_path() {
        let note = json!({"id": 19, "body": "Looks good", "created_at": "2025-01-02", "author": {"username": "ada"}});
        let review = to_comment_review("https://gitlab.example/", "42:group/project", "8", &note);
        assert_eq!(
            review,
            Ok(
                json!({"id":"8:comment:19", "url":"https://gitlab.example//group/project/-/merge_requests/8#note_19", "author":"ada", "body":"Looks good", "state":"commented", "commitId":null, "submittedAt":"2025-01-02"})
            )
        );
    }

    #[test]
    fn approval_uses_id_unless_null_and_display_name_falls_back_to_trimmed_name() {
        let user = json!({"id": null, "username": "", "name": "  Ada Lovelace "});
        let review = to_approval_review("https://gitlab.example", "group/project", "8", &user);
        assert_eq!(
            review,
            Ok(
                json!({"id":"8:approval:", "url":"https://gitlab.example/group/project/-/merge_requests/8", "author":"Ada Lovelace", "body":null, "state":"approved", "commitId":null, "submittedAt":null})
            )
        );
    }

    #[test]
    fn review_comment_uses_note_position_and_left_side_when_new_line_missing() {
        let note = json!({"id": 19, "body": "Consider this", "created_at": "now", "author": {"name": " Reviewer "}, "position": {"old_path":"src/lib.rs", "old_line":7, "head_sha":"abc"}});
        let comment = to_review_comment(
            "https://gitlab.example",
            "g/p",
            "8",
            "discussion-2",
            &note,
            Some(&json!("8:thread")),
            None,
        );
        assert_eq!(
            comment,
            Ok(
                json!({"id":"8:discussion-2:19", "url":"https://gitlab.example/g/p/-/merge_requests/8#note_19", "author":"Reviewer", "body":"Consider this", "createdAt":"now", "updatedAt":"now", "path":"src/lib.rs", "line":7, "side":"left", "commitId":"abc", "replyToId":"8:thread"})
            )
        );
    }

    #[test]
    fn review_comment_uses_fallback_position_and_new_path_when_new_line_is_zero() {
        let note = json!({"id": 20, "position": null});
        let fallback = json!({"old_path":"old", "old_line":3, "new_path":"new", "new_line":0, "head_sha":"def"});
        let comment = to_review_comment(
            "https://gitlab.example",
            "g/p",
            "8",
            "thread",
            &note,
            None,
            Some(&fallback),
        );
        assert_eq!(
            comment.map(|value| (
                value["side"].clone(),
                value["path"].clone(),
                value["line"].clone(),
                value.get("replyToId").is_none() && value.get("body").is_none()
            )),
            Ok((json!("right"), json!("new"), json!(0), true))
        );
    }

    #[test]
    fn missing_position_is_a_gateway_error_and_empty_discussions_have_no_position() {
        let error = to_review_comment(
            "https://gitlab.example",
            "g/p",
            "8",
            "thread",
            &json!({"id": 1}),
            None,
            None,
        )
        .err();
        assert_eq!(
            error.map(|error| (error.status(), error.message())),
            Some((502, "GitLab review comment is missing its diff position."))
        );
        assert_eq!(
            discussion_position(&[
                json!({"position": null}),
                json!({"position": false}),
                json!({"position": {"new_line": 1}})
            ]),
            Some(&json!({"new_line":1}))
        );
    }

    #[test]
    fn merge_request_url_rejects_dot_segments_and_allows_colon_in_non_numeric_project_name() {
        assert_eq!(
            merge_request_url("https://gitlab.example", "12:group/sub.project", "3"),
            Ok("https://gitlab.example/group/sub.project/-/merge_requests/3".into())
        );
        assert!(merge_request_url("https://gitlab.example", "group/../project", "3").is_err());
    }
}
