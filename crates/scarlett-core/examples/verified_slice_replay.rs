#[path = "verified_slice_replay/bundle.rs"]
mod bundle;

use serde::Deserialize;
use std::collections::HashMap;
use std::env;
use std::fs::File;
use std::io::{Read, Take};
use std::path::Path;

const MAX_TRACE_BYTES: u64 = 1_048_576;
const MAX_EVENTS: usize = 512;
const MAX_STAGE_VISITS: usize = 60;
const MAX_CERTIFY_VISITS: usize = 6;

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Trace {
    input_identity: String,
    events: Vec<Event>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Event {
    stage: String,
    outcome: String,
    input_identity: String,
    #[serde(default)]
    tree: Option<String>,
    #[serde(default)]
    branch: Option<String>,
    #[serde(default)]
    attempt: Option<usize>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Expected {
    Start,
    Preflight,
    WriteSpec,
    SpecGate,
    FixSpec,
    ReviewSpec,
    RestoreSpec,
    Freeze,
    Implement,
    Verify,
    Fix,
    Reviews,
    Joined,
    Restore,
    Tally,
    WaitWriteSpec,
    WaitFixSpec,
    WaitReviewSpec,
    WaitImplement,
    WaitFix,
    WaitReviews,
    Certify,
    Exit,
}

impl Expected {
    fn name(self) -> &'static str {
        match self {
            Self::Start => "start",
            Self::Preflight => "preflight",
            Self::WriteSpec => "write_spec",
            Self::SpecGate => "spec_gate",
            Self::FixSpec => "fix_spec",
            Self::ReviewSpec => "review_spec",
            Self::RestoreSpec => "restore_spec",
            Self::Freeze => "freeze",
            Self::Implement => "implement",
            Self::Verify => "verify",
            Self::Fix => "fix",
            Self::Reviews => "reviews",
            Self::Joined => "joined",
            Self::Restore => "restore",
            Self::Tally => "tally",
            Self::WaitWriteSpec => "wait_write_spec",
            Self::WaitFixSpec => "wait_fix_spec",
            Self::WaitReviewSpec => "wait_review_spec",
            Self::WaitImplement => "wait_implement",
            Self::WaitFix => "wait_fix",
            Self::WaitReviews => "wait_reviews",
            Self::Certify => "certify",
            Self::Exit => "exit",
        }
    }
}

#[derive(Default)]
struct State {
    spec_tree: Option<String>,
    verified_tree: Option<String>,
    reviews: HashMap<String, String>,
    certify_visits: usize,
    stage_visits: HashMap<String, usize>,
    spec_reviewed: bool,
    terminal: bool,
    exit_must_succeed: bool,
    reviews_dispatched: bool,
    spec_verdict: Option<String>,
}

fn required_tree(event: &Event, label: &str) -> Result<String, String> {
    event
        .tree
        .clone()
        .filter(|tree| !tree.is_empty())
        .ok_or_else(|| format!("{label} requires a non-empty tree"))
}

fn same_tree(event: &Event, expected: Option<&str>, label: &str) -> Result<(), String> {
    let actual = required_tree(event, label)?;
    if Some(actual.as_str()) != expected {
        return Err(format!("{label} tree does not match required tree"));
    }
    Ok(())
}

fn clear_reviews(state: &mut State) {
    state.reviews.clear();
}

fn validate_event(
    state: &mut State,
    expected: &mut Expected,
    event: &Event,
    index: usize,
) -> Result<(), String> {
    let stage = event.stage.as_str();
    let outcome = event.outcome.as_str();
    if state.terminal {
        return Err(format!("event {index}: events follow terminal outcome"));
    }
    let branch_event = *expected == Expected::Reviews
        && state.reviews_dispatched
        && matches!(stage, "red_team" | "judge");
    if stage != expected.name() && !branch_event {
        return Err(format!(
            "event {index}: expected {}, got {stage}",
            expected.name()
        ));
    }
    if outcome == "cancelled" {
        state.terminal = true;
        return Ok(());
    }
    *state.stage_visits.entry(stage.to_owned()).or_default() += 1;
    let limit = match stage {
        "write_spec" => 40,
        "fix_spec" => 60,
        "spec_gate" => 20,
        "implement" => 40,
        "verify" => 30,
        "freeze" => 1,
        "certify" => MAX_CERTIFY_VISITS,
        _ => MAX_STAGE_VISITS,
    };
    if state.stage_visits[stage] > limit {
        return Err(format!("event {index}: {stage} exceeds {limit} visits"));
    }
    match *expected {
        Expected::Start => {
            if outcome != "succeeded" {
                return Err(format!("event {index}: start must succeed"));
            }
            state.exit_must_succeed = true;
            *expected = Expected::Preflight;
        }
        Expected::Preflight => match outcome {
            "succeeded" => {
                if event.tree.as_deref().is_none_or(str::is_empty) {
                    return Err(format!("event {index}: preflight requires base tree"));
                }
                *expected = Expected::WriteSpec;
            }
            "failed" => {
                state.exit_must_succeed = false;
                *expected = Expected::Exit
            }
            _ => return Err(format!("event {index}: preflight must succeed or fail")),
        },
        Expected::WriteSpec => match outcome {
            "succeeded" => *expected = Expected::SpecGate,
            "failed" => *expected = Expected::WaitWriteSpec,
            _ => {
                return Err(format!(
                    "event {index}: invalid write_spec outcome {outcome}"
                ));
            }
        },
        Expected::WaitWriteSpec => {
            if outcome != "succeeded" {
                return Err(format!("event {index}: wait must succeed"));
            }
            *expected = Expected::WriteSpec;
        }
        Expected::SpecGate => match outcome {
            "accepted" => {
                state.spec_tree = Some(required_tree(event, "spec_gate")?);
                *expected = Expected::ReviewSpec;
            }
            "rejected" => *expected = Expected::FixSpec,
            _ => {
                return Err(format!(
                    "event {index}: invalid spec_gate outcome {outcome}"
                ));
            }
        },
        Expected::FixSpec => match outcome {
            "succeeded" => {
                state.spec_tree = None;
                *expected = Expected::SpecGate;
            }
            "failed" => *expected = Expected::WaitFixSpec,
            _ => return Err(format!("event {index}: invalid fix_spec outcome {outcome}")),
        },
        Expected::WaitFixSpec => {
            if outcome != "succeeded" {
                return Err(format!("event {index}: wait must succeed"));
            }
            *expected = Expected::FixSpec;
        }
        Expected::ReviewSpec => {
            if outcome != "satisfied" && outcome != "rejected" && outcome != "missing" {
                return Err(format!(
                    "event {index}: invalid spec review outcome {outcome}"
                ));
            }
            same_tree(event, state.spec_tree.as_deref(), "review_spec")?;
            state.spec_verdict = Some(outcome.to_owned());
            state.spec_reviewed = outcome == "satisfied";
            *expected = Expected::RestoreSpec;
        }
        Expected::RestoreSpec => match outcome {
            "satisfied" | "rejected" | "missing" => {
                if state.spec_verdict.as_deref() != Some(outcome) {
                    return Err(format!(
                        "event {index}: restore_spec verdict differs from review_spec"
                    ));
                }
                same_tree(event, state.spec_tree.as_deref(), "restore_spec")?;
                match outcome {
                    "satisfied" => {
                        state.spec_reviewed = true;
                        *expected = Expected::Freeze;
                    }
                    "rejected" => {
                        state.spec_reviewed = false;
                        *expected = Expected::FixSpec;
                    }
                    _ => *expected = Expected::WaitReviewSpec,
                }
            }
            "failed" => {
                state.exit_must_succeed = false;
                *expected = Expected::Exit;
            }
            _ => {
                return Err(format!(
                    "event {index}: invalid restore_spec outcome {outcome}"
                ));
            }
        },
        Expected::WaitReviewSpec => {
            if outcome != "succeeded" {
                return Err(format!("event {index}: wait must succeed"));
            }
            *expected = Expected::ReviewSpec;
        }
        Expected::Freeze => {
            if outcome != "succeeded" || !state.spec_reviewed || state.spec_tree.is_none() {
                return Err(format!(
                    "event {index}: freeze requires satisfied spec review and spec tree"
                ));
            }
            same_tree(event, state.spec_tree.as_deref(), "freeze")?;
            *expected = Expected::Implement;
        }
        Expected::Implement => match outcome {
            "succeeded" => *expected = Expected::Verify,
            "failed" => *expected = Expected::WaitImplement,
            _ => {
                return Err(format!(
                    "event {index}: invalid implement outcome {outcome}"
                ));
            }
        },
        Expected::WaitImplement => {
            if outcome != "succeeded" {
                return Err(format!("event {index}: wait must succeed"));
            }
            *expected = Expected::Implement;
        }
        Expected::Verify => match outcome {
            "accepted" => {
                state.verified_tree = Some(required_tree(event, "verify")?);
                clear_reviews(state);
                state.reviews_dispatched = false;
                *expected = Expected::Reviews;
            }
            "rejected" => {
                state.verified_tree = None;
                clear_reviews(state);
                *expected = Expected::Fix;
            }
            _ => return Err(format!("event {index}: invalid verify outcome {outcome}")),
        },
        Expected::Fix => match outcome {
            "succeeded" => {
                state.verified_tree = None;
                clear_reviews(state);
                *expected = Expected::Verify;
            }
            "failed" => *expected = Expected::WaitFix,
            _ => return Err(format!("event {index}: invalid fix outcome {outcome}")),
        },
        Expected::WaitFix => {
            if outcome != "succeeded" {
                return Err(format!("event {index}: wait must succeed"));
            }
            *expected = Expected::Fix;
        }
        Expected::Reviews if matches!(stage, "red_team" | "judge") => {
            if outcome != "satisfied" && outcome != "rejected" && outcome != "missing" {
                return Err(format!("event {index}: invalid branch verdict {outcome}"));
            }
            let branch = event
                .branch
                .as_deref()
                .ok_or_else(|| format!("event {index}: branch identity required"))?;
            if branch != stage || state.reviews.contains_key(branch) {
                return Err(format!(
                    "event {index}: invalid or duplicate branch identity"
                ));
            }
            same_tree(event, state.verified_tree.as_deref(), "review")?;
            state.reviews.insert(branch.to_owned(), outcome.to_owned());
            if state.reviews.len() == 2 {
                *expected = Expected::Joined;
            }
        }
        Expected::Reviews => {
            if outcome != "succeeded" {
                return Err(format!("event {index}: reviews dispatch must succeed"));
            }
            same_tree(event, state.verified_tree.as_deref(), "reviews")?;
            state.reviews_dispatched = true;
        }
        Expected::Joined => {
            if outcome != "succeeded" || state.reviews.len() != 2 {
                return Err(format!(
                    "event {index}: join requires two distinct branches"
                ));
            }
            same_tree(event, state.verified_tree.as_deref(), "joined")?;
            *expected = Expected::Restore;
        }
        Expected::Restore => {
            if outcome == "failed" {
                state.exit_must_succeed = false;
                *expected = Expected::Exit;
                return Ok(());
            }
            if outcome != "succeeded" {
                return Err(format!("event {index}: restore must succeed"));
            }
            same_tree(event, state.verified_tree.as_deref(), "restore")?;
            *expected = Expected::Tally;
        }
        Expected::Tally => {
            same_tree(event, state.verified_tree.as_deref(), "tally")?;
            match outcome {
                "satisfied"
                    if state.reviews.len() == 2
                        && state.reviews.values().all(|v| v == "satisfied") =>
                {
                    *expected = Expected::Certify
                }
                "missing" if state.reviews.values().any(|v| v == "missing") => {
                    clear_reviews(state);
                    *expected = Expected::WaitReviews;
                }
                "rejected" if state.reviews.values().any(|v| v == "rejected") => {
                    clear_reviews(state);
                    *expected = Expected::Fix;
                }
                _ => {
                    return Err(format!(
                        "event {index}: tally does not match branch verdicts"
                    ));
                }
            }
        }
        Expected::WaitReviews => {
            if outcome != "succeeded" {
                return Err(format!("event {index}: wait must succeed"));
            }
            *expected = Expected::Reviews;
        }
        Expected::Certify => {
            if outcome != "succeeded" && outcome != "rejected" {
                return Err(format!("event {index}: invalid certify outcome {outcome}"));
            }
            state.certify_visits += 1;
            if state.certify_visits > MAX_CERTIFY_VISITS {
                return Err(format!(
                    "event {index}: certify exceeds {MAX_CERTIFY_VISITS} attempts"
                ));
            }
            if event.attempt != Some(state.certify_visits) {
                return Err(format!(
                    "event {index}: certify attempt must be {}",
                    state.certify_visits
                ));
            }
            same_tree(event, state.verified_tree.as_deref(), "certify")?;
            *expected = if outcome == "succeeded" {
                Expected::Exit
            } else {
                clear_reviews(state);
                Expected::Fix
            };
        }
        Expected::Exit => {
            if state.exit_must_succeed && outcome != "succeeded" {
                return Err(format!("event {index}: exit must succeed"));
            }
            if !state.exit_must_succeed && outcome != "failed" {
                return Err(format!(
                    "event {index}: preflight failure requires failed exit"
                ));
            }
            state.terminal = true;
        }
    }
    Ok(())
}

fn validate_trace(trace: &Trace) -> Result<String, String> {
    if trace.input_identity.is_empty() || trace.events.is_empty() || trace.events.len() > MAX_EVENTS
    {
        return Err("invalid or oversized trace".to_owned());
    }
    let mut state = State::default();
    let mut expected = Expected::Start;
    for (index, event) in trace.events.iter().enumerate() {
        if event.input_identity != trace.input_identity {
            return Err(format!("event {index}: input identity differs from trace"));
        }
        validate_event(&mut state, &mut expected, event, index)?;
    }
    if !state.terminal {
        return Err(format!(
            "trace ended before terminal outcome (expected {})",
            expected.name()
        ));
    }
    Ok(format!(
        "validated {} events; terminal={}; reference={}",
        trace.events.len(),
        if state.terminal { "yes" } else { "no" },
        bundle::REFERENCE_REVISION
    ))
}

fn read_trace(path: &Path) -> Result<Trace, String> {
    let file = File::open(path).map_err(|error| format!("open trace: {error}"))?;
    let mut input: Take<File> = file.take(MAX_TRACE_BYTES + 1);
    let mut bytes = Vec::new();
    input
        .read_to_end(&mut bytes)
        .map_err(|error| format!("read trace: {error}"))?;
    if bytes.len() as u64 > MAX_TRACE_BYTES {
        return Err(format!("trace exceeds {MAX_TRACE_BYTES} bytes"));
    }
    serde_json::from_slice(&bytes).map_err(|error| format!("parse trace JSON: {error}"))
}

fn run(bundle_path: &Path, trace_path: &Path) -> Result<String, String> {
    bundle::verify(bundle_path)?;
    validate_trace(&read_trace(trace_path)?)
}

fn main() {
    let result = (|| {
        let mut args = env::args_os().skip(1);
        let bundle = args
            .next()
            .ok_or_else(|| "usage: verified_slice_replay <bundle-dir> <trace.json>".to_owned())?;
        let trace = args
            .next()
            .ok_or_else(|| "usage: verified_slice_replay <bundle-dir> <trace.json>".to_owned())?;
        if args.next().is_some() {
            return Err("usage: verified_slice_replay <bundle-dir> <trace.json>".to_owned());
        }
        run(Path::new(&bundle), Path::new(&trace))
    })();
    match result {
        Ok(summary) => println!("{summary}"),
        Err(error) => {
            eprintln!("verified slice replay rejected: {error}");
            std::process::exit(1);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{Trace, validate_trace};
    use serde_json::Value;

    fn success_value() -> Value {
        serde_json::from_str(include_str!("verified_slice_replay/synthetic_success.json"))
            .expect("fixture")
    }

    fn events(value: &mut Value) -> &mut Vec<Value> {
        value
            .get_mut("events")
            .and_then(Value::as_array_mut)
            .expect("events")
    }

    #[test]
    fn synthetic_success() {
        let trace: Trace = serde_json::from_value(success_value()).expect("fixture");
        assert!(validate_trace(&trace).is_ok());
    }

    #[test]
    fn synthetic_rejected_path() {
        let trace: Trace = serde_json::from_str(include_str!(
            "verified_slice_replay/synthetic_spec_rejection.json"
        ))
        .expect("fixture");
        assert!(validate_trace(&trace).is_ok());
    }

    #[test]
    fn missing_terminal_exit_is_rejected() {
        let mut value = success_value();
        events(&mut value).pop();
        let trace: Trace = serde_json::from_value(value).expect("fixture");
        assert!(validate_trace(&trace).is_err());
    }

    #[test]
    fn review_dispatch_bypass_is_rejected() {
        let mut value = success_value();
        let list = events(&mut value);
        let index = list
            .iter()
            .position(|event| event.get("stage").and_then(Value::as_str) == Some("reviews"))
            .expect("dispatch");
        list.remove(index);
        let trace: Trace = serde_json::from_value(value).expect("fixture");
        assert!(validate_trace(&trace).is_err());
    }
}
