//! Pure GitLab discussion and note ID codecs.
//!
//! Pinned behavior: `@mastra/factory/dist/integrations/gitlab/version-control.js`,
//! `packDiscussionId`/`packDiscussionNoteId`/`parseReviewReplyId`/`parseDiscussionId`/
//! `parseDiscussionNoteId` (482–517) and `requirePositiveId`/`parsePositiveInteger`
//! (618–626).

const BAD_REQUEST: u16 = 400;
const MAX_SAFE_INTEGER: u64 = 9_007_199_254_740_991;

/// A typed invalid-ID failure, retaining the source API status and exact message.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GitLabDiscussionIdError {
    kind: ErrorKind,
}

impl GitLabDiscussionIdError {
    /// The source API reports every malformed ID as HTTP 400.
    #[must_use]
    pub const fn status(self) -> u16 {
        BAD_REQUEST
    }

    /// The exact message emitted by the pinned JavaScript implementation.
    #[must_use]
    pub const fn message(self) -> &'static str {
        match self.kind {
            ErrorKind::DiscussionIdInvalid => "GitLab discussion id is invalid.",
            ErrorKind::ReviewReplyIdInvalid => "GitLab review reply id is invalid.",
            ErrorKind::DiscussionNoteIdInvalid => "GitLab discussion note id is invalid.",
            ErrorKind::PositiveIdRequired(Resource::MergeRequest) => {
                "GitLab merge request id must be a positive integer."
            }
            ErrorKind::PositiveIdRequired(Resource::DiscussionNote) => {
                "GitLab discussion note id must be a positive integer."
            }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ErrorKind {
    DiscussionIdInvalid,
    ReviewReplyIdInvalid,
    DiscussionNoteIdInvalid,
    PositiveIdRequired(Resource),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Resource {
    MergeRequest,
    DiscussionNote,
}

/// Parsed merge-request and discussion identity.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiscussionId {
    pub merge_request_iid: u64,
    pub discussion_id: String,
}

/// Parsed merge-request, discussion, and note identity.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiscussionNoteId {
    pub merge_request_iid: u64,
    pub discussion_id: String,
    pub note_id: u64,
}

/// Packs a merge-request IID and non-empty colon-free discussion ID.
///
/// The original packer validates only the discussion ID; the IID is interpolated
/// verbatim and is deliberately not parsed or normalized here.
pub fn pack_discussion_id(
    merge_request_iid: &str,
    discussion_id: &str,
) -> Result<String, GitLabDiscussionIdError> {
    if discussion_id.is_empty() || discussion_id.contains(':') {
        return Err(error(ErrorKind::DiscussionIdInvalid));
    }
    Ok(format!("{merge_request_iid}:{discussion_id}"))
}

/// Packs a discussion note ID; like the source, only the discussion ID is checked.
pub fn pack_discussion_note_id(
    merge_request_iid: &str,
    discussion_id: &str,
    note_id: &str,
) -> Result<String, GitLabDiscussionIdError> {
    Ok(format!(
        "{}:{note_id}",
        pack_discussion_id(merge_request_iid, discussion_id)?
    ))
}

/// Parses either a discussion ID or a discussion-note reply ID.
///
/// Three-field replies validate the note IID but return only merge-request and
/// discussion identity, matching `parseReviewReplyId`'s branch contract.
pub fn parse_review_reply_id(value: &str) -> Result<DiscussionId, GitLabDiscussionIdError> {
    let mut parts = value.split(':');
    let first = parts.next();
    let second = parts.next();
    let third = parts.next();
    if parts.next().is_some() {
        return Err(error(ErrorKind::ReviewReplyIdInvalid));
    }
    match (first, second, third) {
        (Some(merge_request_iid), Some(discussion_id), None) => {
            parse_discussion_fields(merge_request_iid, discussion_id)
        }
        (Some(merge_request_iid), Some(discussion_id), Some(note_id))
            if !discussion_id.is_empty() =>
        {
            require_positive_id(note_id, Resource::DiscussionNote)?;
            Ok(DiscussionId {
                merge_request_iid: require_positive_id(merge_request_iid, Resource::MergeRequest)?,
                discussion_id: discussion_id.to_owned(),
            })
        }
        _ => Err(error(ErrorKind::ReviewReplyIdInvalid)),
    }
}

/// Parses `mergeRequestIid:discussionId`.
pub fn parse_discussion_id(value: &str) -> Result<DiscussionId, GitLabDiscussionIdError> {
    let mut parts = value.split(':');
    let first = parts.next();
    let second = parts.next();
    if parts.next().is_some() {
        return Err(error(ErrorKind::DiscussionIdInvalid));
    }
    match (first, second) {
        (Some(merge_request_iid), Some(discussion_id)) if !discussion_id.is_empty() => {
            parse_discussion_fields(merge_request_iid, discussion_id)
        }
        _ => Err(error(ErrorKind::DiscussionIdInvalid)),
    }
}

/// Parses `mergeRequestIid:discussionId:noteId`.
pub fn parse_discussion_note_id(value: &str) -> Result<DiscussionNoteId, GitLabDiscussionIdError> {
    let mut parts = value.split(':');
    let first = parts.next();
    let second = parts.next();
    let third = parts.next();
    if parts.next().is_some() {
        return Err(error(ErrorKind::DiscussionNoteIdInvalid));
    }
    match (first, second, third) {
        (Some(merge_request_iid), Some(discussion_id), Some(note_id))
            if !discussion_id.is_empty() =>
        {
            Ok(DiscussionNoteId {
                merge_request_iid: require_positive_id(merge_request_iid, Resource::MergeRequest)?,
                discussion_id: discussion_id.to_owned(),
                note_id: require_positive_id(note_id, Resource::DiscussionNote)?,
            })
        }
        _ => Err(error(ErrorKind::DiscussionNoteIdInvalid)),
    }
}

fn parse_discussion_fields(
    merge_request_iid: &str,
    discussion_id: &str,
) -> Result<DiscussionId, GitLabDiscussionIdError> {
    Ok(DiscussionId {
        merge_request_iid: require_positive_id(merge_request_iid, Resource::MergeRequest)?,
        discussion_id: discussion_id.to_owned(),
    })
}

fn require_positive_id(value: &str, resource: Resource) -> Result<u64, GitLabDiscussionIdError> {
    let all_decimal_digits = !value.is_empty() && value.bytes().all(|byte| byte.is_ascii_digit());
    let parsed = value.parse::<u64>().ok();
    match (all_decimal_digits, parsed) {
        (true, Some(number)) if number > 0 && number <= MAX_SAFE_INTEGER => Ok(number),
        _ => Err(error(ErrorKind::PositiveIdRequired(resource))),
    }
}

const fn error(kind: ErrorKind) -> GitLabDiscussionIdError {
    GitLabDiscussionIdError { kind }
}

#[cfg(test)]
mod tests {
    use super::{
        DiscussionId, DiscussionNoteId, GitLabDiscussionIdError, pack_discussion_id,
        pack_discussion_note_id, parse_discussion_id, parse_discussion_note_id,
        parse_review_reply_id,
    };

