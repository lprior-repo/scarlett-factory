use super::offset::{
    OffsetPlan, SortDirection, SortField, coerce_page, coerce_per_page, offset_bind,
    offset_has_more, render_offset,
};
use super::sql::build_offset_sql;
use super::{CHUNK_SORT_UNSUPPORTED, Rejection, TOKEN_SORT_UNSUPPORTED, parse_query};
use serde_json::{Value, json};

fn scope() -> super::super::observability_scope::ObservabilityScope {
    super::super::observability_scope::ObservabilityScope::new(
        &super::super::contract::ProjectScope::new("org", uuid::Uuid::nil()),
        "user",
    )
}

fn offset_body(pagination: Value) -> Value {
    json!({
        "rootSource": "legacy",
        "timeRange": {"from": "2024-01-01T00:00:00.000Z", "to": "2024-01-02T00:00:00.000Z"},
        "pagination": pagination,
    })
}

fn parse_offset(body: &Value) -> OffsetPlan {
    match parse_query(Some(body)) {
        Ok(super::Plan {
            offset: Some(offset),
            ..
        }) => offset,
        other => panic!("expected offset plan, got {other:?}"),
    }
}

fn trace_row() -> Value {
    json!({
        "traceId": "trace-1",
        "startedAt": "2024-01-01T01:00:00.000Z",
        "endedAt": "2024-01-01T01:00:05.000Z",
        "_sortAt": "2024-01-01T01:00:00.000+00:00",
        "_inputRaw": null,
        "_inputPayload": "hello world",
        "_outputRaw": "out",
        "_outputPayload": null,
        "_errorRaw": null,
        "_errorPayload": null,
    })
}

#[test]
fn coerce_page_accepts_js_numeric_forms_and_rejects_out_of_bounds() {
    assert_eq!(coerce_page(&json!(null)).unwrap(), 0);
    assert_eq!(coerce_page(&json!(true)).unwrap(), 1);
    assert_eq!(coerce_page(&json!(false)).unwrap(), 0);
    assert_eq!(coerce_page(&json!([])).unwrap(), 0);
    assert_eq!(coerce_page(&json!([[[]]])).unwrap(), 0);
    assert_eq!(coerce_page(&json!([["0x10"]])).unwrap(), 16);
    assert!(coerce_page(&json!([[true]])).is_err());
    assert!(coerce_page(&json!([[null, null]])).is_err());
    assert_eq!(coerce_page(&json!(3)).unwrap(), 3);
    assert_eq!(coerce_page(&json!("2")).unwrap(), 2);
    assert_eq!(coerce_page(&json!("0x10")).unwrap(), 16);
    assert_eq!(
        coerce_page(&json!(9007199254740991u64)).unwrap(),
        9007199254740991
    );
    assert!(coerce_page(&json!(-1)).is_err());
    assert!(coerce_page(&json!(1.5)).is_err());
    assert!(coerce_page(&json!(9007199254740992u64)).is_err());
    assert!(coerce_page(&json!("abc")).is_err());
    assert!(coerce_page(&json!("1e400")).is_err());
}

#[test]
fn coerce_per_page_bounds_match_pin_range() {
    assert_eq!(coerce_per_page(&json!(1)).unwrap(), 1);
    assert_eq!(coerce_per_page(&json!(100)).unwrap(), 100);
    assert_eq!(coerce_per_page(&json!("7")).unwrap(), 7);
    assert_eq!(coerce_per_page(&json!(10.0)).unwrap(), 10);
    assert!(coerce_per_page(&json!(0)).is_err());
    assert!(coerce_per_page(&json!(101)).is_err());
    assert!(coerce_per_page(&json!(2.5)).is_err());
    assert!(coerce_per_page(&json!(null)).is_err());
    assert!(coerce_per_page(&json!([])).is_err());
}

#[test]
fn offset_bind_uses_js_number_string_of_binary64_product() {
    assert_eq!(offset_bind(0, 10), 0);
    assert_eq!(offset_bind(1, 10), 10);
    assert_eq!(offset_bind(9007199254740991, 99), 891712726219358100);
}

#[test]
fn offset_has_more_matches_binary64_comparison() {
    assert!(!offset_has_more(0, 10, 10));
    assert!(offset_has_more(0, 10, 11));
    assert!(!offset_has_more(1, 10, 20));
    assert!(!offset_has_more(5, 10, 12));
    assert!(!offset_has_more(2, 5, 12));
}

#[test]
fn render_offset_reports_pagination_and_fills_previews() {
    let rendered = render_offset(vec![trace_row().to_string()], 25, 0, 10).unwrap();
    let pagination = rendered["pagination"].as_object().unwrap();
    assert_eq!(pagination["total"].as_f64(), Some(25.0));
    assert_eq!(pagination["page"], json!(0));
    assert_eq!(pagination["perPage"], json!(10));
    assert_eq!(pagination["hasMore"], json!(true));
    let trace = &rendered["traces"][0];
    assert!(trace.get("_sortAt").is_none());
    assert_eq!(trace["inputPreview"], json!("hello world"));
    assert_eq!(trace["outputPreview"], json!("out"));
}

