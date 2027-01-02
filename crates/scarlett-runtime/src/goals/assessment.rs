use std::path::Path;

use chrono::{DateTime, Utc};
use scarlett_core::goals::{Assessment, Judgment, Metric, RecordAssessment};
use sqlx::PgPool;

use super::{GoalReadError, load};

pub async fn record_assessment(
    pool: &PgPool,
    path: &Path,
    org_id: &str,
    project_id: &str,
    assessor: &str,
    input: &RecordAssessment,
) -> Result<Option<Assessment>, GoalReadError> {
    let file = load(path).await?;
    let Some(objective) = file
        .for_project(project_id)
        .find(|objective| objective.id == input.objective_id)
    else {
        return Ok(None);
    };
    if !objective.key_results.iter().any(|result| {
        result.id == input.key_result_id && result.metric == Metric::HumanJudgment
    }) {
        return Ok(None);
    }
    let verdict = match input.judgment {
        Judgment::MeetsExpectation => "meets_expectation",
        Judgment::NeedsWork => "needs_work",
    };
    let mut tx = pool.begin().await?;
    if let Some(operation) = input.operation_id.as_deref() {
        if operation.is_empty() || operation.len() > 128 || operation.chars().any(char::is_control) {
            return Ok(None);
        }
        sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1, 0))")
            .bind(format!("assessment:{org_id}:{project_id}:{operation}"))
            .execute(&mut *tx).await?;
        let prior = sqlx::query_as::<_, (String, String, DateTime<Utc>, String, String, Option<String>, DateTime<Utc>)>(
            "SELECT objective_id,key_result_id,objective_since,assessor,verdict,run_id,assessed_at FROM public.factory_goal_assessment_history WHERE org_id=$1 AND project_id=$2 AND operation_id=$3",
        ).bind(org_id).bind(project_id).bind(operation).fetch_optional(&mut *tx).await?;
        if let Some((objective_id, key_result_id, since, owner, prior_verdict, run_id, assessed_at)) = prior {
            if objective_id != input.objective_id || key_result_id != input.key_result_id || since != objective.since
                || owner != assessor || prior_verdict != verdict || run_id != input.run_id {
                return Ok(None);
            }
            return Ok(Some(Assessment { judgment: input.judgment, assessor: owner, assessed_at }));
        }
    }
    if let Some(run_id) = input.run_id.as_deref() {
        if run_id.is_empty() || run_id.len() > 256 || run_id.chars().any(char::is_control) {
            return Ok(None);
        }
        let exists: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM public.factory_agent_calls WHERE org_id=$1 AND project_id::text=$2 AND run_id=$3 UNION ALL SELECT 1 FROM public.factory_open_runs WHERE org_id=$1 AND factory_project_id=$2 AND kickoff_id=$3 UNION ALL SELECT 1 FROM public.scarlett_api_runs WHERE org=$1 AND project_id=$2 AND run_id::text=$3)",
        ).bind(org_id).bind(project_id).bind(run_id).fetch_one(&mut *tx).await?;
        if !exists { return Ok(None); }
    }
    let assessed_at = sqlx::query_scalar::<_, DateTime<Utc>>(
        "WITH saved AS (INSERT INTO public.factory_goal_assessments \
         (org_id, project_id, objective_id, key_result_id, objective_since, assessor, verdict, assessed_at) \
         VALUES ($1,$2,$3,$4,$5,$6,$7,clock_timestamp()) \
         ON CONFLICT (org_id, project_id, objective_id, key_result_id) DO UPDATE SET \
         objective_since=EXCLUDED.objective_since, assessor=EXCLUDED.assessor, \
         verdict=EXCLUDED.verdict, assessed_at=clock_timestamp() RETURNING *) \
         INSERT INTO public.factory_goal_assessment_history \
         (org_id, project_id, objective_id, key_result_id, objective_since, assessor, verdict, assessed_at, operation_id, run_id) \
         SELECT org_id, project_id, objective_id, key_result_id, objective_since, assessor, verdict, assessed_at, $8, $9 \
         FROM saved RETURNING assessed_at",
    )
    .bind(org_id)
    .bind(project_id)
    .bind(&input.objective_id)
    .bind(&input.key_result_id)
    .bind(objective.since)
    .bind(assessor)
    .bind(verdict)
    .bind(&input.operation_id)
    .bind(&input.run_id)
    .fetch_one(&mut *tx)
    .await?;
    if let Some(run_id) = input.run_id.as_deref() {
        if input.judgment == Judgment::MeetsExpectation {
            sqlx::query("INSERT INTO public.factory_accepted_goal_runs (org_id,project_id,objective_id,key_result_id,run_id,assessor) VALUES ($1,$2,$3,$4,$5,$6) ON CONFLICT (org_id,project_id,objective_id,key_result_id,run_id) DO UPDATE SET assessor=EXCLUDED.assessor,accepted_at=clock_timestamp()")
                .bind(org_id).bind(project_id).bind(&input.objective_id).bind(&input.key_result_id).bind(run_id).bind(assessor).execute(&mut *tx).await?;
        } else {
            sqlx::query("DELETE FROM public.factory_accepted_goal_runs WHERE org_id=$1 AND project_id=$2 AND objective_id=$3 AND key_result_id=$4 AND run_id=$5")
                .bind(org_id).bind(project_id).bind(&input.objective_id).bind(&input.key_result_id).bind(run_id).execute(&mut *tx).await?;
        }
    }
    tx.commit().await?;
    Ok(Some(Assessment { judgment: input.judgment, assessor: assessor.to_owned(), assessed_at }))
}

pub(super) async fn assessment(
    pool: &PgPool,
    org_id: &str,
    project_id: &str,
    objective: &scarlett_core::goals::Objective,
    key_result_id: &str,
    until: Option<DateTime<Utc>>,
) -> Result<Option<(Assessment, i64)>, GoalReadError> {
    let row = sqlx::query_as::<_, (String, String, DateTime<Utc>, i64)>(
        "SELECT verdict, assessor, assessed_at, id FROM public.factory_goal_assessment_history \
         WHERE org_id=$1 AND project_id=$2 AND objective_id=$3 AND key_result_id=$4 AND objective_since=$5 \
         AND ($6::timestamptz IS NULL OR assessed_at < $6) ORDER BY assessed_at DESC, id DESC LIMIT 1",
    )
    .bind(org_id)
    .bind(project_id)
    .bind(&objective.id)
    .bind(key_result_id)
    .bind(objective.since)
    .bind(until)
    .fetch_optional(pool)
    .await?;
    row.map(|(verdict, assessor, assessed_at, id)| {
        let judgment = match verdict.as_str() {
            "meets_expectation" => Judgment::MeetsExpectation,
            "needs_work" => Judgment::NeedsWork,
            _ => return Err(GoalReadError::InvalidAssessment),
        };
        Ok((Assessment { judgment, assessor, assessed_at }, id))
    }).transpose()
}
