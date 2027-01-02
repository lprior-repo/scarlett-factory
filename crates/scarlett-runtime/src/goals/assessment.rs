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
    let assessed_at = sqlx::query_scalar::<_, DateTime<Utc>>(
        "WITH saved AS (INSERT INTO public.factory_goal_assessments \
         (org_id, project_id, objective_id, key_result_id, objective_since, assessor, verdict, assessed_at) \
         VALUES ($1,$2,$3,$4,$5,$6,$7,clock_timestamp()) \
         ON CONFLICT (org_id, project_id, objective_id, key_result_id) DO UPDATE SET \
         objective_since=EXCLUDED.objective_since, assessor=EXCLUDED.assessor, \
         verdict=EXCLUDED.verdict, assessed_at=clock_timestamp() RETURNING *) \
         INSERT INTO public.factory_goal_assessment_history \
         (org_id, project_id, objective_id, key_result_id, objective_since, assessor, verdict, assessed_at) \
         SELECT org_id, project_id, objective_id, key_result_id, objective_since, assessor, verdict, assessed_at \
         FROM saved RETURNING assessed_at",
    )
    .bind(org_id)
    .bind(project_id)
    .bind(&input.objective_id)
    .bind(&input.key_result_id)
    .bind(objective.since)
    .bind(assessor)
    .bind(verdict)
    .fetch_one(pool)
    .await?;
    Ok(Some(Assessment { judgment: input.judgment, assessor: assessor.to_owned(), assessed_at }))
}

pub(super) async fn assessment(
    pool: &PgPool,
    org_id: &str,
    project_id: &str,
    objective: &scarlett_core::goals::Objective,
    key_result_id: &str,
) -> Result<Option<Assessment>, GoalReadError> {
    let row = sqlx::query_as::<_, (String, String, DateTime<Utc>)>(
        "SELECT verdict, assessor, assessed_at FROM public.factory_goal_assessments \
         WHERE org_id=$1 AND project_id=$2 AND objective_id=$3 AND key_result_id=$4 AND objective_since=$5",
    )
    .bind(org_id)
    .bind(project_id)
    .bind(&objective.id)
    .bind(key_result_id)
    .bind(objective.since)
    .fetch_optional(pool)
    .await?;
    row.map(|(verdict, assessor, assessed_at)| {
        let judgment = match verdict.as_str() {
            "meets_expectation" => Judgment::MeetsExpectation,
            "needs_work" => Judgment::NeedsWork,
            _ => return Err(GoalReadError::InvalidAssessment),
        };
        Ok(Assessment { judgment, assessor, assessed_at })
    }).transpose()
}
