use chrono::{DateTime, SecondsFormat, Utc};
use serde_json::Value;
use sqlx::{FromRow, PgPool, Postgres, Transaction};
use std::time::Duration;
use uuid::Uuid;

use super::{
    cursor::{ModelKey, RunKey},
    query::Query,
};

#[derive(Debug, FromRow)]
pub(super) struct SummaryRow {
    pub(super) total_runs: i64,
    pub(super) priced_runs: i64,
    pub(super) known_spend: Option<i64>,
    pub(super) complete: bool,
}

#[derive(Debug, FromRow)]
struct BudgetRow {
    goal_id: Option<String>,
    tier: String,
    unit: String,
    period: String,
    limit_amount: i64,
}

#[derive(Debug, FromRow)]
pub(super) struct ModelRow {
    pub(super) provider: String,
    pub(super) model: String,
    pub(super) calls: i64,
    pub(super) priced_calls: i64,
    pub(super) known_spend: Option<i64>,
    pub(super) complete: bool,
}

#[derive(Debug, FromRow)]
pub(super) struct RunRow {
    pub(super) run_id: String,
    pub(super) work_item_id: String,
    pub(super) status: String,
    pub(super) started_at: Option<i64>,
    pub(super) ended_at: Option<i64>,
    pub(super) cursor_at: DateTime<Utc>,
    pub(super) models: Value,
    pub(super) total_calls: i64,
    pub(super) priced_calls: i64,
    pub(super) known_spend: Option<i64>,
    pub(super) complete: bool,
}

pub(super) struct Summary {
    pub(super) row: SummaryRow,
    pub(super) limits: Vec<Value>,
}

pub(super) struct Models {
    pub(super) rows: Vec<ModelRow>,
    pub(super) next: Option<ModelKey>,
}

pub(super) struct Runs {
    pub(super) rows: Vec<RunRow>,
    pub(super) next: Option<RunKey>,
}

pub(super) fn timed_out(error: &sqlx::Error) -> bool {
    match error {
        sqlx::Error::PoolTimedOut => true,
        sqlx::Error::Database(database) => {
            database.code().is_some_and(|code| code == "57014")
        }
        _ => false,
    }
}

fn invalid_data(message: &'static str) -> sqlx::Error {
    sqlx::Error::Protocol(message.into())
}

fn limit(value: usize) -> Result<i64, sqlx::Error> {
    i64::try_from(value.saturating_add(1)).map_err(|_| invalid_data("cost page limit overflow"))
}

async fn read_tx(pool: &PgPool) -> Result<Transaction<'_, Postgres>, sqlx::Error> {
    let mut tx = tokio::time::timeout(Duration::from_secs(5), pool.begin())
        .await
        .map_err(|_| sqlx::Error::PoolTimedOut)??;
    sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ, READ ONLY")
        .execute(&mut *tx)
        .await?;
    sqlx::query("SET LOCAL statement_timeout = '4s'")
        .execute(&mut *tx)
        .await?;
    Ok(tx)
}

fn budget_limit(row: BudgetRow, from: DateTime<Utc>, to: DateTime<Utc>) -> Option<Value> {
    let at = jiff::Timestamp::new(from.timestamp(), from.timestamp_subsec_nanos()).ok()?;
    let (start, end) = scarlett_runtime::pg::cost_control::period_bounds(&row.period, at).ok()?;
    let start = DateTime::from_timestamp(start.as_second(), start.subsec_nanosecond())?;
    let end = DateTime::from_timestamp(end.as_second(), end.subsec_nanosecond())?;
    if start >= to || end <= from {
        return None;
    }
    Some(serde_json::json!({
        "goalId": row.goal_id,
        "tier": row.tier,
        "period": {
            "from": start.to_rfc3339_opts(SecondsFormat::AutoSi, true),
            "to": end.to_rfc3339_opts(SecondsFormat::AutoSi, true)
        },
        "unit": row.unit,
        "limit": row.limit_amount.to_string(),
        "spent": Value::Null,
        "remaining": Value::Null,
        "state": "unknown"
    }))
}

