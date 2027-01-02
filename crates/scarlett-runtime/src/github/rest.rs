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
    percent_encoding::utf8_percent_encode(segment, crate::uri::PATH_SEGMENT).to_string()
}

pub fn collaborator_permission_path(parts: &RepoParts<'_>, username: &str) -> String {
    format!(
        "/repos/{}/{}/collaborators/{}/permission",
        encode_path_segment(parts.owner),
        encode_path_segment(parts.repo),
        encode_path_segment(username),
    )
}