    fn assert_error<T>(result: Result<T, GitLabDiscussionIdError>, message: &str) {
        let error = result.err();
        assert_eq!(error.map(GitLabDiscussionIdError::status), Some(400));
        assert_eq!(error.map(GitLabDiscussionIdError::message), Some(message));
    }

    #[test]
    fn packs_discussion_and_note_ids_without_overvalidating_note_or_request() {
        assert_eq!(
            pack_discussion_id("0", "discussion-id").as_deref(),
            Ok("0:discussion-id")
        );
        assert_eq!(
            pack_discussion_note_id("01", "discussion-id", "not-validated").as_deref(),
            Ok("01:discussion-id:not-validated")
        );
        assert_error(
            pack_discussion_id("2", ""),
            "GitLab discussion id is invalid.",
        );
        assert_error(
            pack_discussion_note_id("2", "has:separator", "3"),
            "GitLab discussion id is invalid.",
        );
    }

    #[test]
    fn parses_discussion_and_reply_branches() {
        assert_eq!(
            parse_discussion_id("0007:discussion-id"),
            Ok(DiscussionId {
                merge_request_iid: 7,
                discussion_id: "discussion-id".to_owned(),
            })
        );
        assert_eq!(
            parse_review_reply_id("7:discussion-id"),
            parse_discussion_id("7:discussion-id")
        );
        assert_eq!(
            parse_review_reply_id("7:discussion-id:9"),
            Ok(DiscussionId {
                merge_request_iid: 7,
                discussion_id: "discussion-id".to_owned(),
            })
        );
        assert_eq!(
            parse_discussion_note_id("7:discussion-id:9"),
            Ok(DiscussionNoteId {
                merge_request_iid: 7,
                discussion_id: "discussion-id".to_owned(),
                note_id: 9,
            })
        );
    }

    #[test]
    fn rejects_separator_and_conflicting_branch_shapes_with_exact_errors() {
        for value in ["", "7:", "7:a:b", "7:a:b:c"] {
            assert_error(
                parse_discussion_id(value),
                "GitLab discussion id is invalid.",
            );
        }
        for value in ["", "7:", "7::1", "7:a:b:c", "7:a:b:c:d"] {
            assert_error(
                parse_discussion_note_id(value),
                "GitLab discussion note id is invalid.",
            );
        }
        assert_error(
            parse_discussion_note_id("7:a:"),
            "GitLab discussion note id must be a positive integer.",
        );
        assert_error(
            parse_review_reply_id("7:a:b:c"),
            "GitLab review reply id is invalid.",
        );
        assert_error(
            parse_review_reply_id("7::9"),
            "GitLab review reply id is invalid.",
        );
    }

    #[test]
    fn requires_positive_safe_decimal_ids_but_preserves_javascript_leading_zero_behavior() {
        for value in [
            "",
            "0",
            "-1",
            "+1",
            " 1",
            "1 ",
            "1.0",
            "1e2",
            "１２",
            "9007199254740992",
            "18446744073709551616",
        ] {
            let input = format!("{value}:discussion");
            assert_error(
                parse_discussion_id(&input),
                "GitLab merge request id must be a positive integer.",
            );
        }
        assert_eq!(
            parse_discussion_id("9007199254740991:discussion")
                .map(|parsed| parsed.merge_request_iid),
            Ok(9_007_199_254_740_991)
        );
        assert_eq!(
            parse_discussion_note_id("1:discussion:9007199254740991").map(|parsed| parsed.note_id),
            Ok(9_007_199_254_740_991)
        );
        assert_eq!(
            parse_discussion_id("0001:discussion").map(|parsed| parsed.merge_request_iid),
            Ok(1)
        );
        assert_error(
            parse_discussion_note_id("1:discussion:0"),
            "GitLab discussion note id must be a positive integer.",
        );
    }

    #[test]
    fn review_reply_note_id_validation_precedes_merge_request_id_validation() {
        assert_error(
            parse_review_reply_id("0:discussion:0"),
            "GitLab discussion note id must be a positive integer.",
        );
        assert_error(
            parse_review_reply_id("0:discussion:1"),
            "GitLab merge request id must be a positive integer.",
        );
    }
}
