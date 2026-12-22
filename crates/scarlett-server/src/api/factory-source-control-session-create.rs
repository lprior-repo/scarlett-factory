use super::factory_projects::is_uuid;
use super::factory_source_control_sessions::{LOCAL_TENANT, SESSION_COLUMNS, Session};
use chrono::{DateTime, Utc};
use serde_json::{Map, Value};
use sqlx::{PgConnection, PgExecutor, PgPool, Postgres, Transaction};

pub(super) const USER_SESSION_BRANCH_PREFIX: &str = "user/session-";

const MAX_SESSION_TITLE_LENGTH: usize = 80;
const MAX_GIT_REF_LENGTH: usize = 255;

pub(super) fn is_valid_git_ref(value: &str) -> bool {
    if value.is_empty()
        || value.len() > MAX_GIT_REF_LENGTH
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

fn is_js_space(character: char) -> bool {
    (character.is_whitespace() && character != '\u{85}') || character == '\u{feff}'
}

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

#[derive(Debug, PartialEq, Eq)]
pub(super) struct SessionDraft {
    pub requested_session_id: Option<String>,
    pub session_id: String,
    pub base_branch: String,
    pub title: Option<String>,
    pub visibility: &'static str,
    pub branch: String,
}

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

#[derive(Debug, thiserror::Error)]
pub(super) enum CreateError {
    #[error(transparent)]
    UniqueViolation(sqlx::Error),
    #[error(
        "Branch {branch} is already held by session {session_id} on another repository of this factory. Session branches are unique per user across a factory: name the branch per card, or delete that session."
    )]
    BranchHeld { branch: String, session_id: String },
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

pub(super) async fn create(
    pool: &PgPool,
    new: &NewSession<'_>,
    now: DateTime<Utc>,
) -> Result<Session, CreateError> {
    if let Some(existing) = by_branch(pool, new).await? {
        return reuse(existing, new);
    }
    match insert(pool, new, now, InsertMode::Strict)
        .await
        .and_then(|row| row.ok_or(sqlx::Error::RowNotFound))
    {
        Ok(row) => Ok(row),
        Err(error) if is_unique_violation(&error) => {
            if let Some(existing) = by_branch(pool, new).await? {
                return reuse(existing, new);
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

fn reuse(existing: Session, new: &NewSession<'_>) -> Result<Session, CreateError> {
    if existing.org_id != new.org_id
        || existing.factory_project_id.as_deref() != Some(new.factory_project_id)
    {
        return Err(CreateError::OwnershipMismatch(existing.session_id));
    }
    Ok(existing)
}

pub(super) enum DraftBinding {
    Bound,
    ProjectNotFound,
    RepositoryMissing,
    Conflict,
    InvalidSessionId,
}

pub(super) async fn bind_draft(
    tx: &mut Transaction<'_, Postgres>,
    project: &str,
    session_id: &str,
    integrations: &[&str],
) -> sqlx::Result<DraftBinding> {
    if !is_uuid(project) || project.bytes().any(|byte| byte.is_ascii_uppercase()) {
        return Ok(DraftBinding::ProjectNotFound);
    }
    if session_id.is_empty()
        || session_id.len() > MAX_GIT_REF_LENGTH - USER_SESSION_BRANCH_PREFIX.len()
    {
        return Ok(DraftBinding::InvalidSessionId);
    }
    let branch = format!("{USER_SESSION_BRANCH_PREFIX}{session_id}");
    if !is_valid_git_ref(&branch) {
        return Ok(DraftBinding::InvalidSessionId);
    }
    let exists: Option<i32> = sqlx::query_scalar(
        "SELECT 1 FROM factory_projects WHERE id = $1::uuid AND org_id = $2 FOR SHARE",
    )
    .bind(project)
    .bind(LOCAL_TENANT.org)
    .fetch_optional(&mut **tx)
    .await?;
    if exists.is_none() {
        return Ok(DraftBinding::ProjectNotFound);
    }
    let Some((repository_id, default_branch)) = draft_repository(tx, project, integrations).await?
    else {
        return Ok(DraftBinding::RepositoryMissing);
    };
    let new = NewSession {
        session_id,
        project_repository_id: &repository_id,
        factory_project_id: project,
        org_id: LOCAL_TENANT.org,
        user_id: LOCAL_TENANT.user,
        branch: &branch,
        base_branch: &default_branch,
        title: None,
        visibility: "org",
    };
    if insert(&mut **tx, &new, Utc::now(), InsertMode::IgnoreConflict)
        .await?
        .is_some()
        || same_draft(tx, &new).await?
    {
        return Ok(DraftBinding::Bound);
    }
    Ok(DraftBinding::Conflict)
}

async fn draft_repository(
    conn: &mut PgConnection,
    project: &str,
    integrations: &[&str],
) -> sqlx::Result<Option<(String, String)>> {
    sqlx::query_as(
        "SELECT pr.id::text, COALESCE(pr.branch, r.default_branch)
         FROM factory_project_repositories pr
         JOIN factory_project_source_control_connections c ON c.id::text = pr.connection_id
         JOIN source_control_installations i ON i.id::text = c.installation_id
             AND i.org_id = $2 AND i.integration_id = c.integration_id
         JOIN source_control_repositories r ON r.id::text = pr.repository_id
             AND r.installation_id = c.installation_id
         WHERE c.factory_project_id = $1 AND c.integration_id = ANY($3::text[])
           AND COALESCE(pr.in_environment, true)
         ORDER BY COALESCE(pr.position, 0), pr.created_at, pr.id
         LIMIT 1 FOR SHARE OF pr, c, i, r",
    )
    .bind(project)
    .bind(LOCAL_TENANT.org)
    .bind(integrations)
    .fetch_optional(conn)
    .await
}

async fn same_draft(conn: &mut PgConnection, new: &NewSession<'_>) -> sqlx::Result<bool> {
    let matched: Option<i32> = sqlx::query_scalar(
        "SELECT 1 FROM source_control_sessions WHERE session_id = $1 AND project_repository_id = $2
            AND factory_project_id = $3 AND org_id = $4 AND user_id = $5 AND branch = $6 FOR SHARE",
    )
    .bind(new.session_id)
    .bind(new.project_repository_id)
    .bind(new.factory_project_id)
    .bind(new.org_id)
    .bind(new.user_id)
    .bind(new.branch)
    .fetch_optional(conn)
    .await?;
    Ok(matched.is_some())
}

enum InsertMode {
    Strict,
    IgnoreConflict,
}

async fn insert(
    executor: impl PgExecutor<'_>,
    new: &NewSession<'_>,
    now: DateTime<Utc>,
    mode: InsertMode,
) -> sqlx::Result<Option<Session>> {
    let on_conflict = match mode {
        InsertMode::Strict => "",
        InsertMode::IgnoreConflict => "ON CONFLICT DO NOTHING",
    };
    sqlx::query_as::<_, Session>(&format!(
        "WITH inserted AS (INSERT INTO source_control_sessions (id, session_id, project_repository_id, \
         factory_project_id, org_id, user_id, branch, title, visibility, base_branch, \
         resources_migrated_at, visibility_checked_at, created_at, updated_at) \
         VALUES (gen_random_uuid(), $1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $10, $10, $10) \
         {on_conflict} RETURNING *) SELECT {SESSION_COLUMNS} FROM inserted s"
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
    .fetch_optional(executor)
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
