use std::future::Future;
use std::pin::Pin;

use serde_json::{Value, json};
use sqlx::{PgPool, Row};

use super::definitions::{
    CreatedRun, DefinitionError, PreparedDefinition, Principal, RunDefinitions, RunIntent,
    StoredDefinition, Ulid, decode_definition, get, store_definition,
};
use super::versions::ProjectScope;
use super::{ApiRunError, Identity, Parent, Scope, Start};

impl StoredDefinition {
    fn created_run(&self) -> CreatedRun {
        let definition = PreparedDefinition {
            run_id: self.run_id,
            workflow_version_id: self.workflow_version_id,
            workflow_name: self.workflow_name.clone(),
            workflow_slug: self.workflow_slug.clone(),
            entrypoint: self.entrypoint.clone(),
            source: self.source.clone(),
            graph_name: self.graph_name.clone(),
            node_count: self.node_count,
            edge_count: self.edge_count,
            title: self.title.clone(),
            goal: self.goal.clone(),
            target: self.target.clone(),
            environment_id: self.environment_id.clone(),
            parent_id: self.parent_id,
            labels: self.labels.clone(),
        };
        CreatedRun::submitted(&definition, self.created_by.clone(), self.created_at)
    }
}

#[derive(Clone)]
pub struct PgRunDefinitions {
    pool: PgPool,
}

impl PgRunDefinitions {
    #[must_use]
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }
}

fn context_of(definition: &PreparedDefinition, intent: &RunIntent) -> Value {
    json!({
        "goal": definition.goal,
        "target": definition.target,
        "environment_id": definition.environment_id,
        "args": intent.args,
    })
}

fn settings_of(definition: &PreparedDefinition) -> Value {
    json!({
        "workflow_version_id": definition.workflow_version_id.to_string(),
        "workflow_name": definition.workflow_name,
        "workflow_slug": definition.workflow_slug,
        "entrypoint": definition.entrypoint,
        "graph_name": definition.graph_name,
        "node_count": definition.node_count,
        "edge_count": definition.edge_count,
    })
}

fn start_of(definition: &PreparedDefinition, intent: &RunIntent) -> Start {
    Start {
        identity: Identity::Ulid(definition.run_id.0),
        source: definition.source.clone(),
        context: context_of(definition, intent),
        title: definition.title.clone(),
        parent: definition.parent_id.map(|id| Parent::Ulid(id.0)),
        labels: json!(definition.labels),
        settings: settings_of(definition),
        alias: None,
    }
}

fn run_error(error: ApiRunError, definition: &PreparedDefinition) -> DefinitionError {
    match error {
        ApiRunError::Invalid(field) => DefinitionError::UnusableVersion(
            definition.workflow_version_id,
            format!("run start rejected its {field}"),
        ),
        ApiRunError::TooLarge(field) => DefinitionError::UnusableVersion(
            definition.workflow_version_id,
            format!("run {field} exceeds the run store limit"),
        ),
        ApiRunError::NotFound => {
            DefinitionError::ParentNotFound(definition.parent_id.unwrap_or(definition.run_id))
        }
        ApiRunError::Conflict | ApiRunError::Cycle => {
            DefinitionError::AlreadyExists(definition.run_id)
        }
        ApiRunError::Database(reason) => DefinitionError::Database(sqlx::Error::Protocol(reason)),
        ApiRunError::Unavailable(reason) => {
            DefinitionError::RunPort(format!("run start unavailable: {reason}"))
        }
        other => DefinitionError::RunPort(format!("run start failed: {other}")),
    }
}

pub(crate) async fn start_native_run(
    pool: &PgPool,
    scope: &ProjectScope,
    definition: &PreparedDefinition,
    intent: &RunIntent,
    principal: &Principal,
) -> Result<i64, DefinitionError> {
    match get(pool, scope, definition.run_id).await {
        Ok(_) => return Err(DefinitionError::AlreadyExists(definition.run_id)),
        Err(DefinitionError::NotFound(_)) => {}
        Err(error) => return Err(error),
    }
    let run_scope = Scope::new(scope.org(), scope.project().to_string())
        .map_err(|error| DefinitionError::RunPort(error.to_string()))?;
    let run = super::start(pool, &run_scope, start_of(definition, intent))
        .await
        .map_err(|error| run_error(error, definition))?;
    let mut connection = pool.acquire().await?;
    store_definition(&mut connection, scope, definition, principal).await?;
    Ok(run.created_at.timestamp())
}

impl RunDefinitions for PgRunDefinitions {
    fn create<'a>(
        &'a self,
        scope: ProjectScope,
        definition: PreparedDefinition,
        intent: RunIntent,
        principal: Principal,
    ) -> Pin<Box<dyn Future<Output = Result<CreatedRun, DefinitionError>> + Send + 'a>> {
        Box::pin(async move {
            let created_at =
                start_native_run(&self.pool, &scope, &definition, &intent, &principal).await?;
            Ok(CreatedRun::submitted(&definition, principal, created_at))
        })
    }

    fn runs<'a>(
        &'a self,
        scope: ProjectScope,
        workflow_slug: String,
        limit: usize,
        offset: usize,
    ) -> Pin<Box<dyn Future<Output = Result<(Vec<CreatedRun>, bool), DefinitionError>> + Send + 'a>>
    {
        Box::pin(async move {
            let limit = limit.clamp(1, 100);
            let rows = sqlx::query(
                "SELECT d.run_id, d.workflow_version_id, d.workflow_name, d.workflow_slug,
                        d.entrypoint, d.source, d.graph_name, d.node_count, d.edge_count,
                        d.title, d.goal, d.target, d.environment_id, d.parent_id, d.labels,
                        d.created_by, EXTRACT(EPOCH FROM d.created_at)::BIGINT AS created_at,
                        (SELECT count(*) FROM public.scarlett_api_run_definitions c
                         WHERE c.org = d.org AND c.project_id = d.project_id
                           AND c.parent_id = d.run_id) AS children_count
                 FROM public.scarlett_api_run_definitions d
                 WHERE d.org = $1 AND d.project_id = $2 AND d.workflow_slug = $3
                 ORDER BY d.created_at DESC, d.run_id DESC
                 LIMIT $4 OFFSET $5",
            )
            .bind(scope.org())
            .bind(scope.project())
            .bind(workflow_slug)
            .bind(i64::try_from(limit + 1).unwrap_or(i64::MAX))
            .bind(i64::try_from(offset).unwrap_or(i64::MAX))
            .fetch_all(&self.pool)
            .await?;
            let has_more = rows.len() > limit;
            let runs = rows
                .into_iter()
                .take(limit)
                .map(|row| {
                    let children_count = row.try_get::<i64, _>("children_count")?;
                    let definition = decode_definition(row)?;
                    let mut run = definition.created_run();
                    run.children_count = u64::try_from(children_count).unwrap_or(u64::MAX);
                    Ok(run)
                })
                .collect::<Result<Vec<_>, DefinitionError>>()?;
            Ok((runs, has_more))
        })
    }
}
