//! Pure pieces of `POST /web/source-control/projects/{id}/sessions`.
//!
//! Original: `@mastra/factory/dist/routes/source-control-sessions.js:286-357` (handler),
//! `:19` (`UUID_PATTERN`), `sandbox/git-ref.js:7-11` (`isValidGitRef`),
//! `session/session-title.js:8-10` (`normalizeSessionTitle`), and
//! `packages/_internals/factory-contract/dist/index.js:1153-1154` (the user session branch prefix).

use super::factory_source_control_sessions::{SESSION_COLUMNS, Session};
use chrono::{DateTime, Utc};
use serde_json::{Map, Value};
use sqlx::PgPool;

/// `USER_BRANCH_PREFIX` + `session-`.
pub(super) const USER_SESSION_BRANCH_PREFIX: &str = "user/session-";

const MAX_SESSION_TITLE_LENGTH: usize = 80;

/// `isValidGitRef` (sandbox/git-ref.js:7-11). The character class is ASCII, so bytes and UTF-16
/// units agree on the length bound.
pub(super) fn is_valid_git_ref(value: &str) -> bool {
    if value.is_empty()
        || value.len() > 255
        || !value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'.' | b'/' | b'-'))
    {
        return false;
    }
    if value.starts_with(['-', '/'])
        || value.ends_with(['/', '.'])
        || value.contains("..")
        || value.contains("//")
    {
        return false;
    }
    value.split('/').all(|component| {
        !component.starts_with('.') && !component.to_ascii_lowercase().ends_with(".lock")
    })
}

/// `UUID_PATTERN` (source-control-sessions.js:19): lowercase hex, version nibble 1-8, variant 8-b.
pub(super) fn is_session_uuid(value: &str) -> bool {
    let bytes = value.as_bytes();
    bytes.len() == 36
        && bytes.iter().enumerate().all(|(index, &byte)| match index {
            8 | 13 | 18 | 23 => byte == b'-',
            14 => matches!(byte, b'1'..=b'8'),
            19 => matches!(byte, b'8' | b'9' | b'a' | b'b'),
            _ => matches!(byte, b'0'..=b'9' | b'a'..=b'f'),
        })
}

/// The whitespace set of the JavaScript `\s` class: `char::is_whitespace` minus U+0085, plus U+FEFF.
fn is_js_space(character: char) -> bool {
    (character.is_whitespace() && character != '\u{85}') || character == '\u{feff}'
}

/// `normalizeSessionTitle` (session-title.js:8-10): collapse runs of whitespace, trim, keep the
/// first 80 code points, trim the end again, and map an empty result to `None`.
pub(super) fn normalize_session_title(title: &str) -> Option<String> {
    let collapsed = title
        .split(is_js_space)
        .filter(|word| !word.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    let clipped: String = collapsed.chars().take(MAX_SESSION_TITLE_LENGTH).collect();
    let trimmed = clipped.trim_end_matches(is_js_space);
    (!trimmed.is_empty()).then(|| trimmed.to_owned())
}

/// The validated fields of a session create. `session_id` is the requested id, or the id the
/// caller generated (`randomUUID`) when the body named none.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct SessionDraft {
    pub requested_session_id: Option<String>,
    pub session_id: String,
    pub base_branch: String,
    pub title: Option<String>,
    pub visibility: &'static str,
    pub branch: String,
}

/// Validates the create body in the handler's order. A key that is present must have the right
/// type, so an explicit `null` is refused exactly like a wrong type. The returned `&str` is the
/// `error` text the original sends with a 400.
pub(super) fn parse_create_body(
    body: &Map<String, Value>,
    default_branch: &str,
    generate_session_id: impl FnOnce() -> String,
) -> Result<SessionDraft, &'static str> {
    let base_branch = match body.get("baseBranch") {
        None => default_branch.to_owned(),
        Some(Value::String(branch)) => branch.clone(),
        Some(_) => return Err("Invalid baseBranch"),
    };
    if !is_valid_git_ref(&base_branch) {
        return Err("Invalid baseBranch");
    }

    let requested_session_id = match body.get("sessionId") {
        None => None,
        Some(Value::String(id)) if is_session_uuid(id) => Some(id.clone()),
        Some(_) => return Err("Invalid sessionId"),
    };
    let session_id = requested_session_id
        .clone()
        .unwrap_or_else(generate_session_id);

    let title = match body.get("title") {
        None => None,
        Some(Value::String(title)) => normalize_session_title(title),
        Some(_) => return Err("Invalid title"),
    };

    let visibility = match body.get("visibility") {
        None => "org",
        Some(Value::String(value)) if value == "private" => "private",
        Some(Value::String(value)) if value == "org" => "org",
        Some(_) => return Err("visibility must be 'private' or 'org'"),
    };

    let branch = match body.get("branch") {
        None => format!("{USER_SESSION_BRANCH_PREFIX}{session_id}"),
        Some(Value::String(branch)) if is_valid_git_ref(branch) => branch.clone(),
        Some(_) => return Err("Invalid branch"),
    };

    Ok(SessionDraft {
        requested_session_id,
        session_id,
        base_branch,
        title,
        visibility,
        branch,
    })
}

