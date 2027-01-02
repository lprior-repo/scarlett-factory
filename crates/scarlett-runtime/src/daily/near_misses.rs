use chrono::{DateTime, Duration, Utc};
use scarlett_core::daily::NearMissReview;
use sqlx::PgPool;

pub(super) async fn report(
    pool: &PgPool,
    org_id: &str,
    project_id: &str,
    until: DateTime<Utc>,
) -> Result<Vec<NearMissReview>, sqlx::Error> {
    let Some(since) = until.checked_sub_signed(Duration::days(7)) else {
        return Err(sqlx::Error::Protocol("weekly report date is out of range".into()));
    };
    let rows: Vec<(String, i64)> = sqlx::query_as(
        "SELECT r.clause, count(*) FROM factory_verification_rejections r \
         JOIN factory_pending_starts p ON p.id = r.task_id \
         WHERE p.org_id = $1 AND p.factory_project_id = $2 \
         AND r.code = 'holdout_failed' AND r.created_at >= $3 AND r.created_at < $4 \
         GROUP BY r.clause ORDER BY count(*) DESC, r.clause LIMIT 256",
    )
    .bind(org_id)
    .bind(project_id)
    .bind(since)
    .bind(until)
    .fetch_all(pool)
    .await?;
    rows.into_iter().map(|(clause, count)| {
        Ok(NearMissReview {
            clause,
            count: u64::try_from(count).map_err(|_| sqlx::Error::Protocol("invalid near miss count".into()))?,
            implementation_fix_required: count > 1,
        })
    }).collect()
}
