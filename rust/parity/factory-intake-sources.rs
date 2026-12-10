//! Native port of the two `addSourcesOnce` boot migrations the original runs in `factory.js`:
//! seeding linked GitHub repositories into issue intake, and selecting Vanta vulnerabilities for
//! orgs that sync Vanta without a source. Each migration runs once per database under its marker
//! row, and the marker commits in the same serializable transaction as the selections.
//!
//! A failure is logged and not propagated: the original logs it and retries on the next boot, and
//! the marker stays unwritten until a run succeeds.

use std::collections::HashSet;

use serde_json::{Map, Value, json};
use sqlx::{PgConnection, PgExecutor, PgPool};

use super::factory_intake_init::{
    ensure_intake_ready, run_serializable, selection_enabled, selection_source_ids, unsupported,
};

const SEED_GITHUB_MIGRATION: &str = "seed_github_issue_sources_from_linked_repositories";
const SELECT_VANTA_MIGRATION: &str = "select_vanta_vulnerabilities_where_sync_was_on";
const VANTA_VULNERABILITIES_SOURCE_ID: &str = "vanta:vulnerabilities";

/// `(org_id, source_ids)` per org, in the order the original yields them.
type SourcesByOrg = Vec<(String, Vec<String>)>;

/// Keys of the GitHub installation/repository pairs linked to a Factory project, in link order.
const GITHUB_LINKED_KEYS_SQL: &str = "\
SELECT i.external_id, r.external_id \
FROM factory_project_source_control_connections c \
JOIN source_control_installations i ON i.id::text = c.installation_id \
 AND i.integration_id = c.integration_id \
JOIN factory_project_repositories pr ON pr.connection_id = c.id::text \
JOIN source_control_repositories r ON r.id::text = pr.repository_id \
WHERE c.integration_id = 'github' \
ORDER BY c.ctid, pr.ctid";

/// Orgs and repository slugs linked to one GitHub installation/repository pair.
const GITHUB_LINKED_TARGETS_SQL: &str = "\
SELECT i.org_id, r.slug \
FROM source_control_installations i \
JOIN source_control_repositories r ON r.installation_id = i.id::text AND r.external_id = $2 \
JOIN factory_project_repositories pr ON pr.repository_id = r.id::text \
JOIN factory_project_source_control_connections c ON c.id::text = pr.connection_id \
 AND c.integration_id = i.integration_id AND c.installation_id = i.id::text \
JOIN factory_projects p ON p.id::text = c.factory_project_id AND p.org_id = i.org_id \
WHERE i.integration_id = 'github' AND i.external_id = $1 \
ORDER BY i.ctid, r.ctid, pr.ctid";

/// Run the intake storage init, then both source migrations, at Factory boot in the original's
/// order (`factory.js` `prepare.storage.init`, then `addSourcesOnce`). When the intake init fails,
/// the original logs it and leaves intake unavailable, so neither migration runs.
pub(crate) async fn run_boot_source_migrations(pool: &PgPool) {
    if let Err(error) = ensure_intake_ready(pool).await {
        eprintln!(
            "[factory] storage domain \"intake\" failed to initialize; features that use it stay unavailable until it does: {error}"
        );
        return;
    }
    if let Err(error) = seed_github_issue_sources(pool).await {
        eprintln!(
            "[factory] Failed to select linked GitHub repositories for issue intake; retrying next boot: {error}"
        );
    }
    if let Err(error) = select_vanta_vulnerabilities(pool).await {
        eprintln!(
            "[factory] Failed to select Vanta vulnerabilities for orgs syncing them; retrying next boot: {error}"
        );
    }
}

async fn seed_github_issue_sources(pool: &PgPool) -> Result<(), sqlx::Error> {
    if migration_done(pool, SEED_GITHUB_MIGRATION).await? {
        return Ok(());
    }
    let sources = github_linked_slugs_by_org(pool).await?;
    add_sources_once(pool, SEED_GITHUB_MIGRATION, "github", &sources).await
}

async fn select_vanta_vulnerabilities(pool: &PgPool) -> Result<(), sqlx::Error> {
    if migration_done(pool, SELECT_VANTA_MIGRATION).await? {
        return Ok(());
    }
    let sources = vanta_orgs_syncing_without_source(pool).await?;
    add_sources_once(pool, SELECT_VANTA_MIGRATION, "vanta", &sources).await
}

async fn migration_done(executor: impl PgExecutor<'_>, name: &str) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM intake_data_migrations WHERE name = $1)")
        .bind(name)
        .fetch_one(executor)
        .await
}

/// Select `sources` for `integration_id` in every org and write the marker, once. Retries a
/// serialization conflict, and treats a concurrent marker insert as done.
async fn add_sources_once(
    pool: &PgPool,
    migration: &str,
    integration_id: &str,
    sources: &SourcesByOrg,
) -> Result<(), sqlx::Error> {
    run_serializable(|| add_sources_once_in_transaction(pool, migration, integration_id, sources))
        .await
}

