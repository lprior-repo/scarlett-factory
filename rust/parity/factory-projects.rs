//! PostgreSQL projection of the trusted-org Factory project collection.

use std::collections::{HashMap, HashSet};

use chrono::{DateTime, Utc};
use mastra_contracts::model_selection::{
    StoredModelSelection, find_model_pack, resolve_model_selection,
};
use serde_json::{Value, json};
use sqlx::{PgPool, QueryBuilder};

use super::factory_project_patch::{NewProject, ProjectPatch};

pub(super) const LEGACY_MODEL_PACK_ID: &str = "default";
const LEGACY_MODEL_PACK_NAME: &str = "Default";
pub(super) const DEFAULT_THINKING_LEVEL: &str = "medium";
pub(super) const THINKING_LEVELS: [&str; 6] = ["off", "low", "medium", "high", "xhigh", "max"];

macro_rules! project_columns {
    () => {
        "id::text AS id, org_id, created_by, name, description, default_model_id, model_scope, \
         default_thinking_level, model_packs, default_model_pack_id, sandbox_working_directory, \
         sandbox_settings, workspace_setup_command, active_template_id, active_template_heads, \
         last_build_id, last_build_heads, last_build_inputs, last_build_attempted_at, \
         last_push_build_at, build_start_uncertain, build_start_uncertain_since, \
         build_on_push_enabled, build_push_debounce_minutes, created_at, updated_at"
    };
}

const PROJECTS_SQL: &str = concat!(
    "SELECT ",
    project_columns!(),
    " FROM factory_projects WHERE org_id = $1 ORDER BY updated_at DESC, factory_projects.id",
);

const PROJECT_SQL: &str = concat!(
    "SELECT ",
    project_columns!(),
    " FROM factory_projects WHERE org_id = $1 AND id = $2::uuid",
);

// Links are emitted only for connections whose installation belongs to the org and the
// same integration. A repository is attached only when its installation is also an org
// installation for that integration; otherwise its fields stay NULL, as in the source.
// Ordering: integration handle order, then connection (created_at, id), then link (created_at, id).
const LINKS_SQL: &str = "\
SELECT c.factory_project_id AS project_id, \
       c.id::text AS connection_id, \
       c.integration_id, \
       pr.id::text AS project_repository_id, \
       pr.repository_id, \
       pr.branch, \
       r.external_id, \
       r.slug, \
       r.default_branch \
FROM factory_project_source_control_connections AS c \
JOIN source_control_installations AS i \
  ON i.id::text = c.installation_id \
 AND i.org_id = $1 \
 AND i.integration_id = c.integration_id \
JOIN factory_project_repositories AS pr \
  ON pr.connection_id = c.id::text \
LEFT JOIN source_control_repositories AS r \
  ON r.id::text = pr.repository_id \
 AND r.installation_id IN ( \
       SELECT oi.id::text \
       FROM source_control_installations AS oi \
       WHERE oi.org_id = $1 AND oi.integration_id = c.integration_id) \
WHERE c.integration_id = ANY($2::text[]) \
  AND c.factory_project_id IN ( \
       SELECT p.id::text FROM factory_projects AS p WHERE p.org_id = $1) \
ORDER BY array_position($2::text[], c.integration_id), c.created_at, c.id, pr.created_at, pr.id";

#[derive(sqlx::FromRow)]
struct ProjectRow {
    id: String,
    org_id: String,
    created_by: String,
    name: String,
    description: Option<String>,
    default_model_id: Option<String>,
    model_scope: Option<String>,
    default_thinking_level: Option<String>,
    model_packs: Option<Value>,
    default_model_pack_id: Option<String>,
    sandbox_working_directory: Option<String>,
    sandbox_settings: Option<Value>,
    workspace_setup_command: Option<String>,
    active_template_id: Option<String>,
    active_template_heads: Option<Value>,
    last_build_id: Option<String>,
    last_build_heads: Option<Value>,
    last_build_inputs: Option<String>,
    last_build_attempted_at: Option<DateTime<Utc>>,
    last_push_build_at: Option<DateTime<Utc>>,
    build_start_uncertain: Option<bool>,
    build_start_uncertain_since: Option<DateTime<Utc>>,
    build_on_push_enabled: Option<bool>,
    build_push_debounce_minutes: Option<i32>,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
}

