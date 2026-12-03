//! Value contracts from Mastra's Factory package and Factory contract library.

pub fn feed_topic(org_id: &str, project_id: &str) -> String {
    format!("factory.feed.{org_id}.{project_id}")
}

/// The older GitHub branch name corresponding to a branch with a collision suffix.
pub fn legacy_github_work_item_branch(branch: &str) -> Option<&str> {
    let (prefix, suffix) = branch.rsplit_once('-')?;
    let digits = prefix
        .strip_prefix("factory/issue-")
        .or_else(|| prefix.strip_prefix("factory/pr-"))?;
    (valid_suffix(suffix) && positive_decimal(digits)).then_some(prefix)
}

pub fn pull_request_number_from_branch(branch: &str) -> Option<u64> {
    let digits = branch.strip_prefix("factory/pr-")?;
    let number = match digits.split_once('-') {
        Some((number, suffix)) if valid_suffix(suffix) => number,
        Some(_) => return None,
        None => digits,
    };
    positive_safe_integer(number)
}

pub fn merge_request_number_from_branch(branch: &str) -> Option<u64> {
    let (number, suffix) = branch.strip_prefix("factory/gitlab-mr-")?.split_once('-')?;
    if !valid_suffix(suffix) {
        return None;
    }
    positive_safe_integer(number)
}

pub fn is_person_session_branch(branch: &str) -> bool {
    branch.starts_with("user/") || branch.starts_with("slack/")
}

fn positive_decimal(digits: &str) -> bool {
    !digits.is_empty()
        && !digits.starts_with('0')
        && digits.bytes().all(|byte| byte.is_ascii_digit())
}

fn positive_safe_integer(digits: &str) -> Option<u64> {
    if !positive_decimal(digits) {
        return None;
    }
    let integer = digits.parse().ok()?;
    // Larger integers did not round-trip through Mastra's Number API.
    (integer <= 9_007_199_254_740_991).then_some(integer)
}

fn valid_suffix(suffix: &str) -> bool {
    (1..=12).contains(&suffix.len())
        && suffix
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SessionStatus {
    Ready,
    Initializing,
    Working,
}

impl SessionStatus {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Ready => "ready",
            Self::Initializing => "initializing",
            Self::Working => "working",
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SessionActivity {
    pub attention: bool,
    pub initializing: bool,
    pub running: bool,
}

impl SessionActivity {
    pub const fn status(self) -> Option<SessionStatus> {
        if self.attention {
            Some(SessionStatus::Ready)
        } else if self.initializing {
            Some(SessionStatus::Initializing)
        } else if self.running {
            Some(SessionStatus::Working)
        } else {
            None
        }
    }
}
