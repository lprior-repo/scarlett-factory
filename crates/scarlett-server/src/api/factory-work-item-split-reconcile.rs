use serde_json::Value;
use sqlx::PgConnection;

use super::super::factory_work_item_create_source::IDENTITY_CONSTRAINT;
use super::{
    SplitCard, insert_board_item, insert_source, insert_work_item, split_legacy_work_item,
};

#[derive(Debug, thiserror::Error)]
pub(crate) enum Error {
    #[error(transparent)]
    Database(#[from] sqlx::Error),
    #[error("cannot complete legacy split: card {id} ({org}/{project}) has a malformed source")]
    MalformedSource {
        id: String,
        org: String,
        project: String,
    },
    #[error(
        "cannot complete legacy split: card {id} ({org}/{project}) has a conflicting normalized card, work-item link, or tombstone"
    )]
    InvalidDisposition {
        id: String,
        org: String,
        project: String,
    },
    #[error(
        "cannot complete legacy split: source for card {id} ({org}/{project}) is already owned; resolve the source identity before restarting"
    )]
    SourceConflict {
        id: String,
        org: String,
        project: String,
    },
    #[error(
        "cannot complete legacy split: legacy card {id} ({org}/{project}) could not be decoded"
    )]
    MalformedCard {
        id: String,
        org: String,
        project: String,
    },
    #[error(
        "work items changed during the legacy split; stop legacy writers and restart to resume"
    )]
    LegacyChanged,
}

const DISPOSITION_SQL: &str = "SELECT b.id IS NOT NULL, t.id IS NOT NULL,
    EXISTS (SELECT 1 FROM factory_work_items w WHERE w.id::text = b.work_item_id
        AND w.org_id = $2 AND w.factory_project_id = $3)
        AND b.org_id = $2 AND b.factory_project_id = $3 AND jsonb_typeof(b.stages) = 'array',
    t.org_id = $2 AND t.factory_project_id = $3
    FROM (SELECT $1::uuid AS id) legacy
    LEFT JOIN factory_board_items b USING (id)
    LEFT JOIN factory_board_item_tombstones t USING (id)";

pub(crate) async fn reconcile_legacy_card(
    conn: &mut PgConnection,
    id: &str,
    org: &str,
    project: &str,
) -> Result<bool, Error> {
    lock_card(conn, id, org, project).await?;
    if accounted_for(conn, id, org, project).await? {
        return Ok(false);
    }
    let row: Value =
        sqlx::query_scalar("SELECT to_jsonb(w) FROM work_items w WHERE w.id = $1::uuid")
            .bind(id)
            .fetch_one(&mut *conn)
            .await?;
    if row
        .get("external_source")
        .is_some_and(|source| !valid_legacy_source(source))
    {
        return Err(Error::MalformedSource {
            id: id.into(),
            org: org.into(),
            project: project.into(),
        });
    }
    let work_id: String = sqlx::query_scalar("SELECT gen_random_uuid()::text")
        .fetch_one(&mut *conn)
        .await?;
    let card = row
        .get("stages")
        .filter(|stages| stages.is_array())
        .and_then(|_| split_legacy_work_item(&row, &work_id))
        .ok_or_else(|| Error::MalformedCard {
            id: id.into(),
            org: org.into(),
            project: project.into(),
        })?;
    if let Err(error) = insert_card(conn, &card).await {
        if error.as_database_error().and_then(|db| db.constraint()) == Some(IDENTITY_CONSTRAINT) {
            return Err(Error::SourceConflict {
                id: id.into(),
                org: org.into(),
                project: project.into(),
            });
        }
        return Err(error.into());
    }
    Ok(true)
}

async fn accounted_for(
    conn: &mut PgConnection,
    id: &str,
    org: &str,
    project: &str,
) -> Result<bool, Error> {
    let (board, tombstone, valid_board, valid_tombstone): (bool, bool, Option<bool>, Option<bool>) =
        sqlx::query_as(DISPOSITION_SQL)
            .bind(id)
            .bind(org)
            .bind(project)
            .fetch_one(conn)
            .await?;
    match (board, tombstone) {
        (false, false) => Ok(false),
        (true, false) if valid_board == Some(true) => Ok(true),
        (false, true) if valid_tombstone == Some(true) => Ok(true),
        _ => Err(Error::InvalidDisposition {
            id: id.into(),
            org: org.into(),
            project: project.into(),
        }),
    }
}

fn valid_legacy_source(source: &Value) -> bool {
    source.is_null()
        || (["type", "integrationId", "externalId"]
            .into_iter()
            .all(|key| {
                source
                    .get(key)
                    .and_then(Value::as_str)
                    .is_some_and(|value| !value.trim().is_empty())
            })
            && ["workspaceId", "url"].into_iter().all(|key| {
                source
                    .get(key)
                    .is_none_or(|value| value.is_null() || value.is_string())
            }))
}

pub(super) async fn lock_card(
    connection: &mut PgConnection,
    id: &str,
    org: &str,
    project: &str,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT INTO factory_work_item_split_locks (id, org_id, factory_project_id) 
         VALUES ($1::uuid, $2, $3) ON CONFLICT (id) DO NOTHING",
    )
    .bind(id)
    .bind(org)
    .bind(project)
    .execute(&mut *connection)
    .await?;
    sqlx::query("SELECT id FROM factory_work_item_split_locks WHERE id = $1::uuid FOR UPDATE")
        .bind(id)
        .fetch_one(&mut *connection)
        .await?;
    Ok(())
}

pub(super) async fn insert_card(
    connection: &mut PgConnection,
    card: &SplitCard,
) -> Result<(), sqlx::Error> {
    insert_work_item(connection, card).await?;
    if let Some(source) = &card.source {
        insert_source(connection, card, source).await?;
    }
    insert_board_item(connection, card).await
}
