use serde_json::Value;
use sqlx::PgPool;

use super::super::FleetError;
use crate::fleet_config::FleetConfig;

pub async fn project_snapshot(
    pool: &PgPool, org: &str, project: &str, config: Option<&FleetConfig>,
) -> Result<Value, FleetError> {
    let configured = config.is_some_and(|config| config.lane(project).is_some());
    Ok(sqlx::query_scalar("SELECT jsonb_build_object('configured',$3::bool,
        'workers',COALESCE((SELECT jsonb_agg(w ORDER BY w->>'id') FROM (SELECT jsonb_build_object(
            'id',worker_id,'roles',capabilities->'roles','toolchains',toolchains,'locality',capabilities->>'locality',
            'cpuCores',cpu_cores,'memoryBytes',memory_bytes,'diskBytes',disk_bytes,'vramBytes',vram_bytes,
            'gpuSlots',(capabilities->>'gpuSlots')::int,'builds',(capabilities->>'builds')::int,
            'maxActive',(capabilities->>'maxActive')::int,'priceMicrousdPerSecond',price_microusd_per_second,
            'available',available AND last_seen_at > clock_timestamp()-interval '6 minutes',
            'lastSeenAt',last_seen_at) AS w
          FROM factory_scheduler_workers WHERE org_id=$1 AND factory_project_id=$2 ORDER BY worker_id LIMIT 64) s),'[]'::jsonb),
        'grants',COALESCE((SELECT jsonb_agg(g ORDER BY g->>'since') FROM (SELECT jsonb_build_object(
            'id',g.grant_id,'card',g.work_item_id,'title',t.title,'worker',g.worker_id,'phase',g.phase,'since',g.phase_at,
            'parent',g.parent_revision,'builds',r.resource_builds,'gpuSlots',r.resource_gpu_slots) AS g
          FROM factory_scheduler_grants g JOIN scarlett_fleet_reservations r ON r.reservation_id=g.reservation_id
            AND r.generation=g.reservation_generation AND r.status IN ('reserved','running')
            AND r.lease_expires_at_ms > (extract(epoch FROM clock_timestamp())*1000)::bigint
          LEFT JOIN factory_board_items b ON b.org_id=g.org_id AND b.factory_project_id=g.factory_project_id
            AND b.id::text=g.work_item_id
          LEFT JOIN factory_work_items t ON t.org_id=b.org_id AND t.id::text=b.work_item_id
          WHERE g.org_id=$1 AND g.factory_project_id=$2 ORDER BY g.phase_at LIMIT 100) s),'[]'::jsonb),
        'decisions',COALESCE((SELECT jsonb_agg(d ORDER BY d->>'at' DESC) FROM (SELECT jsonb_build_object(
            'card',d.work_item_id,'title',t.title,'worker',d.worker_id,'placed',d.feasible,'reason',d.reason,
            'firstSeenAt',d.first_seen_at,'at',d.created_at,'costMicrousd',d.expected_cost_microusd,
            'durationMs',d.expected_duration_ms) AS d
          FROM factory_scheduler_decisions d
          LEFT JOIN factory_board_items b ON b.org_id=d.org_id AND b.factory_project_id=d.factory_project_id
            AND b.id::text=d.work_item_id
          LEFT JOIN factory_work_items t ON t.org_id=b.org_id AND t.id::text=b.work_item_id
          WHERE d.org_id=$1 AND d.factory_project_id=$2 ORDER BY d.created_at DESC LIMIT 100) s),'[]'::jsonb),
        'timings',COALESCE((SELECT jsonb_agg(m ORDER BY m->>'phase') FROM (SELECT jsonb_build_object(
            'phase',transition,'count',count(*),'medianMs',(percentile_disc(0.5) WITHIN GROUP (ORDER BY elapsed_ms))) AS m
          FROM factory_scheduler_measurements WHERE org_id=$1 AND factory_project_id=$2
            AND recorded_at > clock_timestamp()-interval '1 day' GROUP BY transition) s),'[]'::jsonb))")
        .bind(org).bind(project).bind(configured).fetch_one(pool).await?)
}
