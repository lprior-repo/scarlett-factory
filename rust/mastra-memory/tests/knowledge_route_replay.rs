//! Replays `parity/knowledge_route_capture.jsonl`, recorded from the pinned original JS route
//! helpers, against the native Knowledge query guards and change filter.
use std::{error::Error, io};

use mastra_memory::knowledge_params::{
    ID_LIMIT, MAX_GRAPH_PAGES, MAX_PAGE_LIMIT, OutOfRange, SEARCH_QUERY_LIMIT, bounded_id,
    bounded_limit, is_project_uuid,
};
use mastra_memory::knowledge_view::{ChangeEvent, visible_change, with_display_label};
use serde_json::{Map, Value, json};

const CAPTURE: &str = include_str!("../parity/knowledge_route_capture.jsonl");

type TestResult = Result<(), Box<dyn Error>>;

fn rows(name: &str) -> Result<Vec<Value>, Box<dyn Error>> {
    let mut out = Vec::new();
    for line in CAPTURE.lines() {
        let row: Value = serde_json::from_str(line)?;
        if row["fn"].as_str() == Some(name) {
            out.push(row);
        }
    }
    Ok(out)
}

fn args(row: &Value) -> Result<&[Value], io::Error> {
    row["args"]
        .as_array()
        .map(Vec::as_slice)
        .ok_or_else(|| io::Error::other("fixture row without args"))
}

fn str_field<'a>(value: &'a Value, key: &str) -> Result<&'a str, io::Error> {
    value
        .get(key)
        .and_then(Value::as_str)
        .ok_or_else(|| io::Error::other(format!("fixture event without {key}")))
}

#[test]
fn constants_match_original() -> TestResult {
    let constants = rows("constants")?;
    assert_eq!(constants.len(), 1);
    assert_eq!(constants[0]["ok"]["ID_LIMIT"], json!(ID_LIMIT));
    assert_eq!(
        constants[0]["ok"]["SEARCH_QUERY_LIMIT"],
        json!(SEARCH_QUERY_LIMIT)
    );
    assert_eq!(constants[0]["ok"]["MAX_PAGE_LIMIT"], json!(MAX_PAGE_LIMIT));
    assert_eq!(
        constants[0]["ok"]["MAX_GRAPH_PAGES"],
        json!(MAX_GRAPH_PAGES)
    );
    Ok(())
}

#[test]
fn bounded_id_matches_original() -> TestResult {
    let rows = rows("boundedId")?;
    assert_eq!(rows.len(), 12);
    for row in rows {
        let got = bounded_id(args(&row)?.first().and_then(Value::as_str));
        assert_eq!(got, row["ok"].as_str(), "{row}");
    }
    Ok(())
}

#[test]
fn bounded_limit_matches_original() -> TestResult {
    let rows = rows("boundedLimit")?;
    assert_eq!(rows.len(), 28);
    for row in rows {
        let args = args(&row)?;
        let max = args.get(1).and_then(Value::as_u64).unwrap_or_default();
        let ok = &row["ok"];
        match bounded_limit(args[0].as_str(), max) {
            Ok(None) => assert_eq!(ok, &json!({"$undefined": true}), "{row}"),
            Err(OutOfRange) => assert!(ok.is_null(), "{row}"),
            Ok(Some(limit)) => assert_eq!(ok, &json!(limit), "{row}"),
        }
    }
    Ok(())
}

#[test]
fn visible_change_matches_original() -> TestResult {
    let rows = rows("visibleChange")?;
    assert_eq!(rows.len(), 12);
    for row in rows {
        let args = args(&row)?;
        let event = &args[0];
        let change = ChangeEvent {
            kind: str_field(event, "kind")?,
            op: str_field(event, "op")?,
            page_id: event.get("pageId").and_then(Value::as_str),
            scope_id: event.get("scopeId").and_then(Value::as_str),
            from_scope_id: event.get("fromScopeId").and_then(Value::as_str),
            at: str_field(event, "at")?,
        };
        let visible: Vec<&str> = args[2]
            .as_array()
            .map(|ids| ids.iter().filter_map(Value::as_str).collect())
            .unwrap_or_default();
        let got = if args[1].as_str() == Some("all") {
            visible_change(&change, |_| true)
        } else {
            visible_change(&change, |id| visible.contains(&id))
        };
        assert_eq!(got.unwrap_or(Value::Null), row["ok"], "{row}");
    }
    Ok(())
}

#[test]
fn with_display_label_matches_original() -> TestResult {
    let rows = rows("withDisplayLabel")?;
    assert_eq!(rows.len(), 5);
    for row in rows {
        let args = args(&row)?;
        let labels: Map<String, Value> = args[1].as_object().cloned().unwrap_or_default();
        let got = with_display_label(args[0].clone(), |address| {
            labels
                .get(address)
                .and_then(Value::as_str)
                .map(str::to_owned)
        });
        assert_eq!(got, row["ok"], "{row}");
    }
    Ok(())
}

#[test]
fn project_uuid_matches_original() -> TestResult {
    let rows = rows("projectUuid")?;
    assert_eq!(rows.len(), 8);
    for row in rows {
        let text = args(&row)?
            .first()
            .and_then(Value::as_str)
            .unwrap_or_default();
        assert_eq!(json!(is_project_uuid(text)), row["ok"], "{row}");
    }
    Ok(())
}
