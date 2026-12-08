//! The moves a rule-materialised linked card takes once the dispatcher has created it
//! (`DispatcherEngine#upsertLinkedItem`, `rules/dispatcher.js`): first its initial entry into the
//! board's initial phase, then on to the decision's stage when that differs. Both moves are built
//! here; the caller performs the board-engine I/O between them and feeds the initial move's returned
//! revision into `destination_move`.

use crate::linked_keep::KeepContext;
use crate::transition_apply::{Actor, DISPATCHER_ACTOR_ID, Ingress, MoveRequest};

pub const LINKED_ITEM_MATERIALIZED_CAUSE: &str = "linked_item_materialized";

/// The card and decision a materialised move concerns.
pub struct Materialized<'a> {
    pub decision_key: &'a str,
    pub work_item_id: &'a str,
    pub board: &'a str,
    pub initial_phase: &'a str,
}

/// The initial-entry move into `initial_phase`, at the revision the create returned.
pub fn initial_entry_move(
    ctx: &KeepContext<'_>,
    m: &Materialized<'_>,
    revision: u64,
    actor: Actor,
) -> MoveRequest {
    MoveRequest {
        org_id: ctx.org_id.to_owned(),
        factory_project_id: ctx.factory_project_id.to_owned(),
        work_item_id: m.work_item_id.to_owned(),
        board: m.board.to_owned(),
        stage: m.initial_phase.to_owned(),
        expected_revision: revision,
        actor,
        ingress: Ingress {
            kind: "rule",
            identity: format!(
                "decision:{}:{}:initial-entry",
                m.decision_key, m.work_item_id
            ),
        },
        cause: LINKED_ITEM_MATERIALIZED_CAUSE,
        causal_chain: ctx.causal_chain.to_vec(),
        reenter: false,
        untrusted_pull_request_event: false,
        initial_entry: true,
        route_filing: false,
    }
}

/// The move from the initial phase to the decision's `stage`, filed as a route filing at the
/// revision the initial entry returned. `None` when the decision already names the initial phase.
pub fn destination_move(
    ctx: &KeepContext<'_>,
    m: &Materialized<'_>,
    stage: &str,
    initial_revision: u64,
) -> Option<MoveRequest> {
    if stage == m.initial_phase {
        return None;
    }
    Some(MoveRequest {
        org_id: ctx.org_id.to_owned(),
        factory_project_id: ctx.factory_project_id.to_owned(),
        work_item_id: m.work_item_id.to_owned(),
        board: m.board.to_owned(),
        stage: stage.to_owned(),
        expected_revision: initial_revision,
        actor: Actor::System {
            id: DISPATCHER_ACTOR_ID.to_owned(),
        },
        ingress: Ingress {
            kind: "rule",
            identity: format!("decision:{}:{}:destination", m.decision_key, m.work_item_id),
        },
        cause: LINKED_ITEM_MATERIALIZED_CAUSE,
        causal_chain: ctx.causal_chain.to_vec(),
        reenter: false,
        untrusted_pull_request_event: false,
        initial_entry: false,
        route_filing: true,
    })
}
