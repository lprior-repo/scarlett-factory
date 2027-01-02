use scarlett_core::contracts::quality_priority::{PriorityActivity, PriorityClass};
use chrono::{DateTime, Utc};
use sqlx::{PgPool, types::Json};

pub(crate) async fn activity(pool: &PgPool, org: &str, project: &str, from: DateTime<Utc>, to: DateTime<Utc>) -> sqlx::Result<Vec<PriorityActivity>> {
    let rows: Vec<(Json<PriorityClass>,i64,i64,i64)> = sqlx::query_as(
        "SELECT to_jsonb(priority_class),count(*),count(preempted_at) FILTER (WHERE preempted_at<$4),
            greatest(0,round(avg(extract(epoch FROM (claimed_at-queued_at))*1000)))::bigint
         FROM factory_quality_priority_claims WHERE org_id=$1 AND factory_project_id=$2
           AND claimed_at>=$3 AND claimed_at<$4 GROUP BY priority_class ORDER BY priority_class LIMIT 3")
        .bind(org).bind(project).bind(from).bind(to).fetch_all(pool).await?;
    Ok(rows.into_iter().map(|(class,claims,preemptions,wait_ms)| PriorityActivity {
        class: class.0, claims, preemptions, wait_ms,
    }).collect())
}
