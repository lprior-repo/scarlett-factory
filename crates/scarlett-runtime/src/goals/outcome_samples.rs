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
            Some(attribution(commit.clone(), before, input.value, expected, budget).ok_or(GoalReadError::Count)?)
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

#[cfg(target_os = "linux")]
pub(crate) async fn save_comparison(tx: &mut sqlx::Transaction<'_, sqlx::Postgres>, org: &str, project: &str, sample: &RecordOutcomeSample, before: f64) -> Result<(), GoalReadError> {
    let baseline = sample.baseline_commit_id.as_deref().ok_or(GoalReadError::Count)?;
    let expected = sample.expected_delta.ok_or(GoalReadError::Count)?;
    let budget = sample.budget_met.ok_or(GoalReadError::Count)?;
    if !before.is_finite() || attribution(baseline.into(),before,sample.value,expected,budget).is_none() { return Err(GoalReadError::Count) }
    sqlx::query("INSERT INTO factory_goal_outcome_samples (org_id,project_id,objective_id,key_result_id,work_item_id,commit_id,value) VALUES ($1,$2,$3,$4,$5,$6,$7) ON CONFLICT DO NOTHING")
        .bind(org).bind(project).bind(&sample.objective_id).bind(&sample.key_result_id).bind(&sample.work_item_id).bind(baseline).bind(before).execute(&mut **tx).await?;
    let existing: f64 = sqlx::query_scalar("SELECT value FROM factory_goal_outcome_samples WHERE org_id=$1 AND project_id=$2 AND objective_id=$3 AND key_result_id=$4 AND work_item_id=$5 AND commit_id=$6")
        .bind(org).bind(project).bind(&sample.objective_id).bind(&sample.key_result_id).bind(&sample.work_item_id).bind(baseline).fetch_one(&mut **tx).await?;
    if existing!=before { return Err(GoalReadError::Count) }
    let recorded = sqlx::query("INSERT INTO factory_goal_outcome_samples (org_id,project_id,objective_id,key_result_id,work_item_id,commit_id,value,baseline_commit_id,expected_delta,budget_met) VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10) ON CONFLICT (org_id,project_id,objective_id,key_result_id,work_item_id,commit_id) DO UPDATE SET value=EXCLUDED.value,baseline_commit_id=EXCLUDED.baseline_commit_id,expected_delta=EXCLUDED.expected_delta,budget_met=EXCLUDED.budget_met")
        .bind(org).bind(project).bind(&sample.objective_id).bind(&sample.key_result_id).bind(&sample.work_item_id).bind(&sample.commit_id).bind(sample.value).bind(baseline).bind(expected).bind(budget).execute(&mut **tx).await?;
    assert_eq!(recorded.rows_affected(),1);
    Ok(())
}

