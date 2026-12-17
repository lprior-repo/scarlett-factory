use super::super::factory_js_text::{js_number, js_number_string};
use super::preview;
use serde_json::{Value, json};

const MAX_SAFE_INTEGER: f64 = 9_007_199_254_740_991.0;

#[derive(Debug)]
pub(super) struct OffsetPlan {
    pub(super) page: i64,
    pub(super) per_page: i64,
    pub(super) offset_bind: i64,
    pub(super) sort_field: SortField,
    pub(super) sort_direction: SortDirection,
}

#[derive(Debug, Clone, Copy)]
pub(super) enum SortField {
    StartedAt,
    EndedAt,
}

#[derive(Debug, Clone, Copy)]
pub(super) enum SortDirection {
    Asc,
    Desc,
}

pub(super) fn coerce_page(value: &Value) -> Result<i64, ()> {
    let number = js_coerce_offset(value);
    if !number.is_finite() || number.fract() != 0.0 || number.abs() > MAX_SAFE_INTEGER || number < 0.0 {
        return Err(());
    }
    Ok(number as i64)
}

pub(super) fn coerce_per_page(value: &Value) -> Result<i64, ()> {
    let number = js_coerce_offset(value);
    if !number.is_finite() || number.fract() != 0.0 || number < 1.0 || number > 100.0 {
        return Err(());
    }
    Ok(number as i64)
}

pub(super) fn offset_bind(page: i64, per_page: i64) -> i64 {
    let product = (page as f64) * (per_page as f64);
    let text = js_number_string(product);
    text.parse::<i64>().unwrap_or_else(|_| product as i64)
}

pub(super) fn offset_has_more(page: i64, per_page: i64, total: i64) -> bool {
    ((page as f64) + 1.0) * (per_page as f64) < total as f64
}

pub(super) fn render_offset(
    rows: Vec<String>,
    total: i64,
    page: i64,
    per_page: i64,
) -> Result<Value, String> {
    let mut traces = Vec::with_capacity(rows.len());
    for row in rows {
        let mut trace: serde_json::Map<String, Value> =
            serde_json::from_str(&row).map_err(|error| error.to_string())?;
        trace.remove("_sortAt");
        preview::fill_previews(&mut trace);
        traces.push(Value::Object(trace));
    }
    Ok(json!({
        "traces": traces,
        "pagination": {
            "total": total,
            "page": page,
            "perPage": per_page,
            "hasMore": offset_has_more(page, per_page, total),
        }
    }))
}

fn js_coerce_offset(value: &Value) -> f64 {
    match value {
        Value::Null => 0.0,
        Value::Bool(flag) => {
            if *flag {
                1.0
            } else {
                0.0
            }
        }
        Value::Number(number) => number.as_f64().unwrap_or(f64::NAN),
        Value::String(text) => js_number(Some(text)),
        Value::Array(items) => js_array_number(items),
        Value::Object(_) => f64::NAN,
    }
}

fn js_array_number(items: &[Value]) -> f64 {
    let joined = items
        .iter()
        .map(js_element_string)
        .collect::<Vec<_>>()
        .join(",");
    js_number(Some(&joined))
}

fn js_element_string(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        Value::Number(number) => js_number_string(number.as_f64().unwrap_or(f64::NAN)),
        Value::Bool(flag) => flag.to_string(),
        Value::Null => String::new(),
        _ => "[object Object]".to_owned(),
    }
}
