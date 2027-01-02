use axum::http::HeaderMap;
use serde_json::json;
use sqlx::{PgConnection, PgPool};
use thiserror::Error;

use super::audit_write::{self, Event};
use super::feed_events::bump_board_version;
use super::work_item_parent;
use super::factory_work_item_wire::unprefixed_external_id;

#[derive(Debug, Error)]
pub(super) enum Error {
    #[error("work-item deletion database operation failed: {0}")]
    Sql(#[from] sqlx::Error),
    #[error("work-item deletion audit write failed: {0}")]
    Audit(#[from] audit_write::Error),
}

pub(super) enum Outcome {
    NotFound,
    Deleted {
        project: String,
        other_projects: Vec<String>,
        unfollowed: bool,
    },
}

pub(super) async fn delete(
    pool: &PgPool,
    org: &str,
    project: Option<&str>,
    id: &str,
    headers: &HeaderMap,
) -> Result<Outcome, Error> {
    let project: Option<String> = sqlx::query_scalar(
        "SELECT b.factory_project_id FROM factory_board_items b \
         JOIN projects p ON p.org_id = b.org_id AND p.id::text = b.factory_project_id \
         WHERE b.org_id = $1 AND b.id = $2::uuid
           AND ($3::text IS NULL OR b.factory_project_id = $3)",
    )
    .bind(org)
    .bind(id)
    .bind(project)
    .fetch_optional(pool)
    .await?;
    let Some(project) = project else {
        return Ok(Outcome::NotFound);
    };
    let (_guard, mut tx) = work_item_parent::begin(pool, org, &project).await?;
    sqlx::query(
        "INSERT INTO factory_work_item_split_locks (id, org_id, factory_project_id) \
         VALUES ($1::uuid, $2, $3) ON CONFLICT (id) DO NOTHING",
    )
    .bind(id)
    .bind(org)
    .bind(&project)
    .execute(&mut *tx)
    .await?;
    sqlx::query("SELECT id FROM factory_work_item_split_locks WHERE id = $1::uuid FOR UPDATE")
        .bind(id)
        .fetch_one(&mut *tx)
        .await?;
    let card: Option<(String, String, String)> = sqlx::query_as(
        "SELECT b.id::text, b.work_item_id, COALESCE(w.title, '') AS title FROM factory_board_items b \
         LEFT JOIN factory_work_items w ON w.id = b.work_item_id::uuid \
         WHERE b.org_id = $1 AND b.id = $2::uuid AND b.factory_project_id = $3 FOR UPDATE OF b",
    )
    .bind(org)
    .bind(id)
    .bind(&project)
    .fetch_optional(&mut *tx)
    .await?;
    let Some((id, work, title)) = card else {
        return Ok(Outcome::NotFound);
    };

    let source: Option<(String, Option<String>, String)> = sqlx::query_as(
        "SELECT source_type, workspace_id, external_id FROM factory_work_item_sources \
         WHERE work_item_id = $1 \
         ORDER BY role IS NOT DISTINCT FROM 'attached', created_at, id LIMIT 1",
    )
    .bind(&work)
    .fetch_optional(&mut *tx)
    .await?;
    sqlx::query(
        "DELETE FROM factory_work_item_sources WHERE work_item_id = $1 \
           AND org_id = $2 AND factory_project_id = $3",
    )
    .bind(&work)
    .bind(org)
    .bind(&project)
    .execute(&mut *tx)
    .await?;
    let deleted = sqlx::query(
        "DELETE FROM factory_board_items WHERE id = $1::uuid AND org_id = $2 AND factory_project_id = $3",
    )
    .bind(&id)
    .bind(org)
    .bind(&project)
    .execute(&mut *tx)
    .await?;
    if deleted.rows_affected() == 0 {
        return Ok(Outcome::NotFound);
    }
    sqlx::query(
        "DELETE FROM factory_work_items WHERE id = $1::uuid AND org_id = $2 AND factory_project_id = $3",
    )
    .bind(&work)
    .bind(org)
    .bind(&project)
    .execute(&mut *tx)
    .await?;
    sqlx::query(
        "INSERT INTO factory_board_item_tombstones (id, org_id, factory_project_id, deleted_at) \
         VALUES ($1::uuid, $2, $3, date_trunc('milliseconds', clock_timestamp())) \
         ON CONFLICT (id) DO UPDATE SET org_id = excluded.org_id, \
           factory_project_id = excluded.factory_project_id, deleted_at = excluded.deleted_at",
    )
    .bind(&id)
    .bind(org)
    .bind(&project)
    .execute(&mut *tx)
    .await?;
    let unfollowed = sqlx::query(
        "DELETE FROM factory_work_item_subscriptions WHERE org_id = $1 AND work_item_id = $2",
    )
    .bind(org)
    .bind(&id)
    .execute(&mut *tx)
    .await?
    .rows_affected()
        > 0;
    if let Some((kind, workspace, external_id)) = &source {
        let key = unprefixed_external_id(kind, workspace.as_deref(), external_id);
        if !key.is_empty() {
            purge_rule_state(&mut tx, org, &project, key).await?;
        }
    }
    let other_projects: Vec<String> = sqlx::query_scalar(
        "WITH children AS (UPDATE factory_board_items SET parent_board_item_id = NULL, \
           updated_at = date_trunc('milliseconds', statement_timestamp()), \
           changed_at = GREATEST(date_trunc('milliseconds', clock_timestamp()), \
             date_trunc('milliseconds', changed_at) + interval '1 millisecond') \
         WHERE org_id = $1 AND parent_board_item_id = $2 RETURNING factory_project_id) \
         SELECT DISTINCT factory_project_id FROM children WHERE factory_project_id <> $3",
    )
    .bind(org)
    .bind(&id)
    .bind(&project)
    .fetch_all(&mut *tx)
    .await?;
    let event = Event {
        org,
        actor: org,
        project: project.as_str(),
        action: "factory.work_item.deleted",
        targets: json!([{"type":"work_item", "id":id, "name":title}]),
        metadata: json!({}),
    };
    audit_write::record_tx(&mut tx, event, headers).await?;
    tx.commit().await?;
    bump_board_version(pool, org, &project).await?;
    for child_project in &other_projects {
        bump_board_version(pool, org, child_project).await?;
    }
    Ok(Outcome::Deleted {
        project,
        other_projects,
        unfollowed,
    })
}

async fn purge_rule_state(
    conn: &mut PgConnection,
    org: &str,
    project: &str,
    source_key: &str,
) -> Result<(), sqlx::Error> {
    let (decisions, evaluations): (Option<Vec<String>>, Option<Vec<String>>) = sqlx::query_as(
        "SELECT array_agg(id::text), array_agg(DISTINCT evaluation_id) \
         FROM factory_deferred_decisions WHERE org_id = $1 AND factory_project_id = $2 AND source_key = $3",
    )
    .bind(org)
    .bind(project)
    .bind(source_key)
    .fetch_one(&mut *conn)
    .await?;
    let (Some(decisions), Some(evaluations)) = (decisions, evaluations) else {
        return Ok(());
    };
    sqlx::query(
        "DELETE FROM attention_receipts WHERE org_id = $1 AND factory_project_id = $2 \
         AND kind = 'automation-failed' AND source_id = ANY($3)",
    )
    .bind(org)
    .bind(project)
    .bind(&decisions)
    .execute(&mut *conn)
    .await?;
    sqlx::query("DELETE FROM factory_deferred_decisions WHERE id = ANY($1::text[]::uuid[])")
        .bind(&decisions)
        .execute(&mut *conn)
        .await?;
    let ingress: Vec<String> = sqlx::query_scalar(
        "DELETE FROM factory_rule_evaluations WHERE id = ANY($1::text[]::uuid[]) RETURNING ingress_id",
    )
    .bind(&evaluations)
    .fetch_all(&mut *conn)
    .await?;
    if !ingress.is_empty() {
        sqlx::query(
            "DELETE FROM factory_rule_ingress i WHERE i.id = ANY($1::text[]::uuid[]) \
             AND NOT EXISTS (SELECT 1 FROM factory_rule_evaluations e WHERE e.ingress_id = i.id::text)",
        )
        .bind(&ingress)
        .execute(conn)
        .await?;
    }
    Ok(())
}
