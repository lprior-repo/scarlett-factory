use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsStr;
use std::fs::File;
use std::io::{self, Read, Write};
use std::path::Path;
use std::process::ExitCode;
use thiserror::Error as ThisError;
const MAX_INPUT_BYTES: u64 = 64 * 1024 * 1024;
const SCHEMA: &str = "scarlett.cohort-trial.v1";
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct CohortInput {
    window_hours: f64,
    arrivals: Vec<Arrival>,
    accepted_changes: Vec<AcceptedChange>,
    attempts: Vec<Attempt>,
    #[serde(default)]
    escaped_defects: Option<u64>,
    #[serde(default)]
    rollbacks: Option<u64>,
}
#[derive(Debug, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
struct Arrival {
    id: String,
    eligible: bool,
    resolved: bool,
}
#[derive(Debug, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
struct AcceptedChange {
    id: String,
    integration_id: String,
}
#[derive(Debug, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
struct Attempt {
    id: String,
    #[serde(default)]
    usage: Option<AttemptUsage>,
}
#[derive(Debug, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
struct AttemptUsage {
    #[serde(default)]
    cost_usd: Option<f64>,
    #[serde(default)]
    input_tokens: Option<u64>,
    #[serde(default)]
    cached_input_tokens: Option<u64>,
    #[serde(default)]
    output_tokens: Option<u64>,
}
#[derive(Debug, ThisError, PartialEq, Eq)]
enum EvaluationError {
    #[error("window_hours must be finite and greater than zero")]
    InvalidWindow,
    #[error("{kind} id must not be blank")]
    BlankId { kind: &'static str },
    #[error("accepted change {id:?} has a blank integration id")]
    BlankIntegrationId { id: String },
    #[error("conflicting duplicate {kind} id {id:?}")]
    ConflictingDuplicate { kind: &'static str, id: String },
    #[error("attempt {id:?} has a negative or non-finite cost")]
    InvalidCost { id: String },
    #[error("attempt {id:?} reports cached input tokens greater than input tokens")]
    CachedInputExceedsInput { id: String },
    #[error("numeric overflow while aggregating {0}")]
    Overflow(&'static str),
}
impl EvaluationError {
    fn code(&self) -> &'static str {
        match self {
            Self::InvalidWindow => "invalid_window",
            Self::BlankId { .. } => "blank_id",
            Self::BlankIntegrationId { .. } => "blank_integration_id",
            Self::ConflictingDuplicate { .. } => "conflicting_duplicate",
            Self::InvalidCost { .. } => "invalid_cost",
            Self::CachedInputExceedsInput { .. } => "cached_input_exceeds_input",
            Self::Overflow(_) => "numeric_overflow",
        }
    }
}
fn checked_count(
    value: &mut usize,
    label: &'static str,
) -> std::result::Result<(), EvaluationError> {
    *value = value
        .checked_add(1)
        .ok_or(EvaluationError::Overflow(label))?;
    Ok(())
}
fn insert_record<T: PartialEq>(
    records: &mut BTreeMap<String, T>,
    id: &str,
    record: T,
    kind: &'static str,
) -> std::result::Result<(), EvaluationError> {
    if id.trim().is_empty() {
        return Err(EvaluationError::BlankId { kind });
    }
    match records.get(id) {
        Some(existing) if existing != &record => Err(EvaluationError::ConflictingDuplicate {
            kind,
            id: id.to_owned(),
        }),
        Some(_) => Ok(()),
        None => {
            records.insert(id.to_owned(), record);
            Ok(())
        }
    }
}
#[derive(Debug, Serialize, PartialEq)]
struct CohortReport {
    schema: &'static str,
    window_hours: f64,
    accepted_changes: usize,
    unique_integrations: usize,
    unique_integrations_per_hour: f64,
    eligible_arrivals: usize,
    unresolved_eligible_arrivals: usize,
    escaped_defects: Option<u64>,
    rollbacks: Option<u64>,
    attempts: usize,
    all_attempt_cost_usd: CostMetric,
    uncached_tokens: TokenMetric,
    unknown_usage: UnknownUsage,
}
#[derive(Debug, Serialize, PartialEq)]
struct CostMetric {
    known_subtotal_usd: f64,
    per_accepted_change_usd: Option<f64>,
}
#[derive(Debug, Serialize, PartialEq)]
struct TokenMetric {
    known_subtotal: u64,
    per_accepted_change: Option<f64>,
}
#[derive(Debug, Serialize, PartialEq)]
struct UnknownUsage {
    attempts_without_usage: usize,
    attempts_without_cost: usize,
    attempts_without_complete_uncached_tokens: usize,
    attempts_with_any_unknown_usage: usize,
}
fn uncached_tokens(usage: Option<&AttemptUsage>) -> Option<u64> {
    let usage = usage?;
    let uncached_input = usage
        .input_tokens?
        .checked_sub(usage.cached_input_tokens?)?;
    uncached_input.checked_add(usage.output_tokens?)
}
fn validate_attempt(
    id: &str,
    usage: Option<&AttemptUsage>,
) -> std::result::Result<(), EvaluationError> {
    let Some(usage) = usage else {
        return Ok(());
    };
    if usage
        .cost_usd
        .is_some_and(|cost| !cost.is_finite() || cost < 0.0)
    {
        return Err(EvaluationError::InvalidCost { id: id.to_owned() });
    }
    if let (Some(input), Some(cached)) = (usage.input_tokens, usage.cached_input_tokens)
        && cached > input
    {
        return Err(EvaluationError::CachedInputExceedsInput { id: id.to_owned() });
    }
    if usage.input_tokens.is_some()
        && usage.cached_input_tokens.is_some()
        && usage.output_tokens.is_some()
        && uncached_tokens(Some(usage)).is_none()
    {
        return Err(EvaluationError::Overflow("uncached tokens"));
    }
    Ok(())
}
fn evaluate(input: CohortInput) -> std::result::Result<CohortReport, EvaluationError> {
    if !input.window_hours.is_finite() || input.window_hours <= 0.0 {
        return Err(EvaluationError::InvalidWindow);
    }
    let arrivals = collect_arrivals(input.arrivals)?;
    let accepted_changes = collect_changes(input.accepted_changes)?;
    let attempts = collect_attempts(input.attempts)?;
    let unique_integrations = accepted_changes
        .values()
        .map(String::as_str)
        .collect::<BTreeSet<_>>()
        .len();
    let unique_integrations_per_hour =
        count_as_f64(unique_integrations, "unique integration count")? / input.window_hours;
    if !unique_integrations_per_hour.is_finite() {
        return Err(EvaluationError::Overflow("integrations per hour"));
    }
    let eligible_arrivals = arrivals.values().filter(|arrival| arrival.eligible).count();
    let unresolved_eligible_arrivals = arrivals
        .values()
        .filter(|arrival| arrival.eligible && !arrival.resolved)
        .count();
    let (cost, tokens, unknown_usage) = aggregate_attempts(&attempts)?;
    let accepted_count = accepted_changes.len();
    let accepted_count_f64 = count_as_f64(accepted_count, "accepted change count")?;
    let cost_per_change = (accepted_count > 0 && unknown_usage.attempts_without_cost == 0)
        .then(|| cost / accepted_count_f64);
    let tokens_per_change = (accepted_count > 0
        && unknown_usage.attempts_without_complete_uncached_tokens == 0)
        .then(|| tokens as f64 / accepted_count_f64);
    Ok(CohortReport {
        schema: SCHEMA,
        window_hours: input.window_hours,
        accepted_changes: accepted_count,
        unique_integrations,
        unique_integrations_per_hour,
        eligible_arrivals,
        unresolved_eligible_arrivals,
        escaped_defects: input.escaped_defects,
        rollbacks: input.rollbacks,
        attempts: attempts.len(),
        all_attempt_cost_usd: CostMetric {
            known_subtotal_usd: cost,
            per_accepted_change_usd: cost_per_change,
        },
        uncached_tokens: TokenMetric {
            known_subtotal: tokens,
            per_accepted_change: tokens_per_change,
        },
        unknown_usage,
    })
}
#[derive(Debug, PartialEq, Eq)]
struct ArrivalFacts {
    eligible: bool,
    resolved: bool,
}
fn collect_arrivals(
    records: Vec<Arrival>,
) -> std::result::Result<BTreeMap<String, ArrivalFacts>, EvaluationError> {
    let mut collected = BTreeMap::new();
    for Arrival {
        id,
        eligible,
        resolved,
    } in records
    {
        insert_record(
            &mut collected,
            &id,
            ArrivalFacts { eligible, resolved },
            "arrival",
        )?;
    }
    Ok(collected)
}
fn collect_changes(
    records: Vec<AcceptedChange>,
) -> std::result::Result<BTreeMap<String, String>, EvaluationError> {
    let mut collected = BTreeMap::new();
    for AcceptedChange { id, integration_id } in records {
        if integration_id.trim().is_empty() {
            return Err(EvaluationError::BlankIntegrationId { id });
        }
        insert_record(&mut collected, &id, integration_id, "accepted_change")?;
    }
    Ok(collected)
}
fn collect_attempts(
    records: Vec<Attempt>,
) -> std::result::Result<BTreeMap<String, Option<AttemptUsage>>, EvaluationError> {
    let mut collected = BTreeMap::new();
    for Attempt { id, usage } in records {
        validate_attempt(&id, usage.as_ref())?;
        insert_record(&mut collected, &id, usage, "attempt")?;
    }
    Ok(collected)
}
fn aggregate_attempts(
    attempts: &BTreeMap<String, Option<AttemptUsage>>,
) -> std::result::Result<(f64, u64, UnknownUsage), EvaluationError> {
    let mut cost = 0.0;
    let mut cost_compensation = 0.0;
    let mut tokens = 0_u64;
    let mut unknown = UnknownUsage {
        attempts_without_usage: 0,
        attempts_without_cost: 0,
        attempts_without_complete_uncached_tokens: 0,
        attempts_with_any_unknown_usage: 0,
    };
    for usage in attempts.values() {
        let mut has_unknown = false;
        let Some(usage) = usage.as_ref() else {
            checked_count(&mut unknown.attempts_without_usage, "unknown usage count")?;
            checked_count(&mut unknown.attempts_without_cost, "unknown cost count")?;
            checked_count(
                &mut unknown.attempts_without_complete_uncached_tokens,
                "unknown token count",
            )?;
            checked_count(
                &mut unknown.attempts_with_any_unknown_usage,
                "unknown usage count",
            )?;
            continue;
        };
        if let Some(value) = usage.cost_usd {
            let adjusted = value - cost_compensation;
            let next = cost + adjusted;
            if !next.is_finite() {
                return Err(EvaluationError::Overflow("attempt cost"));
            }
            cost_compensation = (next - cost) - adjusted;
            cost = next;
        } else {
            checked_count(&mut unknown.attempts_without_cost, "unknown cost count")?;
            has_unknown = true;
        }
        if let Some(value) = uncached_tokens(Some(usage)) {
            tokens = tokens
                .checked_add(value)
                .ok_or(EvaluationError::Overflow("uncached tokens"))?;
        } else {
            checked_count(
                &mut unknown.attempts_without_complete_uncached_tokens,
                "unknown token count",
            )?;
            has_unknown = true;
        }
        if has_unknown {
            checked_count(
                &mut unknown.attempts_with_any_unknown_usage,
                "unknown usage count",
            )?;
        }
    }
    Ok((cost, tokens, unknown))
}
fn count_as_f64(value: usize, label: &'static str) -> std::result::Result<f64, EvaluationError> {
    u32::try_from(value)
        .map(f64::from)
        .map_err(|_| EvaluationError::Overflow(label))
}
#[derive(Debug, Serialize)]
struct ErrorEnvelope {
    schema: &'static str,
    error: ErrorDetail,
}
#[derive(Debug, Serialize)]
struct ErrorDetail {
    code: String,
    message: String,
}
#[derive(Debug)]
struct CliError {
    code: &'static str,
    message: String,
}
fn read_limited(input: impl Read) -> std::result::Result<Vec<u8>, CliError> {
    let mut bytes = Vec::new();
    input
        .take(MAX_INPUT_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|error| CliError {
            code: "input_error",
            message: error.to_string(),
        })?;
    if bytes.len() as u64 > MAX_INPUT_BYTES {
        return Err(CliError {
            code: "input_too_large",
            message: format!("input exceeds {MAX_INPUT_BYTES} bytes"),
        });
    }
    Ok(bytes)
}
fn load_input(path: &OsStr) -> std::result::Result<CohortInput, CliError> {
    let bytes = if path == OsStr::new("-") {
        read_limited(io::stdin().lock())?
    } else {
        let file = File::open(Path::new(path)).map_err(|error| CliError {
            code: "input_error",
            message: error.to_string(),
        })?;
        read_limited(file)?
    };
    serde_json::from_slice(&bytes).map_err(|error| CliError {
        code: "invalid_input",
        message: error.to_string(),
    })
}
fn evaluate_cli(
    args: impl Iterator<Item = std::ffi::OsString>,
) -> std::result::Result<CohortReport, CliError> {
    let mut args = args;
    let Some(path) = args.next() else {
        return Err(CliError {
            code: "usage",
            message: "usage: cohort_trial OBSERVATIONS.json|-".to_owned(),
        });
    };
    if args.next().is_some() {
        return Err(CliError {
            code: "usage",
            message: "usage: cohort_trial OBSERVATIONS.json|-".to_owned(),
        });
    }
    let input = load_input(&path)?;
    evaluate(input).map_err(|error| CliError {
        code: error.code(),
        message: error.to_string(),
    })
}
fn write_error(output: &mut impl Write, error: CliError) -> io::Result<()> {
    serde_json::to_writer(
        &mut *output,
        &ErrorEnvelope {
            schema: SCHEMA,
            error: ErrorDetail {
                code: error.code.to_owned(),
                message: error.message,
            },
        },
    )?;
    writeln!(output)
}
fn main() -> ExitCode {
    let mut args = std::env::args_os().skip(1);
    let report = evaluate_cli(&mut args);
    let stdout = io::stdout();
    let mut output = stdout.lock();
    match report {
        Ok(report) => {
            if serde_json::to_writer(&mut output, &report).is_ok() && writeln!(output).is_ok() {
                ExitCode::SUCCESS
            } else {
                ExitCode::FAILURE
            }
        }
        Err(error) => {
            let _ = write_error(&mut output, error);
            ExitCode::FAILURE
        }
    }
}
#[cfg(test)]
mod tests {
    use super::{
        AcceptedChange, Arrival, Attempt, AttemptUsage, CohortInput, EvaluationError, evaluate,
    };
    use serde_json::{Value, json};
    fn input(value: Value) -> CohortInput {
        serde_json::from_value(value).expect("test cohort is well-formed")
    }
    #[test]
    fn uses_only_observations_and_counts_all_attempts_once() {
        let report = evaluate(input(json!({
            "window_hours": 2.0,
            "arrivals": [
                {"id":"a","eligible":true,"resolved":false},
                {"id":"b","eligible":true,"resolved":true},
                {"id":"c","eligible":false,"resolved":false},
                {"id":"a","eligible":true,"resolved":false}
            ],
            "accepted_changes": [
                {"id":"c1","integration_id":"github"},
                {"id":"c2","integration_id":"github"},
                {"id":"c3","integration_id":"linear"},
                {"id":"c1","integration_id":"github"}
            ],
            "attempts": [
                {"id":"try1","usage":{"cost_usd":0.25,"input_tokens":10,"cached_input_tokens":4,"output_tokens":3}},
                {"id":"try2","usage":{"cost_usd":0.75,"input_tokens":2,"cached_input_tokens":0,"output_tokens":1}},
                {"id":"try3","usage":{"cost_usd":0.5,"input_tokens":1,"cached_input_tokens":1,"output_tokens":0}},
                {"id":"try1","usage":{"cost_usd":0.25,"input_tokens":10,"cached_input_tokens":4,"output_tokens":3}}
            ]
        })))
        .expect("valid cohort");
        let actual = serde_json::to_value(&report).expect("report serializes");
        assert!(actual["unique_integrations_per_hour"].is_number());
        assert_eq!(
            actual,
            json!({
                "schema":"scarlett.cohort-trial.v1",
                "window_hours":2.0,
                "accepted_changes":3,
                "unique_integrations":2,
                "unique_integrations_per_hour":1.0,
                "eligible_arrivals":2,
                "unresolved_eligible_arrivals":1,
                "escaped_defects":null,
                "rollbacks":null,
                "attempts":3,
                "all_attempt_cost_usd":{"known_subtotal_usd":1.5,"per_accepted_change_usd":0.5},
                "uncached_tokens":{"known_subtotal":12,"per_accepted_change":4.0},
                "unknown_usage":{
                    "attempts_without_usage":0,
                    "attempts_without_cost":0,
                    "attempts_without_complete_uncached_tokens":0,
                    "attempts_with_any_unknown_usage":0
                }
            })
        );
        let once = serde_json::to_string(&report).expect("report serializes");
        let twice = serde_json::to_string(&report).expect("report serializes");
        assert_eq!(once, twice);
    }
    #[test]
    fn outcome_report_preserves_defects_rollbacks_and_unresolved_work() {
        let report = evaluate(input(json!({
            "window_hours": 2.0,
            "arrivals": [{"id":"one","eligible":true,"resolved":false}],
            "accepted_changes": [{"id":"one","integration_id":"integration"}],
            "attempts": [{"id":"try","usage":{"cost_usd":4.0}}],
            "escaped_defects": 2,
            "rollbacks": 1
        }))).expect("valid cohort");
        assert_eq!(report.unique_integrations_per_hour, 0.5);
        assert_eq!(report.all_attempt_cost_usd.per_accepted_change_usd, Some(4.0));
        assert_eq!(report.unresolved_eligible_arrivals, 1);
        assert_eq!(report.escaped_defects, Some(2));
        assert_eq!(report.rollbacks, Some(1));
    }
    #[test]
    fn keeps_partial_usage_unknown_instead_of_counting_it_as_zero() {
        let report = evaluate(input(json!({
            "window_hours":1.0,
            "arrivals":[],
            "accepted_changes":[{"id":"change","integration_id":"github"}],
            "attempts":[
                {"id":"missing","usage":null},
                {"id":"partial","usage":{"cost_usd":0.2,"input_tokens":7}},
                {"id":"tokens-only","usage":{"input_tokens":5,"cached_input_tokens":2,"output_tokens":1}}
            ]
        })))
        .expect("valid cohort");
        assert_eq!(report.attempts, 3);
        assert_eq!(report.all_attempt_cost_usd.known_subtotal_usd, 0.2);
        assert_eq!(report.all_attempt_cost_usd.per_accepted_change_usd, None);
        assert_eq!(report.uncached_tokens.known_subtotal, 4);
        assert_eq!(report.uncached_tokens.per_accepted_change, None);
        assert_eq!(report.unknown_usage.attempts_without_usage, 1);
        assert_eq!(report.unknown_usage.attempts_without_cost, 2);
        assert_eq!(
            report
                .unknown_usage
                .attempts_without_complete_uncached_tokens,
            2
        );
        assert_eq!(report.unknown_usage.attempts_with_any_unknown_usage, 3);
    }
    #[test]
    fn conflicting_duplicate_ids_are_rejected_for_each_record_kind() {
        let mut cohort = input(json!({
            "window_hours":1.0,
            "arrivals":[],
            "accepted_changes":[],
            "attempts":[]
        }));
        cohort.arrivals = vec![
            Arrival {
                id: "a".into(),
                eligible: true,
                resolved: false,
            },
            Arrival {
                id: "a".into(),
                eligible: true,
                resolved: true,
            },
        ];
        assert!(matches!(
            evaluate(cohort),
            Err(EvaluationError::ConflictingDuplicate {
                kind: "arrival",
                ..
            })
        ));
        let mut cohort = input(json!({
            "window_hours":1.0,
            "arrivals":[],
            "accepted_changes":[],
            "attempts":[]
        }));
        cohort.accepted_changes = vec![
            AcceptedChange {
                id: "c".into(),
                integration_id: "github".into(),
            },
            AcceptedChange {
                id: "c".into(),
                integration_id: "linear".into(),
            },
        ];
        assert!(matches!(
            evaluate(cohort),
            Err(EvaluationError::ConflictingDuplicate {
                kind: "accepted_change",
                ..
            })
        ));
        let mut cohort = input(json!({
            "window_hours":1.0,
            "arrivals":[],
            "accepted_changes":[],
            "attempts":[]
        }));
        cohort.attempts = vec![
            Attempt {
                id: "try".into(),
                usage: Some(AttemptUsage {
                    cost_usd: Some(0.1),
                    input_tokens: None,
                    cached_input_tokens: None,
                    output_tokens: None,
                }),
            },
            Attempt {
                id: "try".into(),
                usage: Some(AttemptUsage {
                    cost_usd: Some(0.2),
                    input_tokens: None,
                    cached_input_tokens: None,
                    output_tokens: None,
                }),
            },
        ];
        assert!(matches!(
            evaluate(cohort),
            Err(EvaluationError::ConflictingDuplicate {
                kind: "attempt",
                ..
            })
        ));
    }
    #[test]
    fn rejects_zero_and_non_finite_windows() {
        let empty = || CohortInput {
            window_hours: 0.0,
            arrivals: Vec::new(),
            accepted_changes: Vec::new(),
            attempts: Vec::new(),
            escaped_defects: None,
            rollbacks: None,
        };
        assert_eq!(
            evaluate(empty()).unwrap_err(),
            EvaluationError::InvalidWindow
        );
        let mut invalid = empty();
        invalid.window_hours = f64::INFINITY;
        assert_eq!(
            evaluate(invalid).unwrap_err(),
            EvaluationError::InvalidWindow
        );
    }
    #[test]
    fn empty_cohort_has_zero_rate_but_no_per_change_averages() {
        let report = evaluate(input(json!({
            "window_hours":3.0,
            "arrivals":[],
            "accepted_changes":[],
            "attempts":[]
        })))
        .expect("empty observations are valid");
        assert_eq!(report.unique_integrations_per_hour, 0.0);
        assert_eq!(report.all_attempt_cost_usd.known_subtotal_usd, 0.0);
        assert_eq!(report.all_attempt_cost_usd.per_accepted_change_usd, None);
        assert_eq!(report.uncached_tokens.known_subtotal, 0);
        assert_eq!(report.uncached_tokens.per_accepted_change, None);
    }
    #[test]
    fn rejects_invalid_cost_cache_counts_and_token_overflow() {
        let make_input = |usage: AttemptUsage| CohortInput {
            window_hours: 1.0,
            arrivals: Vec::new(),
            accepted_changes: Vec::new(),
            attempts: vec![Attempt {
                id: "try".into(),
                usage: Some(usage),
            }],
            escaped_defects: None,
            rollbacks: None,
        };
        let negative_cost = make_input(AttemptUsage {
            cost_usd: Some(-0.1),
            input_tokens: None,
            cached_input_tokens: None,
            output_tokens: None,
        });
        assert!(matches!(
            evaluate(negative_cost),
            Err(EvaluationError::InvalidCost { .. })
        ));
        let cache_exceeds = make_input(AttemptUsage {
            cost_usd: None,
            input_tokens: Some(1),
            cached_input_tokens: Some(2),
            output_tokens: Some(0),
        });
        assert!(matches!(
            evaluate(cache_exceeds),
            Err(EvaluationError::CachedInputExceedsInput { .. })
        ));
        let overflow = make_input(AttemptUsage {
            cost_usd: None,
            input_tokens: Some(u64::MAX),
            cached_input_tokens: Some(0),
            output_tokens: Some(1),
        });
        assert_eq!(
            evaluate(overflow).unwrap_err(),
            EvaluationError::Overflow("uncached tokens")
        );
    }
}