async fn add_sources_once_in_transaction(
    pool: &PgPool,
    migration: &str,
    integration_id: &str,
    sources: &SourcesByOrg,
) -> Result<(), sqlx::Error> {
    let mut tx = pool.begin().await?;
    sqlx::query("SET TRANSACTION ISOLATION LEVEL SERIALIZABLE")
        .execute(&mut *tx)
        .await?;
    if !migration_done(&mut *tx, migration).await? {
        for (org_id, source_ids) in sources {
            add_sources_in(&mut tx, org_id, integration_id, source_ids).await?;
        }
        sqlx::query("INSERT INTO intake_data_migrations (name, completed_at) VALUES ($1, now())")
            .bind(migration)
            .execute(&mut *tx)
            .await?;
    }
    tx.commit().await
}

/// Merge `source_ids` into the org's selection for `integration_id`. Sources already selected
/// while enabled are kept, in order, ahead of the new ones.
pub(super) async fn add_sources_in(
    conn: &mut PgConnection,
    org_id: &str,
    integration_id: &str,
    source_ids: &[String],
) -> Result<(), sqlx::Error> {
    let stored: Option<Value> =
        sqlx::query_scalar("SELECT config FROM intake_org_settings WHERE org_id = $1")
            .bind(org_id)
            .fetch_optional(&mut *conn)
            .await?;
    let mut config = match stored {
        None => Map::new(),
        Some(Value::Object(config)) => config,
        Some(_) => return Err(unsupported("intake_org_settings.config is not an object")),
    };
    let selected = selected_source_ids(&config, integration_id)?;
    let mut seen = HashSet::new();
    let merged: Vec<String> = selected
        .into_iter()
        .chain(source_ids.iter().cloned())
        .filter(|id| seen.insert(id.clone()))
        .collect();
    let enabled = !merged.is_empty();
    let source_ids_value = if enabled { json!(merged) } else { Value::Null };
    config.insert(
        integration_id.to_owned(),
        json!({ "enabled": enabled, "sourceIds": source_ids_value }),
    );
    sqlx::query(
        "INSERT INTO intake_org_settings (id, org_id, config, created_at, updated_at) \
         VALUES (gen_random_uuid(), $1, $2, now(), now()) \
         ON CONFLICT (org_id) DO UPDATE SET config = EXCLUDED.config, updated_at = now()",
    )
    .bind(org_id)
    .bind(Value::Object(config))
    .execute(&mut *conn)
    .await?;
    Ok(())
}

/// The source ids an integration already selects, which only count while it is enabled.
fn selected_source_ids(
    config: &Map<String, Value>,
    integration_id: &str,
) -> Result<Vec<String>, sqlx::Error> {
    let Some(selection) = config.get(integration_id) else {
        return Ok(Vec::new());
    };
    if !selection_enabled(selection)? {
        return Ok(Vec::new());
    }
    Ok(selection_source_ids(selection)?
        .into_iter()
        .map(str::to_owned)
        .collect())
}

/// Repository slugs linked to Factory projects, grouped by org in first-seen order.
async fn github_linked_slugs_by_org(pool: &PgPool) -> Result<SourcesByOrg, sqlx::Error> {
    let keys: Vec<(String, String)> = sqlx::query_as(GITHUB_LINKED_KEYS_SQL)
        .fetch_all(pool)
        .await?;
    let mut seen = HashSet::new();
    let mut by_org: SourcesByOrg = Vec::new();
    for key in keys.into_iter().filter(|key| seen.insert(key.clone())) {
        let targets: Vec<(String, String)> = sqlx::query_as(GITHUB_LINKED_TARGETS_SQL)
            .bind(&key.0)
            .bind(&key.1)
            .fetch_all(pool)
            .await?;
        for (org_id, slug) in targets {
            match by_org.iter_mut().find(|(org, _)| *org == org_id) {
                Some((_, slugs)) => slugs.push(slug),
                None => by_org.push((org_id, vec![slug])),
            }
        }
    }
    Ok(by_org)
}

/// Orgs whose Vanta sync is on with no source selected, selecting the vulnerabilities source.
async fn vanta_orgs_syncing_without_source(pool: &PgPool) -> Result<SourcesByOrg, sqlx::Error> {
    let configs: Vec<(String, Value)> =
        sqlx::query_as("SELECT org_id, config FROM intake_org_settings ORDER BY org_id")
            .fetch_all(pool)
            .await?;
    let mut sources = Vec::new();
    for (org_id, config) in configs {
        let Some(vanta) = config.get("vanta") else {
            continue;
        };
        if selection_enabled(vanta)? && selection_source_ids(vanta)?.is_empty() {
            sources.push((org_id, vec![VANTA_VULNERABILITIES_SOURCE_ID.to_owned()]));
        }
    }
    Ok(sources)
}
