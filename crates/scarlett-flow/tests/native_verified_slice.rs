//! Recorded operator answers and projected judge outputs, not a live verifier.
//! Only the checked graph decides which work runs and whether it certifies.
use scarlett_flow::engine::{Admission, Choice, Outcome, Proposal, RunStatus, State, Status};
use scarlett_flow::graph::{Graph, NodeId};
use scarlett_flow::{Command, Event, Out, apply, owed, replay, start, yaml};
use serde::Serialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::VecDeque;

type Result<T = ()> = std::result::Result<T, Box<dyn std::error::Error>>;
const SOURCE: &str = include_str!("../examples/verified-slice.yaml");
const SPEC: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const LANES: [&str; 10] = [
    "Fmt",
    "Compile",
    "Clippy",
    "AstGrep",
    "Dylint",
    "PanicScan",
    "PolicyScan",
    "Test",
    "Deny",
    "Build",
];

#[derive(Clone, Copy, Serialize)]
struct Candidate {
    commit: &'static str,
    source_digest: &'static str,
}

const FIRST: Candidate = Candidate {
    commit: "1111111111111111111111111111111111111111",
    source_digest: "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb",
};
const REPAIRED: Candidate = Candidate {
    commit: "2222222222222222222222222222222222222222",
    source_digest: "cccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccc",
};

#[derive(Clone, Copy, Serialize)]
struct Review {
    reviewer: &'static str,
    tree: &'static str,
    approved: bool,
}

struct Round {
    candidate: Candidate,
    verify: Value,
    reviews: [Review; 2],
    certify: Value,
}

impl Round {
    fn judgment(candidate: Candidate) -> Value {
        let lanes =
            LANES.map(|lane| json!({"lane":lane, "clean":true, "evidence_digest":"d".repeat(64)}));
        json!({
            "commit":candidate.commit, "variant":"Pass", "code":0,
            "receipt":{
                "schema_version":1, "scope":"Release", "source_digest":candidate.source_digest,
                "cargo_lock_digest":"e".repeat(64), "policy_digest":"f".repeat(64),
                "toolchain_digest":"0".repeat(64), "lanes":lanes,
            }
        })
    }

    fn clean(candidate: Candidate) -> Self {
        Self {
            candidate,
            certify: Self::judgment(candidate),
            verify: Self::judgment(candidate),
            reviews: ["alice", "bob"].map(|reviewer| Review {
                reviewer,
                tree: candidate.source_digest,
                approved: true,
            }),
        }
    }
}

fn recorded(
    rounds: &mut [Round],
    generation: u32,
    name: &str,
    kind: &str,
    config: std::rc::Rc<Value>,
) -> Result<Outcome> {
    let round = rounds
        .get_mut(usize::try_from(generation)?)
        .ok_or("extra round")?;
    let output = match (kind, name) {
        ("noop", _) => {
            let mut outcome = Outcome::new(Status::Success, Value::Null);
            outcome.output = config;
            return Ok(outcome);
        }
        ("ask", "preflight") => json!(true),
        ("ask", "spec_gate" | "spec_review") => json!(SPEC),
        ("ask", "implement") => {
            assert_eq!(config["prompt"], SPEC);
            json!(round.candidate)
        }
        ("ask", "repair") => {
            assert_eq!(config["prompt"], FIRST.source_digest);
            json!(rounds.get(1).ok_or("unexpected repair")?.candidate)
        }
        ("ask", "review_a" | "review_b") => {
            assert_eq!(config["prompt"], round.candidate.source_digest);
            json!(round.reviews[usize::from(name == "review_b")])
        }
        ("judge", "verify" | "certify") => {
            assert_eq!(*config, json!({"commit": round.candidate.commit}));
            if name == "verify" {
                round.verify.take()
            } else {
                round.certify.take()
            }
        }
        _ => return Err(format!("unexpected dispatch: {kind} {name}").into()),
    };
    // Even an apparently successful worker cannot substitute for evidence.
    Ok(Outcome::new(Status::Success, output))
}

struct Trace {
    starts: Vec<(NodeId, u32)>,
    restored: State,
}

impl Trace {
    fn name(&self, id: NodeId) -> Option<&str> {
        self.restored
            .live()
            .graph()
            .nodes
            .get(id.as_usize())
            .map(|node| node.name.as_str())
    }

    fn result(&self, name: &str) -> Result<Option<&Value>> {
        let index = self
            .restored
            .live()
            .graph()
            .nodes
            .iter()
            .position(|node| node.name == name)
            .ok_or("missing node")?;
        Ok(self
            .restored
            .result(NodeId::new(u32::try_from(index)?))
            .map(|node| node.output.as_ref()))
    }

