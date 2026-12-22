use sqlx::{PgPool, Postgres, Transaction};
use thiserror::Error;

const UPDATE_FIRST_MESSAGE: &str = "UPDATE source_control_sessions SET first_message_at = CURRENT_TIMESTAMP, updated_at = CURRENT_TIMESTAMP WHERE session_id = $1 AND first_message_at IS NULL";
const UPDATE_FIRST_MEANINGFUL_EXEC: &str = "UPDATE source_control_sessions SET first_meaningful_exec_at = CURRENT_TIMESTAMP, updated_at = CURRENT_TIMESTAMP WHERE session_id = $1 AND first_meaningful_exec_at IS NULL";
const READ_ANNOUNCEMENT_SCOPE: &str =
    "SELECT org_id, factory_project_id FROM source_control_sessions WHERE session_id = $1";

#[derive(Debug, Error)]
pub enum SourceControlSessionAuditError {
    #[error("PostgreSQL source-control session audit stamp failed")]
    Database(#[from] sqlx::Error),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SourceControlSessionAuditKind {
    FirstMessage,
    FirstMeaningfulExec,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProjectSessionsAnnouncementScope {
    pub org_id: String,
    pub factory_project_id: String,
}

#[must_use]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SourceControlSessionAuditStamp {
    pub kind: SourceControlSessionAuditKind,
    pub post_commit_announcement: Option<ProjectSessionsAnnouncementScope>,
}
enum StampOutcome {
    NotUpdated,
    Updated(Option<ProjectSessionsAnnouncementScope>),
}

pub async fn mark_first_message(
    pool: &PgPool,
    session_id: Option<&str>,
) -> Result<Option<SourceControlSessionAuditStamp>, SourceControlSessionAuditError> {
    stamp_once(
        pool,
        session_id,
        SourceControlSessionAuditKind::FirstMessage,
    )
    .await
}

pub async fn mark_first_meaningful_exec(
    pool: &PgPool,
    session_id: Option<&str>,
) -> Result<Option<SourceControlSessionAuditStamp>, SourceControlSessionAuditError> {
    stamp_once(
        pool,
        session_id,
        SourceControlSessionAuditKind::FirstMeaningfulExec,
    )
    .await
}

async fn stamp_once(
    pool: &PgPool,
    session_id: Option<&str>,
    kind: SourceControlSessionAuditKind,
) -> Result<Option<SourceControlSessionAuditStamp>, SourceControlSessionAuditError> {
    let Some(session_id) = session_id else {
        return Ok(None);
    };
    let update = match kind {
        SourceControlSessionAuditKind::FirstMessage => UPDATE_FIRST_MESSAGE,
        SourceControlSessionAuditKind::FirstMeaningfulExec => UPDATE_FIRST_MEANINGFUL_EXEC,
    };
    let mut transaction = pool.begin().await?;
    let outcome = update_and_read_scope(&mut transaction, update, session_id).await?;
    transaction.commit().await?;
    match outcome {
        StampOutcome::NotUpdated => Ok(None),
        StampOutcome::Updated(post_commit_announcement) => {
            Ok(Some(SourceControlSessionAuditStamp {
                kind,
                post_commit_announcement,
            }))
        }
    }
}

async fn update_and_read_scope(
    transaction: &mut Transaction<'_, Postgres>,
    update: &str,
    session_id: &str,
) -> Result<StampOutcome, sqlx::Error> {
    let result = sqlx::query(update)
        .bind(session_id)
        .execute(&mut **transaction)
        .await?;
    if result.rows_affected() == 0 {
        return Ok(StampOutcome::NotUpdated);
    }
    let scope = sqlx::query_as::<_, (String, Option<String>)>(READ_ANNOUNCEMENT_SCOPE)
        .bind(session_id)
        .fetch_optional(&mut **transaction)
        .await?
        .and_then(|(org_id, factory_project_id)| {
            let factory_project_id = factory_project_id.filter(|id| !id.is_empty())?;
            Some(ProjectSessionsAnnouncementScope {
                org_id,
                factory_project_id,
            })
        });
    Ok(StampOutcome::Updated(scope))
}
