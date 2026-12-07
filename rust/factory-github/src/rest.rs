//! REST request shape for collaborator permission lookups (`integration.js` `getCollaboratorPermissionLevel`).

/// Owner and repository name split from `owner/repo`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RepoParts<'a> {
    pub owner: &'a str,
    pub repo: &'a str,
}

/// Splits `owner/repo` at the first slash; a missing owner or repo yields `None` (`splitRepoFullName`).
pub fn split_repo_full_name(full_name: &str) -> Option<RepoParts<'_>> {
    let slash = full_name.find('/')?;
    if slash == 0 || slash == full_name.len() - 1 {
        return None;
    }
    Some(RepoParts {
        owner: &full_name[..slash],
        repo: &full_name[slash + 1..],
    })
}

/// Percent-encodes one path segment, keeping only RFC 3986 unreserved characters.
pub fn encode_path_segment(segment: &str) -> String {
    let mut encoded = String::with_capacity(segment.len());
    for byte in segment.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~') {
            encoded.push(char::from(byte));
        } else {
            encoded.push_str(&format!("%{byte:02X}"));
        }
    }
    encoded
}

/// `GET` path for a user's permission level on a repository.
pub fn collaborator_permission_path(parts: &RepoParts<'_>, username: &str) -> String {
    format!(
        "/repos/{}/{}/collaborators/{}/permission",
        encode_path_segment(parts.owner),
        encode_path_segment(parts.repo),
        encode_path_segment(username),
    )
}
