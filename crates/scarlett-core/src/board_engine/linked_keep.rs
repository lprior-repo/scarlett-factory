use crate::board_engine::decision_route::ChainLink;
use crate::board_engine::requested_decision::RequestedDecision;
use crate::board_engine::transition_apply::{Actor, DISPATCHER_ACTOR_ID, Ingress, MoveRequest};

pub fn board_for_work_item(board: Option<&str>) -> &str {
    board.unwrap_or("work")
}

pub struct ExistingCard<'a> {
    pub board: Option<&'a str>,
    pub placed_by_intake_route: bool,
}

#[derive(Clone, Copy)]
pub struct BoardPhase<'a> {
    pub id: &'a str,
    pub initial_phase: &'a str,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Target {
    pub board: String,
    pub stage: String,
}

pub fn keep_routed_card(
    decision: &RequestedDecision,
    existing: &ExistingCard<'_>,
    existing_board: Option<BoardPhase<'_>>,
) -> Target {
    let unchanged = || Target {
        board: decision.board.clone(),
        stage: decision.stage.clone(),
    };
    if decision.skip_rules || !existing.placed_by_intake_route {
        return unchanged();
    }
    match existing_board {
        Some(board) if board.id != decision.board => Target {
            board: board.id.to_owned(),
            stage: board.initial_phase.to_owned(),
        },
        _ => unchanged(),
    }
}

pub struct Upserted<'a> {
    pub id: &'a str,
    pub board: Option<&'a str>,
    pub stages: &'a [String],
    pub revision: u64,
    pub materialized_by_decision: bool,
}

pub struct KeptFlow<'a> {
    pub is_pull_request: bool,
    pub item_board_pr_review: Option<&'a str>,
}

pub struct KeepContext<'a> {
    pub org_id: &'a str,
    pub factory_project_id: &'a str,
    pub causal_chain: &'a [ChainLink],
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum KeepStep {
    Filed,
    Move(Box<MoveRequest>),
    Materialized,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ItemOnOtherBoard {
    pub item_board: String,
    pub board: String,
}

pub fn reconcile_kept(
    decision: &RequestedDecision,
    target: &Target,
    target_initial_phase: &str,
    item: &Upserted<'_>,
    flow: &KeptFlow<'_>,
    ctx: &KeepContext<'_>,
) -> Result<KeepStep, ItemOnOtherBoard> {
    let item_board = board_for_work_item(item.board);
    let kept_review = if flow.is_pull_request && item_board != target.board {
        flow.item_board_pr_review
    } else {
        None
    };
    let board = if kept_review.is_some() {
        item_board
    } else {
        target.board.as_str()
    };
    if item_board != board {
        return Err(ItemOnOtherBoard {
            item_board: item_board.to_owned(),
            board: board.to_owned(),
        });
    }
    if item.materialized_by_decision {
        return Ok(KeepStep::Materialized);
    }
    let on_initial_phase = target.stage == target_initial_phase;
    if on_initial_phase
        || !item
            .stages
            .iter()
            .any(|stage| stage == target_initial_phase)
    {
        return Ok(KeepStep::Filed);
    }
    Ok(KeepStep::Move(Box::new(MoveRequest {
        org_id: ctx.org_id.to_owned(),
        factory_project_id: ctx.factory_project_id.to_owned(),
        work_item_id: item.id.to_owned(),
        board: board.to_owned(),
        stage: target.stage.clone(),
        expected_revision: item.revision,
        actor: Actor::System {
            id: DISPATCHER_ACTOR_ID.to_owned(),
        },
        ingress: Ingress {
            kind: "rule",
            identity: format!(
                "decision:{}:{}:destination",
                decision.idempotency_key, item.id
            ),
        },
        cause: "linked_item_reconciled",
        causal_chain: ctx.causal_chain.to_vec(),
        reenter: false,
        untrusted_pull_request_event: false,
        initial_entry: false,
        route_filing: false,
    })))
}
