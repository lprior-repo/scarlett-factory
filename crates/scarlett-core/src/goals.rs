mod assessment;
pub use assessment::{Assessment, Judgment, RecordAssessment};
mod improvement;
mod planning;
pub mod roadmap;
pub mod preset;
mod rust_quality;
mod executable_spec;
mod performance_budget;
pub use performance_budget::PerformanceBudget;
pub use executable_spec::{ExecutableSpec, SpecKind, SpecThreshold};
pub use rust_quality::{RustQualityGoals, RustQualityResult};
#[cfg(test)]
mod indicator_tests;
pub use improvement::{ImprovementMetrics, ImprovementReview, NonRegression};
pub use planning::{
    CandidatePlan, MAX_PLANNING_CAPACITY, PlanningBudget, PlanningCandidate, PlanningCycle,
    PlanningInputs, PlanningTargets, select_candidates,
};
pub use scarlett_types::Domain;
use std::collections::BTreeSet;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
const MAX_OBJECTIVES_PER_PROJECT: usize = 5;
const MAX_KEY_RESULTS_PER_OBJECTIVE: usize = 5;
const MAX_TEXT: usize = 256;
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GoalsFile {
    pub objectives: Vec<Objective>,
    #[serde(default)]
    pub project_performance_budgets: std::collections::BTreeMap<String, PerformanceBudget>,
    #[serde(default = "default_improvement_share")]
    pub improvement_share_percent: u8,
}

fn default_improvement_share() -> u8 { 20 }
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Objective {
    pub domain: Domain,
    #[serde(default)]
    pub stretch: bool,
    #[serde(default)]
    pub budget_share: Option<f64>,
    #[serde(default)]
    pub uncertain: bool,
    pub id: String,
    pub factory_project_id: String,
    pub title: String,
    #[serde(default)]
    pub owner: Option<String>,
    pub since: DateTime<Utc>,
    pub key_results: Vec<KeyResult>,
    pub improvement: Option<ImprovementMetrics>,
    pub planning_capacity: Option<u16>,
    pub planning_inputs: Option<PlanningInputs>,
    #[serde(default)]
    pub planning_targets: Option<PlanningTargets>,
}
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct KeyResult {
    pub id: String,
    pub metric: Metric,
    #[serde(default)]
    pub baseline: Option<f64>,
    #[serde(default)]
    pub direction: Option<GoalDirection>,
    pub target_percent: Option<f64>,
    pub leads_to: Option<String>,
    #[serde(default)]
    pub executable_spec: Option<ExecutableSpec>,
    #[serde(default)]
    pub outcome_group: Option<OutcomeGroup>,
}
#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum GoalDirection {
    Increase,
    Decrease,
}
#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum OutcomeGroup {
    Customer,
    Employee,
}
#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum OutcomeStatus {
    Unmeasured,
    NeedsWork,
    MeetsExpectation,
}
impl OutcomeStatus {
    pub const fn label(self) -> &'static str {
        match self {
            Self::Unmeasured => "Not measured",
            Self::NeedsWork => "Needs work",
            Self::MeetsExpectation => "Meets expectation",
        }
    }
}
#[derive(Clone, Debug, Deserialize, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BusinessOutcome {
    pub customer: OutcomeStatus,
    pub employee: OutcomeStatus,
    pub business: OutcomeStatus,
}
impl BusinessOutcome {
    pub fn from_results(results: &[KeyResultReport]) -> Option<Self> {
        let status = |group| {
            let mut found = false;
            let mut missing = false;
            for result in results.iter().filter(|result| result.outcome_group == Some(group)) {
                found = true;
                match result.assessment.as_ref().map(|assessment| assessment.judgment) {
                    Some(Judgment::NeedsWork) => return OutcomeStatus::NeedsWork,
                    Some(Judgment::MeetsExpectation) => (),
                    None => missing = true,
                }
            }
            if !found || missing { OutcomeStatus::Unmeasured } else { OutcomeStatus::MeetsExpectation }
        };
        if !results.iter().any(|result| result.outcome_group.is_some()) {
            return None;
        }
        let customer = status(OutcomeGroup::Customer);
        let employee = status(OutcomeGroup::Employee);
        let business = if customer == OutcomeStatus::NeedsWork || employee == OutcomeStatus::NeedsWork {
            OutcomeStatus::NeedsWork
        } else if customer == OutcomeStatus::MeetsExpectation && employee == OutcomeStatus::MeetsExpectation {
            OutcomeStatus::MeetsExpectation
        } else {
            OutcomeStatus::Unmeasured
        };
        Some(Self { customer, employee, business })
    }
}
#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Metric {
    CardsPublishedUnaided,
    RunSuccess,
    HumanJudgment,
}

