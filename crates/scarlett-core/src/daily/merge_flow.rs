use serde::{Deserialize, Serialize};

use crate::goals::PlanningTargets;

#[derive(Clone, Debug, Default, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MergeFlow {
    pub merged: i64,
    pub timed_merges: i64,
    pub median_ms: Option<f64>,
    pub p85_ms: Option<f64>,
    pub lead_median_ms: Option<f64>,
    pub efficiency_percent: Option<f64>,
    #[serde(default)]
    pub escaped_defects: i64,
    #[serde(default)]
    pub stations: Vec<StationPressure>,
    #[serde(default)]
    pub escalation_by_tier: Vec<Escalation>,
    #[serde(default)]
    pub milestones: Vec<Milestones>,
    pub velocity: Vec<ClassCount>,
    pub plan_distribution: Vec<ClassCount>,
    #[serde(default)]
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

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StationPressure {
    pub lane: String,
    pub phase: String,
    pub load: i64,
    #[serde(default)]
    pub wait_ms: i64,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct Escalation {
    pub tier: String,
    pub finished: i64,
    pub escalated: i64,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct Milestones {
    pub item: String,
    pub lane: String,
    pub planned: Option<chrono::DateTime<chrono::Utc>>,
    pub contract: Option<chrono::DateTime<chrono::Utc>>,
    pub implementation: Option<chrono::DateTime<chrono::Utc>>,
    pub gate: Option<chrono::DateTime<chrono::Utc>>,
    pub review: Option<chrono::DateTime<chrono::Utc>>,
    pub merged: Option<chrono::DateTime<chrono::Utc>>,
    pub outcome: Option<chrono::DateTime<chrono::Utc>>,
}

#[cfg(test)]
mod tests {
    use super::MergeFlow;
    use serde_json::json;

    #[test]
    fn merge_flow_serializes_report_fields() -> Result<(), serde_json::Error> {
        let report = MergeFlow { merged: 4, timed_merges: 2, median_ms: Some(15.0), ..MergeFlow::default() };
        let value = serde_json::to_value(report)?;
        assert_eq!(value["merged"], json!(4));
        assert_eq!(value["timedMerges"], json!(2));
        assert_eq!(value["medianMs"], json!(15.0));
        Ok(())
    }
}
