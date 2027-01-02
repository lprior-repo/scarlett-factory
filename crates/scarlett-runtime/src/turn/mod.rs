use std::fmt;

pub mod anthropic_stream;
pub mod approval_park;
pub mod builtin_tools;
pub mod complete_structured;
pub mod controller_chat;
pub mod controller_rows;
pub mod controller_title;
pub mod controller_turn;
pub mod credential_policy;
pub mod funded_http;
mod http_endpoint;
pub mod memory_settings;
pub mod message_store;
pub mod model_packs;
pub mod models_dev;
pub mod om_model;
pub mod ports;
pub mod provider;
pub mod provider_endpoint;
pub mod provider_ids;
pub mod provider_reply;
pub mod reply_credential;
pub mod reply_source;
pub mod request;
pub mod responses_continuation;
pub mod responses_stream;
pub mod responses_task_frames;
pub mod responses_terminal;
pub mod responses_tool_loop;
mod rig_agent_loop;
pub mod responses_tool_projection;
pub mod responses_wire;
pub mod retry;
pub mod rig_boundary;
pub mod rig_http;
pub mod role_config;
pub mod round_driver;
pub mod routed_model_defaults;
pub mod sandbox_tool_runner;
pub mod state_signal;
pub mod step_observer;
#[cfg(test)]
mod stream_fault_tests;
pub mod task_state;
pub mod text_token_estimate;
pub mod thread_history;
pub mod tool_call;
pub mod turn_task_tools;
pub mod turn_wire;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FactoryError(pub String, Option<u16>, Option<AgentGoalApproval>);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AgentGoalApproval {
    pub call_id: uuid::Uuid,
    pub approval_id: uuid::Uuid,
}

impl FactoryError {
    pub fn new(message: impl Into<String>) -> Self {
        Self(message.into(), None, None)
    }

    pub(crate) fn goal_approval(approval: AgentGoalApproval) -> Self {
        Self("Goal budget needs owner approval".into(), None, Some(approval))
    }

    pub fn agent_goal_approval(&self) -> Option<AgentGoalApproval> {
        self.2
    }

    /// A provider's reply that refused the request, with its HTTP status.
    pub fn answered(message: impl Into<String>, status: Option<u16>) -> Self {
        Self(message.into(), status, None)
    }

    /// The HTTP status a provider answered with. A status quoted in the text
    /// never counts.
    pub fn answered_status(&self) -> Option<u16> {
        self.1
    }

    /// The kind of a database failure and its SQLSTATE. PostgreSQL's own text
    /// can quote stored values, so it is left out.
    pub fn database(error: &sqlx::Error) -> Self {
        let code = match error {
            sqlx::Error::Database(database) => database.code().filter(|code| {
                code.len() == 5
                    && code
                        .bytes()
                        .all(|byte| byte.is_ascii_digit() || byte.is_ascii_uppercase())
            }),
            _ => None,
        };
        match code {
            Some(code) => Self::new(format!("database error: SQLSTATE {code}")),
            None => Self::new(match error {
                sqlx::Error::Io(_) | sqlx::Error::Tls(_) => "database connection failed",
                sqlx::Error::PoolTimedOut => "database pool timed out",
                sqlx::Error::PoolClosed => "database pool is closed",
                _ => "database error",
            }),
        }
    }
}

impl fmt::Display for FactoryError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for FactoryError {}