#[test]
fn render_offset_reports_has_more_false_at_last_full_page() {
    let rendered = render_offset(vec![trace_row().to_string()], 10, 0, 10).unwrap();
    assert_eq!(rendered["pagination"]["hasMore"], json!(false));
}

#[test]
fn empty_pagination_object_uses_pin_defaults() {
    let plan = parse_offset(&offset_body(json!({})));
    assert_eq!(plan.page, 0);
    assert_eq!(plan.per_page, 10);
    assert_eq!(plan.offset_bind, 0);
    assert!(matches!(plan.sort_field, SortField::StartedAt));
    assert!(matches!(plan.sort_direction, SortDirection::Desc));
}

#[test]
fn offset_plan_uses_requested_sort_field_and_direction() {
    let body = json!({
        "rootSource": "legacy",
        "timeRange": {"from": "2024-01-01T00:00:00.000Z", "to": "2024-01-02T00:00:00.000Z"},
        "pagination": {"page": 2, "perPage": 5},
        "orderBy": [{"field": "endedAt", "direction": "asc"}],
    });
    let plan = parse_offset(&body);
    assert_eq!(plan.page, 2);
    assert_eq!(plan.per_page, 5);
    assert_eq!(plan.offset_bind, offset_bind(2, 5));
    assert!(matches!(plan.sort_field, SortField::EndedAt));
    assert!(matches!(plan.sort_direction, SortDirection::Asc));
}

#[test]
fn chunk_sort_without_store_feature_is_unsupported() {
    let body = json!({
        "rootSource": "legacy",
        "timeRange": {"from": "2024-01-01T00:00:00.000Z", "to": "2024-01-02T00:00:00.000Z"},
        "pagination": {},
        "orderBy": [{"field": "timeToFirstChunkMs", "direction": "desc"}],
    });
    match parse_query(Some(&body)) {
        Err(Rejection::Unsupported(message)) => assert_eq!(message, CHUNK_SORT_UNSUPPORTED),
        other => panic!("expected chunk sort unsupported, got {other:?}"),
    }
}

#[test]
fn token_sort_without_store_feature_is_unsupported() {
    let body = json!({
        "rootSource": "legacy",
        "timeRange": {"from": "2024-01-01T00:00:00.000Z", "to": "2024-01-02T00:00:00.000Z"},
        "pagination": {},
        "orderBy": [{"field": "timeToFirstTokenMs", "direction": "asc"}],
    });
    match parse_query(Some(&body)) {
        Err(Rejection::Unsupported(message)) => assert_eq!(message, TOKEN_SORT_UNSUPPORTED),
        other => panic!("expected token sort unsupported, got {other:?}"),
    }
}

#[test]
fn pagination_coercion_errors_report_nested_paths() {
    let body = offset_body(json!({"page": -1, "perPage": 500}));
    match parse_query(Some(&body)) {
        Err(Rejection::Validation(issues)) => {
            assert_eq!(issues.len(), 2);
            assert_eq!(issues[0].path, vec![json!("pagination"), json!("page")]);
            assert_eq!(issues[0].code, "invalid_request");
            assert_eq!(issues[1].path, vec![json!("pagination"), json!("perPage")]);
            assert_eq!(issues[1].code, "invalid_request");
        }
        other => panic!("expected validation issues, got {other:?}"),
    }
}

#[test]
fn offset_plan_does_not_carry_keyset_cursor() {
    let body = offset_body(json!({"page": 1, "perPage": 10}));
    let plan = parse_offset(&body);
    assert!(plan.offset_bind == offset_bind(1, 10));
}

#[test]
fn offset_sql_orders_by_sort_column_nulls_last_with_offset_window() {
    let body = json!({
        "rootSource": "legacy",
        "timeRange": {"from": "2024-01-01T00:00:00.000Z", "to": "2024-01-02T00:00:00.000Z"},
        "pagination": {"page": 2, "perPage": 5},
        "orderBy": [{"field": "endedAt", "direction": "asc"}],
    });
    let plan = parse_query(Some(&body)).unwrap();
    let offset = plan.offset.as_ref().unwrap();
    let (count_sql, data_sql, _, per_page_idx, offset_idx) =
        build_offset_sql(&plan, offset, &scope());
    assert!(count_sql.contains("COUNT(*)::bigint"));
    assert!(data_sql.contains(r#"ORDER BY "endedAt" ASC NULLS LAST, "traceId" ASC"#));
    assert!(data_sql.contains("LIMIT $3::bigint OFFSET $4::bigint"));
    assert!(data_sql.contains("octet_length(trace)"));
    assert_eq!(per_page_idx, 3);
    assert_eq!(offset_idx, 4);
}

#[test]
fn offset_sql_defaults_to_started_at_desc_nulls_last() {
    let body = offset_body(json!({"page": 0, "perPage": 10}));
    let plan = parse_query(Some(&body)).unwrap();
    let offset = plan.offset.as_ref().unwrap();
    let (_, data_sql, _, _, _) = build_offset_sql(&plan, offset, &scope());
    assert!(data_sql.contains(r#"ORDER BY "startedAt" DESC NULLS LAST, "traceId" ASC"#));
}
