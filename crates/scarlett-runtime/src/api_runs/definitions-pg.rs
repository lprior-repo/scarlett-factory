use std::future::Future;
use std::pin::Pin;

use sqlx::{Connection, PgPool, Row};

use super::definitions::{
    CreatedRun, DefinitionError, PreparedDefinition, Principal, RunDefinitions, RunIntent,
    StoredDefinition, Ulid, decode_definition, store_definition,
};
use super::versions::ProjectScope;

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

async fn validate_parent(
    connection: &mut sqlx::PgConnection,
    scope: &ProjectScope,
    run_id: Ulid,
    parent_id: Ulid,
) -> Result<(), DefinitionError> {
    if run_id == parent_id {
        return Err(DefinitionError::InvalidParent(
            "A run cannot be its own parent.".to_owned(),
        ));
    }
    let mut current = parent_id;
    let mut seen = std::collections::BTreeSet::new();
    for _ in 0..64 {
        if !seen.insert(current) {
            return Err(DefinitionError::InvalidParent(
                "Parent link would create a cycle.".to_owned(),
            ));
        }
        let row = sqlx::query(
            "SELECT parent_id FROM public.scarlett_api_run_definitions
             WHERE org = $1 AND project_id = $2 AND run_id = $3",
        )
        .bind(scope.org())
        .bind(scope.project())
        .bind(current.to_string())
        .fetch_optional(&mut *connection)
        .await?
        .ok_or(DefinitionError::ParentNotFound(current))?;
        let parent: Option<String> = row.try_get("parent_id")?;
        let Some(parent) = parent else {
            return Ok(());
        };
        current = parent.parse().map_err(|error| {
            DefinitionError::RunPort(format!("invalid stored parent id: {error}"))
        })?;
        if current == run_id {
            return Err(DefinitionError::InvalidParent(
                "Parent link would create a cycle.".to_owned(),
            ));
        }
    }
    Err(DefinitionError::InvalidParent(
        "parent chain exceeds 64 runs".to_owned(),
    ))
}

impl RunDefinitions for PgRunDefinitions {
    fn create<'a>(
        &'a self,
        scope: ProjectScope,
        definition: PreparedDefinition,
        _intent: RunIntent,
        principal: Principal,
    ) -> Pin<Box<dyn Future<Output = Result<CreatedRun, DefinitionError>> + Send + 'a>> {
        Box::pin(async move {
            let mut connection = self.pool.acquire().await?;
            let mut transaction = connection.begin().await?;
            if let Some(parent_id) = definition.parent_id {
                validate_parent(&mut transaction, &scope, definition.run_id, parent_id).await?;
            }
            let created_at =
                store_definition(&mut transaction, &scope, &definition, &principal).await?;
            transaction.commit().await?;
            Ok(CreatedRun::submitted(&definition, principal, created_at))
        })
    }

    fn runs<'a>(
        &'a self,
        scope: ProjectScope,
        workflow_slug: String,
        limit: usize,
        offset: usize,
    ) -> Pin<
        Box<dyn Future<Output = Result<(Vec<CreatedRun>, bool), DefinitionError>> + Send + 'a>,
    > {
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

