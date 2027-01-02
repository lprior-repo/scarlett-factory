use std::path::Path;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use sqlx::PgPool;

use super::{GoalReadError, load};

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RecordOutcomeSample {
    pub objective_id: String,
    pub key_result_id: String,
    pub work_item_id: String,
    pub commit_id: String,
    pub value: f64,
    #[serde(default)]
    pub baseline_commit_id: Option<String>,
    #[serde(default)]
    pub expected_delta: Option<f64>,
    #[serde(default)]
    pub budget_met: Option<bool>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OutcomeSample {
    pub sampled_at: DateTime<Utc>,
    pub value: f64,
    pub attribution: Option<OutcomeAttribution>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OutcomeAttribution {
    pub baseline_commit_id: String,
    pub baseline: f64,
    pub delta: f64,
    pub expected_delta: f64,
    pub budget_met: bool,
    pub verdict: &'static str,
}

pub async fn record_outcome_sample(
    pool: &PgPool,
    path: &Path,
    org_id: &str,
    project_id: &str,
    input: &RecordOutcomeSample,
) -> Result<Option<OutcomeSample>, GoalReadError> {
    if !input.value.is_finite() || input.commit_id.is_empty() || input.commit_id.len() > 128 {
        return Ok(None);
    }
    let comparison = match (&input.baseline_commit_id, input.expected_delta, input.budget_met) {
        (None, None, None) => None,
        (Some(commit), Some(expected), Some(budget)) if !commit.is_empty() && commit.len() <= 128 && commit != &input.commit_id && expected.is_finite() && expected != 0.0 => Some((commit, expected, budget)),
        _ => return Ok(None),
    };
    let file = load(path).await?;
    let valid_goal = file.for_project(project_id).any(|objective| {
        objective.id == input.objective_id && objective.key_results.iter().any(|kr| kr.id == input.key_result_id)
    });
    if !valid_goal {
        return Ok(None);
    }
    let baseline = if let Some((commit, _, _)) = comparison {
        let value = sqlx::query_scalar::<_, f64>("SELECT value FROM public.factory_goal_outcome_samples WHERE org_id=$1 AND project_id=$2 AND objective_id=$3 AND key_result_id=$4 AND work_item_id=$5 AND commit_id=$6")
            .bind(org_id).bind(project_id).bind(&input.objective_id).bind(&input.key_result_id).bind(&input.work_item_id).bind(commit)
            .fetch_optional(pool).await?;
        let Some(value) = value else { return Ok(None) };
        Some(value)
    } else { None };
    let attribution = match (comparison, baseline) {
        (Some((commit, expected, budget)), Some(before)) => {
            let delta = input.value - before;
            if !delta.is_finite() { return Ok(None); }
            let progress = delta / expected;
            let verdict = if progress <= 0.0 { "refuted" } else if progress < 1.0 || !budget { "partial" } else { "confirmed" };
            Some(OutcomeAttribution { baseline_commit_id: commit.clone(), baseline: before, delta, expected_delta: expected, budget_met: budget, verdict })
        }
        _ => None,
    };
    let row = sqlx::query_as::<_, (DateTime<Utc>, f64)>(
        "INSERT INTO public.factory_goal_outcome_samples (org_id, project_id, objective_id, key_result_id, work_item_id, commit_id, value, baseline_commit_id, expected_delta, budget_met) \
         SELECT $1,$2,$3,$4,$5,$6,$7,$8,$9,$10 WHERE EXISTS (SELECT 1 FROM public.factory_work_items WHERE org_id=$1 AND factory_project_id=$2 AND id::text=$5) \
         ON CONFLICT (org_id, project_id, objective_id, key_result_id, work_item_id, commit_id) DO NOTHING RETURNING sampled_at, value",
    )
    .bind(org_id).bind(project_id).bind(&input.objective_id).bind(&input.key_result_id)
    .bind(&input.work_item_id).bind(&input.commit_id).bind(input.value)
    .bind(&input.baseline_commit_id).bind(input.expected_delta).bind(input.budget_met)
    .fetch_optional(pool).await?;
    Ok(row.map(|(sampled_at, value)| OutcomeSample { sampled_at, value, attribution }))
}