    fn rounds(&self, name: &str) -> Vec<u32> {
        self.starts
            .iter()
            .filter(|(node, _)| self.name(*node) == Some(name))
            .map(|(_, round)| *round)
            .collect()
    }

    fn failed(&self, round: u32) -> Result {
        assert_eq!(
            self.restored.status(),
            RunStatus::Failed,
            "{:?}",
            self.starts
        );
        assert_eq!(self.result("report")?, None);
        assert_eq!(
            self.result("report_failure")?,
            Some(&json!({"verdict":"not certified", "round":round}))
        );
        Ok(())
    }
}

fn first(group: Proposal) -> Choice {
    Choice {
        group: group.group,
        edge: group.candidates.first().map(|candidate| candidate.edge),
        blocked: false,
        draw: None,
        reason: None,
    }
}

#[derive(Default)]
struct Driver {
    queue: VecDeque<Event>,
    starts: Vec<(NodeId, u32)>,
    terminal: Option<RunStatus>,
}

impl Driver {
    fn dispatch(&mut self, command: Command, graph: &Graph, rounds: &mut [Round]) -> Result {
        let event = match command {
            Command::Admit { firing, attempt } => Event::Admitted {
                firing,
                attempt,
                decision: Admission::Admit,
            },
            Command::Acquire(scope) => Event::Acquired(scope),
            Command::Release(_) => return Ok(()),
            Command::Start {
                firing,
                node,
                generation,
                attempt,
                config,
                ..
            } => {
                let def = graph.nodes.get(node.as_usize()).ok_or("missing step")?;
                self.starts.push((node, generation));
                let outcome = recorded(rounds, generation, &def.name, &def.kind, config)?;
                self.queue.push_back(Event::StepStarted { firing, attempt });
                Event::Finished {
                    firing,
                    attempt,
                    outcome,
                }
            }
            Command::Resolve {
                firing,
                attempt,
                groups,
                ..
            } => {
                let choices = groups.into_iter().map(first).collect();
                Event::Routed {
                    firing,
                    attempt,
                    choices,
                }
            }
            Command::Finish {
                status, restart, ..
            } => {
                assert!(restart.is_none() && self.terminal.replace(status).is_none());
                return Ok(());
            }
            other => return Err(format!("unexpected command: {other:?}").into()),
        };
        self.queue.push_back(event);
        Ok(())
    }
}

fn trace<const N: usize>(mut rounds: [Round; N]) -> Result<Trace> {
    let checked = yaml::load(SOURCE)?;
    assert!(
        checked
            .graph()
            .nodes
            .iter()
            .all(|node| node.kind != "publish")
    );
    let mut state = start(checked);
    let mut driver = Driver::default();
    driver.queue.push_back(Event::default());
    let mut log = Vec::new();
    let mut out = Out::default();
    for _ in 0..256 {
        let Some(event) = driver.queue.pop_front() else {
            break;
        };
        (state, out) = apply(state, event, out);
        assert!(
            state.errors().is_empty(),
            "{:?}: {:?}",
            driver.starts,
            state.errors()
        );
        log.append(&mut out.records);
        for command in out.commands.drain(..) {
            driver.dispatch(command, state.live().graph(), &mut rounds)?;
        }
    }
    assert!(
        driver.queue.is_empty() && state.finished(),
        "{:?}",
        driver.starts
    );
    let restored = replay(yaml::load(SOURCE)?, &log)?;
    assert_eq!(restored.snapshot()?, state.snapshot()?);
    assert!(restored.finished() && owed(&restored).is_empty());
    assert_eq!(Some(restored.status()), driver.terminal);
    Ok(Trace {
        starts: driver.starts,
        restored,
    })
}

#[test]
fn native_verified_slice_success_has_bound_receipts() -> Result {
    // Pin this local behavioral fixture, not the upstream prompts or manifest.
    assert_eq!(
        format!("{:x}", Sha256::digest(SOURCE)),
        "7f1a2adf4c29de1f4ee000b492126969d86ded89716b40c2ba60fcaef314c974"
    );
    let round = Round::clean(FIRST);
    let trace = trace([Round::clean(FIRST)])?;
    assert_eq!(trace.restored.status(), RunStatus::Success);
    assert_eq!(trace.result("report_failure")?, None);
    let names: Vec<_> = trace
        .starts
        .iter()
        .filter_map(|(node, _)| trace.name(*node))
        .collect();
    assert_eq!(
        names,
        [
            "preflight",
            "spec_gate",
            "spec_review",
            "freeze",
            "implement",
            "verify",
            "gates",
            "candidate",
            "review_a",
            "review_b",
            "reviews",
            "certify",
            "report"
        ]
    );
    assert_eq!(
        trace.result("report")?,
        Some(&json!({
            "spec": SPEC, "commit": FIRST.commit, "receipt": round.verify["receipt"],
            "reviews": {"a":round.reviews[0], "b":round.reviews[1], "tree":FIRST.source_digest}
        }))
    );
    Ok(())
}

