//! Board admission for a deferred decision: the part of `#needsApproval`
//! (`rules/dispatcher.js:1062-1077`) that reads the board, the work item and the actor.
//!
//! The caller resolves the board facts (phase kind, pull-request review stage, the
//! `reviewsPullRequest` verdict, `startsInAutoPhase`) and passes them in; this module decides.
//! The untrusted pull-request approval and the already-approved check run before admission
//! (`factory_dispatch_settle::needs_approval`), matching the vendor's order.

use crate::factory_dispatch_settle::Admission;

/// The decision kinds the approval gate distinguishes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GateDecision<'a> {
    InvokeSkill { role: &'a str },
    SendMessage,
    Transition { board: &'a str, stage: &'a str },
    Other,
}

/// The record's actor (`record.actor`). `externalActor` (`dispatcher.js`) is true for any actor
/// that is neither absent nor a human, agent or system.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Actor<'a> {
    Absent,
    Human,
    Agent,
    System,
    Other(&'a str),
}

impl Actor<'_> {
    fn is_external(self) -> bool {
        matches!(self, Actor::Other(_))
    }
}

/// The work item facts the gate reads. `None` on [`AdmissionGate::item`] means no item was
/// loaded (no `workItemId`, or the item does not exist).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ItemGate<'a> {
    /// `item.metadata.factoryAuthored === true`.
    pub factory_authored: bool,
    /// `item.autonomyArmedAt != null`.
    pub autonomy_armed: bool,
    /// The board's `flow.pullRequestReview` stage, when the board has one.
    pub pull_request_review_stage: Option<&'a str>,
    /// `reviewsPullRequest({flow, item})`; only consulted for a transition into the review stage.
    pub reviews_pull_request: bool,
    /// `startsInAutoPhase(boards, item, decision)`.
    pub starts_in_auto_phase: bool,
}

/// Everything `#needsApproval` reads after the already-approved and untrusted checks.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AdmissionGate<'a> {
    pub decision: GateDecision<'a>,
    pub actor: Actor<'a>,
    /// The target phase's kind (`resolvePhaseSemantics(...)?.kind`); `None` means unresolved,
    /// which the vendor reads as `working`.
    pub target_phase_kind: Option<&'a str>,
    pub item: Option<ItemGate<'a>>,
}

/// `requestsConsent` (`dispatcher.js`): a run start asks, and an external event asks before
/// pulling a card back into a working lane.
fn requests_consent(gate: &AdmissionGate<'_>) -> bool {
    match gate.decision {
        GateDecision::InvokeSkill { .. } => true,
        GateDecision::Transition { .. } if gate.actor.is_external() => {
            gate.target_phase_kind.unwrap_or("working") == "working"
        }
        _ => false,
    }
}

/// `reviewsFactoryAuthoredCode` (`dispatcher.js`): a factory-authored item's own review run or
/// its pull-request review transition is admitted without a person.
fn reviews_factory_authored_code(item: &ItemGate<'_>, decision: GateDecision<'_>) -> bool {
    if !item.factory_authored {
        return false;
    }
    match decision {
        GateDecision::Transition { stage, .. } => {
            item.pull_request_review_stage == Some(stage) && item.reviews_pull_request
        }
        GateDecision::InvokeSkill { role } => role == "review",
        GateDecision::SendMessage | GateDecision::Other => false,
    }
}

/// `#needsApproval` after the already-approved and untrusted checks: whether the decision waits
/// for a person.
pub fn admission(gate: &AdmissionGate<'_>) -> Admission {
    if !requests_consent(gate) {
        return Admission::Execute;
    }
    let Some(item) = gate.item else {
        return Admission::NeedsApproval;
    };
    if item.autonomy_armed || reviews_factory_authored_code(&item, gate.decision) {
        return Admission::Execute;
    }
    if item.starts_in_auto_phase {
        Admission::Execute
    } else {
        Admission::NeedsApproval
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ITEM: ItemGate<'static> = ItemGate {
        factory_authored: false,
        autonomy_armed: false,
        pull_request_review_stage: None,
        reviews_pull_request: false,
        starts_in_auto_phase: false,
    };

    fn gate(decision: GateDecision<'static>, actor: Actor<'static>) -> AdmissionGate<'static> {
        AdmissionGate {
            decision,
            actor,
            target_phase_kind: None,
            item: Some(ITEM),
        }
    }

    const RUN: GateDecision<'static> = GateDecision::InvokeSkill { role: "qa" };

    #[test]
    fn run_start_without_item_waits_for_approval() {
        let mut g = gate(RUN, Actor::Agent);
        g.item = None;
        assert_eq!(admission(&g), Admission::NeedsApproval);
    }

    #[test]
    fn decision_that_asks_for_no_consent_executes_even_without_item() {
        let mut g = gate(GateDecision::SendMessage, Actor::Agent);
        g.item = None;
        assert_eq!(admission(&g), Admission::Execute);
    }

    #[test]
    fn run_start_waits_unless_item_is_armed_or_auto_starts() {
        assert_eq!(
            admission(&gate(RUN, Actor::Agent)),
            Admission::NeedsApproval
        );
        let armed = ItemGate {
            autonomy_armed: true,
            ..ITEM
        };
        let mut g = gate(RUN, Actor::Agent);
        g.item = Some(armed);
        assert_eq!(admission(&g), Admission::Execute);
        let auto = ItemGate {
            starts_in_auto_phase: true,
            ..ITEM
        };
        g.item = Some(auto);
        assert_eq!(admission(&g), Admission::Execute);
    }

    #[test]
    fn factory_authored_review_run_executes_without_autonomy() {
        let authored = ItemGate {
            factory_authored: true,
            ..ITEM
        };
        let mut g = gate(GateDecision::InvokeSkill { role: "review" }, Actor::Agent);
        g.item = Some(authored);
        assert_eq!(admission(&g), Admission::Execute);
        g.decision = RUN;
        assert_eq!(admission(&g), Admission::NeedsApproval);
    }

    #[test]
    fn external_pull_back_into_working_lane_asks_consent() {
        let mut g = gate(
            GateDecision::Transition {
                board: "work",
                stage: "doing",
            },
            Actor::Other("github"),
        );
        g.target_phase_kind = Some("working");
        assert_eq!(admission(&g), Admission::NeedsApproval);
        g.target_phase_kind = Some("resting");
        assert_eq!(admission(&g), Admission::Execute);
        g.target_phase_kind = None;
        assert_eq!(admission(&g), Admission::NeedsApproval);
    }

    #[test]
    fn internal_transition_never_asks_consent() {
        for actor in [Actor::Absent, Actor::Human, Actor::Agent, Actor::System] {
            let mut g = gate(
                GateDecision::Transition {
                    board: "work",
                    stage: "doing",
                },
                actor,
            );
            g.target_phase_kind = Some("working");
            g.item = None;
            assert_eq!(admission(&g), Admission::Execute, "{actor:?}");
        }
    }

    #[test]
    fn factory_authored_pull_request_review_transition_executes() {
        let authored = ItemGate {
            factory_authored: true,
            pull_request_review_stage: Some("review"),
            reviews_pull_request: true,
            ..ITEM
        };
        let mut g = gate(
            GateDecision::Transition {
                board: "work",
                stage: "review",
            },
            Actor::Other("github"),
        );
        g.target_phase_kind = Some("working");
        g.item = Some(authored);
        assert_eq!(admission(&g), Admission::Execute);
        g.item = Some(ItemGate {
            reviews_pull_request: false,
            ..authored
        });
        assert_eq!(admission(&g), Admission::NeedsApproval);
    }
}