#[derive(sqlx::FromRow)]
struct LinkRow {
    project_id: String,
    connection_id: String,
    integration_id: String,
    project_repository_id: String,
    repository_id: String,
    branch: Option<String>,
    external_id: Option<String>,
    slug: Option<String>,
    default_branch: Option<String>,
}

pub(super) async fn list(
    pool: &PgPool,
    org_id: &str,
    integrations: &[&str],
) -> Result<Value, sqlx::Error> {
    let rows = sqlx::query_as::<_, ProjectRow>(PROJECTS_SQL)
        .bind(org_id)
        .fetch_all(pool)
        .await?;
    let mut linked = if rows.is_empty() {
        HashMap::new()
    } else {
        linked_repositories(pool, org_id, integrations).await?
    };
    let projects: Vec<Value> = rows
        .into_iter()
        .map(|row| {
            let repositories = linked.remove(&row.id).unwrap_or_default();
            let mut project = project_dto(row);
            project["repositories"] = Value::Array(repositories);
            project
        })
        .collect();
    Ok(json!({ "projects": projects }))
}

/// `GET /projects/:id`: the org-scoped stored record only. Mirrors `#project`, which returns
/// the store's project without the linked repositories that the collection route adds.
pub(super) async fn get(
    pool: &PgPool,
    org_id: &str,
    id: &str,
) -> Result<Option<Value>, sqlx::Error> {
    // The route's pathSchema is a plain regex; a non-match is a 404 without a query.
    if !is_uuid(id) {
        return Ok(None);
    }
    let row = sqlx::query_as::<_, ProjectRow>(PROJECT_SQL)
        .bind(org_id)
        .bind(id)
        .fetch_optional(pool)
        .await?;
    Ok(row.map(|row| json!({ "project": project_dto(row) })))
}

#[cfg(test)]
#[derive(sqlx::FromRow)]
pub(super) struct ProjectModelSettings {
    pub id: String,
    pub org_id: String,
    pub model_scope: Option<String>,
    default_model_id: Option<String>,
    default_thinking_level: Option<String>,
    model_packs: Option<Value>,
    default_model_pack_id: Option<String>,
}

#[cfg(test)]
impl ProjectModelSettings {
    pub(super) fn take_models(&mut self) -> (Option<Value>, PackSet) {
        let packs = pack_set(
            self.model_packs.take(),
            self.default_model_pack_id.take(),
            self.default_model_id.take(),
            column_thinking_level(self.default_thinking_level.as_deref()),
        );
        let model = nullish(default_model(&packs).and_then(|model| model.get("modelId")));
        (model, packs)
    }
}

#[cfg(test)]
pub(super) async fn model_settings(
    pool: &PgPool,
    id: &str,
) -> Result<Option<ProjectModelSettings>, sqlx::Error> {
    sqlx::query_as(
        "SELECT id::text AS id, org_id, model_scope, default_model_id, default_thinking_level, \
         model_packs, default_model_pack_id FROM factory_projects WHERE id = $1::uuid",
    )
    .bind(id)
    .fetch_optional(pool)
    .await
}

pub(super) async fn create(
    pool: &PgPool,
    org: &str,
    user: &str,
    input: NewProject<'_>,
) -> Result<(String, Value), sqlx::Error> {
    let mut tx = pool.begin().await?;
    let row: ProjectRow = sqlx::query_as(concat!(
        "INSERT INTO factory_projects \
         (id, org_id, created_by, name, description, default_model_id, model_scope, \
          build_push_debounce_minutes, created_at, updated_at) \
         VALUES (gen_random_uuid(), $1, $2, $3, $4, $5, $6, 30, \
                 date_trunc('milliseconds', statement_timestamp()), \
                 date_trunc('milliseconds', statement_timestamp())) RETURNING ",
        project_columns!(),
    ))
    .bind(org)
    .bind(user)
    .bind(input.name)
    .bind(input.description)
    .bind(input.default_model_id)
    .bind(input.model_scope)
    .fetch_one(&mut *tx)
    .await?;
    sqlx::query(
        "INSERT INTO factory_intake_route_locks \
         (id, org_id, factory_project_id, locked_at, seeded_defaults, intake_order, \
          intake_order_origin, intake_evaluator) \
         VALUES (gen_random_uuid(), $1, $2, date_trunc('milliseconds', statement_timestamp()), \
                 '[]'::jsonb, '[]'::jsonb, 'explicit', 'intake-order')",
    )
    .bind(org)
    .bind(&row.id)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    let id = row.id.clone();
    Ok((id, json!({"project":project_dto(row)})))
}

