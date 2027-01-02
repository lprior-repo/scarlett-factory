#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Admission {
    Execute,
    NeedsApproval,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GateDecision<'a> {
    InvokeSkill { role: &'a str },
    SendMessage,
    Transition { board: &'a str, stage: &'a str },
    Other,
}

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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ItemGate<'a> {
    pub factory_authored: bool,
    pub autonomy_armed: bool,
    pub pull_request_review_stage: Option<&'a str>,
    pub reviews_pull_request: bool,
    pub starts_in_auto_phase: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AdmissionGate<'a> {
    pub decision: GateDecision<'a>,
    pub actor: Actor<'a>,
    pub target_phase_kind: Option<&'a str>,
    pub item: Option<ItemGate<'a>>,
}

fn requests_consent(gate: &AdmissionGate<'_>) -> bool {
    match gate.decision {
        GateDecision::InvokeSkill { .. } => true,
        GateDecision::Transition { .. } if gate.actor.is_external() => {
            match gate.target_phase_kind {
                Some(kind) => kind == "working",
                None => true,
            }
        }
        _ => false,
    }
}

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