/// `sessions.getBySessionId` (base.js:1155-1158): matched on the session id alone; the row must still
/// link to a project repository (`getProjectRepositoryById`, read here as `factory_project_repositories`).
pub(super) async fn by_session_id(
    pool: &PgPool,
    session_id: &str,
) -> sqlx::Result<Option<Session>> {
    sqlx::query_as::<_, Session>(&format!(
        "SELECT {SESSION_COLUMNS} FROM source_control_sessions s WHERE s.session_id = $1 \
         AND EXISTS (SELECT 1 FROM factory_project_repositories pr WHERE pr.id::text = s.project_repository_id)"
    ))
    .bind(session_id)
    .fetch_optional(pool)
    .await
}

/// `findExisting` (base.js:1205-1208): the caller's session on this repository branch.
async fn by_branch(pool: &PgPool, new: &NewSession<'_>) -> sqlx::Result<Option<Session>> {
    sqlx::query_as::<_, Session>(&format!(
        "SELECT {SESSION_COLUMNS} FROM source_control_sessions s \
         WHERE s.project_repository_id = $1 AND s.user_id = $2 AND s.branch = $3"
    ))
    .bind(new.project_repository_id)
    .bind(new.user_id)
    .bind(new.branch)
    .fetch_optional(pool)
    .await
}

/// The held-branch probe in `create`'s unique-violation catch (base.js:1258): the session id of
/// the first session of this user on the branch inside the factory, `findOne` order not defined.
async fn branch_held(pool: &PgPool, new: &NewSession<'_>) -> sqlx::Result<Option<String>> {
    sqlx::query_scalar::<_, String>(
        "SELECT session_id FROM source_control_sessions \
         WHERE factory_project_id = $1 AND user_id = $2 AND branch = $3 LIMIT 1",
    )
    .bind(new.factory_project_id)
    .bind(new.user_id)
    .bind(new.branch)
    .fetch_optional(pool)
    .await
}

/// Failures of `sessions.create` that the route does not answer with a row.
#[derive(Debug, thiserror::Error)]
pub(super) enum CreateError {
    /// The unhandled unique violation, rethrown as-is; a requested session id may still answer from its row.
    #[error(transparent)]
    UniqueViolation(sqlx::Error),
    /// `SessionBranchHeldError` (base.js:1264): another session holds the branch in this factory.
    #[error(
        "Branch {branch} is already held by session {session_id} on another repository of this factory. Session branches are unique per user across a factory: name the branch per card, or delete that session."
    )]
    BranchHeld { branch: String, session_id: String },
    /// `SessionOwnershipMismatchError` (base.js:1219): the branch row predates factory ownership.
    #[error("Session {0} already holds this branch but does not belong to this factory.")]
    OwnershipMismatch(String),
    #[error(transparent)]
    Database(sqlx::Error),
}

impl From<sqlx::Error> for CreateError {
    fn from(error: sqlx::Error) -> Self {
        Self::Database(error)
    }
}

fn is_unique_violation(error: &sqlx::Error) -> bool {
    error
        .as_database_error()
        .and_then(|database| database.code())
        .is_some_and(|code| code == "23505")
}

/// Input to `sessions.create` once the route resolved the repository, factory and tenant.
pub(super) struct NewSession<'a> {
    pub(super) session_id: &'a str,
    pub(super) project_repository_id: &'a str,
    pub(super) factory_project_id: &'a str,
    pub(super) org_id: &'a str,
    pub(super) user_id: &'a str,
    pub(super) branch: &'a str,
    pub(super) base_branch: &'a str,
    pub(super) title: Option<&'a str>,
    pub(super) visibility: &'a str,
}

/// `sessions.create` (base.js:1197-1265): reuse the caller's branch session, else insert it.
pub(super) async fn create(
    pool: &PgPool,
    new: &NewSession<'_>,
    now: DateTime<Utc>,
) -> Result<Session, CreateError> {
    if let Some(existing) = by_branch(pool, new).await? {
        return reuse(existing, new.factory_project_id);
    }
    match insert(pool, new, now).await {
        Ok(row) => Ok(row),
        Err(error) if is_unique_violation(&error) => {
            if let Some(existing) = by_branch(pool, new).await? {
                return reuse(existing, new.factory_project_id);
            }
            match branch_held(pool, new).await? {
                Some(session_id) => Err(CreateError::BranchHeld {
                    branch: new.branch.to_owned(),
                    session_id,
                }),
                None => Err(CreateError::UniqueViolation(error)),
            }
        }
        Err(error) => Err(CreateError::Database(error)),
    }
}

