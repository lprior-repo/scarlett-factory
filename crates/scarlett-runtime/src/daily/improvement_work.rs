use chrono::{DateTime, Utc};
use sqlx::PgPool;

use crate::daily::DailyError;

pub async fn create_for_month(pool:&PgPool,org:&str,project:&str,from:DateTime<Utc>,to:DateTime<Utc>) -> Result<u64,DailyError> {
    let mut tx = pool.begin().await?;
    let key = format!("monthly-skill:{}",to.timestamp());
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1,0))")
        .bind(serde_json::json!([org,project,key]).to_string()).execute(&mut *tx).await?;
    let created = sqlx::query("WITH failures AS (
        SELECT 'outcome' AS station, check_kind AS failure_class, count(*) AS failures
          FROM scarlett_post_merge_checks WHERE org_id=$1 AND project_id=$2 AND status='failed' AND updated_at >= $3 AND updated_at < $4 GROUP BY check_kind
        UNION ALL
        SELECT role,failure_class,count(*) FROM scarlett.event WHERE org_id=$1 AND factory_project_id=$2 AND kind='run_end'
          AND outcome='error' AND role IS NOT NULL AND failure_class IS NOT NULL AND at >= $3 AND at < $4 GROUP BY role,failure_class
    ), focus AS (SELECT station,failure_class,failures FROM failures ORDER BY failures DESC,station,failure_class LIMIT 1),
    initial AS (SELECT phase_key FROM board_phases WHERE org_id=$1 AND factory_project_id=$2 AND board_key='work' AND kind='resting' ORDER BY position,phase_key LIMIT 1),
    item AS (INSERT INTO factory_work_items (id,org_id,factory_project_id,title,description,created_at,updated_at)
        SELECT gen_random_uuid(),$1,$2,'Improve station skill: ' || station,
         format('Evaluate a revised station skill on the %s recorded %s failures from %s to %s before rollout.',failures,failure_class,$3::timestamptz,$4::timestamptz),now(),now()
        FROM focus CROSS JOIN initial WHERE NOT EXISTS (SELECT 1 FROM factory_board_items WHERE org_id=$1 AND factory_project_id=$2 AND metadata->>'improvementKey'=$5)
        RETURNING id)
    INSERT INTO factory_board_items (id,org_id,factory_project_id,work_item_id,board,stages,stage_history,sessions,metadata,created_by,created_at,updated_at,changed_at)
    SELECT gen_random_uuid(),$1,$2,item.id::text,'work',jsonb_build_array(initial.phase_key),'[]','{}',
      jsonb_build_object('flowItem','improvement','planType','planned','improvementKey',$5::text,'station',focus.station,'failureClass',focus.failure_class,
        'failureCount',focus.failures,'evidenceFrom',$3::timestamptz,'evidenceTo',$4::timestamptz,'skill','skill-writer'), 'system',now(),now(),now()
    FROM item CROSS JOIN initial CROSS JOIN focus")
    .bind(org).bind(project).bind(from).bind(to).bind(key).execute(&mut *tx).await?.rows_affected();
    tx.commit().await?;
    Ok(created)
}

pub async fn create_for_week(
    pool: &PgPool,
    org: &str,
    project: &str,
    board: &str,
    station: &str,
    from: DateTime<Utc>,
    to: DateTime<Utc>,
    objective: Option<&str>,
) -> Result<u64, DailyError> {
    let mut tx = pool.begin().await?;
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1,0))")
        .bind(format!("weekly-improvement:{org}:{project}:{board}:{station}:{}", to.timestamp()))
        .execute(&mut *tx).await?;
    let causes: Vec<(String, i64)> = sqlx::query_as("SELECT failure_class,count(*) FROM scarlett.event WHERE org_id=$1 AND factory_project_id=$2 AND kind='run_end' AND outcome='error' AND role=$3 AND failure_class IS NOT NULL AND at >= $4 AND at < $5 GROUP BY failure_class ORDER BY count(*) DESC,failure_class LIMIT 2")
        .bind(org).bind(project).bind(station).bind(from).bind(to).fetch_all(&mut *tx).await?;
    let initial: Option<String> = sqlx::query_scalar("SELECT phase_key FROM board_phases WHERE org_id=$1 AND factory_project_id=$2 AND board_key=$3 AND kind='resting' ORDER BY position,phase_key LIMIT 1")
        .bind(org).bind(project).bind(board).fetch_optional(&mut *tx).await?;
    let Some(initial) = initial else { return Ok(0) };
    let mut created = 0;
    for (cause, count) in causes {
        let key = format!("{}:{}:{}", to.timestamp(), station, cause);
        let exists: bool = sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM factory_board_items WHERE org_id=$1 AND factory_project_id=$2 AND metadata->>'improvementKey'=$3)")
            .bind(org).bind(project).bind(&key).fetch_one(&mut *tx).await?;
        if exists { continue; }
        let title = format!("Reduce {cause} at {station}");
        let description = format!("{count} failures at {station} from {from} to {to}.");
        let work: String = sqlx::query_scalar("INSERT INTO factory_work_items (id,org_id,factory_project_id,title,description,revision,created_at,updated_at) VALUES (gen_random_uuid(),$1,$2,$3,$4,1,now(),now()) RETURNING id::text")
            .bind(org).bind(project).bind(&title).bind(&description).fetch_one(&mut *tx).await?;
        sqlx::query("INSERT INTO factory_board_items (id,org_id,factory_project_id,work_item_id,board,stages,stage_history,sessions,metadata,revision,created_by,created_at,updated_at,changed_at) VALUES (gen_random_uuid(),$1,$2,$3,$4,jsonb_build_array($5::text),'[]','{}',jsonb_build_object('flowItem','improvement','planType','planned','objectiveId',$6::text,'improvementKey',$7::text,'constraint',$8::text),1,'system',now(),now(),now())")
            .bind(org).bind(project).bind(work).bind(board).bind(&initial).bind(objective).bind(key).bind(station).execute(&mut *tx).await?;
        created += 1;
    }
    tx.commit().await?;
    Ok(created)
}
