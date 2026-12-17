use std::sync::Arc;

use dev::session_runtime::{LiveSession, SessionError, SessionRegistry, SessionSpec};
use serde_json::{Map, Value};
use sqlx::PgPool;
use sqlx::types::Json;

pub(super) struct CreateSession<'a> {
    pub(super) owner: &'a str,
    pub(super) session: &'a str,
    pub(super) resource: &'a str,
    pub(super) project: &'a str,
}

impl CreateSession<'_> {
    fn spec(&self) -> SessionSpec {
        SessionSpec {
            id: self.session.to_owned(),
            owner_id: self.owner.to_owned(),
            resource_id: self.resource.to_owned(),
            resource_explicit: true,
            org_id: None,
            thread_id: Some(self.session.to_owned()),
            project_id: Some(self.project.to_owned()),
            initial_state: Map::new(),
        }
    }
}

pub(super) fn seed(
    registry: &SessionRegistry,
    request: &CreateSession<'_>,
) -> Result<Arc<LiveSession>, SessionError> {
    registry.create_session(request.spec())
}

pub(super) fn plugin_instructions(session: &LiveSession) -> Vec<String> {
    match session.state().value("pluginInstructions") {
        Some(Value::Array(items)) => items
            .into_iter()
            .filter_map(|item| match item {
                Value::String(text) => Some(text),
                _ => None,
            })
            .collect(),
        _ => Vec::new(),
    }
}

pub(super) async fn rename_thread(
    pool: &PgPool,
    thread: &str,
    title: &str,
    pin: bool,
) -> Result<(), sqlx::Error> {
    sqlx::query(RENAME_THREAD)
        .bind(thread)
        .bind(title)
        .bind(pin)
        .execute(pool)
        .await?;
    Ok(())
}

pub(super) async fn set_thread_setting<'e>(
    executor: impl sqlx::PgExecutor<'e>,
    thread: &str,
    key: &str,
    value: &Value,
) -> Result<(), sqlx::Error> {
    let written = sqlx::query(SET_THREAD_SETTING)
        .bind(thread)
        .bind(key)
        .bind(Json(value))
        .execute(executor)
        .await?;
    if written.rows_affected() == 0 {
        return Err(sqlx::Error::RowNotFound);
    }
    Ok(())
}

const RENAME_THREAD: &str = r#"UPDATE mastra_threads SET title = $2,
    metadata = COALESCE(metadata, '{}'::jsonb) || jsonb_build_object('titlePinned', $3::boolean),
    "updatedAt" = NOW(), "updatedAtZ" = NOW()
    WHERE id = $1"#;

const SET_THREAD_SETTING: &str = r#"UPDATE mastra_threads SET
    metadata = COALESCE(metadata, '{}'::jsonb) || jsonb_build_object($2::text, $3::jsonb),
    "updatedAt" = NOW(), "updatedAtZ" = NOW()
    WHERE id = $1"#;
