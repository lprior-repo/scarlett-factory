use std::{error::Error, io};

use mastra_contracts::clickhouse_observability::{
    Direction, Identifier, OffsetOverflow, Pagination, TraceOrderField, signal_order_by,
    trace_order_by,
};
use serde_json::{Value, json};

// Unmodified query-window rows recorded from pinned Mastra f342fd8c by Rust Anything.
const CASES: &str = include_str!("../parity/clickhouse_observability_query.jsonl");
const JS_MAX_SAFE_INTEGER: u64 = (1 << 53) - 1;

#[derive(Debug)]
enum OutsideDomain {
    Alias,
    AllowedField,
    DefaultField,
    Page,
    PerPage,
    Offset,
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

fn direction(order: Option<&Value>) -> Direction {
    match order
        .and_then(|order| order.get("direction"))
        .and_then(Value::as_str)
    {
        Some("ASC") => Direction::Asc,
        _ => Direction::Desc,
    }
}

fn field(order: Option<&Value>) -> Option<&str> {
    order
        .and_then(|order| order.get("field"))
        .and_then(Value::as_str)
}

fn trace(args: &[Value]) -> Result<Value, OutsideDomain> {
    let order = argument(args, 0);
    let field = match field(order) {
        Some("endedAt") => TraceOrderField::EndedAt,
        _ => TraceOrderField::StartedAt,
    };
    Ok(trace_order_by(field, direction(order), alias(argument(args, 1))?).into())
}

fn signal(args: &[Value]) -> Result<Value, OutsideDomain> {
    let allowed = argument(args, 0)
        .and_then(Value::as_array)
        .ok_or(OutsideDomain::AllowedField)?;
    let allowed = allowed
        .iter()
        .map(|field| {
            let field = field.as_str().ok_or(OutsideDomain::AllowedField)?;
            Identifier::parse(field).map_err(|_| OutsideDomain::AllowedField)
        })
        .collect::<Result<Vec<_>, _>>()?;
    let order = argument(args, 1);
    let default = argument(args, 3)
        .map(|field| {
            let field = field.as_str().ok_or(OutsideDomain::DefaultField)?;
            Identifier::parse(field).map_err(|_| OutsideDomain::DefaultField)
        })
        .transpose()?;
    Ok(signal_order_by(
        &allowed,
        field(order),
        direction(order),
        alias(argument(args, 2))?,
        default,
    )
    .into())
}

fn integer(value: Option<&Value>, error: OutsideDomain) -> Result<Option<i64>, OutsideDomain> {
    match value {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Number(value)) => value
            .as_i64()
            .filter(|value| value.unsigned_abs() <= JS_MAX_SAFE_INTEGER)
            .map(Some)
            .ok_or(error),
        Some(Value::Object(marker))
            if marker.len() == 1 && marker.get("$num").and_then(Value::as_str) == Some("-0") =>
        {
            Ok(Some(0))
        }
        Some(_) => Err(error),
    }
}

fn pagination(args: &[Value]) -> Result<Value, OutsideDomain> {
    let input = argument(args, 0);
    let page = integer(
        input.and_then(|input| input.get("page")),
        OutsideDomain::Page,
    )?;
    let per_page = integer(
        input.and_then(|input| input.get("perPage")),
        OutsideDomain::PerPage,
    )?;
    let pagination = Pagination::new(page, per_page).map_err(|_| OutsideDomain::Offset)?;
    if pagination.offset() > JS_MAX_SAFE_INTEGER {
        return Err(OutsideDomain::Offset);
    }
    let limit = pagination.limit().get();
    Ok(
        json!({"page":pagination.page(), "perPage":limit, "limit":limit, "offset":pagination.offset()}),
    )
}

#[test]
fn pinned_query_windows_match_each_representable_call() -> Result<(), Box<dyn Error>> {
    let mut totals = [0; 3];
    let mut matches = [0; 3];
    let mut excluded = [0; 6];
    for line in CASES.lines() {
        let case: Value = serde_json::from_str(line)?;
        let args = case["args"]
            .as_array()
            .ok_or_else(|| io::Error::other("missing recorded arguments"))?;
        let want = case
            .get("ok")
            .ok_or_else(|| io::Error::other("missing recorded outcome"))?;
        let (total, matched, actual) = match case["fn"].as_str() {
            Some("buildTraceOrderByClause") => (&mut totals[0], &mut matches[0], trace(args)),
            Some("buildSignalOrderByClause") => (&mut totals[1], &mut matches[1], signal(args)),
            Some("buildPaginationClause") => (&mut totals[2], &mut matches[2], pagination(args)),
            _ => return Err(io::Error::other("unexpected recorded operation").into()),
        };
        *total += 1;
        match actual {
            Ok(actual) => {
                assert_eq!(&actual, want, "{line}");
                *matched += 1;
            }
            Err(reason) => match reason {
                OutsideDomain::Alias => excluded[0] += 1,
                OutsideDomain::AllowedField => excluded[1] += 1,
                OutsideDomain::DefaultField => excluded[2] += 1,
                OutsideDomain::Page => excluded[3] += 1,
                OutsideDomain::PerPage => excluded[4] += 1,
                OutsideDomain::Offset => excluded[5] += 1,
            },
        }
    }
    assert_eq!(totals, [218, 202, 204]);
    // Match counts are ordered by trace order, signal order, and pagination.
    assert_eq!(matches, [43, 7, 98], "native replay coverage changed");
    // Exclusion counts are ordered by alias, allowed field, default field, page, per page, and offset.
    assert_eq!(
        excluded,
        [190, 142, 38, 68, 38, 0],
        "native replay exclusions changed"
    );
    Ok(())
}

#[test]
fn clickhouse_only_renders_validated_identifiers_for_ordering() -> Result<(), Box<dyn Error>> {
    let alias = Some(Identifier::parse("score_1")?);
    let timestamp = Identifier::parse("timestamp")?;
    let score = Identifier::parse("score")?;
    let created_at = Identifier::parse("createdAt")?;
    assert_eq!(
        trace_order_by(TraceOrderField::EndedAt, Direction::Asc, alias),
        "score_1.endedAt ASC"
    );
    assert_eq!(
        signal_order_by(
            &[timestamp, score],
            Some("score"),
            Direction::Asc,
            alias,
            None
        ),
        "score_1.score ASC"
    );
    assert_eq!(
        signal_order_by(
            &[timestamp],
            Some("score"),
            Direction::Desc,
            alias,
            Some(created_at)
        ),
        "score_1.createdAt DESC"
    );
    assert_eq!(
        signal_order_by(&[], Some("not a column"), Direction::Desc, None, None),
        "timestamp DESC"
    );
    for invalid in ["", "score.id", "score id", "1score", "étiquette"] {
        assert!(Identifier::parse(invalid).is_err(), "{invalid:?}");
    }
    Ok(())
}

#[test]
fn pagination_never_wraps_a_clickhouse_offset() -> Result<(), Box<dyn Error>> {
    let window = Pagination::new(Some(i64::MAX), Some(2))?;
    assert_eq!(window.offset(), u64::MAX - 1);
    assert_eq!(
        Pagination::new(Some(i64::MAX), Some(3)),
        Err(OffsetOverflow)
    );
    let window = Pagination::new(Some(i64::MIN), Some(i64::MIN))?;
    assert_eq!(
        (window.page(), window.limit().get(), window.offset()),
        (0, 1, 0)
    );
    Ok(())
}
