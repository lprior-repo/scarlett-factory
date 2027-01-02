#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RepoParts<'a> {
    pub owner: &'a str,
    pub repo: &'a str,
}

pub fn split_repo_full_name(full_name: &str) -> Option<RepoParts<'_>> {
    let slash = full_name.find('/')?;
    if slash == 0 || slash == full_name.len() - 1 {
        return None;
    }
    Some(RepoParts {
        owner: full_name.get(..slash)?,
        repo: full_name.get(slash + 1..)?,
    })
}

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

pub fn collaborator_permission_path(parts: &RepoParts<'_>, username: &str) -> String {
    format!(
        "/repos/{}/{}/collaborators/{}/permission",
        encode_path_segment(parts.owner),
        encode_path_segment(parts.repo),
        encode_path_segment(username),
    )
}
