use super::{Conflict, Invalid, LabError, Missing, Scope, Value, json, protocol::text};
use crate::pg::{clause_contracts, cost_control, cost_goal_budget};
use scarlett_core::board_engine::factory_contract::{work_item_branch,work_item_branch_source};
use sqlx::{PgConnection,Postgres,Transaction};
use uuid::Uuid;
use std::path::Path;

#[derive(sqlx::FromRow)]
struct Source {
    work_item_id: String,
    metadata: Value,
    origin: Option<Value>,
    source_metadata: Option<Value>,
}

fn siblings_fit(prior:i64,arms:usize) -> bool {
    i64::try_from(arms.saturating_sub(1)).is_ok_and(|extra| prior.saturating_add(extra)<=10)
}

fn total(approaches:&[String],per_arm:i64) -> Result<i64,LabError> {
    if !(2..=3).contains(&approaches.len()) || per_arm<=0 || !approaches.iter().enumerate().all(|(i,v)|
        text(v) && approaches.iter().take(i).all(|prior| !v.eq_ignore_ascii_case(prior))) {
        return Err(Invalid("Specify two or three distinct approaches and a positive per-arm ceiling"));
    }
    per_arm.checked_mul(i64::try_from(approaches.len()).map_err(|_| Invalid("Too many variants"))?).ok_or(Invalid("Variant budget overflow"))
}