pub(super) async fn summary(
    pool: &PgPool,
    org: &str,
    project: Uuid,
    query: &Query,
) -> Result<Summary, sqlx::Error> {
    let project = project.to_string();
    let mut tx = read_tx(pool).await?;
    let row = sqlx::query_as::<_, SummaryRow>(
        r#"WITH attempts AS (
             SELECT t.pending_start_id,t.work_item_generation,t.attempt_ordinal,
                    bool_and(t.actual_microusd IS NOT NULL) AS complete,
                    sum(t.actual_microusd) AS known_spend
             FROM factory_work_item_funding_tickets t
             WHERE t.org_id=$1 AND t.factory_project_id=$2
               AND t.created_at>=$3 AND t.created_at<$4
             GROUP BY t.pending_start_id,t.work_item_generation,t.attempt_ordinal
           )
           SELECT count(*)::bigint AS total_runs,
                  count(*) FILTER (WHERE complete)::bigint AS priced_runs,
                  coalesce(sum(known_spend) FILTER (WHERE complete),0)::bigint AS known_spend,
                  coalesce(bool_and(complete),true) AS complete
           FROM attempts"#,
    )
    .bind(org)
    .bind(&project)
    .bind(query.from)
    .bind(query.to)
    .fetch_one(&mut *tx)
    .await?;
    let budgets = sqlx::query_as::<_, BudgetRow>(
        "SELECT goal_id,tier,unit,period,limit_amount FROM factory_cost_budgets \
         WHERE org_id=$1 AND project_id=$2::uuid ORDER BY goal_id NULLS FIRST,tier,period,unit,id",
    )
    .bind(org)
    .bind(&project)
    .fetch_all(&mut *tx)
    .await?;
    tx.commit().await?;
    let limits = budgets
        .into_iter()
        .filter_map(|row| budget_limit(row, query.from, query.to))
        .collect();
    Ok(Summary { row, limits })
}

pub(super) async fn models(
    pool: &PgPool,
    org: &str,
    project: Uuid,
    query: &Query,
    before: Option<ModelKey>,
) -> Result<Models, sqlx::Error> {
    let project = project.to_string();
    let cursor_provider = before.as_ref().map(|key| key.provider.clone());
    let cursor_model = before.as_ref().map(|key| key.model.clone());
    let mut tx = read_tx(pool).await?;
    let mut rows = sqlx::query_as::<_, ModelRow>(
        r#"SELECT provider,model,count(*)::bigint AS calls,
                  count(actual_microusd)::bigint AS priced_calls,
                  sum(actual_microusd)::bigint AS known_spend,
                  bool_and(actual_microusd IS NOT NULL) AS complete
           FROM factory_work_item_funding_tickets
           WHERE org_id=$1 AND factory_project_id=$2
             AND created_at>=$3 AND created_at<$4
             AND ($5::text IS NULL OR provider=$5)
             AND ($6::text IS NULL OR (provider,model)>($6::text,$7::text))
           GROUP BY provider,model ORDER BY provider,model LIMIT $8"#,
    )
    .bind(org)
    .bind(&project)
    .bind(query.from)
    .bind(query.to)
    .bind(query.provider.as_deref())
    .bind(cursor_provider)
    .bind(cursor_model)
    .bind(limit(query.limit)?)
    .fetch_all(&mut *tx)
    .await?;
    tx.commit().await?;
    let more = rows.len() > query.limit;
    rows.truncate(query.limit);
    let next = rows.last().filter(|_| more).map(|row| ModelKey {
        provider: row.provider.clone(),
        model: row.model.clone(),
    });
    Ok(Models { rows, next })
}