#[derive(Debug, thiserror::Error)]
pub enum GoalsError {
    #[error("improvement capacity share must be between 15 and 20 percent")]
    InvalidImprovementShare,
    #[error("the goals file is not valid: {0}")]
    Json(#[from] serde_json::Error),
    #[error("{0} is empty, too long or contains control characters")]
    Text(&'static str),
    #[error("the id {0} is used more than once")]
    DuplicateId(String),
    #[error("project {0} has more than {MAX_OBJECTIVES_PER_PROJECT} objectives")]
    TooManyObjectives(String),
    #[error("objective {0} has no key result")]
    NoKeyResult(String),
    #[error("objective {0} must have planning capacity between 1 and {MAX_PLANNING_CAPACITY}")]
    InvalidPlanningCapacity(String),
    #[error("objective {0} has invalid planning targets")]
    InvalidPlanningTargets(String),
    #[error("improvement objective {0} must name a key result and a different counterweight metric")]
    InvalidImprovement(String),
    #[error("objective {0} has more than {MAX_KEY_RESULTS_PER_OBJECTIVE} key results")]
    TooManyKeyResults(String),
    #[error("leading indicator {0} must reference a different, lagging key result on the same objective")]
    InvalidLeadingIndicator(String),
    #[error("the target of {0} must be above 0 and at most 100 percent")]
    Target(String),
    #[error("human judgment {0} cannot have a percentage target or lead to another key result")]
    AdvisoryTarget(String),
    #[error("key result {0} has an invalid executable specification")]
    InvalidExecutableSpec(String),
    #[error("outcome measure {0} must use human judgment")]
    InvalidOutcomeMeasure(String),
    #[error("objective {0} has an invalid budget share")]
    InvalidBudgetShare(String),
    #[error("key result {0} has an invalid baseline")]
    InvalidBaseline(String),
}
fn check_text(name: &'static str, value: &str) -> Result<(), GoalsError> {
    if value.trim().is_empty() || value.len() > MAX_TEXT || value.chars().any(char::is_control) {
        return Err(GoalsError::Text(name));
    }
    Ok(())
}
impl GoalsFile {
    pub fn parse(source: &[u8]) -> Result<Self, GoalsError> {
        let file: Self = serde_json::from_slice(source)?;
        if !(15..=20).contains(&file.improvement_share_percent) {
            return Err(GoalsError::InvalidImprovementShare);
        }
        for project in file.project_performance_budgets.keys() {
            check_text("a performance budget project", project)?;
        }
        let mut ids = BTreeSet::new();
        for objective in &file.objectives {
            check_text("an objective id", &objective.id)?;
            check_text("an objective project", &objective.factory_project_id)?;
            check_text("an objective title", &objective.title)?;
            if let Some(owner) = &objective.owner {
                check_text("an objective owner", owner)?;
            }
            if objective.budget_share.is_some_and(|share| !share.is_finite() || !(0.0..=1.0).contains(&share)) {
                return Err(GoalsError::InvalidBudgetShare(objective.id.clone()));
            }
            if objective.planning_targets.is_some_and(|targets| !targets.valid()) {
                return Err(GoalsError::InvalidPlanningTargets(objective.id.clone()));
            }
            if let Some(inputs) = &objective.planning_inputs {
                check_text("a planning strategy", &inputs.strategy)?;
            }
            let in_project = file.for_project(&objective.factory_project_id).count();
            if in_project > MAX_OBJECTIVES_PER_PROJECT {
                return Err(GoalsError::TooManyObjectives(
                    objective.factory_project_id.clone(),
                ));
            }
            if objective.key_results.is_empty() {
                return Err(GoalsError::NoKeyResult(objective.id.clone()));
            }
            if objective.planning_capacity.is_some_and(|capacity| {
                !(1..=MAX_PLANNING_CAPACITY).contains(&capacity)
            }) {
                return Err(GoalsError::InvalidPlanningCapacity(objective.id.clone()));
            }
            validate_key_results(objective)?;
            improvement::validate(objective)?;
            let key_ids = objective.key_results.iter().map(|result| &result.id);
            for id in std::iter::once(&objective.id).chain(key_ids) {
                if !ids.insert(id.as_str()) {
                    return Err(GoalsError::DuplicateId(id.clone()));
                }
            }
        }
        Ok(file)
    }
    pub fn for_project<'a>(&'a self, project: &'a str) -> impl Iterator<Item = &'a Objective> {
        self.objectives
            .iter()
            .filter(move |objective| objective.factory_project_id == project)
    }
}
fn validate_key_results(objective: &Objective) -> Result<(), GoalsError> {
    let results = &objective.key_results;
    if results.len() > MAX_KEY_RESULTS_PER_OBJECTIVE {
        return Err(GoalsError::TooManyKeyResults(objective.id.clone()));
    }
    for result in results {
        check_text("a key result id", &result.id)?;
        if result.baseline.is_some_and(|value| !value.is_finite() || !(0.0..=100.0).contains(&value)) {
            return Err(GoalsError::InvalidBaseline(result.id.clone()));
        }
        if result.outcome_group.is_some() && result.metric != Metric::HumanJudgment {
            return Err(GoalsError::InvalidOutcomeMeasure(result.id.clone()));
        }
        if result.executable_spec.as_ref().is_some_and(|spec| !spec.is_valid()) {
            return Err(GoalsError::InvalidExecutableSpec(result.id.clone()));
        }
        if result.metric == Metric::HumanJudgment {
            if result.target_percent.is_some() || result.leads_to.is_some() {
                return Err(GoalsError::AdvisoryTarget(result.id.clone()));
            }
            continue;
        }
        if !result.target_percent.is_some_and(|target| target > 0.0 && target <= 100.0) {
            return Err(GoalsError::Target(result.id.clone()));
        }
        if let (Some(baseline), Some(target), Some(direction)) = (result.baseline, result.target_percent, result.direction) {
            let valid = match direction {
                GoalDirection::Increase => target > baseline,
                GoalDirection::Decrease => target < baseline,
            };
            if !valid { return Err(GoalsError::InvalidBaseline(result.id.clone())); }
        }
        if let Some(parent) = &result.leads_to
            && !results.iter().any(|candidate| {
                candidate.id == *parent
                    && candidate.id != result.id
                    && candidate.metric != result.metric
                    && candidate.leads_to.is_none()
            })
        {
            return Err(GoalsError::InvalidLeadingIndicator(result.id.clone()));
        }
    }
    Ok(())
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq, Serialize)]
pub struct GoalRuns {
    pub finished: u64,
    pub successful: u64,
}

impl GoalRuns {
    pub fn success_percent(self) -> Option<f64> {
        (self.finished > 0).then(|| self.successful as f64 * 100.0 / self.finished as f64)
    }
}

#[derive(Clone, Copy, Debug, Default, Deserialize, PartialEq, Eq, Serialize)]
pub struct CardPublishes {
    pub started: u64,
    pub published: u64,
    pub unaided: u64,
}
impl CardPublishes {
    pub fn unaided_percent(self) -> Option<f64> {
        (self.started > 0).then(|| self.unaided as f64 * 100.0 / self.started as f64)
    }
}
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GoalReport {
    pub domain: Domain,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub loop_preset: Option<preset::LoopPreset>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rust_quality: Option<RustQualityGoals>,
    #[serde(default)]
    pub uncertain: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub planning: Option<PlanningTargets>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub candidate_plan: Option<CandidatePlan>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub planning_inputs: Option<PlanningInputs>,
    pub id: String,
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub owner: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub budget_status: Option<String>,
    pub since: DateTime<Utc>,
    pub key_results: Vec<KeyResultReport>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub business_outcome: Option<BusinessOutcome>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub improvement: Option<ImprovementReview>,
}
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct KeyResultReport {
    pub id: String,
    pub metric: Metric,
    #[serde(default)]
    pub project_wide: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub outcome_group: Option<OutcomeGroup>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub target_percent: Option<f64>,
    pub current_percent: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub baseline: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub direction: Option<GoalDirection>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub progress_percent: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub executable_spec: Option<ExecutableSpec>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub controller_action: Option<crate::controller_action::ControllerAction>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub assessment: Option<Assessment>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cards: Option<CardPublishes>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub runs: Option<GoalRuns>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub leads_to: Option<String>,
}
#[derive(Clone, Debug, Default, Deserialize, PartialEq, Serialize)]
pub struct GoalsReport {
    pub goals: Vec<GoalReport>,
}
#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};
    fn objective(id: &str) -> Value {
        json!({
            "id": id, "factory_project_id": "p1", "title": "Cards publish",
            "since": "2026-12-24T00:00:00Z",
            "domain": "core",
            "key_results": [{
                "id": format!("{id}-kr1"), "metric": "cards_published_unaided", "target_percent": 80
            }]
        })
    }
    fn parse(objectives: Vec<Value>) -> Result<GoalsFile, GoalsError> {
        GoalsFile::parse(json!({ "objectives": objectives }).to_string().as_bytes())
    }
    fn with(pointer: &str, value: Value) -> Result<GoalsFile, GoalsError> {
        let mut changed = objective("o1");
        if let Some(slot) = changed.pointer_mut(pointer) {
            *slot = value;
        }
        parse(vec![changed])
    }
    #[test]
    fn legacy_goal_report_without_planning_can_be_read() {
        let report: GoalReport = serde_json::from_value(json!({
            "domain":"core", "id":"delivery", "title":"Delivery",
            "since":"2026-12-24T00:00:00Z", "keyResults":[]
        })).unwrap();
        assert_eq!(report.planning, None);
    }

