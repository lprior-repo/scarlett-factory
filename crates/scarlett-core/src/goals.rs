use std::collections::BTreeSet;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

const MAX_OBJECTIVES_PER_PROJECT: usize = 5;
const MAX_TEXT: usize = 256;

/// The operator's goals file. Agents never write it.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GoalsFile {
    pub objectives: Vec<Objective>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Objective {
    pub id: String,
    pub factory_project_id: String,
    pub title: String,
    /// Cards that first started before this time are not counted.
    pub since: DateTime<Utc>,
    pub key_results: Vec<KeyResult>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct KeyResult {
    pub id: String,
    pub metric: Metric,
    pub target_percent: f64,
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Metric {
    /// Share of started cards that reached a verified publish with no human
    /// action on the card between its first run and that publish.
    CardsPublishedUnaided,
}

#[derive(Debug, thiserror::Error)]
pub enum GoalsError {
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
    #[error("the target of {0} must be above 0 and at most 100 percent")]
    Target(String),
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
        let mut ids = BTreeSet::new();
        for objective in &file.objectives {
            check_text("an objective id", &objective.id)?;
            check_text("an objective project", &objective.factory_project_id)?;
            check_text("an objective title", &objective.title)?;
            let in_project = file.for_project(&objective.factory_project_id).count();
            if in_project > MAX_OBJECTIVES_PER_PROJECT {
                return Err(GoalsError::TooManyObjectives(
                    objective.factory_project_id.clone(),
                ));
            }
            if objective.key_results.is_empty() {
                return Err(GoalsError::NoKeyResult(objective.id.clone()));
            }
            for result in &objective.key_results {
                check_text("a key result id", &result.id)?;
                if !(result.target_percent > 0.0 && result.target_percent <= 100.0) {
                    return Err(GoalsError::Target(result.id.clone()));
                }
            }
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

#[derive(Clone, Copy, Debug, Default, Deserialize, PartialEq, Eq, Serialize)]
pub struct CardPublishes {
    pub started: u64,
    pub published: u64,
    /// Published with no human action on the card after its first run began.
    pub unaided: u64,
}

impl CardPublishes {
    /// `None` until a card has started: no evidence is not a zero.
    pub fn unaided_percent(self) -> Option<f64> {
        (self.started > 0).then(|| self.unaided as f64 * 100.0 / self.started as f64)
    }
}

/// What the server reports and the Operations page shows for one objective.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GoalReport {
    pub id: String,
    pub title: String,
    pub since: DateTime<Utc>,
    pub key_results: Vec<KeyResultReport>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct KeyResultReport {
    pub id: String,
    pub metric: Metric,
    pub target_percent: f64,
    pub current_percent: Option<f64>,
    pub cards: CardPublishes,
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
    fn a_goal_belongs_to_its_own_project() -> Result<(), GoalsError> {
        let file = parse(vec![objective("o1")])?;
        assert_eq!(file.for_project("p1").count(), 1);
        assert_eq!(file.for_project("p2").count(), 0);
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