#[test]
fn native_duplicate_reviewer_cannot_satisfy_join() -> Result {
    for identity in ["alice", "", "alice "] {
        let mut round = Round::clean(FIRST);
        round.reviews[1].reviewer = identity;
        let trace = trace([round])?;
        trace.failed(0)?;
        assert_eq!(trace.rounds("reviews"), [0]);
        assert!(trace.rounds("certify").is_empty());
    }
    Ok(())
}

fn rejected() -> Round {
    let mut round = Round::clean(FIRST);
    let [_, second] = &mut round.reviews;
    second.approved = false;
    round
}

#[test]
fn native_repair_invalidates_prior_tree_reviews() -> Result {
    let mut repaired = Round::clean(REPAIRED);
    repaired.reviews[0] = rejected().reviews[0];
    let stale = trace([rejected(), repaired])?;
    stale.failed(1)?;
    assert!(stale.rounds("certify").is_empty());
    let fresh = trace([rejected(), Round::clean(REPAIRED)])?;
    assert_eq!(fresh.restored.status(), RunStatus::Success);
    for node in ["verify", "review_a", "review_b", "reviews"] {
        assert_eq!(fresh.rounds(node), [0, 1]);
    }
    assert_eq!(fresh.rounds("certify"), [1]);
    let report = fresh.result("report")?.ok_or("missing repaired report")?;
    assert_eq!(report["commit"], REPAIRED.commit);
    assert_eq!(report["receipt"]["source_digest"], REPAIRED.source_digest);
    assert_eq!(report["reviews"]["a"]["tree"], REPAIRED.source_digest);
    Ok(())
}

#[test]
fn native_missing_certification_never_completes() -> Result {
    let mut changed_policy = Round::clean(FIRST).certify;
    changed_policy["receipt"]["policy_digest"] = json!("9".repeat(64));
    let mut rejected = Round::clean(FIRST).certify;
    rejected["variant"] = json!("Reject");
    for certificate in [
        json!({"variant":"Pass", "commit":FIRST.commit}),
        Round::clean(REPAIRED).certify,
        changed_policy,
        rejected,
    ] {
        let mut round = Round::clean(FIRST);
        round.certify = certificate;
        let trace = trace([round])?;
        trace.failed(0)?;
        assert_eq!(trace.rounds("certify"), [0]);
    }
    Ok(())
}

#[test]
fn native_verify_cannot_substitute_another_commit_or_tree() -> Result {
    for path in ["/commit", "/receipt/source_digest"] {
        let mut round = Round::clean(REPAIRED);
        let old = Round::clean(FIRST);
        *round.verify.pointer_mut(path).ok_or("missing field")? =
            Value::clone(old.verify.pointer(path).ok_or("missing old field")?);
        round.certify = Value::clone(&round.verify);
        let trace = trace([round])?;
        trace.failed(0)?;
        assert!(trace.rounds("gates").is_empty());
    }
    Ok(())
}

#[test]
fn native_incomplete_or_unordered_gate_receipts_stop_before_review() -> Result {
    for (field, value) in [
        ("lane", json!("Build")),
        ("clean", json!(false)),
        ("evidence_digest", Value::Null),
    ] {
        let mut round = Round::clean(FIRST);
        round.verify["receipt"]["lanes"][0][field] = value;
        round.certify = Value::clone(&round.verify);
        let trace = trace([round])?;
        trace.failed(0)?;
        assert!(trace.rounds("review_a").is_empty());
        assert!(trace.rounds("review_b").is_empty());
    }
    Ok(())
}

#[test]
fn native_retry_exhaustion_reports_without_publish() -> Result {
    let mut second = Round::clean(REPAIRED);
    second.reviews[0].approved = false;
    let trace = trace([rejected(), second])?;
    trace.failed(1)?;
    assert_eq!(trace.rounds("repair"), [0]);
    assert_eq!(trace.rounds("verify"), [0, 1]);
    assert_eq!(trace.rounds("reviews"), [0, 1]);
    assert!(trace.rounds("certify").is_empty());
    Ok(())
}