    #[test]
    fn domain_is_required_and_selects_the_planning_cycle() -> Result<(), GoalsError> {
        let mut missing = objective("o1");
        if let Some(fields) = missing.as_object_mut() {
            fields.remove("domain");
        }
        assert!(parse(vec![missing]).is_err());
        assert!(with("/domain", json!("unknown")).is_err());
        for (domain, cycle, share, mix) in [
            ("incubation", PlanningCycle::Weekly, [40, 60], [80, 10, 0, 10]),
            ("transformation", PlanningCycle::Monthly, [60, 75], [60, 20, 5, 15]),
            ("core", PlanningCycle::Monthly, [70, 85], [45, 25, 10, 20]),
            ("platform", PlanningCycle::Monthly, [70, 85], [30, 20, 15, 35]),
        ] {
            let file = with("/domain", json!(domain))?;
            let targets = PlanningTargets::for_domain(file.objectives[0].domain);
            assert_eq!(targets.cycle, cycle);
            assert_eq!([targets.planned_share_min_percent, targets.planned_share_max_percent], share);
            assert_eq!([targets.feature_percent, targets.defect_percent, targets.risk_percent, targets.debt_percent], mix);
        }
        Ok(())
    }
    #[test]
    fn a_goal_belongs_to_its_own_project() -> Result<(), GoalsError> {
        let mut other = objective("o2");
        other["factory_project_id"] = json!("p2");
        let file = parse(vec![objective("o1"), other])?;
        assert_eq!(file.for_project("p1").map(|goal| goal.id.as_str()).collect::<Vec<_>>(), ["o1"]);
        assert_eq!(file.for_project("p2").map(|goal| goal.id.as_str()).collect::<Vec<_>>(), ["o2"]);
        assert_eq!(file.for_project("p3").count(), 0);
        Ok(())
    }
    #[test]
    fn unusable_goals_are_refused_with_their_reason() {
        for target in [json!(0), json!(-1), json!(100.5)] {
            assert!(matches!(
                with("/key_results/0/target_percent", target),
                Err(GoalsError::Target(id)) if id == "o1-kr1"
            ));
        }
        assert!(matches!(
            with("/title", json!(" ")),
            Err(GoalsError::Text("an objective title"))
        ));
        assert!(matches!(
            with("/key_results", json!([])),
            Err(GoalsError::NoKeyResult(_))
        ));
        assert!(matches!(
            with("/key_results/0/id", json!("o1")),
            Err(GoalsError::DuplicateId(_))
        ));
        assert!(matches!(
            with("/key_results/0/metric", json!("lines_of_code")),
            Err(GoalsError::Json(_))
        ));
        assert!(matches!(
            with("/since", json!("yesterday")),
            Err(GoalsError::Json(_))
        ));
    }
    #[test]
    fn a_project_has_at_most_five_objectives() {
        let many = |count: usize| (0..count).map(|n| objective(&format!("o{n}"))).collect();
        assert!(parse(many(5)).is_ok());
        assert!(matches!(
            parse(many(6)),
            Err(GoalsError::TooManyObjectives(_))
        ));
    }
    #[test]
    fn no_started_card_means_no_value() {
        assert_eq!(CardPublishes::default().unaided_percent(), None);
        let cards = CardPublishes {
            started: 4,
            published: 2,
            unaided: 1,
        };
        assert_eq!(cards.unaided_percent(), Some(25.0));
    }
}
