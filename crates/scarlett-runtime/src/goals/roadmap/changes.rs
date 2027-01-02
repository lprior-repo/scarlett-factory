use super::{Config, PgConnection, RoadmapCommand, RoadmapError, RoadmapItem, RoadmapReport, Scope, json};
use scarlett_core::goals::roadmap::respects_dependencies;
use scarlett_types::FlowItem;
use uuid::Uuid;

fn annotations(items: &[RoadmapItem], until: i32, dependencies: &[String], risk: Option<&str>) -> Result<(),RoadmapError> {
    if dependencies.len() > 16 || risk.is_some_and(|text| text.trim().is_empty() || text.len()>2048)
        || dependencies.iter().enumerate().any(|(i,id)| dependencies.iter().take(i).any(|prior| prior == id)
            || !items.iter().any(|item| item.id == *id && item.position < until)) {
        return Err(RoadmapError::Invalid);
    }
    Ok(())
}

async fn lock_idle(conn: &mut PgConnection, scope: &Scope<'_>, item: &RoadmapItem) -> Result<(),RoadmapError> {
    let (org,project) = (scope.org,scope.project);
    sqlx::query("SELECT pg_advisory_xact_lock(factory_planning_item_lock($1,$2,$3))")
        .bind(org).bind(project).bind(&item.card_id).execute(&mut *conn).await?;
    let idle = sqlx::query_scalar::<_,bool>("SELECT NOT factory_roadmap_started($1,$2,$3,b.work_item_id)
        AND NOT EXISTS (SELECT 1 FROM factory_deferred_decisions d WHERE d.org_id=$1 AND d.factory_project_id=$2
          AND d.work_item_id IN ($3,b.work_item_id) AND d.status='leased' AND d.lease_expires_at > clock_timestamp())
        AND NOT EXISTS (SELECT 1 FROM jsonb_array_elements(b.stage_history) h WHERE h->>'stage' IN ('execute','implement','in-progress','done','canceled'))
        AND NOT EXISTS (SELECT 1 FROM factory_board_item_tombstones t WHERE t.org_id=$1 AND t.factory_project_id=$2 AND t.id=b.id)
        FROM factory_board_items b WHERE b.org_id=$1 AND b.factory_project_id=$2 AND b.id::text=$3 AND b.metadata->>'planType'='planned' FOR UPDATE")
        .bind(org).bind(project).bind(&item.card_id).fetch_optional(&mut *conn).await?;
    if idle != Some(true) { return Err(RoadmapError::Stale); }
    Ok(())
}

async fn event(conn: &mut PgConnection, scope: &Scope<'_>, item: &RoadmapItem, action: &str) -> Result<(),RoadmapError> {
    sqlx::query("INSERT INTO factory_roadmap_events(org_id,factory_project_id,roadmap_id,actor,action,before_value,after_value)
        SELECT org_id,factory_project_id,id,$4,$5,$6,to_jsonb(r) FROM factory_roadmap_items r
        WHERE org_id=$1 AND factory_project_id=$2 AND id::text=$3")
        .bind(scope.org).bind(scope.project).bind(&item.id).bind(scope.actor).bind(action).bind(sqlx::types::Json(item)).execute(conn).await?;
    Ok(())
}

pub(super) async fn apply(conn: &mut PgConnection, scope: &Scope<'_>, cfg: &Config, report: &RoadmapReport, command: RoadmapCommand) -> Result<(),RoadmapError> {
    let (org,project) = (scope.org,scope.project);
    match &command {
        RoadmapCommand::Propose { .. } => (),
        RoadmapCommand::Approve { revision,.. } | RoadmapCommand::Cancel { revision,.. } | RoadmapCommand::Reorder { revision,.. } => {
            if !report.can_approve { return Err(RoadmapError::Forbidden); }
            if revision != &report.revision { return Err(RoadmapError::Stale); }
        }
    }
    let lookup = |id: &str| report.items.iter().find(|i| i.id == id && !i.started).ok_or(RoadmapError::Invalid);
    match command {
        RoadmapCommand::Propose { title, objective_id, key_result_id, hypothesis, expected_delta, flow_item, dependencies, risk } => {
            if title.trim().is_empty() || title.len()>256 || hypothesis.trim().is_empty() || hypothesis.len()>1024
                || !expected_delta.is_finite() || expected_delta == 0.0 || !matches!(flow_item, FlowItem::Feature | FlowItem::Risk | FlowItem::Defect | FlowItem::Debt)
                || !report.goals.iter().any(|g| g.id==objective_id && g.keys.contains(&key_result_id)) { return Err(RoadmapError::Invalid); }
            if report.items.len()>=100 { return Err(RoadmapError::Capacity); }
            annotations(&report.items,i32::MAX,&dependencies,risk.as_deref())?;
            let id = Uuid::new_v4();
            let metadata = json!({"objectiveId":objective_id,"keyResultId":key_result_id,"hypothesis":hypothesis,
                "expectedDelta":expected_delta,"flowItem":flow_item,"planType":"planned","startTier":"smart","size":"small","roadmapId":id.to_string()});
            let card: Option<String> = sqlx::query_scalar("WITH phase AS (SELECT phase_key FROM board_phases WHERE org_id=$1 AND factory_project_id=$2
                AND board_key='work' AND kind='resting' ORDER BY position,phase_key LIMIT 1),
                work AS (INSERT INTO factory_work_items(id,org_id,factory_project_id,title,description,created_at,updated_at)
                  SELECT gen_random_uuid(),$1,$2,$3,$4,now(),now() FROM phase RETURNING id)
                INSERT INTO factory_board_items(id,org_id,factory_project_id,work_item_id,board,stages,stage_history,sessions,metadata,created_by,created_at,updated_at,changed_at)
                SELECT gen_random_uuid(),$1,$2,work.id::text,'work',jsonb_build_array(phase.phase_key),'[]','{}',$5,$6,now(),now(),now()
                FROM work CROSS JOIN phase RETURNING id::text")
                .bind(org).bind(project).bind(&title).bind(&hypothesis).bind(metadata).bind(scope.actor).fetch_optional(&mut *conn).await?;
            let card = card.ok_or(RoadmapError::Invalid)?;
            sqlx::query("WITH added AS (INSERT INTO factory_roadmap_items(id,org_id,factory_project_id,card_id,objective_id,key_result_id,hypothesis,expected_delta,flow_item,dependencies,risk,proposed_by,position)
                SELECT $3,$1,$2,$4,$5,$6,$7,$8,$9,$10,$11,$12,coalesce(max(position),0)+1 FROM factory_roadmap_items WHERE org_id=$1 AND factory_project_id=$2 RETURNING *)
                INSERT INTO factory_roadmap_events(org_id,factory_project_id,roadmap_id,actor,action,after_value)
                SELECT $1,$2,id,$12,'proposed',to_jsonb(added) FROM added")
                .bind(org).bind(project).bind(id).bind(card).bind(objective_id).bind(key_result_id).bind(hypothesis).bind(expected_delta)
                .bind(flow_item.to_string()).bind(json!(dependencies)).bind(risk).bind(scope.actor).execute(conn).await?;
        }
        RoadmapCommand::Approve { item_id,add_capacity,dependencies,risk,.. } => {
            let item = lookup(&item_id)?;
            let goal = report.goals.iter().find(|g| g.id == item.objective_id && g.keys.contains(&item.key_result_id)).ok_or(RoadmapError::Invalid)?;
            if !item.needs_review { return Err(RoadmapError::Stale); }
            let required = goal.approved + i64::from(item.state == "proposed");
            if required > 100 || (required>goal.capacity && !add_capacity) { return Err(RoadmapError::Capacity); }
            let extra = if required>goal.capacity { Some(i32::try_from(required).map_err(|_| RoadmapError::Capacity)?) } else { None };
            let mut live = Vec::new();
            for dep in &dependencies {
                if item.dependencies.contains(dep) && !item.waiting_on.contains(dep) { continue; }
                live.push(dep.clone());
            }
            if dependencies.len()>16 || item.dependencies.iter().any(|d| !item.waiting_on.contains(d) && !dependencies.contains(d)) { return Err(RoadmapError::Invalid); }
            annotations(&report.items,item.position,&live,risk.as_deref())?;
            lock_idle(conn,scope,item).await?;
            let changed = sqlx::query("UPDATE factory_roadmap_items SET state='approved', approved_by=$4,approved_goal=$5,approved_budget=$6,
                dependencies=$7,risk=$8,capacity_override=$9,updated_at=clock_timestamp()
                WHERE org_id=$1 AND factory_project_id=$2 AND id::text=$3 AND state IN ('proposed','approved') AND factory_roadmap_budget($1,$2,objective_id)=$6")
                .bind(org).bind(project).bind(&item.id).bind(scope.actor).bind(&cfg.hash).bind(&goal.limits).bind(json!(dependencies)).bind(risk).bind(extra).execute(&mut *conn).await?;
            if changed.rows_affected()!=1 { return Err(RoadmapError::Stale); }
            sqlx::query("UPDATE factory_board_items SET metadata=metadata || $4::jsonb, revision=revision+1,updated_at=now(),changed_at=now()
                WHERE org_id=$1 AND factory_project_id=$2 AND id::text=$3")
                .bind(org).bind(project).bind(&item.card_id).bind(json!({"roadmapId":item.id,"objectiveId":item.objective_id,
                    "keyResultId":item.key_result_id,"expectedDelta":item.expected_delta,"hypothesis":item.hypothesis,
                    "flowItem":item.flow_item,"planType":"planned","roadmapPosition":item.position}))
                .execute(&mut *conn).await?;
            event(conn,scope,item,"approved").await?;
        }
        RoadmapCommand::Reorder { ids,.. } => {
            if !respects_dependencies(&report.items,&ids) { return Err(RoadmapError::Invalid); }
            for (index,id) in ids.iter().enumerate() {
                let target = report.items.get(index).ok_or(RoadmapError::Invalid)?;
                if id == &target.id { continue; }
                let item = lookup(id)?;
                lock_idle(conn,scope,item).await?;
                sqlx::query("UPDATE factory_roadmap_items SET position=$4,updated_at=clock_timestamp() WHERE org_id=$1 AND factory_project_id=$2 AND id::text=$3")
                    .bind(org).bind(project).bind(id).bind(target.position).execute(&mut *conn).await?;
                sqlx::query("UPDATE factory_board_items SET metadata=metadata || jsonb_build_object('roadmapPosition',$4::integer),revision=revision+1,updated_at=now(),changed_at=now()
                    WHERE org_id=$1 AND factory_project_id=$2 AND id::text=$3")
                    .bind(org).bind(project).bind(&item.card_id).bind(target.position).execute(&mut *conn).await?;
                event(conn,scope,item,"reordered").await?;
            }
        }
        RoadmapCommand::Cancel { item_id,.. } => {
            let item = lookup(&item_id)?;
            lock_idle(conn,scope,item).await?;
            sqlx::query("UPDATE factory_board_items SET metadata=jsonb_set(metadata,'{planType}',to_jsonb('canceled'::text)),
                stages=jsonb_build_array('canceled'::text),stage_history=coalesce((SELECT jsonb_agg(CASE WHEN s->>'exitedAt' IS NULL AND stages ? (s->>'stage')
                  THEN s || jsonb_build_object('exitedAt',now(),'exitedBy',$4::text) ELSE s END ORDER BY n) FROM jsonb_array_elements(stage_history) WITH ORDINALITY h(s,n)),'[]'::jsonb)
                  || jsonb_build_array(jsonb_build_object('stage','canceled','enteredAt',now(),'by',$4::text)),revision=revision+1,updated_at=now(),changed_at=now()
                WHERE org_id=$1 AND factory_project_id=$2 AND id::text=$3")
                .bind(org).bind(project).bind(&item.card_id).bind(scope.actor).execute(conn).await?;
        }
    }
    Ok(())
}
