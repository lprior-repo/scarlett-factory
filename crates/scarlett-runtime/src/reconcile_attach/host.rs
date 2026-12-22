use scarlett_core::board_engine::board::Board;
use scarlett_core::reconcile::card::Card;

pub trait BoardSource: Send + Sync {
    fn board(&self, factory_project_id: &str, board_id: &str) -> Option<&Board>;
}

pub trait TerminalPhase: Send + Sync {
    fn is_terminal(&self, card: &Card) -> Result<bool, String>;
}