pub async fn record_finished_check(
    pool: &PgPool, path: &Path, org_id: &str, project_id: &str, check_id: uuid::Uuid,
    expected_delta: f64, budget_met: bool,
) -> Result<Option<OutcomeSample>, GoalReadError> {
    let row = sqlx::query_as::<_, (String, String, String, String, f64, String, f64)>(
        "SELECT c.objective_id,c.key_result_id,c.work_item_id,c.merge_commit_sha,c.measurement,p.merge_commit_sha,p.measurement \
         FROM public.scarlett_post_merge_checks c JOIN public.scarlett_post_merge_checks p \
         ON p.id=c.predecessor_check_id AND p.org_id=c.org_id AND p.project_id=c.project_id \
         AND p.objective_id=c.objective_id AND p.key_result_id=c.key_result_id AND p.check_kind=c.check_kind \
         WHERE c.id=$1 AND c.org_id=$2 AND c.project_id=$3 AND c.status IN ('passed','failed') \
         AND p.status IN ('passed','failed') AND c.measurement IS NOT NULL AND p.measurement IS NOT NULL",
    ).bind(check_id).bind(org_id).bind(project_id).fetch_optional(pool).await?;
    let Some((objective_id, key_result_id, work_item_id, commit_id, value, parent_commit, parent_value)) = row else { return Ok(None) };
    if !value.is_finite() || !parent_value.is_finite() || !expected_delta.is_finite() || expected_delta == 0.0 || commit_id == parent_commit { return Ok(None); }
    let baseline = RecordOutcomeSample { objective_id: objective_id.clone(), key_result_id: key_result_id.clone(), work_item_id: work_item_id.clone(), commit_id: parent_commit.clone(), value: parent_value, baseline_commit_id: None, expected_delta: None, budget_met: None };
    let saved = record_outcome_sample(pool, path, org_id, project_id, &baseline).await?;
    if saved.is_none() {
        let existing = sqlx::query_scalar::<_, f64>("SELECT value FROM public.factory_goal_outcome_samples WHERE org_id=$1 AND project_id=$2 AND objective_id=$3 AND key_result_id=$4 AND work_item_id=$5 AND commit_id=$6")
            .bind(org_id).bind(project_id).bind(&objective_id).bind(&key_result_id).bind(&work_item_id).bind(&parent_commit).fetch_optional(pool).await?;
        if existing != Some(parent_value) { return Ok(None); }
    }
    let sample = RecordOutcomeSample { objective_id, key_result_id, work_item_id, commit_id, value, baseline_commit_id: Some(parent_commit), expected_delta: Some(expected_delta), budget_met: Some(budget_met) };
    record_outcome_sample(pool, path, org_id, project_id, &sample).await
}

fn attribution(commit: String, baseline: f64, value: f64, expected_delta: f64, budget_met: bool) -> Option<OutcomeAttribution> {
    let delta = value - baseline;
    if !delta.is_finite() || !expected_delta.is_finite() || expected_delta == 0.0 { return None; }
    let progress = delta / expected_delta;
    let verdict = if progress <= 0.0 { "refuted" } else if progress < 1.0 || !budget_met { "partial" } else { "confirmed" };
    Some(OutcomeAttribution { baseline_commit_id: commit, baseline, delta, expected_delta, budget_met, verdict })
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ItemOutcomeSample {
    pub objective_id: String,
    pub key_result_id: String,
    pub commit_id: String,
    #[serde(flatten)]
    pub sample: OutcomeSample,
}

pub async fn outcome_samples(pool: &PgPool, org_id: &str, project_id: &str, item: &str) -> Result<Vec<ItemOutcomeSample>, GoalReadError> {
    let rows = sqlx::query_as::<_, (String, String, String, DateTime<Utc>, f64, Option<String>, Option<f64>, Option<bool>, Option<f64>)>(
        "SELECT s.objective_id,s.key_result_id,s.commit_id,s.sampled_at,s.value,s.baseline_commit_id,s.expected_delta,s.budget_met,b.value \
         FROM public.factory_goal_outcome_samples s LEFT JOIN public.factory_goal_outcome_samples b \
         ON b.org_id=s.org_id AND b.project_id=s.project_id AND b.objective_id=s.objective_id AND b.key_result_id=s.key_result_id \
         AND b.work_item_id=s.work_item_id AND b.commit_id=s.baseline_commit_id \
         WHERE s.org_id=$1 AND s.project_id=$2 AND s.work_item_id=$3 ORDER BY s.sampled_at DESC,s.id DESC LIMIT 100",
    ).bind(org_id).bind(project_id).bind(item).fetch_all(pool).await?;
    rows.into_iter().map(|(objective_id,key_result_id,commit_id,sampled_at,value,baseline_commit,expected,budget,baseline)| {
        let attribution = match (baseline_commit, expected, budget, baseline) {
            (None, None, None, None) => None,
            (Some(commit), Some(expected), Some(budget), Some(before)) => Some(attribution(commit, before, value, expected, budget).ok_or(GoalReadError::Count)?),
            _ => return Err(GoalReadError::Count),
        };
        Ok(ItemOutcomeSample { objective_id, key_result_id, commit_id, sample: OutcomeSample { sampled_at, value, attribution } })
    }).collect()
}
