use super::*;
use chrono::{DateTime, Utc};
use sqlx::types::Json as SqlJson;

#[derive(Serialize)]
struct WorkflowListItem {
    name: String,
    slug: String,
    filename: String,
    workflow_version_id: String,
    last_run: Option<LastRun>,
    schedule: Option<Schedule>,
}

#[derive(Serialize)]
struct LastRun {
    ran_at: DateTime<Utc>,
}

#[derive(Serialize)]
struct Schedule {
    expression: String,
    next_run: Option<DateTime<Utc>>,
}

#[derive(sqlx::FromRow)]
struct WorkflowListRow {
    name: String,
    slug: String,
    filename: String,
    version: Vec<u8>,
    ran_at: Option<DateTime<Utc>>,
    expression: Option<String>,
    next_fire: Option<i64>,
}

pub(super) async fn list_workflows(
    State(state): State<AppState>,
    parts: Parts,
    Query(page): Query<PageParams>,
) -> Result<Response, ApiError> {
    let scope = state.authority.authorize(&parts).await?.scope();
    let rows = sqlx::query_as::<_, WorkflowListRow>(
        "WITH latest AS ( \
           SELECT DISTINCT ON (workflow_slug) workflow_name AS name, workflow_slug AS slug, \
                  entrypoint AS filename, workflow_version_id AS version \
           FROM public.scarlett_api_workflow_versions WHERE org=$1 AND project_id=$2 \
           ORDER BY workflow_slug, created_at DESC, workflow_version_id DESC \
         ), page AS (SELECT * FROM latest ORDER BY name, slug LIMIT $3 OFFSET $4) \
         SELECT p.*, latest_run.ran_at, schedule.expression, schedule.next_fire \
         FROM page p \
         LEFT JOIN LATERAL (SELECT n.created_at AS ran_at \
           FROM public.scarlett_api_run_definitions d JOIN public.scarlett_api_runs n \
             ON n.org=d.org AND n.project_id=d.project_id::text AND n.run_id=d.native_run_id \
             AND n.request_digest=d.request_digest \
           WHERE d.org=$1 AND d.project_id=$2 AND d.workflow_slug=p.slug \
             AND d.started_at IS NOT NULL ORDER BY n.created_at DESC,d.run_id DESC LIMIT 1 \
         ) latest_run ON true \
         LEFT JOIN LATERAL (SELECT s.cron AS expression, \
           CASE WHEN s.status='active' THEN s.next_fire_at END AS next_fire \
           FROM public.scarlett_schedules s \
           WHERE s.org_id=$1 AND s.project_id=$2 AND s.target->>'type'='workflow' \
             AND s.target->>'workflowId' IN (p.slug,p.name) AND s.cron<>'' \
             AND s.status IN ('active','paused') \
           ORDER BY next_fire NULLS LAST,s.id LIMIT 1 \
         ) schedule ON true ORDER BY p.name,p.slug",
    )
    .bind(scope.org())
    .bind(scope.project())
    .bind(i64::try_from(page.limit() + 1).map_err(workflow_read_error)?)
    .bind(i64::try_from(page.offset()).map_err(workflow_read_error)?)
    .fetch_all(&state.pool).await.map_err(workflow_read_error)?;
    let has_more = rows.len() > page.limit();
    let data = rows.into_iter().take(page.limit()).map(WorkflowListRow::item)
        .collect::<Result<Vec<_>, _>>()?;
    Ok(Json(json!({"data":data,"pagination":{"has_more":has_more}})).into_response())
}

impl WorkflowListRow {
    fn item(self) -> Result<WorkflowListItem, ApiError> {
        let version = versions::WorkflowVersionId::try_from(self.version.as_slice())
            .map_err(workflow_read_error)?;
        let next_run = self.next_fire.map(|millis| {
            DateTime::from_timestamp_millis(millis).ok_or_else(|| workflow_read_error("invalid schedule timestamp"))
        }).transpose()?;
        Ok(WorkflowListItem {
            name: self.name,
            slug: self.slug,
            filename: self.filename,
            workflow_version_id: version.to_string(),
            last_run: self.ran_at.map(|ran_at| LastRun { ran_at }),
            schedule: self.expression.map(|expression| Schedule { expression, next_run }),
        })
    }
}

fn workflow_read_error(_: impl fmt::Display) -> ApiError {
    ApiError::without_code(StatusCode::INTERNAL_SERVER_ERROR, "Workflow read failed.")
}

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct WorkflowConfiguration {
    #[serde(default)]
    workflow: WorkflowMetadata,
    #[serde(default)]
    run: BTreeMap<String, toml::Value>,
}

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct WorkflowMetadata {
    description: Option<String>,
    #[serde(default)]
    metadata: BTreeMap<String, String>,
}

#[derive(Serialize)]
struct WorkflowDetail {
    name: String,
    slug: String,
    description: String,
    filename: String,
    workflow_version_id: String,
    settings: WorkflowSettings,
    graph: String,
}

#[derive(Serialize)]
struct WorkflowSettings {
    project: Value,
    workflow: Value,
    environments: BTreeMap<String, Value>,
    run: BTreeMap<String, toml::Value>,
}

