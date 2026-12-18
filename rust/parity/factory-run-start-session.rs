use std::sync::Arc;

use dev::session_runtime::{LiveSession, SessionError, SessionRegistry, SessionSpec};
use serde_json::{Map, Value, json};
use sqlx::{PgConnection, PgPool};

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

pub(super) async fn bind_work_item(
    tx: &mut PgConnection,
    session: &str,
    resource: &str,
    item: &str,
    worker_model: Option<&str>,
) -> Result<(), sqlx::Error> {
    let mut fields = json!({"factorySessionId":session, "factoryWorkItemId":item});
    if let Some(model) = worker_model {
        fields["currentModelId"] = json!(model);
        fields["factoryModelSelection"] = json!({"kind":"model"});
        fields["modelPersistenceVersion"] = json!(2);
    }
    let written = sqlx::query(BIND_WORK_ITEM)
        .bind(session)
        .bind(resource)
        .bind(fields)
        .execute(tx)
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

const BIND_WORK_ITEM: &str = r#"UPDATE mastra_threads SET
    metadata = COALESCE(metadata, '{}'::jsonb) || $3::jsonb,
    "updatedAt" = NOW(), "updatedAtZ" = NOW()
    WHERE id = $1 AND "resourceId" = $2"#;
