use std::{error::Error, io, num::NonZeroUsize, ops::Bound};

use chrono::{DateTime, Utc};
use mastra_contracts::pg_observability::{
    BindIndexOverflow, FilterOptions, Filters, Identifier, SingleOrArray,
};
use serde_json::{Map, Value, json};

// Rust Anything recordings of the pinned Mastra filter builders at f342fd8c.
const COMMON: &str = include_str!("../parity/pg_observability_common.jsonl");
const HELPERS: &str = include_str!("../parity/pg_observability_helpers.jsonl");

fn optional(value: &Value) -> Option<&Value> {
    if value.as_object().is_some_and(|map| {
        map.len() == 1 && map.get("$undefined").and_then(Value::as_bool) == Some(true)
    }) {
        None
    } else {
        Some(value)
    }
}

fn index(value: &Value) -> Option<NonZeroUsize> {
    match optional(value) {
        None => Some(NonZeroUsize::MIN),
        Some(value) => value
            .as_u64()
            .and_then(|n| usize::try_from(n).ok())
            .and_then(NonZeroUsize::new),
    }
}

fn qualifier(value: &Value) -> Result<Option<Identifier<'_>>, Box<dyn Error>> {
    match value.as_str().filter(|value| !value.is_empty()) {
        None => Ok(None),
        Some(value) => {
            let alias = value
                .strip_suffix('.')
                .ok_or_else(|| io::Error::other("missing alias separator"))?;
            Ok(Some(Identifier::parse(alias)?))
        }
    }
}

// Decode the synthetic Date marker only at the test boundary, not in the compiler.
fn bound(
    timestamp: &Value,
    key: &str,
    exclusive: &str,
) -> Result<Bound<DateTime<Utc>>, &'static str> {
    let Some(endpoint) = timestamp.get(key) else {
        return Ok(Bound::Unbounded);
    };
    let source = endpoint
        .get("$date")
        .and_then(Value::as_str)
        .ok_or("TypeError")?;
    let date = source.parse::<DateTime<Utc>>().map_err(|_| "RangeError")?;
    Ok(if timestamp[exclusive] == true {
        Bound::Excluded(date)
    } else {
        Bound::Included(date)
    })
}

fn output(filter: &Filters) -> Value {
    json!({"conditions":filter.conditions(), "params":filter.params(), "next":filter.next_index().get()})
}

#[test]
fn pinned_common_filters_preserve_sql_and_bind_order() -> Result<(), Box<dyn Error>> {
    let empty = Map::new();
    let (mut matched, mut outside_typed_domain) = (0, 0);
    for line in COMMON.lines() {
        let case: Value = serde_json::from_str(line)?;
        let args = &case["args"];
        let timestamp = &args[1]["timestamp"];
        let (start, end) = (
            bound(timestamp, "start", "startExclusive"),
            bound(timestamp, "end", "endExclusive"),
        );
        let (start, end) = match (start, end) {
            (Ok(start), Ok(end)) => (start, end),
            (Err(kind), _) | (_, Err(kind)) => {
                // There is no malformed JavaScript Date in the native input type.
                assert_eq!(case["error_type"], kind, "{line}");
                outside_typed_domain += 1;
                continue;
            }
        };
        let options = &args[2];
        let Some(index) = index(&args[0]) else {
            // The original builds a $0 query with an unchecked prefix; neither is valid here.
            assert_eq!(case["ok"]["conditions"], json!(["a\"b.\"traceId\" = $0"]));
            assert!(qualifier(&options["prefix"]).is_err());
            outside_typed_domain += 1;
            continue;
        };
        let config = FilterOptions {
            qualifier: qualifier(&options["prefix"])?,
            timestamp_column: options["timestampColumn"]
                .as_str()
                .map(Identifier::parse)
                .transpose()?,
        };
        let fields = optional(&args[1])
            .and_then(Value::as_object)
            .unwrap_or(&empty);
        let mut filter = Filters::new(index);
        filter.add_common(fields, (start, end), config)?;
        assert_eq!(output(&filter), case["ok"], "{line}");
        matched += 1;
    }
    assert_eq!((matched, outside_typed_domain), (8, 4));
    Ok(())
}

