//! Branch-name helpers the work-item processor reads: `itemSuffix`, `pullRequestBranch`,
//! `isSafeBranchName` and `legacyGithubWorkItemBranch`, as the factory-contract dist defines them.

/// `itemSuffix(id)`: the last twelve `[a-z0-9]` characters of the lowercased id.
pub fn item_suffix(id: &str) -> String {
    let kept: Vec<char> = id
        .to_lowercase()
        .chars()
        .filter(|c| c.is_ascii_lowercase() || c.is_ascii_digit())
        .collect();
    let start = kept.len().saturating_sub(12);
    kept[start..].iter().collect()
}

/// `pullRequestBranch({id, provider, number})`: the branch a card's change request is reviewed on.
pub fn pull_request_branch(id: &str, gitlab: bool, number: i64) -> String {
    let suffix = item_suffix(id);
    match (gitlab, suffix.is_empty()) {
        (true, false) => format!("factory/gitlab-mr-{number}-{suffix}"),
        (true, true) => format!("factory/item-{id}-mr-{number}"),
        (false, false) => format!("factory/pr-{number}-{suffix}"),
        (false, true) => format!("factory/pr-{number}"),
    }
}

/// `isSafeBranchName`: a branch name an agent may be shown or pass to git.
pub fn is_safe_branch_name(value: &str) -> bool {
    matches!(value.chars().next(), Some(c) if c.is_ascii_alphanumeric())
        && value
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '/' | '@' | '+' | '-'))
        && !value.contains("..")
        && !value.contains("//")
        && !value.contains("@{")
        && !value.ends_with('.')
        && !value.ends_with('/')
        && !value.ends_with(".lock")
}

/// `legacyGithubWorkItemBranch`: the pre-suffix GitHub branch of `factory/(issue|pr)-N-<suffix>`,
/// where `N` has no leading zero and the suffix is one to twelve `[a-z0-9]` characters.
pub fn legacy_github_work_item_branch(branch: &str) -> Option<String> {
    let rest = branch.strip_prefix("factory/")?;
    let kind_len = if rest.starts_with("issue-") {
        "issue-".len()
    } else if rest.starts_with("pr-") {
        "pr-".len()
    } else {
        return None;
    };
    let after_kind = &rest[kind_len..];
    let digits_len = after_kind.bytes().take_while(u8::is_ascii_digit).count();
    if !matches!(after_kind.as_bytes().first(), Some(b'1'..=b'9')) {
        return None;
    }
    let tail = after_kind[digits_len..].strip_prefix('-')?;
    let suffix_ok = (1..=12).contains(&tail.len())
        && tail
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit());
    if !suffix_ok {
        return None;
    }
    Some(branch[.."factory/".len() + kind_len + digits_len].to_owned())
}
