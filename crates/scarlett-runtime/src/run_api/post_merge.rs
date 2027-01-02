use crate::goals::{self, GoalReadError, RecordOutcomeSample};
use crate::run_start::checkout::outcome_snapshot::{self, OutcomeSnapshot};
use crate::sandbox::{JobRequest, JobSpec, JobStatus, ResourceLimits, DEFAULT_STAGING_LIMIT_BYTES, supervisor};
use scarlett_core::goals::{ExecutableSpec, SpecKind};
use serde_json::{Value, json};
use sqlx::PgPool;
use std::{path::Path, time::Duration};
use tokio::sync::watch;
use uuid::Uuid;

#[derive(sqlx::FromRow)]
struct Check {
    id: Uuid,
    lease_token: Uuid,
    org_id: String,
    project_id: String,
    work_item_id: Option<String>,
    objective_id: Option<String>,
    key_result_id: Option<String>,
    merge_commit_sha: String,
    check_kind: String,
}

#[derive(Debug, thiserror::Error)]
enum Error {
    #[error("check configuration or evidence unavailable")]
    Missing,
    #[error("snapshot unavailable")]
    Snapshot,
    #[error(transparent)]
    Goal(#[from] GoalReadError),
    #[error(transparent)]
    Store(#[from] sqlx::Error),
    #[error(transparent)]
    Sandbox(#[from] crate::sandbox::SandboxError),
}

async fn claim(pool: &PgPool) -> Result<Option<Check>, sqlx::Error> {
    sqlx::query_as("WITH next AS (SELECT id FROM scarlett_post_merge_checks c WHERE status IN ('pending','running') AND available_at<=now()
        AND NOT EXISTS (SELECT 1 FROM scarlett_post_merge_checks p WHERE p.org_id=c.org_id AND p.project_id=c.project_id
          AND p.objective_id=c.objective_id AND p.key_result_id=c.key_result_id AND p.check_kind=c.check_kind
          AND (p.created_at,p.id)<(c.created_at,c.id) AND p.status IN ('pending','running'))
        ORDER BY created_at,id LIMIT 1 FOR UPDATE SKIP LOCKED)
        UPDATE scarlett_post_merge_checks c SET status='running',lease_token=gen_random_uuid(),available_at=now()+interval '1 hour',updated_at=now()
        FROM next WHERE c.id=next.id RETURNING c.id,c.lease_token,c.org_id,c.project_id,c.work_item_id,c.objective_id,c.key_result_id,c.merge_commit_sha,c.check_kind")
        .fetch_optional(pool).await
}

pub async fn drain(pool: &PgPool, mut stop: watch::Receiver<bool>) {
    while !*stop.borrow() {
        if let Ok(Some(check)) = claim(pool).await {
            if process(pool, &check, stop.clone()).await.is_err() {
                let _ = sqlx::query("UPDATE scarlett_post_merge_checks SET status='pending',result=jsonb_build_object('reason','evidence_unavailable'),available_at=now()+interval '5 minutes',lease_token=NULL,updated_at=now() WHERE id=$1 AND lease_token=$2")
                    .bind(check.id).bind(check.lease_token).execute(pool).await;
            }
        }
        tokio::select! {
            _ = tokio::time::sleep(Duration::from_secs(10)) => (),
            _ = stop.changed() => break,
        }
    }
}

async fn process(pool: &PgPool, check: &Check, stop: watch::Receiver<bool>) -> Result<(), Error> {
    let path = std::env::var_os(goals::GOALS_FILE_ENV).ok_or(Error::Missing)?;
    let path = Path::new(&path);
    let file = goals::load(path).await?;
    let objective = check.objective_id.as_deref().ok_or(Error::Missing)?;
    let key = check.key_result_id.as_deref().ok_or(Error::Missing)?;
    let item = check.work_item_id.as_deref().ok_or(Error::Missing)?;
    let spec = file.for_project(&check.project_id).find(|o| o.id==objective)
        .and_then(|o| o.key_results.iter().find(|k| k.id==key)).and_then(|k| k.executable_spec.as_ref()).ok_or(Error::Missing)?;
    let metadata: Value = sqlx::query_scalar("SELECT metadata FROM factory_board_items WHERE org_id=$1 AND factory_project_id=$2 AND work_item_id=$3 LIMIT 1")
        .bind(&check.org_id).bind(&check.project_id).bind(item).fetch_one(pool).await?;
    let (org,project,sha) = (check.org_id.clone(),check.project_id.clone(),check.merge_commit_sha.clone());
    let snapshot = tokio::task::spawn_blocking(move || outcome_snapshot::prepare(&org,&project,&sha)).await.map_err(|_| Error::Snapshot)?.map_err(|_| Error::Snapshot)?;
    let before = run(&snapshot, spec, &metadata, &check.check_kind, true, stop.clone()).await?;
    let after = run(&snapshot, spec, &metadata, &check.check_kind, false, stop).await?;
    let mut tx = pool.begin().await?;
    let held: bool = sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM scarlett_post_merge_checks WHERE id=$1 AND lease_token=$2 AND status='running' FOR UPDATE)")
        .bind(check.id).bind(check.lease_token).fetch_one(&mut *tx).await?;
    if !held { return Ok(()) }
    let mut result = json!({"parent":snapshot.parent,"before":before.1,"after":after.1,"passed":after.0});
    if check.check_kind == "benchmark" && spec.kind == SpecKind::Benchmark {
        let expected = metadata["expectedDelta"].as_f64().filter(|n| n.is_finite() && *n!=0.0).ok_or(Error::Missing)?;
        let budget_met = sqlx::query_scalar::<_,bool>("SELECT NOT EXISTS(SELECT 1 FROM factory_goal_budget_states WHERE org_id=$1 AND project_id::text=$2 AND goal_id=$3 AND status='needs_owner')")
            .bind(&check.org_id).bind(&check.project_id).bind(objective).fetch_one(&mut *tx).await?;
        let sample = RecordOutcomeSample { objective_id: objective.into(), key_result_id:key.into(), work_item_id:item.into(), commit_id:check.merge_commit_sha.clone(), value:after.1, baseline_commit_id:Some(snapshot.parent.clone()), expected_delta:Some(expected), budget_met:Some(budget_met) };
        goals::save_comparison(&mut tx, &check.org_id, &check.project_id, &sample, before.1).await?;
        result["comparisonRecorded"] = json!(true);
    }
    settle(&mut tx,check,after,result).await?;
    tx.commit().await?;
    Ok(())
}

async fn settle(tx: &mut sqlx::Transaction<'_,sqlx::Postgres>, check: &Check, after: (bool,f64), result:Value) -> Result<(), sqlx::Error> {
    sqlx::query("UPDATE scarlett_post_merge_checks SET status=$3,measurement=$4,result=$5,lease_token=NULL,updated_at=now() WHERE id=$1 AND lease_token=$2")
        .bind(check.id).bind(check.lease_token).bind(if after.0 {"passed"} else {"failed"}).bind(after.1).bind(result).execute(&mut **tx).await?;
    Ok(())
}

async fn run(snapshot: &OutcomeSnapshot, spec:&ExecutableSpec, metadata:&Value, kind:&str, before:bool, stop:watch::Receiver<bool>) -> Result<(bool,f64),Error> {
    let mut roots = snapshot.roots.clone();
    if before { roots.worktree = snapshot.baseline.clone(); }
    let benchmark = kind=="benchmark";
    let target = if benchmark && spec.kind!=SpecKind::Benchmark { metadata["benchmarkTarget"].as_str().ok_or(Error::Missing)? } else { &spec.target };
    let request = if benchmark { JobRequest::CargoBenchmark { package:spec.package.clone(),target:target.into() } }
        else if kind=="mutation" { JobRequest::ExactCargoTest { package:spec.package.clone(),test:metadata["mutationTest"].as_str().ok_or(Error::Missing)?.into() } }
        else { JobRequest::CargoTest { package:spec.package.clone(),filter:None } };
    let job = JobSpec { roots,toolchain:snapshot.toolchain.clone(),request,directory:None,timeout:Duration::from_secs(900),output_limit_bytes:1_048_576,staging_limit_bytes:DEFAULT_STAGING_LIMIT_BYTES,cpu_seconds:Some(300),resources:ResourceLimits::from_environment()? };
    if kind=="mutation" {
        let m = &metadata["mutation"];
        let text = |name:&str| m[name].as_str().filter(|s| !s.is_empty() && s.len()<=65_536).ok_or(Error::Missing);
        let mutation = supervisor::SourceMutation { file:text("file")?.into(), original:text("original")?.into(), replacement:text("replacement")?.into() };
        let original = supervisor::run(job.clone(),stop.clone()).await?;
        if original.status!=JobStatus::Succeeded || !original.stdout.lines().any(|line| line.starts_with("test ") && line.ends_with(" ... ok")) { return Err(Error::Missing) }
        let changed = supervisor::run_mutated_test(job,stop,mutation).await?;
        return match changed.status {
            JobStatus::Failed {..} if changed.stdout.contains(" ... FAILED") => Ok((true,1.0)),
            JobStatus::Succeeded if changed.stdout.contains(" ... ok") => Ok((false,0.0)),
            _ => Err(Error::Missing),
        };
    }
    let output = supervisor::run(job,stop).await?;
    if benchmark && output.status==JobStatus::Succeeded {
        let mut values = output.stdout.lines().filter_map(|line| line.strip_prefix("outcome: "));
        let value = values.next().and_then(|s| s.parse::<f64>().ok()).filter(|n| n.is_finite() && *n>=0.0).ok_or(Error::Missing)?;
        if values.next().is_some() { return Err(Error::Missing) }
        return Ok((spec.accepts(true,Some(value)),value));
    }
    match output.status {
        JobStatus::Succeeded if scarlett_core::verification::complete_harness_runs(&output.stdout).is_some() => Ok((true,1.0)),
        JobStatus::Failed {..} if output.stdout.contains(" ... FAILED") => Ok((false,0.0)),
        _ => Err(Error::Missing),
    }
}
