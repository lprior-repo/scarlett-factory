//! Shared Postgres reads behind the default-model hook: the session's source-control row and
//! the thread's run binding. Each read has one implementation; callers map the results into
//! their own flow.

use factory_turn::ports::{RunBinding, SourceSession, ThreadRef};
use sqlx::{PgPool, Row};

/// Failure of a run-binding read: a database error, or a thread bound to several projects.
#[derive(Debug, thiserror::Error)]
pub enum BindingReadError {
    #[error(transparent)]
    Db(#[from] sqlx::Error),
    #[error("thread has more than one run binding")]
    MultipleBindings,
}

/// The shipped `getBySessionId`: the session row, kept only when its project repository
/// links to a connection on one of the configured source-control integrations. There is no
/// org or user filter; the caller reads the org from the row it gets back.
const SOURCE_SQL: &str = "SELECT s.org_id, s.user_id, s.visibility, s.factory_project_id \
    FROM source_control_sessions s \
    JOIN factory_project_repositories r ON r.id::text = s.project_repository_id \
    JOIN factory_project_source_control_connections c ON c.id::text = r.connection_id \
    WHERE s.session_id = $1 AND (c.integration_id = 'github' OR c.integration_id = ANY($2))";

/// Reads the source-control session row for `session_id`, filtered to `integrations`.
pub async fn source_session(
    pool: &PgPool,
    integrations: &[&str],
    session_id: &str,
) -> Result<Option<SourceSession>, sqlx::Error> {
    let Some(row) = sqlx::query(SOURCE_SQL)
        .bind(session_id)
        .bind(integrations)
        .fetch_optional(pool)
        .await?
    else {
        return Ok(None);
    };
    let visibility: Option<String> = row.try_get("visibility")?;
    Ok(Some(SourceSession {
        org_id: row.try_get("org_id")?,
        user_id: row.try_get("user_id")?,
        is_private: visibility.as_deref() == Some("private"),
        factory_project_id: row.try_get("factory_project_id")?,
    }))
}

/// Reads the run binding for `thread` within `org_id`. Zero rows is `None`; more than one
/// distinct project for the thread is an error.
pub async fn run_binding(
    pool: &PgPool,
    org_id: &str,
    thread: &ThreadRef,
) -> Result<Option<RunBinding>, BindingReadError> {
    let ids: Vec<String> = sqlx::query_scalar(
        "SELECT DISTINCT factory_project_id FROM factory_run_bindings \
         WHERE org_id = $1 AND resource_id = $2 AND session_id = $3 AND thread_id = $4 LIMIT 2",
    )
    .bind(org_id)
    .bind(&thread.resource_id)
    .bind(&thread.session_id)
    .bind(&thread.thread_id)
    .fetch_all(pool)
    .await?;
    match ids.as_slice() {
        [] => Ok(None),
        [id] => Ok(Some(RunBinding {
            factory_project_id: id.clone(),
        })),
        _ => Err(BindingReadError::MultipleBindings),
    }
}
