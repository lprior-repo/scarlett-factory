//! Creation rules from `storage/domains/source-control/base.js` `sessions.create`
//! and `session/factory-session.js` `ensureFactorySourceSession`, applied to rows
//! and links the caller already loaded. Queries and inserts stay with the caller.

/// Errors the creation rules raise. The caller maps them to its own error types.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CreateError {
    /// The requested factory differs from the repository link's connection.
    FactoryMismatch,
    /// An existing row for this (repository, user, branch) belongs to another factory.
    OwnershipMismatch { session_id: String },
    /// A unique-violation retry found no row for this key, but the factory/user/branch is
    /// held by another session.
    BranchHeld { branch: String, session_id: String },
}

/// The factory a session is created under. An explicit `requested` must equal the connection's.
pub fn resolve_factory_project<'a>(
    requested: Option<&'a str>,
    connection_factory: &'a str,
) -> Result<&'a str, CreateError> {
    match requested {
        Some(r) if r != connection_factory => Err(CreateError::FactoryMismatch),
        _ => Ok(connection_factory),
    }
}

/// Reuse rule for an existing row matched by (repository, user, branch): returned only
/// when its factory is the connection's factory.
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

/// What a unique-violation on insert resolves to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConflictOutcome {
    /// The re-read row for (repository, user, branch) is reused.
    Reuse,
    /// Neither a row for this key nor a held factory/user/branch exists: the original error propagates.
    Propagate,
}

/// Resolve a unique-violation: a re-read row for (repository, user, branch) is reused when its
/// factory matches (else ownership is refused); otherwise a (factory, user, branch) holder
/// is reported as held; otherwise the original error propagates.
/// `reread` is `(session_id, factory)` of the row found by (repository, user, branch).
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

/// `legacyGithubWorkItemBranch`: the `factory/(issue|pr)-<n>` base of a
/// `factory/(issue|pr)-<n>-<suffix>` branch, where `<n>` has no leading zero and
/// `<suffix>` is 1..=12 chars of `[a-z0-9]`.
pub fn legacy_github_work_item_branch(branch: &str) -> Option<&str> {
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

/// Branches to look up, in order, for an existing session when filing `branch`:
/// the branch itself, then its legacy base when it is a legacy work-item branch.
pub fn branches_to_lookup(branch: &str) -> Vec<&str> {
    let mut out = Vec::with_capacity(2);
    if let Some(legacy) = legacy_github_work_item_branch(branch) {
        out.push(branch);
        out.push(legacy);
    }
    out
}

/// Branch a session is filed on: the existing session's branch when one matched,
/// else the requested branch.
pub fn session_branch<'a>(requested: &'a str, existing_branch: Option<&'a str>) -> &'a str {
    existing_branch.unwrap_or(requested)
}

/// Attributed user: `attributeToUserId` when named, else whoever connected the repository.
pub fn attributed_user<'a>(attribute_to: Option<&'a str>, connected_by: &'a str) -> &'a str {
    attribute_to.unwrap_or(connected_by)
}

/// `resolvePrimaryEnvironmentRepository`'s link pick: the first candidate, or the one
/// whose id equals `requested` when one is named.
pub fn pick_primary_link<'a, T>(
    candidates: &'a [T],
    requested: Option<&str>,
    link_id: impl Fn(&T) -> &str,
) -> Option<&'a T> {
    candidates
        .iter()
        .find(|c| requested.is_none_or(|r| link_id(c) == r))
}
