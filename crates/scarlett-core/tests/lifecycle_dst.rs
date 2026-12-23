use scarlett_core::admission::{
    Actor, Admission, AdmissionGate, GateDecision, ItemGate, admission,
};
use scarlett_core::lease::{LeaseError, LeasePool};

const SEED: u64 = 0x5C4AC1F;

struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0 = x;
        x
    }

    fn below(&mut self, limit: usize) -> usize {
        (self.next() % limit as u64) as usize
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Op {
    Acquire { node: usize },
    Release { node: usize },
    Revoke,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum State {
    Free,
    Held { node: usize, fence: u64 },
}

struct Oracle {
    state: State,
    fence: u64,
    last_seen: [u64; 3],
}

impl Oracle {
    fn new() -> Self {
        Self {
            state: State::Free,
            fence: 0,
            last_seen: [0; 3],
        }
    }

    fn apply(&mut self, op: Op) -> Result<(Option<u64>, bool), &'static str> {
        match op {
            Op::Acquire { node } => {
                if node >= 3 {
                    return Err("invalid node");
                }
                if self.state != State::Free {
                    return Err("acquire rejected");
                }
                self.fence += 1;
                self.last_seen[node] = self.fence;
                self.state = State::Held {
                    node,
                    fence: self.fence,
                };
                Ok((Some(self.fence), true))
            }
            Op::Release { node } => {
                if node >= 3 {
                    return Err("invalid node");
                }
                if matches!(self.state, State::Held { node: owner, .. } if owner == node) {
                    self.state = State::Free;
                    Ok((None, true))
                } else {
                    Err("release rejected")
                }
            }
            Op::Revoke => {
                let active = self.state != State::Free;
                self.state = State::Free;
                Ok((None, active))
            }
        }
    }

    fn matches_pool(&self, pool: &LeasePool<3>) -> bool {
        self.fence == pool.fence()
            && self.last_seen == *pool.last_seen_all()
            && match (self.state, pool.owner()) {
                (State::Free, None) => true,
                (State::Held { node, fence }, Some(owner)) => {
                    owner == node && fence == pool.fence()
                }
                _ => false,
            }
            && pool.check_invariant()
    }
}

struct Trace(Vec<String>);

impl Trace {
    fn record(&mut self, tick: usize, op: Op, outcome: &Result<(Option<u64>, bool), &'static str>) {
        self.0.push(format!("{tick}: {op:?} -> {outcome:?}"));
    }
}

fn deliver(
    pool: &mut LeasePool<3>,
    oracle: &mut Oracle,
    trace: &Trace,
    tick: usize,
    op: Op,
) -> Result<(Option<u64>, bool), &'static str> {
    let expected = oracle.apply(op);
    let actual = match op {
        Op::Acquire { node } => pool
            .acquire(node)
            .map(|fence| (Some(fence), true))
            .map_err(lease_error),
        Op::Release { node } => pool
            .release(node)
            .map(|()| (None, true))
            .map_err(lease_error),
        Op::Revoke => Ok((None, pool.force_revoke())),
    };
    assert_eq!(
        actual,
        expected,
        "seed={SEED:#x}, tick={tick}, op={op:?}\ntrace:\n{}",
        trace.0.join("\n")
    );
    actual
}

fn lease_error(error: LeaseError) -> &'static str {
    match error {
        LeaseError::InvalidNode => "invalid node",
        LeaseError::AlreadyHeld => "acquire rejected",
        LeaseError::NotOwner => "release rejected",
        LeaseError::FenceExhausted => "fence exhausted",
    }
}

fn check(pool: &LeasePool<3>, oracle: &Oracle, trace: &Trace, tick: usize) {
    assert!(
        oracle.matches_pool(pool),
        "state divergence at tick={tick}, seed={SEED:#x}\ntrace:\n{}",
        trace.0.join("\n")
    );
}

#[test]
fn seeded_reordered_duplicate_lease_events_match_independent_oracle() {
    let mut rng = Rng(SEED);
    let mut events = Vec::new();
    for _ in 0..128 {
        let op = match rng.below(6) {
            0 | 1 => Op::Acquire { node: rng.below(4) },
            2 | 3 => Op::Release { node: rng.below(4) },
            _ => Op::Revoke,
        };
        events.push(op);
        if rng.below(5) == 0 {
            events.push(op);
        }
    }
    for index in (1..events.len()).rev() {
        events.swap(index, rng.below(index + 1));
    }

    let mut pool = LeasePool::<3>::new();
    let mut oracle = Oracle::new();
    let mut trace = Trace(Vec::new());
    let mut successful_acquires = 0;
    let mut rejected = 0;
    let mut successful_releases = 0;
    let mut effective_revokes = 0;
    let mut no_op_revokes = 0;
    let mut duplicate_deliveries = 0;

    for (index, op) in events.iter().copied().enumerate() {
        let tick = index + 1;
        if events[..index].contains(&op) {
            duplicate_deliveries += 1;
        }
        let result = deliver(&mut pool, &mut oracle, &trace, tick, op);
        match (op, &result) {
            (Op::Acquire { .. }, Ok((Some(_), true))) => successful_acquires += 1,
            (Op::Acquire { .. }, Err(_)) => rejected += 1,
            (Op::Release { .. }, Ok((None, true))) => successful_releases += 1,
            (Op::Release { .. }, Err(_)) => rejected += 1,
            (Op::Revoke, Ok((None, true))) => effective_revokes += 1,
            (Op::Revoke, Ok((None, false))) => no_op_revokes += 1,
            _ => panic!("unexpected result for {op:?}: {result:?}"),
        }
        trace.record(tick, op, &result);
        check(&pool, &oracle, &trace, tick);
    }

    assert!(
        successful_acquires > 0,
        "seed={SEED:#x}: no successful acquisitions"
    );
    assert!(
        successful_releases > 0,
        "seed={SEED:#x}: no successful releases"
    );
    assert!(rejected > 0, "seed={SEED:#x}: no rejected operations");
    assert!(
        effective_revokes > 0,
        "seed={SEED:#x}: no effective revokes"
    );
    assert!(no_op_revokes > 0, "seed={SEED:#x}: no no-op revokes");
    assert!(
        duplicate_deliveries > 0,
        "seed={SEED:#x}: no duplicate deliveries"
    );
}

