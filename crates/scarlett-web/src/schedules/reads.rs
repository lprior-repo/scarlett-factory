use std::fmt;

use gloo_net::http::{Request, Response};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::Value;

use crate::api::{self, ApiError, encode};

const SCHEDULES: &str = "/api/schedules";

#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub(super) struct Schedule {
    pub id: String,
    pub workflow_id: Option<String>,
    pub agent_id: Option<String>,
    pub cron: String,
    #[serde(default = "empty_input")]
    pub input_data: Value,
    pub timezone: Option<String>,
    pub status: String,
    pub next_fire_at: i64,
    pub last_fire_at: Option<i64>,
}

fn empty_input() -> Value {
    Value::Object(serde_json::Map::new())
}

#[derive(Deserialize)]
struct ScheduleList {
    schedules: Vec<Schedule>,
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub(super) struct Trigger {
    pub id: String,
    pub run_id: Option<String>,
    pub scheduled_fire_at: i64,
    pub actual_fire_at: i64,
    pub outcome: String,
    pub error: Option<String>,
}

#[derive(Deserialize)]
struct TriggerList {
    triggers: Vec<Trigger>,
}

#[derive(Deserialize)]
pub(super) struct Workflow {
    pub name: String,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct ScheduleInput {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub workflow_id: Option<String>,
    pub cron: String,
    pub timezone: String,
    pub input_data: Value,
}

#[derive(Deserialize)]
struct Failure {
    error: Option<String>,
    message: Option<String>,
    issues: Option<Vec<Issue>>,
}

#[derive(Clone, Debug, Deserialize)]
pub(super) struct Issue {
    pub field: String,
    pub message: String,
}

#[derive(Clone, Debug)]
pub(super) struct ScheduleError {
    pub summary: String,
    pub issues: Vec<Issue>,
}

impl fmt::Display for ScheduleError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.summary)
    }
}

impl From<ApiError> for ScheduleError {
    fn from(error: ApiError) -> Self {
        Self {
            summary: error.to_string(),
            issues: Vec::new(),
        }
    }
}

async fn decode<T: DeserializeOwned>(response: Response) -> Result<T, ScheduleError> {
    if response.ok() {
        return response.json().await.map_err(|error| ScheduleError {
            summary: error.to_string(),
            issues: Vec::new(),
        });
    }
    let status = response.status();
    Err(failure_details(
        status,
        response.json::<Failure>().await.ok(),
    ))
}

fn failure_details(status: u16, failure: Option<Failure>) -> ScheduleError {
    let Some(Failure {
        error,
        message,
        issues,
    }) = failure
    else {
        return ScheduleError {
            summary: format!("Schedule request failed ({status})"),
            issues: Vec::new(),
        };
    };
    let summary = message
        .or(error)
        .unwrap_or_else(|| format!("Schedule request failed ({status})"));
    let mut issues = issues.unwrap_or_default();
    if issues.is_empty()
        && status == 400
        && let Some(message) = summary
            .strip_prefix("schedules.create: ")
            .or_else(|| summary.strip_prefix("schedules.update: "))
    {
        let field = if message.starts_with("Invalid cron expression \"")
            || message.starts_with("Invalid cron expression: expected a non-empty cron string")
        {
            Some("cron")
        } else if message.starts_with("Invalid timezone \"") {
            Some("timezone")
        } else {
            None
        };
        if let Some(field) = field {
            issues.push(Issue {
                field: field.into(),
                message: message.into(),
            });
        }
    }
    ScheduleError { summary, issues }
}

pub(super) async fn schedules() -> Result<Vec<Schedule>, ScheduleError> {
    Ok(api::get::<ScheduleList>(SCHEDULES)
        .await
        .map_err(ScheduleError::from)?
        .schedules)
}

pub(super) async fn workflows(project: &str)
-> Result<std::collections::BTreeMap<String, Workflow>, ScheduleError> {
    api::get_project("/api/workflows?partial=true", project)
        .await
        .map_err(ScheduleError::from)
}

pub(super) async fn triggers(id: &str) -> Result<Vec<Trigger>, ScheduleError> {
    let url = format!("{SCHEDULES}/{}/triggers", encode(id));
    Ok(api::get::<TriggerList>(&url)
        .await
        .map_err(ScheduleError::from)?
        .triggers)
}

pub(super) async fn create(input: &ScheduleInput) -> Result<Schedule, ScheduleError> {
    let response = Request::post(SCHEDULES)
        .header("accept", "application/json")
        .json(input)
        .map_err(|error| ScheduleError {
            summary: error.to_string(),
            issues: Vec::new(),
        })?
        .send()
        .await
        .map_err(|error| ScheduleError {
            summary: error.to_string(),
            issues: Vec::new(),
        })?;
    decode(response).await
}

pub(super) async fn update(id: &str, input: &ScheduleInput) -> Result<Schedule, ScheduleError> {
    let url = format!("{SCHEDULES}/{}", encode(id));
    let response = Request::patch(&url)
        .header("accept", "application/json")
        .json(input)
        .map_err(|error| ScheduleError {
            summary: error.to_string(),
            issues: Vec::new(),
        })?
        .send()
        .await
        .map_err(|error| ScheduleError {
            summary: error.to_string(),
            issues: Vec::new(),
        })?;
    decode(response).await
}

pub(super) async fn action(id: &str, action: &str) -> Result<Value, ScheduleError> {
    let url = format!("{SCHEDULES}/{}/{action}", encode(id));
    let response = Request::post(&url)
        .header("accept", "application/json")
        .send()
        .await
        .map_err(|error| ScheduleError {
            summary: error.to_string(),
            issues: Vec::new(),
        })?;
    decode(response).await
}

pub(super) async fn delete(id: &str) -> Result<(), ScheduleError> {
    let url = format!("{SCHEDULES}/{}", encode(id));
    let response = Request::delete(&url)
        .header("accept", "application/json")
        .send()
        .await
        .map_err(|error| ScheduleError {
            summary: error.to_string(),
            issues: Vec::new(),
        })?;
    let _: Value = decode(response).await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn maps_structured_and_exact_older_errors_without_classifying_unrelated_cron_messages() {
        let decode =
            |status, body| failure_details(status, Some(serde_json::from_value(body).unwrap()));
        let explicit = decode(
            400,
            json!({"error":"Invalid request body","issues":[{"field":"inputData","message":"Wrong input shape"}]}),
        );
        assert_eq!(explicit.issues[0].field, "inputData");
        let cron = decode(
            400,
            json!({"error":"schedules.create: Invalid cron expression \"bad\": Invalid pattern"}),
        );
        assert_eq!(cron.issues[0].field, "cron");
        let zone = decode(
            400,
            json!({"error":"schedules.update: Invalid timezone \"Bad/Zone\": CronDate failed"}),
        );
        assert_eq!(zone.issues[0].field, "timezone");
        let unknown = decode(
            400,
            json!({"error":"schedules.update: Cannot read cron metadata"}),
        );
        assert!(unknown.issues.is_empty());
        assert_eq!(
            unknown.summary,
            "schedules.update: Cannot read cron metadata"
        );
    }
}