fn reuse(existing: Session, factory_project_id: &str) -> Result<Session, CreateError> {
    if existing.factory_project_id.as_deref() != Some(factory_project_id) {
        return Err(CreateError::OwnershipMismatch(existing.session_id));
    }
    Ok(existing)
}

async fn insert(pool: &PgPool, new: &NewSession<'_>, now: DateTime<Utc>) -> sqlx::Result<Session> {
    sqlx::query_as::<_, Session>(&format!(
        "WITH inserted AS (INSERT INTO source_control_sessions (id, session_id, project_repository_id, \
         factory_project_id, org_id, user_id, branch, title, visibility, base_branch, \
         resources_migrated_at, visibility_checked_at, created_at, updated_at) \
         VALUES (gen_random_uuid(), $1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $10, $10, $10) RETURNING *) \
         SELECT {SESSION_COLUMNS} FROM inserted s"
    ))
    .bind(new.session_id)
    .bind(new.project_repository_id)
    .bind(new.factory_project_id)
    .bind(new.org_id)
    .bind(new.user_id)
    .bind(new.branch)
    .bind(new.title)
    .bind(new.visibility)
    .bind(new.base_branch)
    .bind(now)
    .fetch_one(pool)
    .await
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn parse(body: Value) -> Result<SessionDraft, &'static str> {
        let Value::Object(object) = body else {
            panic!("object body");
        };
        parse_create_body(&object, "main", || "generated-id".to_owned())
    }

    #[test]
    fn git_ref_rules_match_the_original() {
        assert!(is_valid_git_ref("main"));
        assert!(is_valid_git_ref("user/session-x.y_z-1"));
        assert!(!is_valid_git_ref(""));
        assert!(!is_valid_git_ref("-main"));
        assert!(!is_valid_git_ref("/main"));
        assert!(!is_valid_git_ref("main/"));
        assert!(!is_valid_git_ref("main."));
        assert!(!is_valid_git_ref("a..b"));
        assert!(!is_valid_git_ref("a//b"));
        assert!(!is_valid_git_ref("a/.hidden"));
        assert!(!is_valid_git_ref("a/b.LOCK"));
        assert!(!is_valid_git_ref("a b"));
        assert!(!is_valid_git_ref("é"));
        assert!(!is_valid_git_ref(&"a".repeat(256)));
        assert!(is_valid_git_ref(&"a".repeat(255)));
    }

    #[test]
    fn session_uuid_is_lowercase_with_version_and_variant_nibbles() {
        assert!(is_session_uuid("e1000000-0000-4000-8000-000000000001"));
        assert!(is_session_uuid("e1000000-0000-4000-b000-000000000001"));
        assert!(!is_session_uuid("E1000000-0000-4000-8000-000000000001"));
        assert!(!is_session_uuid("e1000000-0000-0000-8000-000000000001"));
        assert!(!is_session_uuid("e1000000-0000-4000-c000-000000000001"));
        assert!(!is_session_uuid("e10000000000400080000000000000001"));
    }

    #[test]
    fn title_collapses_whitespace_and_clips_to_80_code_points() {
        assert_eq!(
            normalize_session_title("  a \t b\n"),
            Some("a b".to_owned())
        );
        assert_eq!(normalize_session_title(" \u{feff} \u{3000} "), None);
        let long = "é".repeat(90);
        assert_eq!(
            normalize_session_title(&long).map(|t| t.chars().count()),
            Some(80)
        );
        let clipped_then_space = format!("{} tail", "x".repeat(79));
        assert_eq!(
            normalize_session_title(&clipped_then_space),
            Some("x".repeat(79))
        );
    }

    #[test]
    fn empty_body_takes_defaults_and_a_generated_id() {
        let draft = parse(json!({})).expect("valid");
        assert_eq!(draft.requested_session_id, None);
        assert_eq!(draft.session_id, "generated-id");
        assert_eq!(draft.base_branch, "main");
        assert_eq!(draft.branch, "user/session-generated-id");
        assert_eq!(draft.visibility, "org");
        assert_eq!(draft.title, None);
    }

    #[test]
    fn explicit_null_is_refused_like_a_wrong_type() {
        assert_eq!(
            parse(json!({"baseBranch": null})),
            Err("Invalid baseBranch")
        );
        assert_eq!(parse(json!({"title": null})), Err("Invalid title"));
        assert_eq!(parse(json!({"branch": null})), Err("Invalid branch"));
        assert_eq!(
            parse(json!({"visibility": null})),
            Err("visibility must be 'private' or 'org'")
        );
        assert_eq!(parse(json!({"sessionId": null})), Err("Invalid sessionId"));
    }

    #[test]
    fn fields_are_checked_in_the_original_order() {
        let bad_all = json!({"baseBranch": "", "sessionId": "x", "title": 1, "visibility": "x", "branch": "-"});
        assert_eq!(parse(bad_all), Err("Invalid baseBranch"));
        let bad_session = json!({"sessionId": "x", "title": 1});
        assert_eq!(parse(bad_session), Err("Invalid sessionId"));
    }
}
