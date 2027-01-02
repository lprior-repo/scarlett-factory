use std::sync::Arc;
use std::time::Duration;

use sqlx::postgres::{PgPool, PgRow, Postgres};
use sqlx::{Row, Transaction};
use tokio::sync::Semaphore;
use uuid::Uuid;

use super::execute::{Limits, MAX_CONCURRENT_QUERIES, MAX_RESULT_BYTES, run};
use super::{
    BoxFuture, RunApiError, InsightsStore, MAX_ROWS, Page, PageData, PageMeta, ProjectProvider,
    QueryHistory, QueryResult, RunRecords, SaveQueryInput, SavedQuery, Scope, timestamp,
};

const SAVED_COLUMNS: &str = "id, name, sql, (extract(epoch FROM created_at) * 1000000)::bigint AS created_at, (extract(epoch FROM updated_at) * 1000000)::bigint AS updated_at";

#[derive(Clone)]
pub struct PostgresInsightsStore {
    pool: PgPool,
    runs: Arc<dyn RunRecords>,
    slots: Arc<Semaphore>,
    limits: Limits,
}

impl PostgresInsightsStore {
    pub fn new(pool: PgPool, runs: Arc<dyn RunRecords>) -> Self {
        Self {
            pool,
            runs,
            slots: Arc::new(Semaphore::new(MAX_CONCURRENT_QUERIES)),
            limits: Limits {
                timeout: Duration::from_secs(10),
                max_rows: MAX_ROWS,
                max_bytes: MAX_RESULT_BYTES,
            },
        }
    }

    #[cfg(test)]
    pub fn with_limits(mut self, timeout: Duration, max_rows: usize) -> Self {
        self.limits.timeout = timeout;
        self.limits.max_rows = max_rows.clamp(1, MAX_ROWS);
        self
    }
}

pub struct PostgresProjects(pub PgPool);

impl ProjectProvider for PostgresProjects {
    fn resolve(&self, project_id: Uuid, org_id: String) -> BoxFuture<Result<Scope, RunApiError>> {
        let pool = self.0.clone();
        Box::pin(async move {
            let found: Option<String> = sqlx::query_scalar(
                "SELECT org_id FROM public.projects WHERE id = $1 AND org_id = $2",
            )
            .bind(project_id)
            .bind(&org_id)
            .fetch_optional(&pool)
            .await?;
            found
                .map(|org_id| Scope { org_id, project_id })
                .ok_or(RunApiError::ProjectNotFound)
        })
    }
}

async fn scoped<'a>(
    pool: &'a PgPool,
    scope: &Scope,
) -> Result<Transaction<'a, Postgres>, sqlx::Error> {
    let mut transaction = pool.begin().await?;
    sqlx::query(
        "SELECT set_config('scarlett.org_id', $1, true), set_config('scarlett.project_id', $2, true)",
    )
    .bind(&scope.org_id)
    .bind(scope.project_id.to_string())
    .execute(&mut *transaction)
    .await?;
    Ok(transaction)
}

impl InsightsStore for PostgresInsightsStore {
    fn list_queries(
        &self,
        scope: &Scope,
        page: Page,
    ) -> BoxFuture<Result<PageData<SavedQuery>, RunApiError>> {
        let (pool, scope) = (self.pool.clone(), scope.clone());
        Box::pin(async move {
            let mut transaction = scoped(&pool, &scope).await?;
            let rows = sqlx::query(&format!(
                "SELECT {SAVED_COLUMNS} FROM public.scarlett_api_saved_queries q
                 WHERE org = $1 AND project = $2 ORDER BY q.created_at, q.id LIMIT $3 OFFSET $4"
            ))
            .bind(scope.org_id)
            .bind(scope.project_id.to_string())
            .bind(i64::from(page.limit) + 1)
            .bind(i64::from(page.offset))
            .fetch_all(&mut *transaction)
            .await?;
            transaction.commit().await?;
            page_data(rows, page.limit as usize, saved_query)
        })
    }

    fn get_query(
        &self,
        scope: &Scope,
        id: &str,
    ) -> BoxFuture<Result<Option<SavedQuery>, RunApiError>> {
        let (pool, scope, id) = (self.pool.clone(), scope.clone(), id.to_owned());
        Box::pin(async move {
            let mut transaction = scoped(&pool, &scope).await?;
            let row = sqlx::query(&format!(
                "SELECT {SAVED_COLUMNS} FROM public.scarlett_api_saved_queries
                 WHERE id = $1 AND org = $2 AND project = $3"
            ))
            .bind(id)
            .bind(scope.org_id)
            .bind(scope.project_id.to_string())
            .fetch_optional(&mut *transaction)
            .await?;
            transaction.commit().await?;
            row.as_ref().map(saved_query).transpose()
        })
    }

    fn save_query(
        &self,
        scope: &Scope,
        input: SaveQueryInput,
    ) -> BoxFuture<Result<SavedQuery, RunApiError>> {
        let (pool, scope) = (self.pool.clone(), scope.clone());
        Box::pin(async move {
            let mut transaction = scoped(&pool, &scope).await?;
            let row = sqlx::query(&format!(
                "INSERT INTO public.scarlett_api_saved_queries (id, org, project, name, sql)
                 VALUES ($1, $2, $3, $4, $5) RETURNING {SAVED_COLUMNS}"
            ))
            .bind(Uuid::new_v4().to_string())
            .bind(scope.org_id)
            .bind(scope.project_id.to_string())
            .bind(input.name)
            .bind(input.sql)
            .fetch_one(&mut *transaction)
            .await?;
            transaction.commit().await?;
            saved_query(&row)
        })
    }

