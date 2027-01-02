mod comparison;
mod protocol;
mod variants;
mod reserve;
#[cfg(test)]
mod tests;

use std::path::Path;
use serde::Deserialize;
use serde_json::{Value, json};
use sqlx::{PgConnection, PgPool, types::Json};
use uuid::Uuid;
use protocol::{Protocol, Observation, Kind};

#[derive(Debug, thiserror::Error)]
pub enum LabError {
    #[error("{0}")]
    Invalid(&'static str),
    #[error("{0}")]
    Conflict(&'static str),
    #[error("Experiment not found")]
    Missing,
    #[error("Experiment storage unavailable")]
    Store(#[from] sqlx::Error),
}
use LabError::{Conflict, Invalid, Missing};

#[derive(Deserialize)]
#[serde(tag="lab", rename_all="snake_case", rename_all_fields="camelCase", deny_unknown_fields)]
pub enum Action {
    Recent,
    Register { protocol: Box<Protocol> },
    Observe { id: Uuid, observation: Box<Observation> },
    Inspect { id: Uuid },
    Decide { id: Uuid, decision: Decision, reason: String },
    Recheck { id: Uuid, observation: Box<Observation> },
    Variants { card: Uuid, approaches: Vec<String>, budget_id: Uuid, per_arm: i64 },
    Compare { id: Uuid },
    Select { id: Uuid, winner: Option<Uuid>, reason: String },
    Interrupt { reason: String },
    Restore,
}

#[derive(Deserialize, Clone, Copy, PartialEq)]
#[serde(rename_all="snake_case")]
pub enum Decision { Keep, RollBack }

#[derive(Clone, Copy)]
struct Scope<'a> { org: &'a str, project: &'a str, owner: &'a str }

pub async fn apply(pool: &PgPool, path: Option<&Path>, org: &str, project: Uuid, owner: &str, action: Action) -> Result<Value, LabError> {
    let project_id = project.to_string();
    let s = Scope { org, project: &project_id, owner };
    let mut tx = pool.begin().await?;
    crate::pg::station_external::lock(&mut tx, org, s.project).await?;
    let report = match action {
        Action::Recent => recent(&mut tx, s, path).await?,
        Action::Variants { card, approaches, budget_id, per_arm } => {
            let path = path.ok_or(Conflict("Configure project goals before creating variants"))?;
            let group = variants::start(&mut tx, s, path, project, card, approaches, budget_id, per_arm).await?;
            variants::compare(&mut tx, s, group, None).await?
        }
        Action::Compare { id } => variants::compare(&mut tx, s, id, None).await?,
        Action::Select { id, winner, reason } => variants::compare(&mut tx, s, id, Some((winner, reason))).await?,
        Action::Register { protocol } => {
            let id = register(&mut tx, s, &protocol).await?;
            study(&mut tx, s, id, Change::Read).await?
        }
        Action::Inspect { id } => study(&mut tx, s, id, Change::Read).await?,
        Action::Observe { id, observation } => study(&mut tx, s, id, Change::Record(observation)).await?,
        Action::Decide { id, decision, reason } => study(&mut tx, s, id, Change::Resolve(decision, reason)).await?,
        Action::Recheck { id, observation } => study(&mut tx, s, id, Change::Live(observation)).await?,
        Action::Interrupt { reason } => reserve::change(&mut tx, s, path, Some(reason)).await?,
        Action::Restore => reserve::change(&mut tx, s, path, None).await?,
    };
    tx.commit().await?;
    Ok(report)
}

async fn recent(db: &mut PgConnection, s: Scope<'_>, path: Option<&Path>) -> Result<Value, LabError> {
    let rows: Vec<Value> = sqlx::query_scalar("SELECT jsonb_build_object('id',s.id,'claim',s.protocol->>'claim','registeredAt',s.registered_at,
          'kind',s.protocol->>'kind','decision',d.decision,'verdict',d.evidence->>'verdict', 'rolledBack',EXISTS (
            SELECT 1 FROM factory_study_events e WHERE e.org_id=$1 AND e.project_id=$2 AND e.study_id=s.id AND e.event->>'decision'='roll_back'))
        FROM factory_studies s LEFT JOIN factory_study_decisions d ON d.org_id=s.org_id AND d.project_id=s.project_id AND d.study_id=s.id
        WHERE s.org_id=$1 AND s.project_id=$2 ORDER BY s.registered_at DESC,s.id LIMIT 50")
        .bind(s.org).bind(s.project).fetch_all(&mut *db).await?;
    let groups: Vec<Value> = sqlx::query_scalar("SELECT jsonb_build_object('id',id,'claim',hypothesis,'winner',winner,'decidedAt',decided_at)
        FROM factory_variant_groups WHERE org_id=$1 AND project_id=$2 ORDER BY started_at DESC,id LIMIT 50")
        .bind(s.org).bind(s.project).fetch_all(&mut *db).await?;
    let due: bool = sqlx::query_scalar("SELECT NOT EXISTS(SELECT 1 FROM factory_studies s JOIN factory_study_decisions d
        ON d.org_id=s.org_id AND d.project_id=s.project_id AND d.study_id=s.id WHERE s.org_id=$1 AND s.project_id=$2
        AND s.protocol->>'kind'='removal' AND d.evidence->>'complete'='true' AND d.decided_at>=now()-interval '3 months')")
        .bind(s.org).bind(s.project).fetch_one(&mut *db).await?;
    let reserve = reserve::status(db, s, path).await?;
    Ok(json!({"studies":rows,"groups":groups,"removalDue":due,"reserve":reserve}))
}

async fn register(db: &mut PgConnection, s: Scope<'_>, p: &Protocol) -> Result<Uuid, LabError> {
    p.validate()?;
    let id = Uuid::new_v4();
    sqlx::query("INSERT INTO factory_studies(org_id,project_id,id,registered_by,protocol) VALUES($1,$2,$3,$4,$5)")
        .bind(s.org).bind(s.project).bind(id).bind(s.owner).bind(Json(p)).execute(&mut *db).await?;
    let purpose = if p.kind == Kind::Tuning { "tuning" } else { "protected" };
    for case in &p.workload {
        let inserted = sqlx::query("INSERT INTO factory_study_cases(org_id,project_id,case_key,purpose) VALUES($1,$2,$3,$4) ON CONFLICT DO NOTHING")
            .bind(s.org).bind(s.project).bind(case).bind(purpose).execute(&mut *db).await?;
        if inserted.rows_affected() != 1 && !reusable(db, s, case, purpose).await? {
            return Err(Conflict("Evaluation work must be unseen and separate from tuning"));
        }
        if p.kind == Kind::Removal { freeze_replay(db, s, id, case).await?; }
    }
    Ok(id)
}

async fn reusable(db: &mut PgConnection, s: Scope<'_>, case: &str, purpose: &str) -> Result<bool, LabError> {
    if purpose != "tuning" { return Ok(false); }
    Ok(sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM factory_study_cases WHERE org_id=$1 AND project_id=$2 AND case_key=$3 AND purpose='tuning')")
        .bind(s.org).bind(s.project).bind(case).fetch_one(db).await?)
}

async fn freeze_replay(db: &mut PgConnection, s: Scope<'_>, id: Uuid, case: &str) -> Result<(), LabError> {
    let saved = sqlx::query("INSERT INTO factory_study_replays(org_id,project_id,study_id,work_item_id,version,commit_sha,contract,verification_run)
        SELECT $1,$2,$3,$4,c.version,i.commit_sha,r.locked_contract,p.run_id FROM factory_trial_accepted_integrations i
        JOIN factory_publication_receipts p ON p.org_id=i.org_id AND p.factory_project_id=i.project_id AND p.run_id=i.run_id
          AND p.protected_effect_id=i.effect_id AND p.verifier_enrollment IS NOT NULL AND p.trial_verification IS NOT NULL
        JOIN factory_run_bindings r ON r.org_id=i.org_id AND r.factory_project_id=i.project_id AND r.id::text=p.binding_id
        JOIN factory_board_items b ON b.org_id=i.org_id AND b.factory_project_id=i.project_id AND b.id::text=r.work_item_id
        JOIN factory_clause_contracts c ON c.org_id=b.org_id AND c.factory_project_id=b.factory_project_id AND c.work_item_id=b.work_item_id
          AND to_jsonb(c.version)=r.locked_contract->'version' AND c.clauses=r.locked_contract#>'{draft,contract,clauses}'
        WHERE i.org_id=$1 AND i.project_id=$2 AND i.work_item_id=$4 AND i.integrated_at<now()
        ORDER BY i.integrated_at DESC,i.run_id LIMIT 1")
        .bind(s.org).bind(s.project).bind(id).bind(case).execute(db).await?;
    if saved.rows_affected() == 1 { Ok(()) } else { Err(Invalid("Replay requires a past accepted bead with a locked contract and sealed verification")) }
}

enum Change { Read, Record(Box<Observation>), Resolve(Decision, String), Live(Box<Observation>) }

async fn study(db: &mut PgConnection, s: Scope<'_>, id: Uuid, change: Change) -> Result<Value, LabError> {
    let (Json(p), owner, at): (Json<Protocol>, String, chrono::DateTime<chrono::Utc>) = sqlx::query_as(
        "SELECT protocol,registered_by,registered_at FROM factory_studies WHERE org_id=$1 AND project_id=$2 AND id=$3 FOR UPDATE")
        .bind(s.org).bind(s.project).bind(id).fetch_optional(&mut *db).await?.ok_or(Missing)?;
    p.validate()?;
    let mut records: Vec<Json<Observation>> = sqlx::query_scalar("SELECT environment FROM factory_study_observations
        WHERE org_id=$1 AND project_id=$2 AND study_id=$3 ORDER BY (environment->>'ordinal')::int LIMIT 513")
        .bind(s.org).bind(s.project).bind(id).fetch_all(&mut *db).await?;
    let mut decision: Option<Value> = sqlx::query_scalar("SELECT evidence FROM factory_study_decisions WHERE org_id=$1 AND project_id=$2 AND study_id=$3")
        .bind(s.org).bind(s.project).bind(id).fetch_optional(&mut *db).await?;
    let mut live: Vec<Value> = sqlx::query_scalar("SELECT event FROM factory_study_events WHERE org_id=$1 AND project_id=$2 AND study_id=$3 ORDER BY ordinal LIMIT 1025")
        .bind(s.org).bind(s.project).bind(id).fetch_all(&mut *db).await?;
    match change {
        Change::Read => (),
        Change::Live(o) => {
            let kept = decision.as_ref().filter(|v| v["decision"] == "keep").ok_or(Conflict("No kept configuration"))?;
            let event = live_check(db, s, id, &p, kept, &live, &o).await?;
            live.push(event);
        }
        _ if decision.is_some() => return Err(Conflict("The experiment is closed")),
        Change::Record(o) => {
            p.check_next(id, &records, &o)?;
            observe(db, s, id, &o).await?;
            records.push(Json(*o));
        }
        Change::Resolve(choice, reason) => {
            let analysis = comparison::analyze(&p, &records)?;
            let evidence = analysis.decision(&p, choice, &reason, s.owner)?;
            let label = if choice == Decision::Keep { "keep" } else { "roll_back" };
            sqlx::query("INSERT INTO factory_study_decisions(org_id,project_id,study_id,decision_id,decided_by,decision,evidence)
                VALUES($1,$2,$3,gen_random_uuid(),$4,$5,$6)")
                .bind(s.org).bind(s.project).bind(id).bind(s.owner).bind(label).bind(&evidence).execute(&mut *db).await?;
            decision = Some(evidence);
        }
    }
    let analysis = comparison::analyze(&p, &records)?;
    let next = if decision.is_none() && !analysis.stopped { p.slot(id, records.len()) } else { None };
    Ok(json!({"id":id,"registeredBy":owner,"registeredAt":at,"protocol":p,"next":next,"analysis":analysis,
        "observations":records,"decision":decision,"live":live,"active":comparison::active(&p,decision.as_ref(),&live)}))
}

async fn observe(db: &mut PgConnection, s: Scope<'_>, id: Uuid, o: &Observation) -> Result<(), LabError> {
    let result = sqlx::query("INSERT INTO factory_study_observations(org_id,project_id,study_id,observation_id,work_item_id,arm,
        metric_value,guardrails,cost_microusd,failure,environment) VALUES($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11) ON CONFLICT DO NOTHING")
        .bind(s.org).bind(s.project).bind(id).bind(o.run).bind(&o.case).bind(&o.arm).bind(o.value)
        .bind(Json(&o.guards)).bind(o.cost).bind(&o.failure).bind(Json(o)).execute(db).await?;
    if result.rows_affected() == 1 { Ok(()) } else { Err(Conflict("Run already recorded")) }
}

async fn live_check(db: &mut PgConnection, s: Scope<'_>, id: Uuid, p: &Protocol, kept: &Value, live: &[Value], o: &Observation) -> Result<Value, LabError> {
    if live.len() >= 1024 || live.iter().any(|v| v["decision"] == "roll_back" || v["run"] == o.run.to_string())
        || kept["winner"] != o.arm || o.ordinal != live.len() || p.workload.contains(&o.case) {
        return Err(Conflict("Expected fresh live evidence for the current promoted configuration"));
    }
    o.validate(p)?;
    let breached = !o.safe(p) || o.cost > p.budget;
    let event = json!({"decision":if breached {"roll_back"} else {"maintain"},"run":o.run,"observation":o,
        "owner":s.owner,"rollback":p.rollback,"incumbent":p.incumbent});
    sqlx::query("INSERT INTO factory_study_events(org_id,project_id,study_id,ordinal,recorded_by,event) VALUES($1,$2,$3,$4,$5,$6)")
        .bind(s.org).bind(s.project).bind(id).bind(i32::try_from(o.ordinal).map_err(|_| Invalid("Invalid ordinal"))?)
        .bind(s.owner).bind(&event).execute(db).await?;
    Ok(event)
}