#[test]
fn pinned_signal_filter_helpers_preserve_empty_equality_and_in_lists() -> Result<(), Box<dyn Error>>
{
    for line in HELPERS.lines() {
        let case: Value = serde_json::from_str(line)?;
        let args = &case["args"];
        let mut filter =
            Filters::new(index(&args[0]).ok_or_else(|| io::Error::other("invalid bind index"))?);
        let column = Identifier::parse(
            args[1]
                .as_str()
                .ok_or_else(|| io::Error::other("missing column"))?,
        )?;
        let alias = qualifier(&args[3])?;
        let value = &args[2];
        if value.is_array() {
            let items: Vec<String> = serde_json::from_value(value.clone())?;
            filter.add_single_or_array(column, Some(SingleOrArray::Array(&items)), alias)?;
        } else {
            filter.add_single_or_array(column, value.as_str().map(SingleOrArray::Single), alias)?;
        }
        let mut actual = output(&filter);
        actual["where"] = filter.where_clause().into();
        assert_eq!(actual, case["ok"], "{line}");
    }
    Ok(())
}

#[test]
fn overflow_does_not_mutate_preexisting_clauses_or_binds() -> Result<(), Box<dyn Error>> {
    let column = Identifier::parse("kind")?;
    let start =
        NonZeroUsize::new(usize::MAX - 2).ok_or_else(|| io::Error::other("invalid start"))?;
    let mut filter = Filters::new(start);
    filter.add_single_or_array(column, Some(SingleOrArray::Single("seed")), None)?;
    let before = output(&filter);
    let fields = Map::from_iter([
        ("source".to_owned(), json!("legacy")),
        ("tags".to_owned(), json!(["extra"])),
    ]);
    assert_eq!(
        filter.add_common(
            &fields,
            (Bound::Unbounded, Bound::Unbounded),
            FilterOptions::default()
        ),
        Err(BindIndexOverflow)
    );
    let values = ["one".to_owned(), "two".to_owned()];
    assert_eq!(
        filter.add_single_or_array(column, Some(SingleOrArray::Array(&values)), None),
        Err(BindIndexOverflow)
    );
    assert_eq!(output(&filter), before);
    filter.add_single_or_array(column, Some(SingleOrArray::Single("last")), None)?;
    assert_eq!(filter.params(), &[json!("seed"), json!("last")]);
    assert_eq!(filter.next_index().get(), usize::MAX);
    Ok(())
}

#[test]
fn timestamp_bounds_and_qualifiers_are_encoded_without_interpreting_bound_values()
-> Result<(), Box<dyn Error>> {
    for bad in ["", "table.column", "a\"b", "01x", "has space", "a\n"] {
        assert!(Identifier::parse(bad).is_err(), "{bad:?}");
    }
    let (start, end) = (
        "2025-02-03T00:05:06.789-04:00".parse::<DateTime<Utc>>()?,
        "2025-02-03T05:06:07Z".parse::<DateTime<Utc>>()?,
    );
    let fields = Map::from_iter([
        ("executionSource".into(), json!("x' ?")),
        ("source".into(), json!("old")),
    ]);
    let mut filter = Filters::new(NonZeroUsize::MIN);
    filter.add_common(
        &fields,
        (Bound::Excluded(start), Bound::Included(end)),
        FilterOptions {
            qualifier: Some(Identifier::parse("observed")?),
            timestamp_column: Some(Identifier::parse("endedAt")?),
        },
    )?;
    assert_eq!(
        filter.where_clause(),
        "WHERE observed.\"endedAt\" > $1 AND observed.\"endedAt\" <= $2 AND observed.\"executionSource\" = $3"
    );
    assert_eq!(
        filter.params(),
        &[
            json!("2025-02-03T04:05:06.789Z"),
            json!("2025-02-03T05:06:07.000Z"),
            json!("x' ?")
        ]
    );
    Ok(())
}