pub(super) async fn update(
    pool: &PgPool,
    org_id: &str,
    id: &str,
    patch: ProjectPatch,
) -> Result<Option<Value>, sqlx::Error> {
    let mut transaction = pool.begin().await?;
    let Some(mut current) = sqlx::query_as::<_, ProjectRow>(concat!(
        "SELECT ",
        project_columns!(),
        " FROM factory_projects WHERE org_id = $1 AND id = $2::uuid FOR UPDATE",
    ))
    .bind(org_id)
    .bind(id)
    .fetch_optional(&mut *transaction)
    .await?
    else {
        return Ok(None);
    };

    let mut update = QueryBuilder::new(
        "UPDATE factory_projects SET updated_at = date_trunc('milliseconds', clock_timestamp())",
    );
    if let Some(name) = patch.name {
        update.push(", name = ").push_bind(name);
    }
    if let Some(description) = patch.description {
        update.push(", description = ").push_bind(description);
    }
    if let Some(scope) = patch.model_scope {
        update.push(", model_scope = ").push_bind(scope);
    }
    let column_level = column_thinking_level(current.default_thinking_level.as_deref());
    let models = if patch.packs.is_some() || patch.default_model_id.is_some() {
        let stored = pack_set(
            current.model_packs.take(),
            current.default_model_pack_id.take(),
            current.default_model_id.take(),
            column_level,
        );
        let current_level = default_model(&stored)
            .and_then(|first| first.get("thinkingLevel")?.as_str())
            .unwrap_or(column_level)
            .to_owned();
        let mut next = patch.packs.unwrap_or(stored);
        if let Some(model_id) = patch.default_model_id {
            replace_default_model(&mut next, &model_id, &current_level)?;
        }
        Some((next, current_level))
    } else {
        None
    };
    if let Some((next, current_level)) = &models {
        let first = default_model(next);
        update
            .push(", model_packs = ")
            .push_bind(&next.packs)
            .push(", default_model_pack_id = ")
            .push_bind(next.default_id.as_str())
            .push(", default_model_id = ")
            .push_bind(first.and_then(|model| model.get("modelId")?.as_str()))
            .push(", default_thinking_level = ")
            .push_bind(
                first
                    .and_then(|model| model.get("thinkingLevel")?.as_str())
                    .unwrap_or(current_level),
            );
    }
    let row = update
        .push(" WHERE id = ")
        .push_bind(id)
        .push("::uuid AND org_id = ")
        .push_bind(org_id)
        .push(" RETURNING ")
        .push(project_columns!())
        .build_query_as::<ProjectRow>()
        .fetch_one(&mut *transaction)
        .await?;
    transaction.commit().await?;
    Ok(Some(json!({ "project": project_dto(row) })))
}

pub(super) fn replace_default_model(
    set: &mut PackSet,
    model_id: &str,
    thinking_level: &str,
) -> Result<(), sqlx::Error> {
    let packs = set
        .packs
        .as_array_mut()
        .ok_or_else(|| sqlx::Error::Protocol("stored model packs are not an array".to_owned()))?;
    let Some(pack) = find_model_pack(packs.iter_mut(), set.default_id.as_str()) else {
        *set = legacy_pack_set(Some(model_id), thinking_level);
        return Ok(());
    };
    let models = pack
        .get_mut("models")
        .and_then(Value::as_array_mut)
        .ok_or_else(|| sqlx::Error::Protocol("stored pack models are not an array".to_owned()))?;
    let level = models
        .first()
        .and_then(|model| model.get("thinkingLevel")?.as_str())
        .unwrap_or(thinking_level);
    let first = json!({"modelId": model_id, "thinkingLevel": level});
    if let Some(slot) = models.first_mut() {
        *slot = first;
        let mut index = 0;
        models.retain(|item| {
            index += 1;
            index == 1 || item.get("modelId").and_then(Value::as_str) != Some(model_id)
        });
    } else {
        models.push(first);
    }
    Ok(())
}