    fn update_query(
        &self,
        scope: &Scope,
        id: &str,
        input: SaveQueryInput,
    ) -> BoxFuture<Result<Option<SavedQuery>, RunApiError>> {
        let (pool, scope, id) = (self.pool.clone(), scope.clone(), id.to_owned());
        Box::pin(async move {
            let mut transaction = scoped(&pool, &scope).await?;
            let row = sqlx::query(&format!(
                "UPDATE public.scarlett_api_saved_queries SET name = $4, sql = $5, updated_at = now()
                 WHERE id = $1 AND org = $2 AND project = $3 RETURNING {SAVED_COLUMNS}"
            ))
            .bind(id)
            .bind(scope.org_id)
            .bind(scope.project_id.to_string())
            .bind(input.name)
            .bind(input.sql)
            .fetch_optional(&mut *transaction)
            .await?;
            transaction.commit().await?;
            row.as_ref().map(saved_query).transpose()
        })
    }

    fn delete_query(&self, scope: &Scope, id: &str) -> BoxFuture<Result<bool, RunApiError>> {
        let (pool, scope, id) = (self.pool.clone(), scope.clone(), id.to_owned());
        Box::pin(async move {
            let mut transaction = scoped(&pool, &scope).await?;
            let result = sqlx::query(
                "DELETE FROM public.scarlett_api_saved_queries
                 WHERE id = $1 AND org = $2 AND project = $3",
            )
            .bind(id)
            .bind(scope.org_id)
            .bind(scope.project_id.to_string())
            .execute(&mut *transaction)
            .await?;
            transaction.commit().await?;
            Ok(result.rows_affected() != 0)
        })
    }

    fn list_history(
        &self,
        scope: &Scope,
        page: Page,
    ) -> BoxFuture<Result<PageData<QueryHistory>, RunApiError>> {
        let (pool, scope) = (self.pool.clone(), scope.clone());
        Box::pin(async move {
            let mut transaction = scoped(&pool, &scope).await?;
            let rows = sqlx::query(
                "SELECT id, sql, (extract(epoch FROM h.timestamp) * 1000000)::bigint AS at, elapsed, row_count
                 FROM public.scarlett_api_query_history h WHERE org = $1 AND project = $2
                 ORDER BY h.timestamp DESC, h.id DESC LIMIT $3 OFFSET $4",
            )
            .bind(scope.org_id)
            .bind(scope.project_id.to_string())
            .bind(i64::from(page.limit) + 1)
            .bind(i64::from(page.offset))
            .fetch_all(&mut *transaction)
            .await?;
            transaction.commit().await?;
            page_data(rows, page.limit as usize, history)
        })
    }

    fn execute(&self, scope: &Scope, sql: &str) -> BoxFuture<Result<QueryResult, RunApiError>> {
        let (store, scope, sql) = (self.clone(), scope.clone(), sql.to_owned());
        Box::pin(async move {
            run(
                &store.pool,
                &store.slots,
                store.runs.as_ref(),
                &scope,
                &sql,
                store.limits,
            )
            .await
        })
    }

    fn record_history(
        &self,
        scope: &Scope,
        sql: &str,
        result: &QueryResult,
    ) -> BoxFuture<Result<(), RunApiError>> {
        let (pool, scope, sql) = (self.pool.clone(), scope.clone(), sql.to_owned());
        let (elapsed, row_count) = (result.elapsed, result.row_count);
        Box::pin(async move {
            let mut transaction = scoped(&pool, &scope).await?;
            sqlx::query(
                "INSERT INTO public.scarlett_api_query_history (id, org, project, sql, elapsed, row_count)
                 VALUES ($1, $2, $3, $4, $5, $6)",
            )
            .bind(Uuid::new_v4().to_string())
            .bind(scope.org_id)
            .bind(scope.project_id.to_string())
            .bind(sql)
            .bind(elapsed)
            .bind(i64::try_from(row_count).unwrap_or(i64::MAX))
            .execute(&mut *transaction)
            .await?;
            transaction.commit().await?;
            Ok(())
        })
    }
}

fn page_data<T>(
    rows: Vec<PgRow>,
    limit: usize,
    decode: fn(&PgRow) -> Result<T, RunApiError>,
) -> Result<PageData<T>, RunApiError> {
    let has_more = rows.len() > limit;
    let data = rows
        .iter()
        .take(limit)
        .map(decode)
        .collect::<Result<Vec<_>, _>>()?;
    Ok(PageData {
        data,
        meta: PageMeta { has_more },
    })
}

fn stored_time(row: &PgRow, column: &str) -> Result<String, RunApiError> {
    jiff::Timestamp::from_microsecond(row.try_get(column)?)
        .map(timestamp)
        .map_err(|_| RunApiError::Internal("a stored time is out of range".into()))
}

fn saved_query(row: &PgRow) -> Result<SavedQuery, RunApiError> {
    Ok(SavedQuery {
        id: row.try_get("id")?,
        name: row.try_get("name")?,
        sql: row.try_get("sql")?,
        created_at: stored_time(row, "created_at")?,
        updated_at: stored_time(row, "updated_at")?,
    })
}

fn history(row: &PgRow) -> Result<QueryHistory, RunApiError> {
    Ok(QueryHistory {
        id: row.try_get("id")?,
        sql: row.try_get("sql")?,
        timestamp: stored_time(row, "at")?,
        elapsed: row.try_get("elapsed")?,
        row_count: row.try_get::<i64, _>("row_count")?.max(0).unsigned_abs(),
    })
}
