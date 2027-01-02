use scarlett_types::{FlowItem, PlanType};
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RoadmapItem {
    pub id: String,
    pub card_id: String,
    pub objective_id: String,
    pub key_result_id: String,
    pub hypothesis: String,
    pub expected_delta: f64,
    pub flow_item: FlowItem,
    pub plan_type: PlanType,
    pub position: i32,
    pub dependencies: Vec<String>,
    pub risk: Option<String>,
    pub state: String,
    pub proposed_by: String,
    pub approved_by: Option<String>,
    pub created_at: String,
    pub work_item_id: String,
    pub title: String,
    pub started: bool,
    pub merged: bool,
    pub needs_review: bool,
    pub waiting_on: Vec<String>,
    pub size: String,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(tag = "action", rename_all = "snake_case", rename_all_fields = "camelCase", deny_unknown_fields)]
pub enum RoadmapCommand {
    Propose {
        title: String, objective_id: String, key_result_id: String, hypothesis: String,
        expected_delta: f64, flow_item: FlowItem, dependencies: Vec<String>, risk: Option<String>,
    },
    Approve { item_id: String, revision: String, add_capacity: bool, dependencies: Vec<String>, risk: Option<String> },
    Reorder { ids: Vec<String>, revision: String },
    Cancel { item_id: String, revision: String },
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RoadmapGoal {
    pub id: String,
    pub title: String,
    pub owner: Option<String>,
    pub keys: Vec<String>,
    pub targets: super::PlanningTargets,
    pub inputs: Option<super::PlanningInputs>,
    pub budget_share: Option<f64>,
    pub limits: serde_json::Value,
    pub capacity: i64,
    pub previous_merges: i64,
    pub approved: i64,
    pub merged_counts: std::collections::BTreeMap<String, i64>,
    pub plan_counts: std::collections::BTreeMap<String, i64>,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RoadmapReport {
    pub items: Vec<RoadmapItem>,
    pub goals: Vec<RoadmapGoal>,
    pub activity: Vec<String>,
    pub revision: String,
    pub can_approve: bool,
}

pub fn respects_dependencies(items: &[RoadmapItem], ids: &[String]) -> bool {
    use std::collections::BTreeMap;
    if items.len() != ids.len() || ids.len() > 100 { return false; }
    let positions: BTreeMap<_,_> = ids.iter().enumerate().map(|(i,id)| (id.as_str(), i)).collect();
    positions.len() == ids.len() && items.iter().enumerate().all(|(index,item)| {
        positions.get(item.id.as_str()).is_some_and(|&next| {
            (!item.started || next == index) && item.dependencies.iter().all(|dep| {
                positions.get(dep.as_str()).is_none_or(|&before| before < next)
            })
        })
    })
}
