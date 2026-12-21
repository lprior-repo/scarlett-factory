use std::sync::Arc;

use crate::session_runtime::{LiveSession, SessionError, SessionRegistry, SessionSpec};
use serde_json::{Map, Value, json};
use sqlx::{PgConnection, PgPool};

pub struct CreateSession<'a> {
    pub owner: &'a str,
    pub org: &'a str,
    pub session: &'a str,
    pub resource: &'a str,
    pub project: &'a str,
}

impl CreateSession<'_> {
    fn spec(&self) -> SessionSpec {
        SessionSpec {
            id: self.session.to_owned(),
            owner_id: self.owner.to_owned(),
            resource_id: self.resource.to_owned(),
            resource_explicit: true,
            org_id: Some(self.org.to_owned()),
            thread_id: Some(self.session.to_owned()),
            project_id: Some(self.project.to_owned()),
            initial_state: Map::new(),
        }
    }
}

pub fn seed(
    registry: &SessionRegistry,
    request: &CreateSession<'_>,
) -> Result<Arc<LiveSession>, SessionError> {
    registry.create_session(request.spec())
}

pub fn plugin_instructions(session: &LiveSession) -> Vec<String> {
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

pub async fn rename_thread(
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

pub async fn bind_work_item(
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

const RENAME_THREAD: &str = r#"UPDATE scarlett_threads SET title = $2,
    metadata = COALESCE(metadata, '{}'::jsonb) || jsonb_build_object('titlePinned', $3::boolean),
    "updatedAt" = NOW(), "updatedAtZ" = NOW()
    WHERE id = $1"#;

const BIND_WORK_ITEM: &str = r#"UPDATE scarlett_threads SET
    metadata = COALESCE(metadata, '{}'::jsonb) || $3::jsonb,
    "updatedAt" = NOW(), "updatedAtZ" = NOW()
    WHERE id = $1 AND "resourceId" = $2"#;

#[cfg(test)]
mod tests {
    use serde_json::{Map, json};

    use super::{CreateSession, seed};
    use crate::session_runtime::{SessionSpec, test_registry};

    #[test]
    fn starting_a_run_on_a_live_resolved_session_keeps_its_organization_resolved() {
        let registry = test_registry();
        registry
            .create_session(SessionSpec {
                id: "s1".to_owned(),
                owner_id: "local".to_owned(),
                resource_id: "p1".to_owned(),
                resource_explicit: true,
                org_id: Some("local".to_owned()),
                thread_id: None,
                project_id: Some("p1".to_owned()),
                initial_state: Map::new(),
            })
            .unwrap_or_else(|error| panic!("{error}"));
        let session = seed(
            &registry,
            &CreateSession {
                owner: "local",
                org: "local",
                session: "s1",
                resource: "p1",
                project: "p1",
            },
        )
        .unwrap_or_else(|error| panic!("{error}"));
        assert_eq!(session.state().value("factoryOrgId"), Some(json!("local")));
        assert_ne!(
            session.state().value("factoryOrgUnresolved"),
            Some(json!(true))
        );
    }
}
