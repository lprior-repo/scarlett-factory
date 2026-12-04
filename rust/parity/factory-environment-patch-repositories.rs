//! Transactional repository-link patching matching the shipped Factory source-control domain.

use std::collections::HashSet;

use sqlx::{Postgres, Transaction};

use super::factory_environment_patch_input::RepositoryPatch;

pub(super) enum Outcome {
    Updated,
    NotFound,
    IncompleteReorder,
}

const LINKS_SQL: &str = "SELECT pr.id::text FROM factory_project_source_control_connections c \
    JOIN factory_project_repositories pr ON pr.connection_id = c.id::text \
    WHERE c.factory_project_id = $1 AND c.integration_id = ANY($2::text[])";

/// Applies validated repository-link changes in patch order.
///
/// The caller holds the project row `FOR UPDATE`, which serializes mutations for
/// this project. Factory scopes links through project connections whose integration
/// is enabled, checks all IDs before making writes, and requires `patches.len()` to
/// equal the scoped link count whenever any position is supplied.
pub(super) async fn apply(
    tx: &mut Transaction<'_, Postgres>,
    _org_id: &str,
    project_id: &str,
    integrations: &[&str],
    patches: &[RepositoryPatch],
) -> Result<Outcome, sqlx::Error> {
    let rows = sqlx::query_scalar::<_, String>(LINKS_SQL)
        .bind(project_id)
        .bind(integrations)
        .fetch_all(&mut **tx)
        .await?;
    let link_ids: HashSet<&str> = rows.iter().map(String::as_str).collect();
    if patches
        .iter()
        .any(|patch| !link_ids.contains(patch.id.as_str()))
    {
        return Ok(Outcome::NotFound);
    }
    if patches.iter().any(|patch| patch.position.is_some()) && patches.len() != link_ids.len() {
        return Ok(Outcome::IncompleteReorder);
    }

    for patch in patches {
        if patch.position.is_none()
            && patch.in_environment.is_none()
            && patch.setup_command.is_none()
            && patch.teardown_command.is_none()
        {
            continue;
        }
        sqlx::query(
            "UPDATE factory_project_repositories SET \
               position = CASE WHEN $2 THEN $3 ELSE position END, \
               in_environment = CASE WHEN $4 THEN $5 ELSE in_environment END, \
               setup_command = CASE WHEN $6 THEN $7 ELSE setup_command END, \
               teardown_command = CASE WHEN $8 THEN $9 ELSE teardown_command END, \
               updated_at = date_trunc('milliseconds', clock_timestamp()) \
             WHERE id = $1::uuid",
        )
        .bind(&patch.id)
        .bind(patch.position.is_some())
        .bind(patch.position)
        .bind(patch.in_environment.is_some())
        .bind(patch.in_environment)
        .bind(patch.setup_command.is_some())
        .bind(patch.setup_command.as_ref().and_then(Option::as_ref))
        .bind(patch.teardown_command.is_some())
        .bind(patch.teardown_command.as_ref().and_then(Option::as_ref))
        .execute(&mut **tx)
        .await?;
    }
    Ok(Outcome::Updated)
}
