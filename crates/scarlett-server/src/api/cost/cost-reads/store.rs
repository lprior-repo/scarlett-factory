use chrono::{DateTime, SecondsFormat, Utc};
use scarlett_runtime::pg::cost_control::{CostBudget, CostError};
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
    pub(super) input_tokens: Option<i64>,
    pub(super) output_tokens: Option<i64>,
    pub(super) cached_input_tokens: Option<i64>,
    pub(super) reasoning_tokens: Option<i64>,
    pub(super) known_usage_calls: i64,
    pub(super) total_usage_calls: i64,
    pub(super) undated_usage_calls: i64,
    pub(super) priced_receipt_calls: i64,
    pub(super) provider_cost: Option<i64>,
}

#[derive(Debug, FromRow)]
pub(super) struct ModelRow {
    pub(super) provider: Option<String>,
    pub(super) model: Option<String>,
    pub(super) calls: i64,
    pub(super) priced_calls: i64,
    pub(super) known_spend: Option<i64>,
    pub(super) complete: bool,
    pub(super) input_tokens: Option<i64>,
    pub(super) output_tokens: Option<i64>,
    pub(super) cached_input_tokens: Option<i64>,
    pub(super) reasoning_tokens: Option<i64>,
    pub(super) known_usage_calls: i64,
    pub(super) total_usage_calls: i64,
    pub(super) undated_usage_calls: i64,
    pub(super) priced_receipt_calls: i64,
    pub(super) provider_cost: Option<i64>,
}

