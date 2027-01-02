use super::{Request, Value, field_issue, json, numeric_query_issue, query_number_value, query_value};

pub(super) struct ToolsQuery {
    toolkit: Option<String>,
    search: Option<String>,
    page: ToolsIndex,
    per_page: ToolsIndex,
    apply: bool,
}

#[derive(Clone, Copy)]
struct ToolsIndex {
    numeric: f64,
    exact: Option<u64>,
}

fn radix_tools_index(raw: &str) -> Option<u64> {
    let value = raw.trim();
    for (prefix, radix) in [
        ("0x", 16_u64),
        ("0X", 16),
        ("0b", 2),
        ("0B", 2),
        ("0o", 8),
        ("0O", 8),
    ] {
        if let Some(digits) = value.strip_prefix(prefix) {
            if digits.is_empty() {
                return None;
            }
            return digits.chars().try_fold(0_u64, |number, digit| {
                number
                    .checked_mul(radix)?
                    .checked_add(u64::from(digit.to_digit(radix as u32)?))
            });
        }
    }
    None
}

fn tools_index_value(field: &str, raw: Option<&str>) -> Result<ToolsIndex, Value> {
    let Some(raw) = raw else {
        return Ok(ToolsIndex {
            numeric: if field == "page" { 1.0 } else { 50.0 },
            exact: Some(if field == "page" { 1_u64 } else { 50_u64 }),
        });
    };
    let trimmed = raw.trim();
    let exact = trimmed
        .parse::<u64>()
        .ok()
        .or_else(|| radix_tools_index(trimmed));
    let Some(number) = exact
        .map(|value| value as f64)
        .or_else(|| query_number_value(raw))
        .filter(|number| number.is_finite())
    else {
        return Err(numeric_query_issue(field, raw));
    };
    if number.fract() != 0.0 {
        return Err(field_issue(
            field,
            "Invalid input: expected int, received number",
        ));
    }
    if number <= 0.0 {
        return Err(field_issue(field, "Too small: expected number to be >0"));
    }
    Ok(ToolsIndex {
        numeric: number,
        exact,
    })
}

pub(super) fn parse_tools_query(request: &Request) -> Result<ToolsQuery, Vec<Value>> {
    let Some(pairs) = crate::units::query_pairs(request) else {
        return Err(vec![field_issue("query", "Invalid query encoding")]);
    };
    let query_value = |name: &str| {
        pairs
            .iter()
            .find_map(|(key, value)| (key == name).then(|| value.to_string()))
    };
    let toolkit = query_value("toolkit");
    let search = query_value("search");
    let raw_page = query_value("page");
    let raw_per_page = query_value("perPage");
    let page = tools_index_value("page", raw_page.as_deref());
    let per_page = tools_index_value("perPage", raw_per_page.as_deref());
    let (page, per_page) = match (page, per_page) {
        (Ok(page), Ok(per_page)) => (page, per_page),
        (page, per_page) => {
            let issues = [page.err(), per_page.err()].into_iter().flatten().collect();
            return Err(issues);
        }
    };
    Ok(ToolsQuery {
        apply: toolkit.is_some()
            || search.is_some()
            || raw_page.is_some()
            || raw_per_page.is_some(),
        toolkit,
        search: search.map(|needle| needle.to_lowercase()),
        page,
        per_page,
    })
}

fn tools_index_json(index: ToolsIndex) -> Value {
    if let Some(integer) = index.exact {
        Value::from(integer)
    } else {
        serde_json::Number::from_f64(index.numeric)
            .map(Value::Number)
            .unwrap_or(Value::Null)
    }
}

fn tools_index_for_slice(index: ToolsIndex, page: bool) -> usize {
    if let Some(integer) = index.exact {
        integer
            .saturating_sub(if page { 1 } else { 0 })
            .min(usize::MAX as u64) as usize
    } else {
        let value = if page {
            index.numeric - 1.0
        } else {
            index.numeric
        };
        value as usize
    }
}

pub(super) fn catalog_tools(mut value: Value, query: &ToolsQuery) -> Value {
    if !query.apply {
        return value;
    }
    let Some(items) = value.get_mut("data").and_then(Value::as_array_mut) else {
        return value;
    };
    items.retain(|item| {
        let toolkit_matches = query
            .toolkit
            .as_deref()
            .is_none_or(|requested| item.get("toolkit").and_then(Value::as_str) == Some(requested));
        let search_matches = query.search.as_deref().is_none_or(|needle| {
            item.get("name")
                .and_then(Value::as_str)
                .is_some_and(|name| name.to_lowercase().contains(needle))
                || item
                    .get("description")
                    .and_then(Value::as_str)
                    .is_some_and(|description| description.to_lowercase().contains(needle))
        });
        toolkit_matches && search_matches
    });
    let total = items.len();
    let page_index = tools_index_for_slice(query.page, true);
    let per_page_index = tools_index_for_slice(query.per_page, false);
    let offset = page_index.saturating_mul(per_page_index);
    let start = offset.min(total);
    let end = start.saturating_add(per_page_index).min(total);
    items.drain(end..);
    items.drain(..start);
    value["pagination"] = json!({
        "total": total,
        "page": tools_index_json(query.page),
        "perPage": tools_index_json(query.per_page),
        "hasMore": end < total
    });
    value
}

pub(super) struct ConnectionQuery {
    pub(super) toolkit: String,
    pub(super) scope: Option<String>,
    pub(super) page: i64,
    pub(super) per_page: i64,
}

impl ConnectionQuery {
    pub(super) fn parse(request: &Request) -> Self {
        let number = |name, default| {
            query_value(request, name)
                .and_then(|raw| query_number_value(&raw))
                .map_or(default, |v| v as i64)
        };
        Self {
            toolkit: query_value(request, "toolkit").map_or_else(String::new, |value| value),
            scope: query_value(request, "scope"),
            page: number("page", 1),
            per_page: number("perPage", 50),
        }
    }
}


