//! Model-based test of the approval registry: random interleavings of
//! arming gates, user responses (approve, decline, always allow, with any
//! subset of call, thread and run), cancels, detaches and the waiting turn
//! taking its decision. The property is authorization soundness: a turn only
//! ever receives a decision that a response, cancel or detach gave to that
//! exact gate (same call, thread, run, tool and arguments), at most once, and
//! a response never resolves more than one gate.

use super::*;
use proptest::prelude::*;

const CALLS: [&str; 2] = ["call-a", "call-b"];
const THREADS: [&str; 2] = ["thread-1", "thread-2"];
const RUNS: [&str; 2] = ["run-1", "run-2"];
const TOOLS: [&str; 2] = ["read", "write"];

#[derive(Clone, Debug)]
struct GateKey {
    call: usize,
    thread: usize,
    run: usize,
    tool: usize,
    arg: u8,
}

impl GateKey {
    fn owner(&self) -> Owner {
        owner(
            CALLS[self.call],
            Some(THREADS[self.thread]),
            Some(RUNS[self.run]),
        )
    }

    fn args(&self) -> Value {
        json!({ "n": self.arg })
    }
}

#[derive(Clone, Debug)]
enum Op {
    Arm(GateKey),
    Respond {
        decision: usize,
        call: Option<usize>,
        thread: Option<usize>,
        run: Option<usize>,
    },
    Cancel(Option<usize>, Option<usize>),
    Detach(Option<usize>, Option<usize>),
    Take(GateKey),
}

fn key() -> impl Strategy<Value = GateKey> {
    (0usize..2, 0usize..2, 0usize..2, 0usize..2, 0u8..2).prop_map(
        |(call, thread, run, tool, arg)| GateKey {
            call,
            thread,
            run,
            tool,
            arg,
        },
    )
}

fn op() -> impl Strategy<Value = Op> {
    let pick = || prop::option::of(0usize..2);
    prop_oneof![
        4 => key().prop_map(Op::Arm),
        4 => (0usize..4, pick(), pick(), pick()).prop_map(|(decision, call, thread, run)| {
            Op::Respond { decision, call, thread, run }
        }),
        1 => (pick(), pick()).prop_map(|(thread, run)| Op::Cancel(thread, run)),
        1 => (pick(), pick()).prop_map(|(thread, run)| Op::Detach(thread, run)),
        4 => key().prop_map(Op::Take),
    ]
}

type Resolution = (Owner, String, Value, ApprovalDecision);

fn gates_of(registry: &ApprovalRegistry) -> Vec<(Owner, String, Value)> {
    registry
        .gates
        .iter()
        .map(|gate| (gate.owner.clone(), gate.tool.clone(), gate.args.clone()))
        .collect()
}

/// Gates that left the pending list in this step, with the decision now
/// stored for them.
fn newly_resolved(
    before: &[(Owner, String, Value)],
    registry: &ApprovalRegistry,
) -> Vec<Resolution> {
    let after = gates_of(registry);
    before
        .iter()
        .filter(|gate| !after.contains(gate))
        .filter_map(|(owner, tool, args)| {
            registry
                .resolved
                .iter()
                .find(|(gate, _)| gate.owner == *owner && gate.tool == *tool && gate.args == *args)
                .map(|(_, decision)| (owner.clone(), tool.clone(), args.clone(), decision.clone()))
        })
        .collect()
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 2048, failure_persistence: None, ..ProptestConfig::default() })]

    #[test]
    fn a_turn_only_receives_decisions_given_to_its_exact_gate(ops in prop::collection::vec(op(), 0..40)) {
        let mut registry = ApprovalRegistry::default();
        let mut granted: Vec<Resolution> = Vec::new();
        for op in &ops {
            let before = gates_of(&registry);
            match op {
                Op::Arm(key) => {
                    registry.arm(CALLS[key.call], TOOLS[key.tool], THREADS[key.thread], RUNS[key.run], &key.args());
                    // Re-arming with other arguments drops any decision kept
                    // for the old ones.
                    granted.retain(|(owner, tool, args, _)| {
                        *owner != key.owner() || (tool == TOOLS[key.tool] && *args == key.args())
                    });
                }
                Op::Respond { decision, call, thread, run } => {
                    let decision = ["approve", "decline", "always_allow_category", "bogus"][*decision];
                    let reply = registry.respond(Response {
                        decision: Some(decision),
                        call: call.map(|c| CALLS[c]),
                        thread: thread.map(|t| THREADS[t]),
                        run: run.map(|r| RUNS[r]),
                        decline_reason: None,
                    });
                    let resolved = newly_resolved(&before, &registry);
                    prop_assert!(resolved.len() <= 1, "one response resolved {} gates", resolved.len());
                    prop_assert_eq!(reply["accepted"] == true, resolved.len() == 1);
                    if let Some((owner, _, _, outcome)) = resolved.first() {
                        // The resolved gate is the one the response named.
                        prop_assert!(call.is_none_or(|c| owner.call == CALLS[c]));
                        prop_assert!(thread.is_none_or(|t| owner.thread.as_deref() == Some(THREADS[t])));
                        prop_assert!(run.is_none_or(|r| owner.run.as_deref() == Some(RUNS[r])));
                        let approved = matches!(outcome, ApprovalDecision::Approved);
                        prop_assert_eq!(approved, decision != "decline");
                    }
                    granted.extend(resolved);
                }
                Op::Cancel(thread, run) | Op::Detach(thread, run) => {
                    let scope = GateScope {
                        call: None,
                        thread: thread.map_or(Field::Any, |t| Field::Is(THREADS[t])),
                        run: run.map_or(Field::Any, |r| Field::Is(RUNS[r])),
                    };
                    let released = if matches!(op, Op::Cancel(..)) {
                        registry.cancel(&scope)
                    } else {
                        registry.detach(&scope)
                    };
                    let resolved = newly_resolved(&before, &registry);
                    prop_assert_eq!(released.len(), resolved.len());
                    for (_, _, _, outcome) in &resolved {
                        prop_assert!(!matches!(outcome, ApprovalDecision::Approved));
                    }
                    granted.extend(resolved);
                }
                Op::Take(key) => {
                    let owner = key.owner();
                    let taken = registry.take_decision(&owner, TOOLS[key.tool], &key.args());
                    let position = granted.iter().position(|(o, tool, args, _)| {
                        *o == owner && tool == TOOLS[key.tool] && *args == key.args()
                    });
                    match (taken, position) {
                        (Some(decision), Some(index)) => {
                            let (_, _, _, expected) = granted.remove(index);
                            prop_assert_eq!(decision, expected);
                        }
                        (None, None) => {}
                        (taken, position) => {
                            return Err(TestCaseError::fail(format!(
                                "took {taken:?} but the model holds {position:?} for {key:?}"
                            )));
                        }
                    }
                }
            }
        }
    }
}
