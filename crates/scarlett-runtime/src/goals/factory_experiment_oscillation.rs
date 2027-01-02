use sqlx::PgConnection;
use uuid::Uuid;

const RAISE_AND_REVERT_CYCLES: i64 = 2;

pub(super) async fn blocked(conn: &mut PgConnection, org: &str, project: &str, lane: &str, station: &str) -> sqlx::Result<bool> {
    sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM public.factory_capacity_triage
        WHERE org_id=$1 AND project_id=$2 AND lane=$3 AND station=$4)")
        .bind(org).bind(project).bind(lane).bind(station).fetch_one(conn).await
}

pub(super) async fn after_rollback(conn: &mut PgConnection, org: &str, project: &str, lane: &str, station: &str) -> sqlx::Result<()> {
    let repeated: bool = sqlx::query_scalar("SELECT count(*)=$5 AND COALESCE(bool_and(
        resolution='rolled_back' AND trial_capacity > COALESCE(previous_capacity,1)),false)
        FROM (SELECT resolution,trial_capacity,previous_capacity FROM public.factory_experiments
          WHERE org_id=$1 AND project_id=$2 AND lane=$3 AND station=$4 AND resolution IS NOT NULL
          ORDER BY started_at DESC,id DESC LIMIT $5) recent")
        .bind(org).bind(project).bind(lane).bind(station).bind(RAISE_AND_REVERT_CYCLES).fetch_one(&mut *conn).await?;
    if !repeated { return Ok(()); }
    file_triage(conn, org, project, lane, station).await
}

async fn file_triage(conn: &mut PgConnection, org: &str, project: &str, lane: &str, station: &str) -> sqlx::Result<()> {
    let board_id = Uuid::new_v4();
    let inserted = sqlx::query("WITH marker AS (
        INSERT INTO public.factory_capacity_triage (org_id,project_id,lane,station,board_item_id)
          VALUES ($1,$2,$3,$4,$5) ON CONFLICT DO NOTHING RETURNING board_item_id
    ), initial AS (
        SELECT phase_key FROM public.board_phases WHERE org_id=$1 AND factory_project_id=$2 AND board_key=$3 AND kind='resting'
          ORDER BY position,phase_key LIMIT 1
    ), item AS (
        INSERT INTO public.factory_work_items (id,org_id,factory_project_id,title,description,created_at,updated_at)
          SELECT gen_random_uuid(),$1,$2,'Investigate capacity oscillation',
             format('The %s capacity on %s was raised and rolled back %s times; automatic adjustments are blocked.',$4,$3,$6::bigint),now(),now()
          FROM marker RETURNING id
    )
    INSERT INTO public.factory_board_items (id,org_id,factory_project_id,work_item_id,board,stages,stage_history,sessions,metadata,created_by,created_at,updated_at,changed_at)
      SELECT marker.board_item_id,$1,$2,item.id::text,$3,
        COALESCE((SELECT jsonb_build_array(phase_key) FROM initial),'[]'::jsonb),'[]','{}',
        jsonb_build_object('flowItem','triage','planType','unplanned','cause','capacity_oscillation','station',$4::text),
        'system',now(),now(),now() FROM marker CROSS JOIN item")
        .bind(org).bind(project).bind(lane).bind(station).bind(board_id).bind(RAISE_AND_REVERT_CYCLES)
        .execute(conn).await?.rows_affected();
    debug_assert!(inserted <= 1);
    Ok(())
}