pub(super) async fn runs(
    pool: &PgPool,
    org: &str,
    project: Uuid,
    query: &Query,
    before: Option<RunKey>,
) -> Result<Runs, sqlx::Error> {
    let project = project.to_string();
    let cursor_created = before
        .as_ref()
        .map(|key| DateTime::parse_from_rfc3339(&key.created_at))
        .transpose()
        .map_err(|_| invalid_data("invalid run cursor timestamp"))?
        .map(|value| value.with_timezone(&Utc));
    let cursor_run = before.as_ref().map(|key| key.run_id.clone());
    let mut tx = read_tx(pool).await?;
    let mut rows = sqlx::query_as::<_, RunRow>(
        r#"WITH scoped_runs AS (
             SELECT r.*,coalesce(to_timestamp(r.started_at::float8/1000.0),r.created_at) AS cursor_at,
                    CASE
                      WHEN r.end_reason IS NULL THEN 'running'
                      WHEN r.end_reason IN ('complete','completed') THEN 'success'
                      WHEN r.end_reason='error' THEN 'failed'
                      WHEN r.end_reason IN ('interrupted','aborted') THEN 'halted'
                      WHEN r.end_reason='cancelled' THEN 'cancelled'
                      ELSE 'halted'
                    END AS status
             FROM factory_open_runs r
             WHERE r.org_id=$1 AND r.factory_project_id=$2
               AND coalesce(to_timestamp(r.started_at::float8/1000.0),r.created_at)>=$3
               AND coalesce(to_timestamp(r.started_at::float8/1000.0),r.created_at)<$4
           ), page AS (
             SELECT * FROM scoped_runs
             WHERE ($5::text IS NULL OR status=$5)
               AND ($6::timestamptz IS NULL OR (cursor_at,kickoff_id)>($6::timestamptz,$7::text))
             ORDER BY cursor_at,kickoff_id LIMIT $8
           ), calls AS (
             SELECT p.kickoff_id,p.work_item_id,p.status,p.started_at,p.ended_at,p.cursor_at,
                    t.ticket_id,t.model,t.actual_microusd
             FROM page p
             LEFT JOIN factory_pending_starts s
               ON s.org_id=p.org_id AND s.factory_project_id=p.factory_project_id
              AND s.binding_id=p.binding_id
              AND p.kickoff_id~('^factory-kickoff:'||s.id::text||':[1-9][0-9]{0,9}$')
             LEFT JOIN factory_work_item_funding_tickets t
               ON t.pending_start_id=s.id AND t.org_id=p.org_id
              AND t.factory_project_id=p.factory_project_id
              AND t.work_item_id=p.work_item_id
              AND t.attempt_ordinal=substring(p.kickoff_id from ':([0-9]+)$')::bigint
              AND t.created_at>=$3 AND t.created_at<$4
           )
           SELECT kickoff_id AS run_id,work_item_id,status,started_at,ended_at,cursor_at,
                  coalesce(jsonb_agg(DISTINCT model ORDER BY model)
                    FILTER (WHERE model IS NOT NULL),'[]'::jsonb) AS models,
                  count(ticket_id)::bigint AS total_calls,
                  count(actual_microusd)::bigint AS priced_calls,
                  sum(actual_microusd)::bigint AS known_spend,
                  (count(ticket_id)>0 AND bool_and(actual_microusd IS NOT NULL)) AS complete
           FROM calls
           GROUP BY kickoff_id,work_item_id,status,started_at,ended_at,cursor_at
           ORDER BY cursor_at,kickoff_id"#,
    )
    .bind(org)
    .bind(&project)
    .bind(query.from)
    .bind(query.to)
    .bind(query.status.as_deref())
    .bind(cursor_created)
    .bind(cursor_run)
    .bind(limit(query.limit)?)
    .fetch_all(&mut *tx)
    .await?;
    tx.commit().await?;
    let more = rows.len() > query.limit;
    rows.truncate(query.limit);
    let next = rows.last().filter(|_| more).map(|row| RunKey {
        created_at: row.cursor_at.to_rfc3339_opts(SecondsFormat::AutoSi, true),
        run_id: row.run_id.clone(),
    });
    Ok(Runs { rows, next })
}
