use crate::board_engine::linked_keep::KeepContext;
use crate::board_engine::transition_apply::{Actor, DISPATCHER_ACTOR_ID, Ingress, MoveRequest};

pub const LINKED_ITEM_MATERIALIZED_CAUSE: &str = "linked_item_materialized";

pub struct Materialized<'a> {
    pub decision_key: &'a str,
    pub work_item_id: &'a str,
    pub board: &'a str,
    pub initial_phase: &'a str,
}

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