#[test]
fn explicit_lease_transitions_cover_capacity_and_recovery() {
    let mut pool = LeasePool::<3>::new();
    let mut oracle = Oracle::new();
    let mut trace = Trace(Vec::new());
    let events = [
        (Op::Acquire { node: 0 }, Ok((Some(1), true))),
        (Op::Acquire { node: 1 }, Err("acquire rejected")),
        (Op::Release { node: 1 }, Err("release rejected")),
        (Op::Release { node: 0 }, Ok((None, true))),
        (Op::Release { node: 0 }, Err("release rejected")),
        (Op::Acquire { node: 2 }, Ok((Some(2), true))),
        (Op::Revoke, Ok((None, true))),
        (Op::Revoke, Ok((None, false))),
        (Op::Acquire { node: 1 }, Ok((Some(3), true))),
        (Op::Release { node: 1 }, Ok((None, true))),
    ];
    for (index, (op, expected)) in events.into_iter().enumerate() {
        let tick = index + 1;
        let result = deliver(&mut pool, &mut oracle, &trace, tick, op);
        assert_eq!(result, expected, "seed={SEED:#x}, tick={tick}, op={op:?}");
        trace.record(tick, op, &result);
        check(&pool, &oracle, &trace, tick);
    }
    assert_eq!(pool.fence(), 3);
    assert_eq!(oracle.last_seen, [1, 3, 2]);
}

fn oracle_admission(gate: &AdmissionGate<'_>) -> Admission {
    let consent = match gate.decision {
        GateDecision::InvokeSkill { .. } => true,
        GateDecision::Transition { .. } => {
            matches!(gate.actor, Actor::Other(_))
                && gate.target_phase_kind.unwrap_or("working") == "working"
        }
        GateDecision::SendMessage | GateDecision::Other => false,
    };
    if !consent {
        return Admission::Execute;
    }
    let Some(item) = gate.item else {
        return Admission::NeedsApproval;
    };
    let designated_review = item.factory_authored
        && match gate.decision {
            GateDecision::Transition { stage, .. } => {
                item.pull_request_review_stage == Some(stage) && item.reviews_pull_request
            }
            GateDecision::InvokeSkill { role } => role == "review",
            GateDecision::SendMessage | GateDecision::Other => false,
        };
    if item.autonomy_armed || designated_review || item.starts_in_auto_phase {
        Admission::Execute
    } else {
        Admission::NeedsApproval
    }
}

#[test]
fn seeded_admission_decisions_match_independent_oracle() {
    let mut rng = Rng(SEED ^ 0xAD);
    let decisions = [
        GateDecision::InvokeSkill { role: "review" },
        GateDecision::InvokeSkill { role: "build" },
        GateDecision::Transition {
            board: "main",
            stage: "review",
        },
        GateDecision::SendMessage,
        GateDecision::Other,
    ];
    let actors = [
        Actor::Human,
        Actor::Agent,
        Actor::System,
        Actor::Other("customer"),
    ];
    let mut trace = Vec::new();
    for round in 0..96 {
        let item = ItemGate {
            factory_authored: rng.below(2) == 0,
            autonomy_armed: rng.below(2) == 0,
            pull_request_review_stage: if rng.below(3) == 0 {
                Some("review")
            } else {
                Some("other")
            },
            reviews_pull_request: rng.below(2) == 0,
            starts_in_auto_phase: rng.below(2) == 0,
        };
        let gate = AdmissionGate {
            decision: decisions[rng.below(decisions.len())],
            actor: actors[rng.below(actors.len())],
            target_phase_kind: if rng.below(2) == 0 {
                Some("working")
            } else {
                Some("planning")
            },
            item: if rng.below(8) == 0 { None } else { Some(item) },
        };
        let actual = admission(&gate);
        let expected = oracle_admission(&gate);
        trace.push(format!("{round}: {gate:?} -> {actual:?}"));
        assert_eq!(
            actual,
            expected,
            "seed={SEED:#x}, round={round}\ntrace:\n{}",
            trace.join("\n")
        );
    }
}

#[test]
fn admission_other_stage_does_not_match_review_transition() {
    let gate = AdmissionGate {
        decision: GateDecision::Transition {
            board: "main",
            stage: "review",
        },
        actor: Actor::Other("customer"),
        target_phase_kind: Some("working"),
        item: Some(ItemGate {
            factory_authored: true,
            autonomy_armed: false,
            pull_request_review_stage: Some("other"),
            reviews_pull_request: true,
            starts_in_auto_phase: false,
        }),
    };
    assert_eq!(admission(&gate), Admission::NeedsApproval);
    assert_eq!(oracle_admission(&gate), Admission::NeedsApproval);
}