#[derive(Debug, FromRow)]
pub(super) struct RunRow {
    pub(super) run_id: String,
    pub(super) run_kind: String,
    pub(super) work_item_id: Option<String>,
    pub(super) status: String,
    pub(super) started_at: Option<i64>,
    pub(super) ended_at: Option<i64>,
    pub(super) cursor_at: DateTime<Utc>,
    pub(super) models: Value,
    pub(super) total_calls: i64,
    pub(super) priced_calls: i64,
    pub(super) known_spend: Option<i64>,
    pub(super) complete: bool,
    pub(super) cost_basis: String,
    pub(super) input_tokens: Option<i64>,
    pub(super) output_tokens: Option<i64>,
    pub(super) cached_input_tokens: Option<i64>,
    pub(super) reasoning_tokens: Option<i64>,
    pub(super) known_usage_calls: i64,
    pub(super) total_usage_calls: i64,
    pub(super) undated_usage_calls: i64,
    pub(super) priced_receipt_calls: i64,
    pub(super) provider_cost: Option<i64>,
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

fn timestamp(value: DateTime<Utc>) -> Result<jiff::Timestamp, sqlx::Error> {
    i32::try_from(value.timestamp_subsec_nanos())
        .ok()
        .and_then(|nanoseconds| jiff::Timestamp::new(value.timestamp(), nanoseconds).ok())
        .ok_or_else(|| invalid_data("cost window timestamp overflow"))
}

fn chrono_time(value: jiff::Timestamp) -> Option<DateTime<Utc>> {
    DateTime::from_timestamp(
        value.as_second(),
        u32::try_from(value.subsec_nanosecond()).ok()?,
    )
}

fn cost_error(error: CostError) -> sqlx::Error {
    match error {
        CostError::Database(error) => error,
        error => sqlx::Error::Protocol(format!("cost budget read failed: {error}")),
    }
}

fn budget_limit(row: CostBudget) -> Result<Value, sqlx::Error> {
    let from = chrono_time(row.period_from)
        .ok_or_else(|| invalid_data("budget start timestamp overflow"))?;
    let to = chrono_time(row.period_to)
        .ok_or_else(|| invalid_data("budget end timestamp overflow"))?;
    let optional = |value: Option<i64>| {
        value.map_or(Value::Null, |value| Value::String(value.to_string()))
    };
    Ok(serde_json::json!({
        "goalId": row.goal_id,
        "tier": row.tier,
        "period": {
            "from": from.to_rfc3339_opts(SecondsFormat::AutoSi, true),
            "to": to.to_rfc3339_opts(SecondsFormat::AutoSi, true)
        },
        "unit": row.unit,
        "limit": row.limit_amount.to_string(),
        "spent": optional(row.spent),
        "reserved": row.reserved.to_string(),
        "remaining": optional(row.remaining),
        "state": row.state
    }))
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

const SCOPED_RECEIPTS: &str = r#"
     FROM public.scarlett_api_runs m
     JOIN flow.run f ON f.run_id=m.run_id AND f.project_id=m.project_id
     JOIN flow.model_receipt r ON r.run_id=f.run_id
     WHERE m.org=$1 AND m.project_id=$2
"#;

const SAME_FUNDING_CALL: &str = r#"
     NOT EXISTS (
       SELECT 1 FROM factory_work_item_funding_tickets t
       WHERE t.ticket_id::text=c.external_reference
         AND t.org_id=$1 AND t.factory_project_id=$2
     )
"#;

pub(super) async fn summary(
    pool: &PgPool,
    org: &str,
    project: Uuid,
    query: &Query,
) -> Result<Summary, sqlx::Error> {
    let project_key = project.to_string();
    let mut tx = read_tx(pool).await?;
    let charged = sqlx::query_as::<_, (i64, i64, Option<i64>, bool)>(
        r#"WITH factory_attempts AS (
             SELECT t.pending_start_id,t.work_item_generation,t.attempt_ordinal,
                    bool_and(t.actual_microusd IS NOT NULL) AS complete,
                    sum(t.actual_microusd)::bigint AS known_spend
             FROM factory_work_item_funding_tickets t
             WHERE t.org_id=$1 AND t.factory_project_id=$2
               AND t.created_at>=$3 AND t.created_at<$4
             GROUP BY t.pending_start_id,t.work_item_generation,t.attempt_ordinal
           ), workflow_attempts AS (
             SELECT m.run_id,
                    bool_and(c.state='settled' AND c.actual IS NOT NULL) AS complete,
                    sum(c.actual) FILTER (WHERE c.state='settled')::bigint AS known_spend
             FROM public.scarlett_api_runs m
             JOIN flow.run f ON f.run_id=m.run_id AND f.project_id=m.project_id
             JOIN factory_cost_calls c ON c.external_reference=m.run_id::text
               AND c.org_id=m.org AND c.project_id=$2::uuid
             WHERE m.org=$1 AND m.project_id=$2
               AND c.requested_at>=$3 AND c.requested_at<$4
                AND NOT EXISTS (
                  SELECT 1 FROM factory_work_item_funding_tickets t
                  WHERE t.ticket_id::text=c.external_reference
                    AND t.org_id=$1 AND t.factory_project_id=$2
                )
             GROUP BY m.run_id
           ), attempts AS (
             SELECT complete,known_spend FROM factory_attempts
             UNION ALL
             SELECT complete,known_spend FROM workflow_attempts
           )
           SELECT count(*)::bigint,
                  count(*) FILTER (WHERE complete)::bigint,
                  coalesce(sum(known_spend) FILTER (WHERE complete),0)::bigint,
                  coalesce(bool_and(complete),true)
           FROM attempts"#,
    )
    .bind(org)
    .bind(&project_key)
    .bind(query.from)
    .bind(query.to)
    .fetch_one(&mut *tx)
    .await?;
    let usage = sqlx::query_as::<
        _,
        (Option<i64>, Option<i64>, Option<i64>, Option<i64>, i64, i64, i64, i64, Option<i64>),
    >(&format!(
        r#"SELECT sum(r.input_tokens) FILTER (WHERE call_at>=$3 AND call_at<$4)::bigint,
                  sum(r.output_tokens) FILTER (WHERE call_at>=$3 AND call_at<$4)::bigint,
                  sum(r.cached_input_tokens) FILTER (WHERE call_at>=$3 AND call_at<$4)::bigint,
                  sum(r.reasoning_tokens) FILTER (WHERE call_at>=$3 AND call_at<$4)::bigint,
                  count(*) FILTER (WHERE call_at>=$3 AND call_at<$4 AND
                    (r.input_tokens IS NOT NULL OR r.output_tokens IS NOT NULL OR
                     r.cached_input_tokens IS NOT NULL OR r.reasoning_tokens IS NOT NULL))::bigint,
                  count(*) FILTER (WHERE call_at>=$3 AND call_at<$4)::bigint,
                  count(*) FILTER (WHERE call_at IS NULL)::bigint,
                  count(r.cost_microusd) FILTER (WHERE call_at>=$3 AND call_at<$4)::bigint,
                  sum(r.cost_microusd) FILTER (WHERE call_at>=$3 AND call_at<$4)::bigint
           FROM (SELECT r.*,coalesce(r.started_at,r.finished_at) AS call_at {SCOPED_RECEIPTS}) r"#
    ))
    .bind(org)
    .bind(&project_key)
    .bind(query.from)
    .bind(query.to)
    .fetch_one(&mut *tx)
    .await?;
    let budgets = scarlett_runtime::pg::cost_control::read_budget_window(
        &mut tx,
        org,
        project,
        timestamp(query.from)?,
        timestamp(query.to)?,
    )
    .await
    .map_err(cost_error)?;
    tx.commit().await?;
    let limits = budgets.into_iter().map(budget_limit).collect::<Result<_, _>>()?;
    Ok(Summary {
        row: SummaryRow {
            total_runs: charged.0,
            priced_runs: charged.1,
            known_spend: charged.2,
            complete: charged.3,
            input_tokens: usage.0,
            output_tokens: usage.1,
            cached_input_tokens: usage.2,
            reasoning_tokens: usage.3,
            known_usage_calls: usage.4,
            total_usage_calls: usage.5,
            undated_usage_calls: usage.6,
            priced_receipt_calls: usage.7,
            provider_cost: usage.8,
        },
        limits,
    })
}

pub(super) async fn models(
    pool: &PgPool,
    org: &str,
    project: Uuid,
    query: &Query,
    before: Option<ModelKey>,
) -> Result<Models, sqlx::Error> {
    let project_key = project.to_string();
    let cursor_provider = before.as_ref().and_then(|key| key.provider.clone());
    let cursor_model = before.as_ref().and_then(|key| key.model.clone());
    let cursor_provider_null = before.as_ref().is_some_and(|key| key.provider.is_none());
    let cursor_model_null = before.as_ref().is_some_and(|key| key.model.is_none());
    let has_cursor = before.is_some();
    let mut tx = read_tx(pool).await?;
    let mut rows = sqlx::query_as::<_, ModelRow>(&format!(
        r#"WITH factory_models AS (
             SELECT provider,model,count(*)::bigint AS calls,
                    count(actual_microusd)::bigint AS priced_calls,
                    sum(actual_microusd)::bigint AS known_spend,
                    bool_and(actual_microusd IS NOT NULL) AS charged_complete
             FROM factory_work_item_funding_tickets
             WHERE org_id=$1 AND factory_project_id=$2
               AND created_at>=$3 AND created_at<$4
             GROUP BY provider,model
           ), receipt_models AS (
             SELECT r.provider,r.model,
                    sum(r.input_tokens) FILTER (WHERE call_at>=$3 AND call_at<$4)::bigint AS input_tokens,
                    sum(r.output_tokens) FILTER (WHERE call_at>=$3 AND call_at<$4)::bigint AS output_tokens,
                    sum(r.cached_input_tokens) FILTER (WHERE call_at>=$3 AND call_at<$4)::bigint AS cached_input_tokens,
                    sum(r.reasoning_tokens) FILTER (WHERE call_at>=$3 AND call_at<$4)::bigint AS reasoning_tokens,
                    count(*) FILTER (WHERE call_at>=$3 AND call_at<$4 AND
                      (r.input_tokens IS NOT NULL OR r.output_tokens IS NOT NULL OR
                       r.cached_input_tokens IS NOT NULL OR r.reasoning_tokens IS NOT NULL))::bigint AS known_usage_calls,
                    count(*) FILTER (WHERE call_at>=$3 AND call_at<$4)::bigint AS total_usage_calls,
                    count(*) FILTER (WHERE call_at IS NULL)::bigint AS undated_usage_calls,
                    count(r.cost_microusd) FILTER (WHERE call_at>=$3 AND call_at<$4)::bigint AS priced_receipt_calls,
                    sum(r.cost_microusd) FILTER (WHERE call_at>=$3 AND call_at<$4)::bigint AS provider_cost
             FROM (SELECT r.*,coalesce(r.started_at,r.finished_at) AS call_at {SCOPED_RECEIPTS}) r
             GROUP BY r.provider,r.model
           ), combined AS (
             SELECT provider,model,calls,priced_calls,known_spend,charged_complete,1 AS factory_group,
                    NULL::bigint AS input_tokens,NULL::bigint AS output_tokens,
                    NULL::bigint AS cached_input_tokens,NULL::bigint AS reasoning_tokens,
                    0::bigint AS known_usage_calls,0::bigint AS total_usage_calls,
                    0::bigint AS undated_usage_calls,0::bigint AS priced_receipt_calls,
                    NULL::bigint AS provider_cost
             FROM factory_models
             UNION ALL
             SELECT provider,model,0,0,NULL,false,0,input_tokens,output_tokens,
                    cached_input_tokens,reasoning_tokens,known_usage_calls,total_usage_calls,
                    undated_usage_calls,priced_receipt_calls,provider_cost
             FROM receipt_models
           ), grouped AS (
             SELECT provider,model,sum(calls)::bigint AS calls,sum(priced_calls)::bigint AS priced_calls,
                    sum(known_spend)::bigint AS known_spend,
                    coalesce(bool_and(charged_complete) FILTER (WHERE factory_group=1),false) AS complete,
                    sum(input_tokens)::bigint AS input_tokens,sum(output_tokens)::bigint AS output_tokens,
                    sum(cached_input_tokens)::bigint AS cached_input_tokens,
                    sum(reasoning_tokens)::bigint AS reasoning_tokens,
                    sum(known_usage_calls)::bigint AS known_usage_calls,
                    sum(total_usage_calls)::bigint AS total_usage_calls,
                    sum(undated_usage_calls)::bigint AS undated_usage_calls,
                    sum(priced_receipt_calls)::bigint AS priced_receipt_calls,
                    sum(provider_cost)::bigint AS provider_cost
             FROM combined GROUP BY provider,model
           )
           SELECT * FROM grouped
           WHERE ($5::text IS NULL OR provider=$5)
             AND (NOT $10 OR
                  (provider IS NULL) > $8 OR
                  ((provider IS NULL) = $8 AND (
                    (NOT $8 AND provider>$6) OR
                    (provider IS NOT DISTINCT FROM $6 AND (
                      (model IS NULL) > $9 OR
                      ((model IS NULL) = $9 AND NOT $9 AND model>$7)
                    ))
                  )))
           ORDER BY provider NULLS LAST,model NULLS LAST
           LIMIT $11"#
    ))
    .bind(org)
    .bind(&project_key)
    .bind(query.from)
    .bind(query.to)
    .bind(query.provider.as_deref())
    .bind(cursor_provider)
    .bind(cursor_model)
    .bind(cursor_provider_null)
    .bind(cursor_model_null)
    .bind(has_cursor)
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
    let project_key = project.to_string();
    let cursor_created = before
        .as_ref()
        .map(|key| DateTime::parse_from_rfc3339(&key.created_at))
        .transpose()
        .map_err(|_| invalid_data("invalid run cursor timestamp"))?
        .map(|value| value.with_timezone(&Utc));
    let cursor_kind = before.as_ref().map(|key| key.run_kind.clone());
    let cursor_run = before.as_ref().map(|key| key.run_id.clone());
    let mut tx = read_tx(pool).await?;
    let mut rows = sqlx::query_as::<_, RunRow>(&format!(
        r#"WITH factory_scoped AS (
             SELECT r.kickoff_id AS run_id,'factory' AS run_kind,NULL::uuid AS flow_run_id,
                    r.work_item_id,
                    CASE
                      WHEN r.end_reason IS NULL THEN 'running'
                      WHEN r.end_reason IN ('complete','completed') THEN 'success'
                      WHEN r.end_reason='error' THEN 'failed'
                      WHEN r.end_reason IN ('interrupted','aborted') THEN 'halted'
                      WHEN r.end_reason='cancelled' THEN 'cancelled'
                      ELSE 'halted'
                    END AS status,
                    r.started_at,r.ended_at,
                    coalesce(to_timestamp(r.started_at::float8/1000.0),r.created_at) AS cursor_at,
                    r.org_id,r.factory_project_id,r.binding_id
             FROM factory_open_runs r
             WHERE r.org_id=$1 AND r.factory_project_id=$2
               AND coalesce(to_timestamp(r.started_at::float8/1000.0),r.created_at)>=$3
               AND coalesce(to_timestamp(r.started_at::float8/1000.0),r.created_at)<$4
           ), workflow_scoped AS (
             SELECT m.run_id::text AS run_id,'workflow' AS run_kind,f.run_id AS flow_run_id,
                    NULL::text AS work_item_id,
                    CASE WHEN f.status='success' THEN 'success'
                         WHEN f.status='failed' THEN 'failed'
                         WHEN f.status='cancelled' THEN 'cancelled'
                         WHEN f.status='halted' THEN 'halted'
                         ELSE 'running' END AS status,
                    (extract(epoch FROM f.created_at)*1000)::bigint AS started_at,
                    (extract(epoch FROM f.finished_at)*1000)::bigint AS ended_at,
                    f.created_at AS cursor_at,m.org AS org_id,m.project_id AS factory_project_id,
                    NULL::text AS binding_id
             FROM public.scarlett_api_runs m
             JOIN flow.run f ON f.run_id=m.run_id AND f.project_id=m.project_id
             WHERE m.org=$1 AND m.project_id=$2 AND f.created_at>=$3 AND f.created_at<$4
           ), factory_page AS (
             SELECT * FROM factory_scoped
             WHERE ($5::text IS NULL OR status=$5) AND ($6::text IS NULL OR $6='factory')
               AND ($7::timestamptz IS NULL OR (cursor_at,run_kind,run_id)>($7,$8,$9))
             ORDER BY cursor_at,run_kind,run_id LIMIT $10
           ), workflow_page AS (
             SELECT * FROM workflow_scoped
             WHERE ($5::text IS NULL OR status=$5) AND ($6::text IS NULL OR $6='workflow')
               AND ($7::timestamptz IS NULL OR (cursor_at,run_kind,run_id)>($7,$8,$9))
             ORDER BY cursor_at,run_kind,run_id LIMIT $10
           ), page AS (
             SELECT * FROM factory_page
             UNION ALL
             SELECT * FROM workflow_page
             ORDER BY cursor_at,run_kind,run_id LIMIT $10
           ), factory_totals AS (
             SELECT p.run_id,p.run_kind,
                    coalesce(jsonb_agg(DISTINCT t.model ORDER BY t.model)
                      FILTER (WHERE t.model IS NOT NULL),'[]'::jsonb) AS models,
                    count(t.ticket_id)::bigint AS total_calls,
                    count(t.actual_microusd)::bigint AS priced_calls,
                    sum(t.actual_microusd)::bigint AS known_spend,
                    coalesce(count(t.ticket_id)>0 AND bool_and(t.actual_microusd IS NOT NULL),false) AS complete
             FROM page p
             LEFT JOIN factory_pending_starts s
               ON p.run_kind='factory' AND s.org_id=p.org_id
              AND s.factory_project_id=p.factory_project_id AND s.binding_id=p.binding_id
              AND p.run_id~('^factory-kickoff:'||s.id::text||':[1-9][0-9]{{0,9}}$')
             LEFT JOIN factory_work_item_funding_tickets t
               ON t.pending_start_id=s.id AND t.org_id=p.org_id
              AND t.factory_project_id=p.factory_project_id
              AND t.work_item_id=p.work_item_id
              AND t.attempt_ordinal=substring(p.run_id from ':([0-9]+)$')::bigint
             WHERE p.run_kind='factory'
             GROUP BY p.run_id,p.run_kind
           ), receipt_totals AS (
             SELECT p.run_id,p.run_kind,
                    coalesce(jsonb_agg(DISTINCT r.model ORDER BY r.model)
                      FILTER (WHERE r.model IS NOT NULL),'[]'::jsonb) AS models,
                    sum(r.input_tokens)::bigint AS input_tokens,
                    sum(r.output_tokens)::bigint AS output_tokens,
                    sum(r.cached_input_tokens)::bigint AS cached_input_tokens,
                    sum(r.reasoning_tokens)::bigint AS reasoning_tokens,
                    count(*) FILTER (WHERE r.run_id IS NOT NULL AND
                      (r.input_tokens IS NOT NULL OR r.output_tokens IS NOT NULL OR
                       r.cached_input_tokens IS NOT NULL OR r.reasoning_tokens IS NOT NULL))::bigint AS known_usage_calls,
                    count(r.run_id)::bigint AS total_usage_calls,
                    count(*) FILTER (WHERE r.run_id IS NOT NULL AND
                      coalesce(r.started_at,r.finished_at) IS NULL)::bigint AS undated_usage_calls,
                    count(r.cost_microusd)::bigint AS priced_receipt_calls,
                    sum(r.cost_microusd)::bigint AS provider_cost
             FROM page p
             LEFT JOIN flow.model_receipt r ON r.run_id=p.flow_run_id
             WHERE p.run_kind='workflow'
             GROUP BY p.run_id,p.run_kind
           ), ledger_totals AS (
             SELECT p.run_id,p.run_kind,count(c.id)::bigint AS total_calls,
                    count(c.actual) FILTER (WHERE c.state='settled')::bigint AS priced_calls,
                    sum(c.actual) FILTER (WHERE c.state='settled')::bigint AS known_spend,
                    coalesce(bool_and(c.state='settled' AND c.actual IS NOT NULL),false) AS complete
             FROM page p
             JOIN factory_cost_calls c ON p.run_kind='workflow'
               AND c.external_reference=p.run_id AND c.org_id=$1 AND c.project_id=$2::uuid
             WHERE {SAME_FUNDING_CALL}
             GROUP BY p.run_id,p.run_kind
           )
           SELECT p.run_id,p.run_kind,p.work_item_id,p.status,p.started_at,p.ended_at,p.cursor_at,
                  coalesce(f.models,w.models,'[]'::jsonb) AS models,
                  coalesce(f.total_calls,0)+coalesce(l.total_calls,0) AS total_calls,
                  coalesce(f.priced_calls,0)+coalesce(l.priced_calls,0) AS priced_calls,
                  CASE WHEN p.run_kind='factory' THEN f.known_spend ELSE l.known_spend END AS known_spend,
                  CASE WHEN p.run_kind='factory' THEN coalesce(f.complete,false)
                       ELSE coalesce(l.total_calls>0 AND l.complete,false) END AS complete,
                  CASE WHEN coalesce(f.total_calls,0)+coalesce(l.total_calls,0)>0 THEN 'ledger'
                       WHEN coalesce(w.total_usage_calls,0)>0 THEN 'provider'
                       ELSE 'unavailable' END AS cost_basis,
                  w.input_tokens,w.output_tokens,w.cached_input_tokens,w.reasoning_tokens,
                  coalesce(w.known_usage_calls,0) AS known_usage_calls,
                  coalesce(w.total_usage_calls,0) AS total_usage_calls,
                  coalesce(w.undated_usage_calls,0) AS undated_usage_calls,
                  coalesce(w.priced_receipt_calls,0) AS priced_receipt_calls,
                  w.provider_cost
           FROM page p
           LEFT JOIN factory_totals f ON f.run_id=p.run_id AND f.run_kind=p.run_kind
           LEFT JOIN receipt_totals w ON w.run_id=p.run_id AND w.run_kind=p.run_kind
           LEFT JOIN ledger_totals l ON l.run_id=p.run_id AND l.run_kind=p.run_kind
           ORDER BY p.cursor_at,p.run_kind,p.run_id"#
    ))
    .bind(org)
    .bind(&project_key)
    .bind(query.from)
    .bind(query.to)
    .bind(query.status.as_deref())
    .bind(query.run_kind.as_deref())
    .bind(cursor_created)
    .bind(cursor_kind)
    .bind(cursor_run)
    .bind(limit(query.limit)?)
    .fetch_all(&mut *tx)
    .await?;
    tx.commit().await?;
    let more = rows.len() > query.limit;
    rows.truncate(query.limit);
    let next = rows.last().filter(|_| more).map(|row| RunKey {
        created_at: row.cursor_at.to_rfc3339_opts(SecondsFormat::AutoSi, true),
        run_kind: row.run_kind.clone(),
        run_id: row.run_id.clone(),
    });
    Ok(Runs { rows, next })
}
