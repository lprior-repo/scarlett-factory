//! Traits for the host-owned domains the attach depends on. Each one is an open dependency; see
//! `rust/MAP.md` § factory-reconcile-attach.

use async_trait::async_trait;
use factory_board_engine::board::Board;
use factory_reconcile::card::Card;
use serde_json::Value;

/// The installed boards of a factory project, as `boardSource.forProject(item)` reads them. `None`
/// when the board is not installed for that project.
pub trait BoardSource: Send + Sync {
    fn board(&self, factory_project_id: &str, board_id: &str) -> Option<&Board>;
}

/// `JiraRules.ingest(input)`: files issues through the Jira rules. `input` is the JS object.
#[async_trait]
pub trait RuleIngest: Send + Sync {
    async fn ingest(&self, input: &Value) -> Result<(), String>;
}

/// `jira.listActiveIssues(cursor, [scope])`: one page of a scope's active issues, as the Jira
/// client returns them (`externalId`, `id`, `site`, `sourceId` and the listed fields).
#[async_trait]
pub trait ActiveIssues: Send + Sync {
    async fn list_active(
        &self,
        cursor: Option<&str>,
        scope: &factory_jira::binding_scope::ScopedSource,
    ) -> Result<ActivePage, String>;
}

/// One page from [`ActiveIssues`].
#[derive(Clone, Debug, PartialEq)]
pub struct ActivePage {
    pub issues: Vec<Value>,
    pub next_cursor: Option<String>,
}

/// `storage.intake.listBindings({ orgId, integrationId })`.
#[async_trait]
pub trait Bindings: Send + Sync {
    async fn list_bindings(
        &self,
        org_id: &str,
        integration_id: &str,
    ) -> Result<Vec<factory_jira::binding_scope::SourceBinding>, String>;
}

/// Whether the card's phase is terminal (`workItemPhaseSemantics(...)?.kind === "terminal"`).
/// Implemented by [`crate::terminal::BoardTerminal`] over [`BoardSource`].
pub trait TerminalPhase: Send + Sync {
    fn is_terminal(&self, card: &Card) -> Result<bool, String>;
}
