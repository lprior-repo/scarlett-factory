use chrono::{DateTime, Utc};
use sqlx::PgPool;

use crate::daily::DailyError;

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
