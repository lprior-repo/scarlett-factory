use serde::{Deserialize, Serialize};

use crate::goals::PlanningTargets;

#[derive(Clone, Debug, Default, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MergeFlow {
    pub merged: i64,
    pub timed_merges: i64,
    pub median_ms: Option<f64>,
    pub p85_ms: Option<f64>,
    pub velocity: Vec<ClassCount>,
    pub plan_distribution: Vec<ClassCount>,
    pub goal_mix: Vec<GoalMix>,
    pub planned_merges_last_31_days: i64,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ClassCount {
    pub class: String,
    pub count: i64,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GoalMix {
    pub objective_id: String,
    pub title: String,
    pub targets: PlanningTargets,
    pub merged_by_class: Vec<ClassCount>,
    pub planned_merges_last_31_days: i64,
}

#[cfg(test)]
mod tests {
    use super::MergeFlow;
    use serde_json::json;

    #[test]
    fn merge_flow_serializes_report_fields() {
        let report = MergeFlow { merged: 4, timed_merges: 2, median_ms: Some(15.0), ..MergeFlow::default() };
        let value = serde_json::to_value(report).unwrap();
        assert_eq!(value["merged"], json!(4));
        assert_eq!(value["timedMerges"], json!(2));
        assert_eq!(value["medianMs"], json!(15.0));
    }
}
