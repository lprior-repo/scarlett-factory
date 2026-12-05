use std::{error::Error, io, ops::Bound};

use mastra_contracts::clickhouse_observability::{
    DeprecatedSource, EpochMillis, FilterResult, Identifier, Signal, TimeRange, TraceTime,
    signal_filters, trace_filters,
};
use serde_json::{Map, Value, json};

// Rust Anything sandbox recordings of Mastra f342fd8c, with Date markers in the tape only.
const CASES: &str = include_str!("../parity/clickhouse_observability_filters.jsonl");
const EDGES: &str = include_str!("../parity/clickhouse_observability_filter_edges.jsonl");

#[derive(Clone, Copy, Debug)]
enum Operation {
    Trace,
    Signal(Signal),
}

impl Operation {
    fn from_case(case: &Value) -> Result<Self, io::Error> {
        match case["fn"].as_str() {
            Some("buildTraceFilterConditions") => Ok(Self::Trace),
            Some("buildLogsFilterConditions") => Ok(Self::Signal(Signal::Logs)),
            Some("buildMetricsFilterConditions") => Ok(Self::Signal(Signal::Metrics)),
            Some("buildScoresFilterConditions") => Ok(Self::Signal(Signal::Scores)),
            Some("buildFeedbackFilterConditions") => Ok(Self::Signal(Signal::Feedback)),
            _ => Err(io::Error::other("unknown original filter operation")),
        }
    }

    fn index(self) -> usize {
        match self {
            Self::Trace => 0,
            Self::Signal(Signal::Logs) => 1,
            Self::Signal(Signal::Metrics) => 2,
            Self::Signal(Signal::Scores) => 3,
            Self::Signal(Signal::Feedback) => 4,
        }
    }
}

#[derive(Debug)]
enum OutsideDomain {
    Alias,
    Date,
}

fn argument(args: &[Value], index: usize) -> Option<&Value> {
    args.get(index).filter(|value| {
        !value.as_object().is_some_and(|map| {
            map.len() == 1 && map.get("$undefined").and_then(Value::as_bool) == Some(true)
        })
    })
}

fn alias(value: Option<&Value>) -> Result<Option<Identifier<'_>>, OutsideDomain> {
    match value {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(text)) if text.is_empty() => Ok(None),
        Some(Value::String(text)) => Identifier::parse(text)
            .map(Some)
            .map_err(|_| OutsideDomain::Alias),
        Some(_) => Err(OutsideDomain::Alias),
    }
}

fn boundary(
    range: &Value,
    endpoint: &str,
    flag: &str,
) -> Result<Bound<EpochMillis>, OutsideDomain> {
    let Some(value) = range.get(endpoint).filter(|value| !value.is_null()) else {
        return Ok(Bound::Unbounded);
    };
    let time = value
        .as_object()
        .filter(|marker| marker.len() == 1)
        .and_then(|marker| marker.get("$dateMs"))
        .and_then(Value::as_i64)
        .and_then(EpochMillis::new)
        .ok_or(OutsideDomain::Date)?;
    Ok(if range[flag] == true {
        Bound::Excluded(time)
    } else {
        Bound::Included(time)
    })
}

fn time(fields: &Map<String, Value>, key: &str) -> Result<TimeRange, OutsideDomain> {
    match fields.get(key) {
        None => Ok(TimeRange::default()),
        Some(range) => Ok(TimeRange {
            start: boundary(range, "start", "startExclusive")?,
            end: boundary(range, "end", "endExclusive")?,
        }),
    }
}

fn replay(
    operation: Operation,
    args: &[Value],
) -> Result<Result<FilterResult, DeprecatedSource>, OutsideDomain> {
    let alias = alias(argument(args, 1))?;
    let empty = Map::new();
    let fields = argument(args, 0)
        .and_then(Value::as_object)
        .unwrap_or(&empty);
    let result = match operation {
        Operation::Trace => Ok(trace_filters(
            fields,
            TraceTime {
                started_at: time(fields, "startedAt")?,
                ended_at: time(fields, "endedAt")?,
            },
            alias,
        )),
        Operation::Signal(signal) => {
            signal_filters(signal, fields, time(fields, "timestamp")?, alias)
        }
    };
    Ok(result)
}

fn compare(
    case: &Value,
    result: Result<FilterResult, DeprecatedSource>,
    line: &str,
) -> Result<(), io::Error> {
    match result {
        Ok(result) => {
            assert_eq!(json!(result.conditions), case["ok"]["conditions"], "{line}");
            let expected = case["ok"]["params"]
                .as_object()
                .ok_or_else(|| io::Error::other("missing recorded params"))?;
            assert!(
                result.params.iter().eq(expected.iter()),
                "binding inputs or order differ: {line}\n{:?}",
                result.params
            );
        }
        Err(error) => {
            assert_eq!(case["error_type"], "Error", "{line}");
            assert_eq!(case["error"], error.to_string(), "{line}");
        }
    }
    Ok(())
}

#[test]
fn pinned_filter_replay_matches_the_native_domain() -> Result<(), Box<dyn Error>> {
    let mut totals = [0; 5];
    let mut matched = [0; 5];
    let mut bad_alias = [0; 5];
    let mut bad_date = [0; 5];
    for line in CASES.lines() {
        let case: Value = serde_json::from_str(line)?;
        let operation = Operation::from_case(&case)?;
        let index = operation.index();
        let args = case["args"]
            .as_array()
            .ok_or_else(|| io::Error::other("missing recorded arguments"))?;
        totals[index] += 1;
        match replay(operation, args) {
            Ok(result) => {
                compare(&case, result, line)?;
                matched[index] += 1;
            }
            Err(OutsideDomain::Alias) => bad_alias[index] += 1,
            Err(OutsideDomain::Date) => {
                assert_eq!(case["error_type"], "TypeError", "{line}");
                assert_eq!(
                    case["error"], "range.start.getTime is not a function",
                    "{line}"
                );
                bad_date[index] += 1;
            }
        }
    }
    // Fields in trace, logs, metrics, scores, feedback order.
    assert_eq!(totals, [217, 220, 212, 212, 216]);
    assert_eq!(matched, [49, 53, 53, 51, 46]);
    assert_eq!(bad_alias, [167, 166, 159, 161, 170]);
    assert_eq!(bad_date, [1, 1, 0, 0, 0]);
    Ok(())
}

#[test]
fn held_out_filters_preserve_full_bind_order_and_nested_equality() -> Result<(), Box<dyn Error>> {
    let mut totals = [0; 5];
    for line in EDGES.lines() {
        let case: Value = serde_json::from_str(line)?;
        let operation = Operation::from_case(&case)?;
        let args = case["args"]
            .as_array()
            .ok_or_else(|| io::Error::other("missing recorded arguments"))?;
        let result = replay(operation, args).map_err(|reason| {
            io::Error::other(format!(
                "held-out input should be representable: {reason:?}: {line}"
            ))
        })?;
        compare(&case, result, line)?;
        totals[operation.index()] += 1;
    }
    assert_eq!(totals, [3, 2, 2, 3, 2]);
    Ok(())
}

#[test]
fn timestamp_domain_ends_at_the_original_date_limits() {
    assert!(EpochMillis::new(-8_640_000_000_000_000).is_some());
    assert!(EpochMillis::new(8_640_000_000_000_000).is_some());
    assert!(EpochMillis::new(-8_640_000_000_000_001).is_none());
    assert!(EpochMillis::new(8_640_000_000_000_001).is_none());
    assert!(EpochMillis::new(i64::MIN).is_none());
}