// Matches `^[0-9a-fA-F]{8}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{12}$`.
// Byte length is checked first, so multi-byte input and trailing newlines are rejected.
pub(super) fn is_uuid(id: &str) -> bool {
    let bytes = id.as_bytes();
    bytes.len() == 36
        && bytes.iter().enumerate().all(|(index, byte)| match index {
            8 | 13 | 18 | 23 => *byte == b'-',
            _ => byte.is_ascii_hexdigit(),
        })
}

async fn linked_repositories(
    pool: &PgPool,
    org_id: &str,
    integrations: &[&str],
) -> Result<HashMap<String, Vec<Value>>, sqlx::Error> {
    // The route opens one handle per distinct integration, in first-seen order.
    let mut seen = HashSet::new();
    let integration_ids: Vec<String> = integrations
        .iter()
        .copied()
        .filter(|id| seen.insert(*id))
        .map(str::to_owned)
        .collect();
    let mut by_project: HashMap<String, Vec<Value>> = HashMap::new();
    if integration_ids.is_empty() {
        return Ok(by_project);
    }
    let links = sqlx::query_as::<_, LinkRow>(LINKS_SQL)
        .bind(org_id)
        .bind(integration_ids)
        .fetch_all(pool)
        .await?;
    for link in links {
        by_project.entry(link.project_id).or_default().push(json!({
            "projectRepositoryId": link.project_repository_id,
            "connectionId": link.connection_id,
            "integrationId": link.integration_id,
            "repositoryId": link.repository_id,
            "externalId": link.external_id,
            "slug": link.slug,
            "defaultBranch": link.default_branch,
            "branch": link.branch,
        }));
    }
    Ok(by_project)
}

pub(super) struct PackSet {
    pub packs: Value,
    pub default_id: Value,
}

impl PackSet {
    pub(super) const fn empty() -> Self {
        Self {
            packs: Value::Array(Vec::new()),
            default_id: Value::Null,
        }
    }

    #[cfg(test)]
    pub(super) fn for_person(
        packs: Option<Value>,
        default_id: Option<String>,
        model_id: &str,
        level: &str,
    ) -> Self {
        let packs = match packs {
            Some(packs) if !packs.is_null() => packs,
            _ => pack_set(None, None, Some(model_id.to_owned()), level).packs,
        };
        Self {
            packs,
            default_id: Value::String(
                default_id.unwrap_or_else(|| LEGACY_MODEL_PACK_ID.to_owned()),
            ),
        }
    }

    #[cfg(test)]
    fn default_pack(&self) -> Option<&Value> {
        self.packs
            .as_array()?
            .iter()
            .find(|pack| pack.get("id").and_then(Value::as_str) == self.default_id.as_str())
    }

    #[cfg(test)]
    pub(super) fn selected_pack(&self, pack_id: Option<&str>) -> Option<&Value> {
        pack_id
            .and_then(|id| {
                self.packs
                    .as_array()?
                    .iter()
                    .find(|pack| pack.get("id").and_then(Value::as_str) == Some(id))
            })
            .or_else(|| self.default_pack())
    }
}

#[cfg(test)]
pub(super) fn thinking_level(value: Option<String>) -> String {
    match value {
        Some(level) if THINKING_LEVELS.contains(&level.as_str()) => level,
        _ => column_thinking_level(None).to_owned(),
    }
}

pub(super) fn column_thinking_level(level: Option<&str>) -> &str {
    level
        .filter(|level| THINKING_LEVELS.contains(level))
        .unwrap_or(DEFAULT_THINKING_LEVEL)
}

