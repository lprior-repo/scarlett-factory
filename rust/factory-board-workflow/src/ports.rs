//! Narrow traits for slices this crate depends on but does not port.
//! Work-item storage, the transition service, board lookup, and run storage
//! are owned elsewhere; this crate only states what it needs from them.

use mastra_contracts::factory_board_run::Actor;
use serde_json::Value;

/// A move request as the transition service receives it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MoveRequest {
    pub org_id: String,
    pub factory_project_id: String,
    pub work_item_id: String,
    pub board: String,
    pub stage: String,
    pub expected_revision: u64,
    pub actor: Actor,
}

/// Work item lookup (`workItems.get`). `Ok(None)` means the card does not exist.
pub trait WorkItems {
    fn get(&self, org_id: &str, id: &str) -> Result<Option<Value>, String>;
}

/// Transition service (`transition`). Returns the raw result object the
/// original service produced: `{status: "accepted" | "rejected", ...}`.
pub trait Transitions {
    fn transition(&self, request: &MoveRequest) -> Result<Value, String>;
}

/// Persisted run payloads keyed by run id.
pub trait RunStore {
    fn get(&self, run_id: &str) -> Result<Option<Value>, String>;
    fn put(&self, run_id: &str, payload: Value) -> Result<(), String>;
}

/// Whether a working phase starts on its own for this run (`startsInAutoPhase`).
/// Its body is not ported; callers ask only when the reducer can read the answer.
pub trait AutoStart {
    fn starts_in_auto_phase(
        &self,
        board: &crate::board::Board,
        item: &Value,
        run: &Value,
    ) -> Result<bool, String>;
}

/// Board definitions for a project (`boards.get`), by board id.
pub trait Boards {
    fn board(
        &self,
        org_id: &str,
        project_id: &str,
        board_id: &str,
    ) -> Result<Option<crate::board::Board>, String>;
}