pub(super) async fn retrieve_workflow(
    State(state): State<AppState>,
    parts: Parts,
    Path(name): Path<String>,
) -> Result<Response, ApiError> {
    let scope = state.authority.authorize(&parts).await?.scope();
    let summary = definitions::workflow(&state.pool, &scope, &name).await.map_err(|error| match error {
        DefinitionError::WorkflowNotFound(_) => ApiError::without_code(StatusCode::NOT_FOUND, "Workflow not found."),
        other => definition_error(other),
    })?;
    let version = versions::get(&state.pool, &scope, summary.workflow_version_id).await
        .map_err(|error| definition_error(DefinitionError::Version(error)))?;
    let bundle: WorkflowVersion = serde_json::from_slice(&version.canonical_bytes).map_err(workflow_read_error)?;
    let configuration_file = match bundle.entrypoint.rsplit_once('/') {
        Some((directory, _)) => format!("{directory}/workflow.toml"),
        None => "workflow.toml".to_owned(),
    };
    let config = match bundle.files.get(&configuration_file) {
        Some(source) => toml::from_str(source).map_err(|_| ApiError::new(
            StatusCode::UNPROCESSABLE_ENTITY, "workflow_settings_invalid", "Invalid workflow.toml settings."))?,
        None => WorkflowConfiguration::default(),
    };
    let (project, environments) = settings_from_project(&state.pool, &scope).await?;
    let workflow = json!({"name":summary.name,"description":config.workflow.description,
        "graph":summary.filename,"metadata":config.workflow.metadata});
    let mut run = config.run;
    extend_run_settings(&summary.graph, &mut run)?;
    Ok(Json(WorkflowDetail {
        name: summary.name, slug: summary.slug, description: config.workflow.description.unwrap_or_default(),
        filename: summary.filename, workflow_version_id: summary.workflow_version_id.to_string(),
        settings: WorkflowSettings { project, workflow, environments, run }, graph: summary.graph,
    }).into_response())
}

fn extend_run_settings(graph: &str, run: &mut BTreeMap<String, toml::Value>) -> Result<(), ApiError> {
    let document = scarlett_flow::yaml_guard::parse(graph).map_err(workflow_read_error)?;
    for (source, field) in [("goal","goal"), ("inputs","inputs"), ("pull_request","pull_request")] {
        if let Some(value) = document.value.get(source).filter(|value| !value.is_null()) {
            run.insert(field.to_owned(), toml::Value::try_from(value).map_err(workflow_read_error)?);
        }
    }
    Ok(())
}

async fn settings_from_project(pool: &PgPool, scope: &ProjectScope) -> Result<(Value, BTreeMap<String, Value>), ApiError> {
    let names = sqlx::query_as::<_, (String, Option<String>)>(
        "SELECT name,description FROM projects WHERE org_id=$1 AND id=$2",
    ).bind(scope.org()).bind(scope.project()).fetch_optional(pool).await.map_err(workflow_read_error)?;
    let project = names.map_or_else(|| json!({"name":null,"description":null,"metadata":{}}),
        |(name, description)| json!({"name":name,"description":description,"metadata":{}}));
    let rows = sqlx::query_as::<_, (String, SqlJson<Value>)>(
        "SELECT id,jsonb_build_object('provider',provider,'allow_local',allow_local,'cwd',cwd, \
           'image',jsonb_build_object('docker',image_docker,'dockerfile',image_dockerfile_inline), \
           'resources',jsonb_build_object('cpu',resources_cpu,'memory',resources_memory,'disk',resources_disk), \
           'network',jsonb_build_object('mode',network_mode,'allow',network_allow_json), \
           'lifecycle',jsonb_build_object('preserve',lifecycle_preserve,'stop_on_terminal',lifecycle_stop_on_terminal,'auto_stop',lifecycle_auto_stop), \
           'labels',labels_json) \
         FROM scarlett_api_environments WHERE org_id=$1 AND project_id=$2 ORDER BY id LIMIT 101",
    ).bind(scope.org()).bind(scope.project().to_string()).fetch_all(pool).await.map_err(workflow_read_error)?;
    if rows.len() > 100 {
        return Err(workflow_read_error("environment settings exceed the response limit"));
    }
    Ok((project, rows.into_iter().map(|(id, settings)| (id, settings.0)).collect()))
}

pub(super) async fn list_workflow_runs(
    State(state): State<AppState>,
    parts: Parts,
    Path(name): Path<String>,
    Query(page): Query<PageParams>,
) -> Result<Response, ApiError> {
    let actor = state.authority.authorize(&parts).await?;
    let summary = definitions::workflow(&state.pool, &actor.scope(), &name)
        .await
        .map_err(|error| match error {
            DefinitionError::WorkflowNotFound(_) => {
                ApiError::without_code(StatusCode::NOT_FOUND, "Workflow not found.")
            }
            other => definition_error(other),
        })?;
    let (runs, has_more) = state
        .runs
        .runs(
            actor.scope(),
            summary.slug.clone(),
            page.limit(),
            page.offset(),
        )
        .await
        .map_err(definition_error)?;
    let data: Vec<_> = runs.iter().map(RunResponse::from_run).collect();
    Ok(Json(json!({
        "data": data,
        "meta": { "has_more": has_more },
    }))
    .into_response())
}
