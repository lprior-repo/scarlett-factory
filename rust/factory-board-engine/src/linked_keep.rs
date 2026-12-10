//! The keep path of `DispatcherEngine#upsertLinkedItem` for a card that already exists and was not
//! materialised by this decision. `#keepRoutedCard` redirects an intake-routed card to its board's
//! initial phase; the reconciliation tail then files the card or requests a move to the decision's
//! stage. Storage reads and the board registry stay with the caller; this module only decides.

use crate::decision_route::ChainLink;
use crate::requested_decision::RequestedDecision;
use crate::transition_apply::{Actor, DISPATCHER_ACTOR_ID, Ingress, MoveRequest};

/// `boardForWorkItem`: a card without a board sits on the default board.
pub fn board_for_work_item(board: Option<&str>) -> &str {
    board.unwrap_or("work")
}

/// The fields of the existing card the keep path reads.
pub struct ExistingCard<'a> {
    pub board: Option<&'a str>,
    /// `placedByIntakeRoute`: `metadata.intakeRouteId` is a string.
    pub placed_by_intake_route: bool,
}

/// A board definition: its id and `initialPhase`.
#[derive(Clone, Copy)]
pub struct BoardPhase<'a> {
    pub id: &'a str,
    pub initial_phase: &'a str,
}

/// The board and stage the decision targets after `keepRoutedCard`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Target {
    pub board: String,
    pub stage: String,
}

/// `#keepRoutedCard`: a card placed by an intake route moves to its own board's initial phase when
/// the decision names another board. Anything else keeps the decision's target.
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

/// The upserted card as the dispatcher holds it after the upsert and any parent attachment.
pub struct Upserted<'a> {
    pub id: &'a str,
    pub board: Option<&'a str>,
    pub stages: &'a [String],
    pub revision: u64,
    /// `metadata.factoryRuleMaterializationKey` equals this decision's idempotency key.
    pub materialized_by_decision: bool,
}

/// Pull-request facts for a card that sits on another board than the decision targets.
pub struct KeptFlow<'a> {
    pub is_pull_request: bool,
    /// `boardFlow(boards.get(itemBoard)).pullRequestReview`, read only when the item's board differs.
    pub item_board_pr_review: Option<&'a str>,
}

pub struct KeepContext<'a> {
    pub org_id: &'a str,
    pub factory_project_id: &'a str,
    pub causal_chain: &'a [ChainLink],
}

/// What the reconciliation tail does with the kept card.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum KeepStep {
    /// The card already sits where the decision wants it, or the initial phase is not on it.
    Filed,
    /// `requestMove` to the decision's stage as the dispatcher, with `linked_item_reconciled`.
    Move(Box<MoveRequest>),
    /// Materialised by this decision: the initial-entry path owns it.
    Materialized,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ItemOnOtherBoard {
    pub item_board: String,
    pub board: String,
}

/// The reconciliation tail of the keep path after the upsert.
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