async fn source(db:&mut PgConnection,s:Scope<'_>,card:Uuid) -> Result<Source,LabError> {
    sqlx::query_as("SELECT b.work_item_id,b.metadata,src.origin,src.source_metadata FROM factory_board_items b
        JOIN factory_work_items w ON w.org_id=b.org_id AND w.factory_project_id=b.factory_project_id AND w.id::text=b.work_item_id
        LEFT JOIN LATERAL (SELECT jsonb_build_object('integrationId',integration_id,'type',source_type) origin, metadata source_metadata
            FROM factory_work_item_sources WHERE org_id=$1 AND factory_project_id=$2 AND work_item_id=b.work_item_id
            ORDER BY (role IS NOT DISTINCT FROM 'attached'), created_at,id LIMIT 1) src ON true
        WHERE b.org_id=$1 AND b.factory_project_id=$2 AND b.id=$3 AND b.metadata->>'language'='rust'
        AND b.metadata->>'flowItem' IN ('feature','defect','risk','debt','improvement') AND NOT b.metadata ? 'variantGroup'
        AND NOT b.metadata ? 'variantWinnerHead' AND NOT b.metadata ? 'openPullRequestNumber'
        AND EXISTS (SELECT 1 FROM board_phases p WHERE p.org_id=$1 AND p.factory_project_id=$2 AND p.board_key=b.board AND p.kind='resting' AND b.stages=jsonb_build_array(p.phase_key))
        AND NOT EXISTS (SELECT 1 FROM factory_run_bindings r WHERE r.org_id=$1 AND r.factory_project_id=$2 AND r.work_item_id IN (b.id::text,b.work_item_id))
        AND NOT EXISTS (SELECT 1 FROM factory_board_item_tombstones t WHERE t.org_id=$1 AND t.factory_project_id=$2 AND t.id=b.id)
        FOR UPDATE OF b,w")
        .bind(s.org).bind(s.project).bind(card).fetch_optional(db).await?.ok_or(Conflict("Choose an unstarted Rust card at rest with an approved contract"))
}

pub(super) async fn start(tx: &mut Transaction<'_,Postgres>, s: Scope<'_>, path: &Path, project: Uuid, card: Uuid,
    approaches: Vec<String>, budget: Uuid, per_arm: i64) -> Result<Uuid,LabError> {
    let cost = total(&approaches,per_arm)?;
    let source = source(tx,s,card).await?;
    let m=&source.metadata;
    let objective=m["objectiveId"].as_str().ok_or(Invalid("Source requires an objective"))?;
    let file = super::super::load(path).await.map_err(|_| Invalid("Goal file could not be read"))?;
    let goal=file.for_project(s.project).find(|g|g.id==objective).ok_or(Invalid("Objective not found"))?;
    if !(goal.uncertain || goal.domain==scarlett_types::Domain::Incubation) || !super::super::work_hypothesis_matches(&file,s.project,m) {
        return Err(Conflict("Variants require an active uncertain or incubation objective with a measurable hypothesis"));
    }
    if goal.planning_inputs.as_ref().is_some_and(|v| v.budget.inference_micro_usd < cost.unsigned_abs())
        || cost_goal_budget::admission_paused(tx,s.org,s.project,objective).await? {
        return Err(Conflict("Goal planning budget is insufficient or paused"));
    }
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended(jsonb_build_array($1::text,$2::text,$3::text)::text,620))")
        .bind(s.org).bind(s.project).bind(objective).execute(&mut **tx).await?;
    let siblings: i64 = sqlx::query_scalar("SELECT count(*) FROM factory_variant_groups g
        JOIN factory_variant_arms a ON (a.org_id,a.project_id,a.group_id)=(g.org_id,g.project_id,g.id)
        WHERE g.org_id=$1 AND g.project_id=$2 AND g.objective=$3 AND a.work_item_id<>g.source_item
          AND g.started_at>=date_trunc('week',statement_timestamp(),'UTC')")
        .bind(s.org).bind(s.project).bind(objective).fetch_one(&mut **tx).await?;
    if !siblings_fit(siblings,approaches.len()) {
        return Err(Conflict("Weekly limit of ten extra siblings for this goal reached"));
    }
    let funds=cost_control::get_budget(tx,s.org,project,budget,jiff::Timestamp::now()).await.map_err(|_| Conflict("Goal budget unavailable"))?;
    if funds.goal_id.as_deref()!=Some(objective) || funds.unit!="microUsd" || m["startTier"]!=funds.tier || !funds.remaining.is_some_and(|v| v>=cost) {
        return Err(Conflict("Choose a funded goal budget in microUSD matching the card's starting tier"));
    }
    let locked=clause_contracts::lock_for_dispatch(tx,s.org,s.project,&card.to_string(),Some("factory-build")).await?
        .map_err(Invalid)?.ok_or(Invalid("An approved Rust clause contract is required"))?;
    let group=Uuid::new_v4();
    let inserted=sqlx::query("INSERT INTO factory_variant_groups(org_id,project_id,id,objective,key_result,hypothesis,expected_delta,source_item,contract_version,clause,budget_id,per_arm,started_by)
        VALUES($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13) ON CONFLICT DO NOTHING")
        .bind(s.org).bind(s.project).bind(group).bind(objective).bind(m["keyResultId"].as_str()).bind(&locked.hypothesis)
        .bind(m["expectedDelta"].as_f64()).bind(&source.work_item_id).bind(locked.version)
        .bind(i32::try_from(locked.clause).map_err(|_| Invalid("Clause out of range"))?).bind(budget).bind(per_arm).bind(s.owner).execute(&mut **tx).await?;
    if inserted.rows_affected()!=1 { return Err(Conflict("This objective already has an active group")); }
    for (index,approach) in approaches.iter().enumerate() {
        add_arm(tx,s,&source,card,group,locked.version,approach,index==0).await?;
    }
    Ok(group)
}

async fn add_arm(db:&mut PgConnection,s:Scope<'_>,source:&Source,card:Uuid,group:Uuid,version:i32,approach:&str,original:bool) -> Result<(),LabError> {
    let (arm,work)=if original { (card,source.work_item_id.clone()) } else { (Uuid::new_v4(),Uuid::new_v4().to_string()) };
    let provider = if original { work_item_branch_source(source.origin.as_ref()) } else { "manual".to_owned() };
    let mut branch_data=source.metadata.clone();
    if original && let Some(src)=source.source_metadata.as_ref().and_then(Value::as_object) && let Some(map)=branch_data.as_object_mut() { map.extend(src.clone()); }
    let branch=work_item_branch(&json!({"id":arm,"source":provider,"workItem":{"metadata":branch_data}}));
    let metadata=json!({"variantGroup":group,"approach":approach,"variantBranch":branch,"contractVersion":version,"planType":"planned"});
    if original {
        sqlx::query("UPDATE factory_board_items SET metadata=metadata || $4::jsonb,updated_at=now(),changed_at=now(),revision=revision+1
            WHERE org_id=$1 AND factory_project_id=$2 AND id=$3")
            .bind(s.org).bind(s.project).bind(card).bind(&metadata).execute(&mut *db).await?;
    } else {
        sqlx::query("INSERT INTO factory_work_items(id,org_id,factory_project_id,title,description,parent_work_item_id,created_at,updated_at)
            SELECT $3::text::uuid,org_id,factory_project_id,title,description,parent_work_item_id,now(),now() FROM factory_work_items
            WHERE org_id=$1 AND factory_project_id=$2 AND id::text=$4")
            .bind(s.org).bind(s.project).bind(&work).bind(&source.work_item_id).execute(&mut *db).await?;
        sqlx::query("INSERT INTO factory_board_items(id,org_id,factory_project_id,work_item_id,triage_type,accepted_at,board,parent_board_item_id,stages,stage_history,sessions,metadata,created_by,created_at,updated_at,changed_at)
            SELECT $3,org_id,factory_project_id,$4,triage_type,accepted_at,board,parent_board_item_id,stages,'[]','{}',metadata || $5::jsonb,$6,now(),now(),now()
            FROM factory_board_items WHERE org_id=$1 AND factory_project_id=$2 AND id=$7")
            .bind(s.org).bind(s.project).bind(arm).bind(&work).bind(&metadata).bind(s.owner).bind(card).execute(&mut *db).await?;
        copy_contract(db,s,&source.work_item_id,&work,version).await?;
    }
    sqlx::query("INSERT INTO factory_variant_arms(org_id,project_id,group_id,card_id,work_item_id,branch,approach) VALUES($1,$2,$3,$4,$5,$6,$7)")
        .bind(s.org).bind(s.project).bind(group).bind(arm).bind(&work).bind(branch).bind(approach).execute(&mut *db).await?;
    Ok(())
}

async fn copy_contract(db:&mut PgConnection,s:Scope<'_>,from:&str,to:&str,version:i32) -> Result<(),LabError> {
    for query in ["INSERT INTO factory_clause_contracts(org_id,factory_project_id,work_item_id,version,state,clauses,approved_test_changes)
        SELECT org_id,factory_project_id,$3,version,state,clauses,approved_test_changes FROM factory_clause_contracts WHERE org_id=$1 AND factory_project_id=$2 AND work_item_id=$4 AND version=$5 AND state='accepted'",
        "INSERT INTO factory_contract_submissions(org_id,factory_project_id,work_item_id,version,author_run_id,author_id,draft,expected_version,decision,reviewer_id,reviewed_at)
        SELECT org_id,factory_project_id,$3,version,author_run_id,author_id,draft,expected_version,decision,reviewer_id,reviewed_at FROM factory_contract_submissions WHERE org_id=$1 AND factory_project_id=$2 AND work_item_id=$4 AND version=$5 AND decision='approved'"] {
        let inserted=sqlx::query(query).bind(s.org).bind(s.project).bind(to).bind(from).bind(version).execute(&mut *db).await?;
        if inserted.rows_affected()!=1 { return Err(Conflict("Source contract changed")); }
    }
    Ok(())
}

#[derive(sqlx::FromRow,serde::Serialize)]
#[serde(rename_all="camelCase")]
struct Arm {
    card_id:Uuid, work_item_id:String, approach:String, branch:String, head:Option<String>,
    baseline:Option<String>, before:Option<f64>, after:Option<f64>, gain:Option<f64>, budget_met:Option<bool>,
    verified_run:Option<String>, approved:bool, active:bool, stages:Value,
}

const READ_ARMS:&str="SELECT a.card_id,a.work_item_id,a.approach,a.branch,p.revision AS head,
    x.baseline_commit_id AS baseline,z.value AS before,x.value AS after,sign(g.expected_delta)*(x.value-z.value) AS gain,x.budget_met,
    p.run_id AS verified_run,coalesce(b.metadata->>'reviewVerdict'='approve' AND b.metadata->>'reviewedHeadSha'=p.revision
       AND b.metadata->>'pullRequestHeadSha'=p.revision AND b.metadata->'reviewedPullRequestNumber'=b.metadata->'openPullRequestNumber',false) approved,
    EXISTS(SELECT 1 FROM factory_run_bindings r WHERE r.org_id=$1 AND r.factory_project_id=$2 AND r.work_item_id=a.card_id::text AND r.status='active') active,b.stages
    FROM factory_variant_arms a JOIN factory_variant_groups g ON (g.org_id,g.project_id,g.id)=(a.org_id,a.project_id,a.group_id)
    JOIN factory_board_items b ON b.org_id=$1 AND b.factory_project_id=$2 AND b.id=a.card_id
    LEFT JOIN LATERAL (SELECT p.run_id,p.revision FROM factory_publication_receipts p JOIN factory_run_bindings r
        ON r.org_id=p.org_id AND r.factory_project_id=p.factory_project_id AND r.id::text=p.binding_id
        WHERE p.org_id=$1 AND p.factory_project_id=$2 AND r.work_item_id=a.card_id::text AND r.branch=a.branch
        AND p.verifier_enrollment IS NOT NULL AND p.trial_verification IS NOT NULL AND p.created_at>=g.started_at
        AND r.locked_contract->'version'=to_jsonb(g.contract_version) AND r.locked_contract->'clause'=to_jsonb(g.clause)
        ORDER BY p.created_at DESC,p.run_id LIMIT 1) p ON true
    LEFT JOIN factory_goal_outcome_samples x ON x.org_id=$1 AND x.project_id=$2 AND x.objective_id=g.objective AND x.key_result_id=g.key_result
        AND x.work_item_id=a.work_item_id AND x.commit_id=p.revision AND x.expected_delta=g.expected_delta AND x.sampled_at>=g.started_at
    LEFT JOIN factory_goal_outcome_samples z ON z.org_id=$1 AND z.project_id=$2 AND z.objective_id=g.objective AND z.key_result_id=g.key_result
        AND z.work_item_id=a.work_item_id AND z.commit_id=x.baseline_commit_id
    WHERE a.org_id=$1 AND a.project_id=$2 AND a.group_id=$3 ORDER BY a.card_id LIMIT 4 FOR UPDATE OF b";

fn best(arms:&[Arm]) -> Option<&Arm> {
    let reference=arms.first()?;
    if !(2..=3).contains(&arms.len()) || arms.iter().any(|a| a.baseline.is_none() || a.baseline!=reference.baseline || a.before!=reference.before
        || !a.gain.is_some_and(f64::is_finite) || a.budget_met.is_none() || a.active) { return None; }
    arms.iter().filter(|a| a.approved && a.budget_met==Some(true) && a.gain.is_some_and(|v| v>0.0))
        .max_by(|a,b| a.gain.partial_cmp(&b.gain).map_or(std::cmp::Ordering::Equal, |v|v))
}

pub(super) async fn compare(db: &mut PgConnection, s: Scope<'_>, id: Uuid, select: Option<(Option<Uuid>,String)>) -> Result<Value,LabError> {
    let mut group: Value=sqlx::query_scalar("SELECT jsonb_build_object('id',id,'objective',objective,'keyResult',key_result,'hypothesis',hypothesis,
        'expectedDelta',expected_delta,'perArm',per_arm,'decidedAt',decided_at,'winner',winner,'evidence',evidence)
        FROM factory_variant_groups WHERE org_id=$1 AND project_id=$2 AND id=$3 FOR UPDATE")
        .bind(s.org).bind(s.project).bind(id).fetch_optional(&mut *db).await?.ok_or(Missing)?;
    let mut arms:Vec<Arm>=sqlx::query_as(READ_ARMS).bind(s.org).bind(s.project).bind(id).fetch_all(&mut *db).await?;
    let suggested=best(&arms).map(|v|v.card_id);
    if let Some((winner,reason))=select {
        if !text(&reason) { return Err(Invalid("Variant decision needs a bounded reason")); }
        if !group["decidedAt"].is_null() || arms.iter().any(|a|a.active) { return Err(Conflict("Group closed or still running")); }
        if winner.is_some() && winner!=suggested { return Err(Conflict("Only the best independently verified, reviewed improvement on a common baseline may win")); }
        let head=arms.iter().find(|a| Some(a.card_id)==winner).and_then(|a|a.head.as_ref());
        let evidence=json!({"reason":reason,"head":head,"arms":arms});
        let at:chrono::DateTime<chrono::Utc>=sqlx::query_scalar("UPDATE factory_variant_groups SET decided_at=now(),decided_by=$4,winner=$5,evidence=$6
            WHERE org_id=$1 AND project_id=$2 AND id=$3 AND decided_at IS NULL RETURNING decided_at")
            .bind(s.org).bind(s.project).bind(id).bind(s.owner).bind(winner).bind(&evidence).fetch_one(&mut *db).await?;
        close(db,s,id,winner,head).await?;
        group["decidedAt"]=json!(at);
        group["winner"]=json!(winner);
        group["evidence"]=evidence;
        for a in arms.iter_mut().filter(|a|Some(a.card_id)!=winner) { a.stages=json!(["canceled"]); }
    }
    Ok(json!({"group":group,"arms":arms,"recommended":suggested}))
}

async fn close(db:&mut PgConnection,s:Scope<'_>,id:Uuid,winner:Option<Uuid>,head:Option<&String>) -> Result<(),LabError> {
    sqlx::query("UPDATE factory_board_items b SET stages='[\"canceled\"]'::jsonb,
        metadata=metadata || '{\"closeReason\":\"canceled-by-design\",\"planType\":\"planned\"}'::jsonb,
        stage_history=coalesce((SELECT jsonb_agg(CASE WHEN v->>'exitedAt' IS NULL AND b.stages ? (v->>'stage')
        THEN v || jsonb_build_object('exitedAt',now(),'exitedBy',$5::text) ELSE v END ORDER BY n) FROM jsonb_array_elements(b.stage_history) WITH ORDINALITY h(v,n)),'[]')
        || jsonb_build_array(jsonb_build_object('stage','canceled','enteredAt',now(),'by',$5::text,'reason','canceled-by-design')),
        revision=revision+1,updated_at=now(),changed_at=now() WHERE b.org_id=$1 AND b.factory_project_id=$2 AND b.id IN
        (SELECT card_id FROM factory_variant_arms WHERE org_id=$1 AND project_id=$2 AND group_id=$3 AND card_id IS DISTINCT FROM $4)")
        .bind(s.org).bind(s.project).bind(id).bind(winner).bind(s.owner).execute(&mut *db).await?;
    if let Some(card)=winner {
        sqlx::query("UPDATE factory_board_items SET metadata=metadata || jsonb_build_object('variantWinnerHead',$4::text),revision=revision+1,updated_at=now(),changed_at=now()
            WHERE org_id=$1 AND factory_project_id=$2 AND id=$3").bind(s.org).bind(s.project).bind(card).bind(head).execute(db).await?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn counts_source_once_and_rejects_duplicate_or_unfundable_arms() -> Result<(),LabError> {
        assert!(siblings_fit(9,2));
        assert!(!siblings_fit(9,3));
        assert!(!siblings_fit(10,2));
        assert_eq!(total(&["a".into(),"b".into()],20)?,40);
        assert!(total(&["a".into(),"A".into()],20).is_err());
        assert!(total(&["a".into(),"b".into()],i64::MAX).is_err());
        Ok(())
    }
    #[test]
    fn winner_requires_comparable_reviewed_improvement() {
        let arm=|gain| Arm { card_id:Uuid::new_v4(),work_item_id:String::new(),approach:String::new(),branch:String::new(),head:Some("abc".into()),
            baseline:Some("base".into()),before:Some(1.0),after:Some(1.0+gain),gain:Some(gain),budget_met:Some(true),verified_run:Some("run".into()),approved:true,active:false,stages:json!([]) };
        let mut arms=[arm(1.0),arm(2.0)];
        assert_eq!(best(&arms).map(|a|a.card_id),Some(arms[1].card_id));
        arms[1].approved=false;
        assert_eq!(best(&arms).map(|a|a.card_id),Some(arms[0].card_id));
        arms[1].baseline=Some("other".into());
        assert!(best(&arms).is_none());
    }
}
