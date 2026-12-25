#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CreateError {
    FactoryMismatch,
    OwnershipMismatch { session_id: String },
    BranchHeld { branch: String, session_id: String },
}

pub fn resolve_factory_project<'a>(
    requested: Option<&'a str>,
    connection_factory: &'a str,
) -> Result<&'a str, CreateError> {
    match requested {
        Some(r) if r != connection_factory => Err(CreateError::FactoryMismatch),
        _ => Ok(connection_factory),
    }
}

pub fn check_reuse(
    existing_session_id: &str,
    existing_factory: Option<&str>,
    factory: &str,
) -> Result<(), CreateError> {
    if existing_factory == Some(factory) {
        Ok(())
    } else {
        Err(CreateError::OwnershipMismatch {
            session_id: existing_session_id.to_owned(),
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConflictOutcome {
    Reuse,
    Propagate,
}

pub fn after_unique_violation(
    branch: &str,
    factory: &str,
    reread: Option<(&str, Option<&str>)>,
    held_session_id: Option<&str>,
) -> Result<ConflictOutcome, CreateError> {
    if let Some((id, row_factory)) = reread {
        check_reuse(id, row_factory, factory)?;
        return Ok(ConflictOutcome::Reuse);
    }
    match held_session_id {
        Some(id) => Err(CreateError::BranchHeld {
            branch: branch.to_owned(),
            session_id: id.to_owned(),
        }),
        None => Ok(ConflictOutcome::Propagate),
    }
}

pub fn older_github_work_item_branch(branch: &str) -> Option<&str> {
    let rest = branch.strip_prefix("factory/")?;
    let after = rest
        .strip_prefix("issue-")
        .or_else(|| rest.strip_prefix("pr-"))?;
    let digits_end = after
        .find(|c: char| !c.is_ascii_digit())
        .unwrap_or(after.len());
    let digits = &after[..digits_end];
    if digits.is_empty() || digits.starts_with('0') {
        return None;
    }
    let suffix = after[digits_end..].strip_prefix('-')?;
    let valid_suffix = (1..=12).contains(&suffix.len())
        && suffix
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit());
    if !valid_suffix {
        return None;
    }
    let base_len = branch.len() - suffix.len() - 1;
    Some(&branch[..base_len])
}

pub fn branches_to_lookup(branch: &str) -> Vec<&str> {
    let mut out = Vec::with_capacity(2);
    if let Some(older_data) = older_github_work_item_branch(branch) {
        out.push(branch);
        out.push(older_data);
    }
    out
}

pub fn session_branch<'a>(requested: &'a str, existing_branch: Option<&'a str>) -> &'a str {
    existing_branch.unwrap_or(requested)
}

pub fn attributed_user<'a>(attribute_to: Option<&'a str>, connected_by: &'a str) -> &'a str {
    attribute_to.unwrap_or(connected_by)
}

pub fn pick_primary_link<'a, T>(
    candidates: &'a [T],
    requested: Option<&str>,
    link_id: impl Fn(&T) -> &str,
) -> Option<&'a T> {
    candidates
        .iter()
        .find(|c| requested.is_none_or(|r| link_id(c) == r))
}
