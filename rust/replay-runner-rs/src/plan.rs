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
    pub ready_timeout_ms: u64,
    pub ready_poll_ms: u64,
    pub stream_timeout_ms: u64,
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
            ready_timeout_ms: DEFAULT_READY_TIMEOUT_MS,
            ready_poll_ms: DEFAULT_READY_POLL_MS,
            stream_timeout_ms: DEFAULT_STREAM_TIMEOUT_MS,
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
