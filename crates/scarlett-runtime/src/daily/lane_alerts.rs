use chrono::{DateTime, Utc};
use scarlett_core::daily::LaneDefectAlert;
use sqlx::PgPool;

pub(super) async fn report(pool: &PgPool, org_id: &str, project_id: &str, to: DateTime<Utc>) -> Result<Vec<LaneDefectAlert>, sqlx::Error> {
    let rows: Vec<(String, i64, i64, i64)> = sqlx::query_as(
        "WITH features AS ( \
           SELECT COALESCE(b.board,'work') AS lane, min(scarlett.try_timestamptz(s->>'enteredAt')) AS merged \
           FROM factory_board_items b CROSS JOIN LATERAL jsonb_array_elements(b.stage_history) s \
           WHERE b.org_id=$1 AND b.factory_project_id=$2 AND b.metadata->>'flowItem'='feature' \
             AND s->>'stage'='done' AND scarlett.try_timestamptz(s->>'enteredAt') >= $3 - interval '14 days' \
             AND scarlett.try_timestamptz(s->>'enteredAt') < $3 \
             AND NOT EXISTS (SELECT 1 FROM factory_board_item_tombstones t WHERE t.id=b.id AND t.org_id=b.org_id AND t.factory_project_id=b.factory_project_id) \
           GROUP BY b.id,b.board \
         ), counts AS ( \
           SELECT lane, count(*) FILTER (WHERE merged >= $3 - interval '7 days')::bigint AS recent, \
             count(*) FILTER (WHERE merged < $3 - interval '7 days')::bigint AS previous \
           FROM features GROUP BY lane \
         ) \
         SELECT counts.lane, counts.recent, counts.previous, count(DISTINCT defect.id)::bigint \
         FROM counts JOIN factory_board_items defect ON defect.org_id=$1 AND defect.factory_project_id=$2 \
           AND COALESCE(defect.board,'work')=counts.lane AND defect.metadata->>'flowItem'='defect' \
           AND defect.created_at < $3 AND defect.created_at >= $3 - interval '7 days' \
           AND NOT EXISTS (SELECT 1 FROM factory_board_item_tombstones t WHERE t.id=defect.id AND t.org_id=defect.org_id AND t.factory_project_id=defect.factory_project_id) \
           AND EXISTS (SELECT 1 FROM features f WHERE f.lane=counts.lane AND f.merged >= $3 - interval '7 days' \
             AND defect.created_at >= f.merged AND defect.created_at <= f.merged + interval '72 hours') \
         WHERE counts.recent > counts.previous GROUP BY counts.lane,counts.recent,counts.previous ORDER BY counts.lane LIMIT 100"
    ).bind(org_id).bind(project_id).bind(to).fetch_all(pool).await?;
    Ok(rows.into_iter().map(|(lane, recent_features, previous_features, defects)| LaneDefectAlert { lane, recent_features, previous_features, defects }).collect())
}
