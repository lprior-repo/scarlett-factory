use crate::goals::{self, GoalReadError, RecordOutcomeSample};
use super::outcome_queue::CheckInput;
use crate::run_start::checkout::outcome_snapshot::{self, OutcomeSnapshot};
use crate::sandbox::{JobRequest, JobSpec, JobStatus, ResourceLimits, DEFAULT_STAGING_LIMIT_BYTES, supervisor};
use scarlett_core::goals::{ExecutableSpec, SpecKind};
use serde_json::{Value, json};
use sqlx::PgPool;
use std::time::Duration;
use tokio::sync::watch;
use uuid::Uuid;

#[path = "post_merge_defects.rs"]
mod defects;
#[path = "post_merge_escapes.rs"]
mod escapes;
#[path = "post_merge_performance.rs"]
mod performance;
#[cfg(test)]
#[path = "post_merge_budget_tests.rs"]
mod budget_tests;

#[derive(sqlx::FromRow)]
struct Check {
    id: Uuid,
    lease_token: Uuid,
    run_id: Uuid,
    verified_repository: Option<String>,
    verified_branch: Option<String>,
    source_repository_id: Option<String>,
    baseline_revision: Option<String>,
    outcome_input: Option<sqlx::types::Json<CheckInput>>,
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
    #[error("check evidence unavailable")]
    Missing,
    #[error("check is not configured for this work item")]
    Unconfigured,
    #[error("timed out")]
    TimedOut,
    #[error("cancelled")]
    Cancelled,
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
    use crate::pg::station_external::{self, Kind};
    let ready: Vec<(Uuid,String,String,String)> = sqlx::query_as("SELECT c.id,c.org_id,c.project_id,COALESCE(c.station_lane,'work')
        FROM scarlett_post_merge_checks c WHERE c.status IN ('pending','running') AND c.available_at<=now()
        AND NOT EXISTS (SELECT 1 FROM scarlett_post_merge_checks p WHERE p.org_id=c.org_id AND p.project_id=c.project_id
          AND p.objective_id IS NOT DISTINCT FROM c.objective_id AND p.key_result_id IS NOT DISTINCT FROM c.key_result_id
          AND p.merge_order < c.merge_order AND p.status IN ('pending','running'))
        ORDER BY c.merge_order LIMIT 32").fetch_all(pool).await?;
    for (id,org,project,lane) in ready {
        let mut tx = pool.begin().await?;
        station_external::lock(&mut tx,&org,&project).await?;
        let Some(token) = station_external::claim(&mut tx,&org,&project,&lane,Kind::Outcome,id).await? else { continue; };
        let check = sqlx::query_as("UPDATE scarlett_post_merge_checks SET status='running',lease_token=$2,failure_reason=NULL,before_value=NULL,after_value=NULL,outcome_change=NULL,result=NULL,
            available_at=clock_timestamp()+interval '1 hour',updated_at=now() WHERE id=$1 AND org_id=$3 AND project_id=$4 AND status IN ('pending','running') AND available_at<=now()
            RETURNING id,lease_token,run_id,verified_repository,verified_branch,source_repository_id,baseline_revision,outcome_input,org_id,project_id,work_item_id,objective_id,key_result_id,merge_commit_sha,check_kind")
            .bind(id).bind(token).bind(&org).bind(&project).fetch_optional(&mut *tx).await?;
        if check.is_some() {
            tx.commit().await?;
            return Ok(check);
        }
    }
    Ok(None)
}

pub async fn drain(pool: &PgPool, mut stop: watch::Receiver<bool>) {
    while !*stop.borrow() {
        let ready = match claim(pool).await {
            Ok(ready) => ready,
            Err(_) => {
                tracing::warn!("Post-merge check claim failed");
                None
            }
        };
        if let Some(check) = ready {
            if let Err(error) = process(pool, &check, stop.clone()).await
                && finish_error(pool,&check,&error).await.is_err() {
                tracing::warn!(check_id=%check.id,"Could not save outcome failure");
            }
            if let Err(error) = crate::pg::station_external::release(pool, check.lease_token).await {
                tracing::warn!(check_id=%check.id,%error,"Could not release outcome station capacity");
            }
            continue;
        }
        tokio::select! {
            _ = tokio::time::sleep(Duration::from_secs(10)) => (),
            _ = stop.changed() => break,
        }
    }
}

async fn finish_error(pool: &PgPool, check: &Check, error: &Error) -> sqlx::Result<()> {
    let (status,reason) = match error {
        Error::TimedOut => ("failed","timed_out"),
        Error::Cancelled => ("pending","cancelled"),
        Error::Unconfigured => ("skipped","not_configured"),
        Error::Missing => ("failed","invalid_check_output"),
        Error::Snapshot => ("failed","snapshot_unavailable"),
        Error::Goal(_) => ("failed","goal_recording_failed"),
        Error::Store(_) => ("failed","storage_failed"),
        Error::Sandbox(_) => ("failed","sandbox_failed"),
    };
    sqlx::query("UPDATE scarlett_post_merge_checks SET status=$5, failure_reason=$6,
        verdict=CASE WHEN $5='pending' THEN NULL ELSE 'inconclusive' END,
        link_status=CASE WHEN link_status='linked' AND $5='failed' THEN 'missing_telemetry' ELSE link_status END,
        result=COALESCE(result,'{}'::jsonb)||jsonb_build_object('reason',$6::text),
        settled_at=CASE WHEN $5='pending' THEN NULL ELSE clock_timestamp() END,
        lease_token=NULL,available_at=clock_timestamp(),updated_at=clock_timestamp()
        WHERE org_id=$1 AND project_id=$2 AND id=$3 AND lease_token=$4 AND status='running'")
        .bind(&check.org_id).bind(&check.project_id).bind(check.id).bind(check.lease_token)
        .bind(status).bind(reason).execute(pool).await?;
    Ok(())
}

fn execution_status(status: &JobStatus) -> Result<(),Error> {
    match status {
        JobStatus::TimedOut => Err(Error::TimedOut),
        JobStatus::Cancelled => Err(Error::Cancelled),
        JobStatus::Succeeded | JobStatus::Failed { .. } => Ok(()),
        _ => Err(Error::Missing),
    }
}

async fn process(pool: &PgPool, check: &Check, stop: watch::Receiver<bool>) -> Result<(), Error> {
    let input = &check.outcome_input.as_ref().ok_or(Error::Unconfigured)?.0;
    let (org,project,sha) = (check.org_id.clone(),check.project_id.clone(),check.merge_commit_sha.clone());
    let (source_id, repository, baseline) = (check.source_repository_id.clone(),check.verified_repository.clone(),check.baseline_revision.clone());
    let snapshot = tokio::task::spawn_blocking(move || outcome_snapshot::prepare(&org,&project,source_id.as_deref(),repository.as_deref(),&sha,baseline.as_deref()))
        .await.map_err(|_| Error::Snapshot)?.map_err(|_| Error::Snapshot)?;
    execute(pool,check,input,&snapshot,stop).await
}
async fn execute(pool:&PgPool,check:&Check,input:&CheckInput,snapshot:&OutcomeSnapshot,stop:watch::Receiver<bool>) -> Result<(),Error> {
    let (spec, metadata) = (&input.spec, &input.metadata);
    let objective=check.objective_id.as_deref().ok_or(Error::Missing)?;
    let key=check.key_result_id.as_deref().ok_or(Error::Missing)?;
    let item=check.work_item_id.as_deref().ok_or(Error::Missing)?;
    let before = run(snapshot, spec, metadata, &check.check_kind, true, stop.clone()).await?;
    let staged = sqlx::query("UPDATE scarlett_post_merge_checks SET before_value=$5,
        result=jsonb_build_object('parent',$6::text,'before',$5::float8,'baselinePassed',$7::boolean)
        WHERE org_id=$1 AND project_id=$2 AND id=$3 AND lease_token=$4 AND status='running'")
        .bind(&check.org_id).bind(&check.project_id).bind(check.id).bind(check.lease_token)
        .bind(before.1).bind(&snapshot.parent).bind(before.0).execute(pool).await?;
    if staged.rows_affected()==0 { return Ok(()); }
    let after = run(snapshot, spec, metadata, &check.check_kind, false, stop).await?;
    let measured = sqlx::query("UPDATE scarlett_post_merge_checks SET after_value=$5,outcome_change=$5::float8-before_value,
        result=result || jsonb_build_object('after',$5::float8,'specPassed',$6::boolean)
        WHERE org_id=$1 AND project_id=$2 AND id=$3 AND lease_token=$4 AND status='running'")
        .bind(&check.org_id).bind(&check.project_id).bind(check.id).bind(check.lease_token)
        .bind(after.1).bind(after.0).execute(pool).await?;
    if measured.rows_affected()==0 { return Ok(()); }
    let mut tx = pool.begin().await?;
    crate::pg::station_external::lock(&mut tx,&check.org_id,&check.project_id).await?;
    let held: Option<Uuid> = sqlx::query_scalar("SELECT id FROM scarlett_post_merge_checks WHERE id=$1 AND lease_token=$2 AND org_id=$3 AND project_id=$4 AND status='running' FOR UPDATE")
        .bind(check.id).bind(check.lease_token).bind(&check.org_id).bind(&check.project_id).fetch_optional(&mut *tx).await?;
    if held.is_none() { return Ok(()) }
    let performance_budget_met = after.2.map(|(sample, budget)| sample.meets(budget));
    let budget_met = input.budget_met && performance_budget_met != Some(false);
    let comparable = matches!((check.check_kind.as_str(), spec.kind), ("benchmark", SpecKind::Benchmark) | ("specification", SpecKind::PropertyTest | SpecKind::RecordedInputs | SpecKind::ReferenceImplementation | SpecKind::Simulation));
    let expected = input.expected_delta.filter(|_| comparable);
    let delta_met = expected.map(|value| (after.1 - before.1) / value >= 1.0);
    let mut result = json!({"parent":snapshot.parent,"before":before.1,"after":after.1,"passed":after.0 && budget_met,
        "specPassed":after.0,"baselinePassed":before.0,"propertyCheck":spec.kind == SpecKind::PropertyTest,
        "fuzzReplayTest":metadata["fuzzReplayTest"],
        "budgetMet":budget_met,"expectedDeltaMet":delta_met,"performanceBudgetMet":performance_budget_met});
    if let Some((sample, budget)) = after.2 {
        result["performanceMeasurements"] = json!(sample);
        result["performanceBudget"] = json!(budget);
    }
    if let Some(expected) = expected {
        let sample = RecordOutcomeSample { objective_id: objective.into(), key_result_id:key.into(), work_item_id:item.into(), commit_id:check.merge_commit_sha.clone(), value:after.1, baseline_commit_id:Some(snapshot.parent.clone()), expected_delta:Some(expected), budget_met:Some(budget_met) };
        let verdict = goals::save_comparison(&mut tx, &check.org_id, &check.project_id, &sample, before.1).await?;
        result["verdict"] = json!(verdict);
        result["expectedDelta"] = json!(expected);
        result["comparisonRecorded"] = json!(true);
    }
    settle(&mut tx,check,(after.0 && performance_budget_met != Some(false),after.1),result).await?;
    tx.commit().await?;
    Ok(())
}

async fn settle(tx: &mut sqlx::Transaction<'_,sqlx::Postgres>, check: &Check, after: (bool,f64), result:Value) -> Result<(), sqlx::Error> {
    let verdict = result["verdict"].as_str().unwrap_or("inconclusive");
    let settled = sqlx::query("UPDATE scarlett_post_merge_checks SET status=$3,measurement=$4,before_value=$5,after_value=$4,outcome_change=$4::float8-$5::float8,verdict=$6,result=$7,expected_delta=$10,failure_reason=NULL,lease_token=NULL,settled_at=clock_timestamp(),updated_at=now() WHERE id=$1 AND lease_token=$2 AND org_id=$8 AND project_id=$9 AND status='running'")
        .bind(check.id).bind(check.lease_token).bind(if after.0 {"passed"} else {"failed"}).bind(after.1).bind(result.get("before").and_then(Value::as_f64)).bind(verdict).bind(&result)
        .bind(&check.org_id).bind(&check.project_id).bind(result["expectedDelta"].as_f64()).execute(&mut **tx).await?;
    if settled.rows_affected() != 1 { return Ok(()); }
    escapes::record(tx, check, &result).await?;
    if after.0 { return Ok(()); }
    defects::record(tx, check, &result).await?;
    if check.check_kind == "specification"
        && let (Some(repo),Some(branch)) = (&check.verified_repository,&check.verified_branch) {
        notify_owner(tx,check,repo,branch).await?;
    }
    Ok(())
}

async fn notify_owner(tx: &mut sqlx::Transaction<'_,sqlx::Postgres>, check: &Check, repo: &str, branch: &str) -> sqlx::Result<()> {
    let Some((thread, resource)) = owner_notification_target(tx, check).await? else {
        return Ok(());
    };
    let signal = json!({"source":"factory","kind":"default_branch_check_failed","priority":"high",
        "summary":"Default-branch specification check failed. New work in the affected area is on hold.","sourceId":check.id,
        "dedupeKey":check.id,"deliverAt":chrono::Utc::now(),"payload":{"repository":repo,"branch":branch,
        "commit":check.merge_commit_sha,"workItemId":check.work_item_id,"runId":check.run_id}});
    crate::pg::notifications::receive(tx,&thread,&resource,"code-agent",&signal).await?;
    Ok(())
}

async fn owner_notification_target(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    check: &Check,
) -> sqlx::Result<Option<(String, String)>> {
    use crate::pg::memory_api::{MemoryScope, create_thread_in};
    use crate::pg::scarlett_memory::NewThread;

    let target: Option<(Uuid, String, Option<String>)> = sqlx::query_as(r#"SELECT p.id,p.created_by,t.id FROM projects p
        LEFT JOIN LATERAL (
            SELECT id FROM scarlett_threads t
            WHERE t.project_id=p.id AND t.org_id=p.org_id AND t."resourceId"=p.created_by
              AND NOT COALESCE(t.metadata @> '{"forkedSubagent":true}'::jsonb,false)
            ORDER BY (t.id='default-branch-alerts:' || p.id::text || ':' || p.created_by) DESC,t."updatedAt" DESC,t.id LIMIT 1
        ) t ON true WHERE p.org_id=$1 AND p.id::text=$2"#)
        .bind(&check.org_id).bind(&check.project_id).fetch_optional(&mut **tx).await?;
    let Some((project, owner, existing)) = target else { return Ok(None); };
    if let Some(thread) = existing { return Ok(Some((thread, owner))); }

    let thread = format!("default-branch-alerts:{project}:{owner}");
    let scope = MemoryScope::new(check.org_id.as_str(), project);
    let new = NewThread {
        id: &thread, resource_id: &owner, title: "Default branch alerts", metadata: &Value::Null,
    };
    create_thread_in(&mut **tx, &scope, new).await?.ok_or(sqlx::Error::RowNotFound)?;
    Ok(Some((thread, owner)))
}

type RunGrade = (bool, f64, Option<(performance::Measurements, scarlett_core::goals::PerformanceBudget)>);

async fn run(snapshot: &OutcomeSnapshot, spec:&ExecutableSpec, metadata:&Value, kind:&str, before:bool, stop:watch::Receiver<bool>) -> Result<RunGrade,Error> {
    let mut roots = snapshot.roots.clone();
    if before { roots.worktree = snapshot.baseline.clone(); }
    let benchmark = kind=="benchmark";
    let target = if benchmark && spec.kind!=SpecKind::Benchmark { metadata["benchmarkTarget"].as_str().ok_or(Error::Missing)? } else { &spec.target };
    let exact = if kind=="mutation" { Some(metadata["mutationTest"].as_str().ok_or(Error::Missing)?) }
        else if kind=="fuzz_replay" { Some(metadata["fuzzReplayTest"].as_str().ok_or(Error::Missing)?) }
        else if !benchmark && spec.kind!=SpecKind::Benchmark { Some(spec.target.as_str()) }
        else { None };
    let request = if benchmark { JobRequest::CargoBenchmark { package:spec.package.clone(),target:target.into() } }
        else if let Some(test)=exact { JobRequest::ExactCargoTest { package:spec.package.clone(),test:test.into() } }
        else { JobRequest::CargoTest { package:spec.package.clone(),filter:None } };
    let job = JobSpec { roots,toolchain:snapshot.toolchain.clone(),request,directory:None,timeout:Duration::from_secs(900),output_limit_bytes:1_048_576,staging_limit_bytes:DEFAULT_STAGING_LIMIT_BYTES,cpu_seconds:Some(300),resources:ResourceLimits::from_environment()? };
    if kind=="mutation" {
        let m = &metadata["mutation"];
        let text = |name:&str| m[name].as_str().filter(|s| !s.is_empty() && s.len()<=65_536).ok_or(Error::Missing);
        let mutation = supervisor::SourceMutation { file:text("file")?.into(), original:text("original")?.into(), replacement:text("replacement")?.into() };
        let original = supervisor::run(job.clone(),stop.clone()).await?;
        execution_status(&original.status)?;
        let test = exact.ok_or(Error::Missing)?;
        if original.status!=JobStatus::Succeeded || !named_result(&original.stdout,test,"ok") { return Err(Error::Missing) }
        let changed = supervisor::run_mutated_test(job,stop,mutation).await?;
        execution_status(&changed.status)?;
        return match changed.status {
            JobStatus::Failed {..} if named_result(&changed.stdout,test,"FAILED") => Ok((true,1.0,None)),
            JobStatus::Succeeded if named_result(&changed.stdout,test,"ok") => Ok((false,0.0,None)),
            _ => Err(Error::Missing),
        };
    }
    let output = supervisor::run(job,stop).await?;
    execution_status(&output.status)?;
    if benchmark && output.status==JobStatus::Succeeded {
        let mut values = output.stdout.lines().filter_map(|line| line.strip_prefix("outcome: "));
        let value = values.next().and_then(|s| s.parse::<f64>().ok()).filter(|n| n.is_finite() && *n>=0.0).ok_or(Error::Missing)?;
        if values.next().is_some() { return Err(Error::Missing) }
        let measured = match metadata.get("performanceBudget").filter(|_| !before) {
            Some(budget) => Some((performance::Measurements::from_output(&output.stdout).ok_or(Error::Missing)?,
                serde_json::from_value(budget.clone()).map_err(|_| Error::Missing)?)),
            None => None,
        };
        return Ok((spec.kind!=SpecKind::Benchmark || spec.accepts(true,Some(value)),value,measured));
    }
    if benchmark { return Err(Error::Missing); }
    match output.status {
        JobStatus::Succeeded if exact.map_or_else(|| scarlett_core::verification::complete_harness_runs(&output.stdout).is_some(), |test| named_result(&output.stdout,test,"ok")) => Ok((true,1.0,None)),
        JobStatus::Failed {..} if exact.map_or_else(|| output.stdout.contains(" ... FAILED"), |test| named_result(&output.stdout,test,"FAILED")) => Ok((false,0.0,None)),
        _ => Err(Error::Missing),
    }
}

#[cfg(test)]
#[path = "post_merge_tests.rs"]
mod tests;

fn named_result(stdout: &str, test: &str, verdict: &str) -> bool {
    stdout.lines().filter(|line| line.strip_prefix("test ").and_then(|rest| rest.split_once(" ... "))==Some((test,verdict))).count()==1
}
