use super::{GoalsError, KeyResultReport, Metric, Objective};
use serde::{Deserialize, Serialize};

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ImprovementMetrics {
    pub loop_metric: Metric,
    pub counterweight: Metric,
    pub baseline_percent: f64,
}

pub(super) fn validate(objective: &Objective) -> Result<(), GoalsError> {
    let Some(metrics) = &objective.improvement else {
        return Ok(());
    };
    let measured = |metric| objective.key_results.iter().filter(|result| result.metric == metric).count() == 1;
    if metrics.loop_metric == metrics.counterweight
        || metrics.loop_metric == Metric::HumanJudgment
        || metrics.counterweight == Metric::HumanJudgment
        || !measured(metrics.loop_metric)
        || !measured(metrics.counterweight)
        || !(0.0..=100.0).contains(&metrics.baseline_percent)
    {
        return Err(GoalsError::InvalidImprovement(objective.id.clone()));
    }
    Ok(())
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum NonRegression {
    Unmeasured,
    Maintained,
    Regressed,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ImprovementReview {
    pub loop_metric: Metric,
    pub counterweight: Metric,
    pub baseline_percent: f64,
    pub non_regression: NonRegression,
}

impl ImprovementReview {
    pub fn from_results(metrics: &ImprovementMetrics, results: &[KeyResultReport]) -> Self {
        let result = results.iter().find(|result| result.metric == metrics.counterweight);
        let non_regression = match result.and_then(|result| result.current_percent) {
            None => NonRegression::Unmeasured,
            Some(value) => {
                let decreased = result.is_some_and(|result| result.direction == Some(super::GoalDirection::Decrease));
                if (decreased && value > metrics.baseline_percent) || (!decreased && value < metrics.baseline_percent) {
                    NonRegression::Regressed
                } else {
                    NonRegression::Maintained
                }
            }
        };
        Self {
            loop_metric: metrics.loop_metric,
            counterweight: metrics.counterweight,
            baseline_percent: metrics.baseline_percent,
            non_regression,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::goals::GoalsFile;
    use serde_json::json;

    #[test]
    fn improvement_requires_two_distinct_measured_metrics_and_a_valid_floor() {
        let mut goal = json!({
            "id":"delivery", "factory_project_id":"p", "domain":"core", "title":"Less toil",
            "since":"2026-10-12T00:00:00Z",
            "key_results":[{"id":"speed","metric":"run_success","target_percent":95}],
            "improvement":{"loop_metric":"run_success", "counterweight":"cards_published_unaided", "baseline_percent":80}
        });
        let parse = |g: &serde_json::Value| GoalsFile::parse(json!({"objectives":[g]}).to_string().as_bytes());
        assert!(matches!(parse(&goal), Err(GoalsError::InvalidImprovement(_))));
        goal["key_results"].as_array_mut().unwrap().push(
            json!({"id":"quality","metric":"cards_published_unaided","target_percent":90}),
        );
        assert!(parse(&goal).is_ok());
        goal["key_results"].as_array_mut().unwrap().push(
            json!({"id":"second-quality","metric":"cards_published_unaided","target_percent":95}),
        );
        assert!(matches!(parse(&goal), Err(GoalsError::InvalidImprovement(_))));
        goal["key_results"].as_array_mut().unwrap().pop();
        for invalid in [json!(-1), json!(101)] {
            goal["improvement"]["baseline_percent"] = invalid;
            assert!(matches!(parse(&goal), Err(GoalsError::InvalidImprovement(_))));
        }
        goal["improvement"]["baseline_percent"] = json!(80);
        goal["improvement"]["counterweight"] = json!("human_judgment");
        goal["key_results"][1] = json!({"id":"review","metric":"human_judgment"});
        assert!(matches!(parse(&goal), Err(GoalsError::InvalidImprovement(_))));
        goal["improvement"]["counterweight"] = json!("run_success");
        assert!(matches!(parse(&goal), Err(GoalsError::InvalidImprovement(_))));
    }
}
