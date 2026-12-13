use async_trait::async_trait;
use factory_board_engine::board::Board;
use factory_reconcile::card::Card;
use serde_json::Value;

pub trait BoardSource: Send + Sync {
    fn board(&self, factory_project_id: &str, board_id: &str) -> Option<&Board>;
}

#[async_trait]
pub trait RuleIngest: Send + Sync {
    async fn ingest(&self, input: &Value) -> Result<(), String>;
}

#[async_trait]
pub trait ActiveIssues: Send + Sync {
    async fn list_active(
        &self,
        cursor: Option<&str>,
        scope: &factory_jira::binding_scope::ScopedSource,
    ) -> Result<ActivePage, String>;
}

#[derive(Clone, Debug, PartialEq)]
pub struct ActivePage {
    pub issues: Vec<Value>,
    pub next_cursor: Option<String>,
}

#[async_trait]
pub trait Bindings: Send + Sync {
    async fn list_bindings(
        &self,
        org_id: &str,
        integration_id: &str,
    ) -> Result<Vec<factory_jira::binding_scope::SourceBinding>, String>;
}

pub trait TerminalPhase: Send + Sync {
    fn is_terminal(&self, card: &Card) -> Result<bool, String>;
}
