use serde_json::Value;

const BUDGET: u16 = 512;
const STAGES: &[&str] = &[
    "start",
    "preflight",
    "write_spec",
    "fix_spec",
    "spec_gate",
    "review_spec",
    "restore_spec",
    "freeze",
    "implement",
    "verify",
    "reviews",
    "red_team",
    "judge",
    "joined",
    "restore",
    "tally",
    "certify",
    "exit",
    "fix",
    "wait_write_spec",
    "wait_fix_spec",
    "wait_implement",
    "wait_fix",
    "wait_review_spec",
    "wait_reviews",
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Vote {
    Satisfied,
    Rejected,
    Missing,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Phase {
    Stage(&'static str),
    BothReviews,
    AwaitRedTeam,
    AwaitJudge,
    Success,
    Failed,
    Cancelled,
}

#[derive(Debug)]
pub struct Slice<'a> {
    input_identity: &'a str,
    phase: Phase,
    spec_tree: Option<&'a str>,
    verify_tree: Option<&'a str>,
    review_vote: Option<Vote>,
    red_vote: Option<Vote>,
    judge_vote: Option<Vote>,
    exit_success: bool,
    steps: u16,
    visits: [u8; STAGES.len()],
}

impl<'a> Slice<'a> {
    pub fn new(input_identity: &'a str) -> Result<Self, String> {
        if input_identity.is_empty() {
            return Err("input_identity must be non-empty".into());
        }
        Ok(Self {
            input_identity,
            phase: Phase::Stage("start"),
            spec_tree: None,
            verify_tree: None,
            review_vote: None,
            red_vote: None,
            judge_vote: None,
            exit_success: false,
            steps: 0,
            visits: [0; STAGES.len()],
        })
    }
    pub fn ready(&self) -> &[&'static str] {
        match &self.phase {
            Phase::Stage(s) => std::slice::from_ref(s),
            Phase::BothReviews => &["red_team", "judge"],
            Phase::AwaitRedTeam => &["red_team"],
            Phase::AwaitJudge => &["judge"],
            _ => &[],
        }
    }
    pub fn status(&self) -> &'static str {
        match self.phase {
            Phase::Success => "success",
            Phase::Failed => "failed",
            Phase::Cancelled => "cancelled",
            _ => "running",
        }
    }
    pub fn replay(trace: &'a Value) -> Result<Self, String> {
        let id = trace
            .get("input_identity")
            .and_then(Value::as_str)
            .ok_or_else(|| "trace missing input_identity".to_string())?;
        let events = trace
            .get("events")
            .and_then(Value::as_array)
            .ok_or_else(|| "trace missing events array".to_string())?;
        let mut s = Self::new(id)?;
        for e in events {
            s.apply(e)?;
        }
        Ok(s)
    }
    pub fn apply(&mut self, event: &'a Value) -> Result<(), String> {
        let stage = field(event, "stage")?;
        let outcome = field(event, "outcome")?;
        if field(event, "input_identity")? != self.input_identity {
            return Err("input_identity mismatch".into());
        }
        if !self.ready().contains(&stage) {
            return Err(format!("stage {stage} is not ready"));
        }
        let idx = stage_index(stage).ok_or_else(|| format!("unknown stage {stage}"))?;
        let limit = match stage {
            "write_spec" | "fix_spec" | "implement" | "fix" => 40,
            "spec_gate" => 20,
            "freeze" => 1,
            "verify" => 30,
            "certify" => 6,
            _ => 60,
        };
        if self.visits[idx] >= limit {
            return Err("stage visit limit exceeded".into());
        }
        if self.steps >= BUDGET {
            return Err("budget exceeded".into());
        }
        let next;
        let mut spec = self.spec_tree;
        let mut verify = self.verify_tree;
        let mut rv = self.review_vote;
        let mut red = self.red_vote;
        let mut judge = self.judge_vote;
        let mut success = self.exit_success;
        if outcome == "cancelled" {
            next = Phase::Cancelled;
        } else {
            match stage {
                "start" => {
                    need(outcome, "succeeded")?;
                    next = Phase::Stage("preflight");
                }
                "preflight" => {
                    if outcome == "failed" {
                        next = Phase::Stage("exit");
                    } else if outcome == "succeeded" {
                        spec = Some(tree(event)?);
                        next = Phase::Stage("write_spec");
                    } else {
                        return Err("invalid preflight outcome".into());
                    }
                }
                "write_spec" | "fix_spec" | "implement" | "fix" => {
                    if outcome == "succeeded" {
                        next = Phase::Stage(if stage == "write_spec" || stage == "fix_spec" {
                            "spec_gate"
                        } else {
                            "verify"
                        });
                    } else if outcome == "failed" {
                        next = Phase::Stage(match stage {
                            "write_spec" => "wait_write_spec",
                            "fix_spec" => "wait_fix_spec",
                            "implement" => "wait_implement",
                            _ => "wait_fix",
                        });
                    } else {
                        return Err("invalid agent outcome".into());
                    }
                }
                "wait_write_spec" => {
                    need(outcome, "succeeded")?;
                    next = Phase::Stage("write_spec");
                }
                "wait_fix_spec" => {
                    need(outcome, "succeeded")?;
                    next = Phase::Stage("fix_spec");
                }
                "wait_implement" => {
                    need(outcome, "succeeded")?;
                    next = Phase::Stage("implement");
                }
                "wait_fix" => {
                    need(outcome, "succeeded")?;
                    next = Phase::Stage("fix");
                }
                "spec_gate" => {
                    let t = tree(event)?;
                    if outcome == "rejected" {
                        spec = Some(t);
                        next = Phase::Stage("fix_spec");
                    } else if outcome == "accepted" {
                        spec = Some(t);
                        next = Phase::Stage("review_spec");
                    } else {
                        return Err("invalid spec_gate outcome".into());
                    }
                }
                "review_spec" => {
                    let t = pin(event, spec)?;
                    rv = Some(vote(outcome)?);
                    spec = Some(t);
                    next = Phase::Stage("restore_spec");
                }
                "restore_spec" => {
                    if outcome == "failed" {
                        next = Phase::Stage("exit");
                    } else {
                        let t = pin(event, spec)?;
                        if Some(vote(outcome)?) != rv {
                            return Err("restore verdict mismatch".into());
                        }
                        spec = Some(t);
                        next = Phase::Stage(match outcome {
                            "satisfied" => "freeze",
                            "rejected" => "fix_spec",
                            _ => "wait_review_spec",
                        });
                    }
                }
                "wait_review_spec" => {
                    need(outcome, "succeeded")?;
                    next = Phase::Stage("review_spec");
                }
                "freeze" => {
                    let t = pin(event, spec)?;
                    if outcome == "failed" {
                        next = Phase::Stage("exit");
                    } else if outcome == "succeeded" {
                        spec = Some(t);
                        next = Phase::Stage("implement");
                    } else {
                        return Err("invalid freeze outcome".into());
                    }
                }
                "verify" => {
                    let t = tree(event)?;
                    if outcome == "rejected" {
                        verify = Some(t);
                        next = Phase::Stage("fix");
                    } else if outcome == "accepted" {
                        verify = Some(t);
                        red = None;
                        judge = None;
                        next = Phase::Stage("reviews");
                    } else {
                        return Err("invalid verify outcome".into());
                    }
                }
                "reviews" => {
                    let t = pin(event, verify)?;
                    need(outcome, "succeeded")?;
                    verify = Some(t);
                    red = None;
                    judge = None;
                    next = Phase::BothReviews;
                }
                "red_team" | "judge" => {
                    let t = pin(event, verify)?;
                    if event.get("branch").and_then(Value::as_str) != Some(stage) {
                        return Err("branch must equal stage".into());
                    }
                    let v = vote(outcome)?;
                    verify = Some(t);
                    if stage == "red_team" {
                        if red.is_some() {
                            return Err("duplicate red_team".into());
                        }
                        red = Some(v);
                        next = if judge.is_none() {
                            Phase::AwaitJudge
                        } else {
                            Phase::Stage("joined")
                        };
                    } else {
                        if judge.is_some() {
                            return Err("duplicate judge".into());
                        }
                        judge = Some(v);
                        next = if red.is_none() {
                            Phase::AwaitRedTeam
                        } else {
                            Phase::Stage("joined")
                        };
                    }
                }
                "joined" => {
                    pin(event, verify)?;
                    need(outcome, "succeeded")?;
                    next = Phase::Stage("restore");
                }
                "restore" => {
                    let t = pin(event, verify)?;
                    if outcome == "failed" {
                        next = Phase::Stage("exit");
                    } else if outcome == "succeeded" {
                        verify = Some(t);
                        next = Phase::Stage("tally");
                    } else {
                        return Err("invalid restore outcome".into());
                    }
                }
                "tally" => {
                    let t = event.get("tree").and_then(Value::as_str);
                    if let Some(t) = t {
                        if verify != Some(t) {
                            return Err("tree mismatch".into());
                        }
                    }
                    let expected = if red == Some(Vote::Missing) || judge == Some(Vote::Missing) {
                        Vote::Missing
                    } else if red == Some(Vote::Rejected) || judge == Some(Vote::Rejected) {
                        Vote::Rejected
                    } else {
                        Vote::Satisfied
                    };
                    if vote(outcome)? != expected {
                        return Err("tally mismatch".into());
                    }
                    if let Some(t) = t {
                        verify = Some(t);
                    }
                    next = Phase::Stage(match outcome {
                        "satisfied" => "certify",
                        "missing" => "wait_reviews",
                        _ => "fix",
                    });
                }
                "wait_reviews" => {
                    need(outcome, "succeeded")?;
                    next = Phase::Stage("reviews");
                }
                "certify" => {
                    let t = pin(event, verify)?;
                    let a = event
                        .get("attempt")
                        .and_then(Value::as_u64)
                        .ok_or_else(|| "certify requires attempt".to_string())?;
                    if a != u64::from(self.visits[idx]) + 1 {
                        return Err("attempt mismatch".into());
                    }
                    if outcome == "succeeded" {
                        verify = Some(t);
                        success = true;
                        next = Phase::Stage("exit");
                    } else if outcome == "rejected" {
                        verify = Some(t);
                        next = Phase::Stage("fix");
                    } else {
                        return Err("invalid certify outcome".into());
                    }
                }
                "exit" => {
                    if outcome == "succeeded" && success {
                        next = Phase::Success;
                    } else if outcome == "failed" && !success {
                        next = Phase::Failed;
                    } else {
                        return Err("invalid exit outcome".into());
                    }
                }
                _ => return Err("unsupported stage".into()),
            }
        }
        self.phase = next;
        self.spec_tree = spec;
        self.verify_tree = verify;
        self.review_vote = rv;
        self.red_vote = red;
        self.judge_vote = judge;
        self.exit_success = success;
        self.visits[idx] += 1;
        self.steps += 1;
        Ok(())
    }
}
fn stage_index(stage: &str) -> Option<usize> {
    match stage {
        "start" | "preflight" | "write_spec" | "fix_spec" | "spec_gate" | "review_spec"
        | "restore_spec" | "freeze" | "implement" | "verify" | "reviews" | "red_team" | "judge"
        | "joined" | "restore" | "tally" | "certify" | "exit" | "fix" | "wait_write_spec"
        | "wait_fix_spec" | "wait_implement" | "wait_fix" | "wait_review_spec" | "wait_reviews" => {
            STAGES.iter().position(|x| *x == stage)
        }
        _ => None,
    }
}

fn field<'a>(v: &'a Value, n: &str) -> Result<&'a str, String> {
    v.get(n)
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| format!("missing {n}"))
}
fn tree<'a>(v: &'a Value) -> Result<&'a str, String> {
    field(v, "tree")
}
fn pin<'a>(v: &'a Value, e: Option<&'a str>) -> Result<&'a str, String> {
    let t = tree(v)?;
    if e == Some(t) {
        Ok(t)
    } else {
        Err("tree mismatch".into())
    }
}
fn need(g: &str, e: &str) -> Result<(), String> {
    if g == e {
        Ok(())
    } else {
        Err(format!("expected {e}"))
    }
}
fn vote(s: &str) -> Result<Vote, String> {
    match s {
        "satisfied" => Ok(Vote::Satisfied),
        "rejected" => Ok(Vote::Rejected),
        "missing" => Ok(Vote::Missing),
        _ => Err("invalid verdict".into()),
    }
}