fn project_dto(row: ProjectRow) -> Value {
    let column_level = column_thinking_level(row.default_thinking_level.as_deref());
    let packs = pack_set(
        row.model_packs,
        row.default_model_pack_id,
        row.default_model_id,
        column_level,
    );
    let first = default_model(&packs);
    let default_model_id = nullish(first.and_then(|m| m.get("modelId"))).unwrap_or(Value::Null);
    let default_thinking_level =
        nullish(first.and_then(|m| m.get("thinkingLevel"))).unwrap_or_else(|| json!(column_level));
    let model_scope = match row.model_scope.as_deref() {
        Some("factory") => "factory",
        Some("user") => "user",
        _ => "hybrid",
    };
    json!({
        "id": row.id,
        "orgId": row.org_id,
        "createdBy": row.created_by,
        "name": row.name,
        "description": row.description,
        "defaultModelId": default_model_id,
        "modelScope": model_scope,
        "defaultThinkingLevel": default_thinking_level,
        "modelPacks": packs.packs,
        "defaultModelPackId": packs.default_id,
        "sandboxWorkingDirectory": row.sandbox_working_directory,
        "sandboxSettings": row.sandbox_settings,
        "workspaceSetupCommand": row.workspace_setup_command,
        "activeTemplateId": row.active_template_id,
        "activeTemplateHeads": row.active_template_heads,
        "lastBuildId": row.last_build_id,
        "lastBuildHeads": row.last_build_heads,
        "lastBuildInputs": row.last_build_inputs,
        "lastBuildAttemptedAt": opt_iso(row.last_build_attempted_at),
        "lastPushBuildAt": opt_iso(row.last_push_build_at),
        "buildStartUncertain": row.build_start_uncertain.unwrap_or(false),
        "buildStartUncertainSince": opt_iso(row.build_start_uncertain_since),
        "buildOnPushEnabled": row.build_on_push_enabled.unwrap_or(false),
        "buildPushDebounceMinutes": row.build_push_debounce_minutes.unwrap_or(30),
        "createdAt": iso(row.created_at),
        "updatedAt": iso(row.updated_at),
    })
}

// Mirrors `toFactoryProject`: a truthy `model_packs` wins; otherwise the legacy
// `default_model_id` column yields a single "default" pack when it is non-empty.
pub(super) fn pack_set(
    model_packs: Option<Value>,
    default_pack_id: Option<String>,
    default_model_id: Option<String>,
    column_level: &str,
) -> PackSet {
    match model_packs.filter(truthy) {
        Some(packs) => PackSet {
            packs,
            default_id: default_pack_id.map_or(Value::Null, Value::String),
        },
        None => legacy_pack_set(default_model_id.as_deref(), column_level),
    }
}

pub(super) fn legacy_pack_set(model_id: Option<&str>, thinking_level: &str) -> PackSet {
    match model_id.filter(|id| !id.is_empty()) {
        Some(model_id) => PackSet {
            packs: json!([{
                "id": LEGACY_MODEL_PACK_ID,
                "name": LEGACY_MODEL_PACK_NAME,
                "models": [{ "modelId": model_id, "thinkingLevel": thinking_level }],
            }]),
            default_id: json!(LEGACY_MODEL_PACK_ID),
        },
        None => PackSet::empty(),
    }
}

// JS truthiness for a JSONB value: null, false, 0 and "" are falsy.
fn truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(flag) => *flag,
        Value::Number(number) => number.as_f64() != Some(0.0),
        Value::String(text) => !text.is_empty(),
        Value::Array(_) | Value::Object(_) => true,
    }
}

pub(super) fn default_model(set: &PackSet) -> Option<&Value> {
    let pack = resolve_model_selection(
        set.packs.as_array()?,
        set.default_id.as_str(),
        Some(StoredModelSelection::DefaultPack),
        None,
    )?;
    pack.get("models")?.as_array()?.first()
}

// `?? fallback`: a missing or JSON-null value takes the fallback.
fn nullish(value: Option<&Value>) -> Option<Value> {
    value.filter(|value| !value.is_null()).cloned()
}

// node-pg keeps the fraction as `1000 * parseFloat(".f")`, a double, and `Date` truncates it.
// `micros / 1e6` is the correctly rounded value of the same decimal, so the result matches.
fn iso(at: DateTime<Utc>) -> String {
    let micros = f64::from(at.timestamp_subsec_micros());
    let millis = (1000.0 * (micros / 1_000_000.0)).trunc() as u32;
    format!("{}.{millis:03}Z", at.format("%Y-%m-%dT%H:%M:%S"))
}

fn opt_iso(at: Option<DateTime<Utc>>) -> Value {
    at.map_or(Value::Null, |at| Value::String(iso(at)))
}
