//! Pure project-member selection from the shipped GitLab integration.

use std::borrow::Cow;

use serde_json::Value;

pub struct GitLabMemberQuery<'a> {
    original: &'a str,
    normalized: Cow<'a, str>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum GitLabMemberResponseError {
    NotAnArray,
    InvalidUsername,
}

impl<'a> GitLabMemberQuery<'a> {
    /// A blank sender does not initiate a membership lookup.
    pub fn new(username: &'a str) -> Option<Self> {
        let trimmed = username.trim_matches(crate::js_whitespace);
        (!trimmed.is_empty()).then(|| Self {
            original: username,
            normalized: if trimmed.is_ascii()
                && !trimmed.bytes().any(|byte| byte.is_ascii_uppercase())
            {
                Cow::Borrowed(trimmed)
            } else {
                Cow::Owned(trimmed.to_lowercase())
            },
        })
    }

    /// The pinned SDK sends the original spelling and whitespace as its `query`.
    pub fn query(&self) -> &'a str {
        self.original
    }

    /// Select the first matching non-blocked member; a missing level on that
    /// row is not grounds to select a later duplicate. Leave interpretation of
    /// the returned level to the caller; a value is not an authorization.
    pub fn access_level<'rows>(
        &self,
        response: &'rows Value,
    ) -> Result<Option<&'rows Value>, GitLabMemberResponseError> {
        let rows = response
            .as_array()
            .ok_or(GitLabMemberResponseError::NotAnArray)?;
        for row in rows {
            let username = row
                .get("username")
                .and_then(Value::as_str)
                .ok_or(GitLabMemberResponseError::InvalidUsername)?;
            let matches = if username.is_ascii() {
                username.eq_ignore_ascii_case(&self.normalized)
            } else {
                username.to_lowercase() == self.normalized
            };
            if matches && row.get("state").and_then(Value::as_str) != Some("blocked") {
                return Ok(row.get("access_level"));
            }
        }
        Ok(None)
    }
}

#[cfg(test)]
mod tests {
    use super::{GitLabMemberQuery, GitLabMemberResponseError};
    use serde_json::json;

    #[test]
    fn preserves_sdk_query_and_matched_member_decision() -> Result<(), std::io::Error> {
        assert!(GitLabMemberQuery::new("  \t ").is_none());
        let query = GitLabMemberQuery::new("  ALiCe ")
            .ok_or_else(|| std::io::Error::other("empty membership query"))?;
        assert_eq!(query.query(), "  ALiCe ");
        let rows = json!([
            {"username":"alice", "state":"blocked", "access_level":50},
            {"username":"alice", "state":"active", "access_level":40}
        ]);
        assert_eq!(query.access_level(&rows), Ok(Some(&json!(40))));
        let rows = json!([
            {"username":"alice", "state":"active"},
            {"username":"alice", "state":"active", "access_level":40}
        ]);
        assert_eq!(query.access_level(&rows), Ok(None));
        let wrong_username = json!([{"username":42, "access_level":50}]);
        assert_eq!(
            query.access_level(&wrong_username),
            Err(GitLabMemberResponseError::InvalidUsername)
        );
        let wrong_shape = json!({"members":[{"username":"alice", "access_level":40}], "page":1});
        assert_eq!(
            query.access_level(&wrong_shape),
            Err(GitLabMemberResponseError::NotAnArray)
        );
        Ok(())
    }

    #[test]
    fn uses_unicode_lowercase_without_collapsing_distinct_member_names()
    -> Result<(), std::io::Error> {
        let query = GitLabMemberQuery::new("i")
            .ok_or_else(|| std::io::Error::other("empty membership query"))?;
        let rows =
            json!([{"username":"İ", "access_level":40}, {"username":"i", "access_level":20}]);
        assert_eq!(query.access_level(&rows), Ok(Some(&json!(20))));
        Ok(())
    }
}
