use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::error::ReplayError;

pub const DEFAULT_READINESS_PATH: &str = "/health";
pub const DEFAULT_INTAKE_PATH: &str = "/web/intake";
pub const DEFAULT_TOOL_CALL_EVENT: &str = "tool_call";
pub const DEFAULT_APPROVAL_EVENT: &str = "approval_decision";
pub const DEFAULT_READY_TIMEOUT_MS: u64 = 30_000;
pub const DEFAULT_READY_POLL_MS: u64 = 250;
pub const DEFAULT_STREAM_TIMEOUT_MS: u64 = 60_000;
pub const DEFAULT_ROW_WAIT_MS: u64 = 10_000;
pub const DEFAULT_STREAM_END_TYPE: &str = "agent_end";
pub const DEFAULT_APPROVAL_REQUEST_TYPE: &str = "tool_approval_required";

pub fn default_intake_body() -> Value {
    json!({ "source": "replay-runner" })
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ReplayPlan {
    pub base_url: String,
    pub db_url: String,
    pub server_command: Vec<String>,
    pub workdir: PathBuf,
    pub result_sql: String,
    pub readiness_path: String,
    pub intake_path: String,
    pub intake_body: Value,
    pub tool_call_event: String,
    pub approval_event: String,
    #[serde(default)]
    pub row_contains: Vec<String>,
    pub ready_timeout_ms: u64,
    pub ready_poll_ms: u64,
    pub stream_timeout_ms: u64,
    pub row_wait_ms: u64,
    #[serde(default)]
    pub prepare_path: Option<String>,
    #[serde(default)]
    pub prepare_body: Option<Value>,
    #[serde(default)]
    pub stream_path: Option<String>,
    #[serde(default)]
    pub approval_path: Option<String>,
    #[serde(default)]
    pub approval_body: Option<Value>,
    #[serde(default)]
    pub read_path: Option<String>,
    #[serde(default = "default_stream_end_type")]
    pub stream_end_type: String,
    #[serde(default = "default_approval_request_type")]
    pub approval_request_type: String,
}

fn default_stream_end_type() -> String {
    String::from(DEFAULT_STREAM_END_TYPE)
}

fn default_approval_request_type() -> String {
    String::from(DEFAULT_APPROVAL_REQUEST_TYPE)
}

impl ReplayPlan {
    pub fn new(
        base_url: String,
        db_url: String,
        server_command: Vec<String>,
        workdir: PathBuf,
        result_sql: String,
    ) -> Result<Self, ReplayError> {
        let plan = Self {
            base_url,
            db_url,
            server_command,
            workdir,
            result_sql,
            readiness_path: String::from(DEFAULT_READINESS_PATH),
            intake_path: String::from(DEFAULT_INTAKE_PATH),
            intake_body: default_intake_body(),
            tool_call_event: String::from(DEFAULT_TOOL_CALL_EVENT),
            approval_event: String::from(DEFAULT_APPROVAL_EVENT),
            row_contains: Vec::new(),
            ready_timeout_ms: DEFAULT_READY_TIMEOUT_MS,
            ready_poll_ms: DEFAULT_READY_POLL_MS,
            stream_timeout_ms: DEFAULT_STREAM_TIMEOUT_MS,
            row_wait_ms: DEFAULT_ROW_WAIT_MS,
            prepare_path: None,
            prepare_body: None,
            stream_path: None,
            approval_path: None,
            approval_body: None,
            read_path: None,
            stream_end_type: String::from(DEFAULT_STREAM_END_TYPE),
            approval_request_type: String::from(DEFAULT_APPROVAL_REQUEST_TYPE),
        };
        plan.validate()?;
        Ok(plan)
    }

    fn validate(&self) -> Result<(), ReplayError> {
        let has_scheme =
            self.base_url.starts_with("http://") || self.base_url.starts_with("https://");
        if !has_scheme {
            return Err(ReplayError::InvalidPlan {
                message: format!("base_url must be an http(s) URL: {}", self.base_url),
            });
        }
        if self.server_command.is_empty() {
            return Err(ReplayError::InvalidPlan {
                message: String::from("server_command is empty"),
            });
        }
        if self.db_url.is_empty() {
            return Err(ReplayError::InvalidPlan {
                message: String::from("db_url is empty"),
            });
        }
        if self.result_sql.is_empty() {
            return Err(ReplayError::InvalidPlan {
                message: String::from("result_sql is empty"),
            });
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::ReplayPlan;

    const LEGACY_PLAN: &str = r#"{"base_url":"http://127.0.0.1:1","db_url":"postgres://x","server_command":["true"],"workdir":"/tmp","result_sql":"SELECT 1","readiness_path":"/health","intake_path":"/web/intake","intake_body":{},"tool_call_event":"tool_call","approval_event":"approval_decision","ready_timeout_ms":30000,"ready_poll_ms":250,"stream_timeout_ms":60000,"row_wait_ms":10000}"#;
    const ROW_CONTAINS_PLAN: &str = r#"{"base_url":"http://127.0.0.1:1","db_url":"postgres://x","server_command":["true"],"workdir":"/tmp","result_sql":"SELECT 1","readiness_path":"/health","intake_path":"/web/intake","intake_body":{},"tool_call_event":"tool_call","approval_event":"approval_decision","ready_timeout_ms":30000,"ready_poll_ms":250,"stream_timeout_ms":60000,"row_wait_ms":10000,"row_contains":["test result: ok"]}"#;

    #[test]
    fn row_contains_defaults_to_empty_and_parses_when_present() -> Result<(), Box<dyn std::error::Error>>
    {
        let legacy: ReplayPlan = serde_json::from_str(LEGACY_PLAN)?;
        assert!(legacy.row_contains.is_empty());
        let with_rows: ReplayPlan = serde_json::from_str(ROW_CONTAINS_PLAN)?;
        assert_eq!(
            with_rows.row_contains,
            vec![String::from("test result: ok")]
        );
        Ok(())
    }
}
