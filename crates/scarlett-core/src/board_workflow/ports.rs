use crate::board_engine::phase_outcome_move::BoardEngine as OutcomeBoardEngine;
use crate::contracts::factory_board_run::Actor;
use serde_json::Value;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MoveRequest {
    pub org_id: String,
    pub factory_project_id: String,
    pub work_item_id: String,
    pub board: String,
    pub stage: String,
    pub expected_revision: u64,
    pub actor: Actor,
    pub actor_id: Option<String>,
    pub actor_binding_id: Option<String>,
    pub actor_role: Option<String>,
    pub ingress: Option<MoveIngress>,
    pub cause: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MoveIngress {
    pub kind: String,
    pub identity: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunEnd {
    pub org_id: String,
    pub factory_project_id: String,
    pub work_item_id: String,
    pub binding_id: Option<String>,
    pub role: String,
    pub run_end: Option<String>,
    pub runs_again: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunPause {
    pub org_id: String,
    pub factory_project_id: String,
    pub work_item_id: String,
    pub role: String,
}

pub trait WorkItems {
    fn get(&self, org_id: &str, id: &str) -> Result<Option<Value>, String>;
}

pub trait Transitions {
    fn transition(&self, request: &MoveRequest) -> Result<Value, String>;
}

pub trait RunStore {
    fn get(&self, run_id: &str) -> Result<Option<Value>, String>;
    fn put(&self, run_id: &str, payload: Value) -> Result<(), String>;
    fn delete(&self, run_id: &str) -> Result<(), String>;
}

pub trait PhaseOutcomes {
    fn apply(
        &self,
        run_end: &RunEnd,
        board_engine: &dyn OutcomeBoardEngine,
    ) -> Result<bool, String>;
}

pub trait AutoStart {
    fn starts_in_auto_phase(
        &self,
        board: &crate::board_workflow::board::Board,
        item: &Value,
        run: &Value,
    ) -> Result<bool, String>;
}

pub trait Boards {
    fn board(
        &self,
        org_id: &str,
        project_id: &str,
        board_id: &str,
    ) -> Result<Option<crate::board_workflow::board::Board>, String>;
}
