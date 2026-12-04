use serde_json::{Map, Number, Value};

#[derive(Default)]
struct Collector {
    binds: Map<String, Value>,
    next: usize,
}
impl Collector {
    fn add(&mut self, value: &Value) -> String {
        let name = format!("b{}", self.next);
        self.next += 1;
        self.binds.insert(name.clone(), normalize(value));
        name
    }
}
fn normalize(value: &Value) -> Value {
    match value {
        Value::Bool(value) => Value::String(value.to_string()),
        other => other.clone(),
    }
}

/// Compiles Oracle metadata filters into SQL and a separate ordered bind object.
pub fn build_metadata_where_clause(filter: Option<&Value>) -> Result<Value, String> {
    let Some(filter) = filter else {
        return Ok(fragment(String::new(), Map::new()));
    };
    if filter.is_null()
        || filter.is_boolean()
        || filter.is_number()
        || filter.as_object().is_some_and(Map::is_empty)
        || filter.as_array().is_some_and(Vec::is_empty)
        || filter.as_str().is_some_and(str::is_empty)
    {
        return Ok(fragment(String::new(), Map::new()));
    }
    let mut collector = Collector::default();
    let predicate = walk(filter, &mut collector)?;
    Ok(fragment(
        if predicate.is_empty() {
            predicate
        } else {
            format!("WHERE {predicate}")
        },
        collector.binds,
    ))
}
pub fn translate(input: Option<&Value>) -> Result<Option<Value>, String> {
    build_metadata_where_clause(input).map(Some)
}
fn fragment(sql: String, binds: Map<String, Value>) -> Value {
    let mut out = Map::new();
    out.insert("sql".into(), Value::String(sql));
    out.insert("binds".into(), Value::Object(binds));
    Value::Object(out)
}

#[derive(Clone)]
enum Job<'a> {
    Node(&'a Value),
    Field(String, &'a Value),
    Operator(String, &'a str, &'a Value),
    Group(Vec<Job<'a>>, &'static str, String, String, bool),
    Combine(usize, &'static str, String, String, bool),
    Literal(String),
}
fn walk(root: &Value, collector: &mut Collector) -> Result<String, String> {
    let mut jobs = vec![Job::Node(root)];
    let mut results: Vec<String> = Vec::new();
    while let Some(job) = jobs.pop() {
        match job {
            Job::Node(node) => {
                let object = node
                    .as_object()
                    .ok_or_else(|| "Error: Vector metadata filter must be an object".to_owned())?;
                let mut fields = Vec::new();
                for (key, value) in object {
                    match key.as_str() {
                        "$and" | "$or" | "$nor" => {
                            let values: Vec<&Value> = value
                                .as_array()
                                .map_or_else(|| vec![value], |items| items.iter().collect());
                            if values.is_empty() {
                                fields.push(Job::Literal(
                                    if key == "$or" { "1 = 0" } else { "1 = 1" }.into(),
                                ));
                            } else {
                                let mut nested = Vec::new();
                                for item in values {
                                    nested.push(Job::Node(assert_object(item, key)?));
                                }
                                let join = if key == "$and" { " AND " } else { " OR " };
                                fields.push(Job::Group(
                                    nested,
                                    join,
                                    if key == "$nor" {
                                        "NOT (".into()
                                    } else {
                                        String::new()
                                    },
                                    if key == "$nor" {
                                        ")".into()
                                    } else {
                                        String::new()
                                    },
                                    true,
                                ));
                            }
                        }
                        "$not" => {
                            let target = assert_object(value, "$not")?;
                            fields.push(Job::Group(
                                vec![Job::Node(target)],
                                " AND ",
                                "NOT (".into(),
                                ")".into(),
                                false,
                            ));
                        }
                        _ if key.starts_with('$') => {
                            return Err(format!("Error: Unsupported root filter operator: {key}"));
                        }
                        _ => fields.push(Job::Field(key.clone(), value)),
                    }
                }
                if !fields.is_empty() {
                    jobs.push(Job::Group(
                        fields,
                        " AND ",
                        String::new(),
                        String::new(),
                        true,
                    ));
                } else {
                    results.push(String::new());
                }
            }
            Job::Field(path, value) => {
                if value.as_array().is_some() {
                    results.push(in_expr(&path, value, collector, false)?);
                } else if let Some(object) = value.as_object() {
                    if object.is_empty() {
                        return Err(format!(
                            "Error: Vector metadata filter for \"{path}\" cannot be an empty object"
                        ));
                    }
                    let has_ops = object.keys().any(|key| key.starts_with('$'));
                    if has_ops && object.keys().any(|key| !key.starts_with('$')) {
                        return Err(format!(
                            "Error: Unsupported mixed operator/nested-field filter for \"{path}\""
                        ));
                    }
                    let mut fields = Vec::new();
                    for (key, item) in object {
                        fields.push(if has_ops {
                            Job::Operator(path.clone(), key, item)
                        } else {
                            Job::Field(format!("{path}.{key}"), item)
                        });
                    }
                    jobs.push(Job::Group(
                        fields,
                        " AND ",
                        String::new(),
                        String::new(),
                        true,
                    ));
                } else {
                    results.push(operator(&path, "$eq", value, collector)?);
                }
            }
            Job::Operator(path, "$not", value) => {
                let object = value
                    .as_object()
                    .filter(|items| !items.is_empty())
                    .ok_or_else(|| "Error: $not requires a non-empty object".to_owned())?;
                let mut fields = Vec::new();
                for (key, item) in object {
                    fields.push(if key.starts_with('$') {
                        Job::Operator(path.clone(), key, item)
                    } else {
                        Job::Field(format!("{path}.{key}"), item)
                    });
                }
                jobs.push(Job::Group(
                    fields,
                    " AND ",
                    "NOT (".into(),
                    ")".into(),
                    false,
                ));
            }
            Job::Operator(path, op, value) => results.push(operator(&path, op, value, collector)?),
            Job::Literal(value) => results.push(value),
            Job::Group(children, join, prefix, suffix, wrap) => {
                let count = children.len();
                jobs.push(Job::Combine(count, join, prefix, suffix, wrap));
                for child in children.into_iter().rev() {
                    jobs.push(child);
                }
            }
            Job::Combine(count, join, prefix, suffix, wrap) => {
                let start = results
                    .len()
                    .checked_sub(count)
                    .ok_or_else(|| "Error: invalid filter frame".to_owned())?;
                let parts: Vec<String> = results.drain(start..).collect();
                let expression = parts
                    .into_iter()
                    .map(|part| if wrap { format!("({part})") } else { part })
                    .collect::<Vec<_>>()
                    .join(join);
                results.push(format!("{prefix}{expression}{suffix}"));
            }
        }
    }
    match results.len() {
        0 => Ok(String::new()),
        1 => results
            .pop()
            .ok_or_else(|| "Error: invalid filter result".into()),
        _ => Err("Error: invalid filter frame".into()),
    }
}
fn assert_object<'a>(value: &'a Value, operator: &str) -> Result<&'a Value, String> {
    let object = value
        .as_object()
        .ok_or_else(|| format!("Error: {operator} requires an object"))?;
    if operator == "$not" && object.is_empty() {
        return Err("Error: $not requires a non-empty object".into());
    }
    Ok(value)
}
fn operator(
    path: &str,
    op: &str,
    value: &Value,
    collector: &mut Collector,
) -> Result<String, String> {
    let path_sql = json_path(path)?;
    let jv = format!(
        "JSON_VALUE(metadata, '{path_sql}' RETURNING {} NULL ON ERROR)",
        if value.is_number() {
            "NUMBER"
        } else {
            "VARCHAR2(4000)"
        }
    );
    match op {
        "$eq" | "$ne" if value.is_null() => Ok(format!(
            "{jv} IS {}NULL",
            if op == "$ne" { "NOT " } else { "" }
        )),
        "$eq" | "$ne" | "$gt" | "$gte" | "$lt" | "$lte" => {
            let sign = match op {
                "$eq" => "=",
                "$ne" => "<>",
                "$gt" => ">",
                "$gte" => ">=",
                "$lt" => "<",
                _ => "<=",
            };
            Ok(format!("{jv} {sign} :{}", collector.add(value)))
        }
        "$in" | "$nin" => in_expr(path, value, collector, op == "$nin"),
        "$all" => all_expr(path, value, collector),
        "$elemMatch" => elem_match(path, value, collector),
        "$exists" => Ok(format!(
            "{}JSON_EXISTS(metadata, '{path_sql}')",
            if truthy(value) { "" } else { "NOT " }
        )),
        "$regex" => regex(
            path,
            value
                .as_str()
                .map_or_else(|| value.to_string(), str::to_owned),
            String::new(),
            collector,
        ),
        "$contains" => contains(path, value, collector),
        "$size" => size(path, value, collector),
        "$not" => Err("Error: invalid filter frame".into()),
        _ => Err(format!("Error: Unsupported metadata filter operator: {op}")),
    }
}
fn truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(value) => *value,
        Value::Number(value) => value.as_f64().is_some_and(|number| number != 0.0),
        Value::String(value) => !value.is_empty(),
        Value::Array(_) | Value::Object(_) => true,
    }
}
fn in_expr(path: &str, value: &Value, c: &mut Collector, neg: bool) -> Result<String, String> {
    let values: Vec<&Value> = value
        .as_array()
        .map_or_else(|| vec![value], |items| items.iter().collect());
    if values.is_empty() {
        return Ok(if neg { "1 = 1" } else { "1 = 0" }.into());
    }
    let numeric = values.first().is_some_and(|item| item.is_number());
    let placeholders: Vec<_> = values
        .iter()
        .map(|item| format!(":{}", c.add(item)))
        .collect();
    let arrays = values
        .into_iter()
        .map(|item| array_contains(path, item, c))
        .collect::<Result<Vec<_>, _>>()?;
    let jv = format!(
        "JSON_VALUE(metadata, '{}' RETURNING {} NULL ON ERROR)",
        json_path(path)?,
        if numeric { "NUMBER" } else { "VARCHAR2(4000)" }
    );
    let scalar = format!(
        "{jv} {}IN ({})",
        if neg { "NOT " } else { "" },
        placeholders.join(", ")
    );
    let array = arrays.join(" OR ");
    Ok(if neg {
        format!("({scalar} AND NOT ({array}))")
    } else {
        format!("({scalar} OR {array})")
    })
}
fn all_expr(path: &str, value: &Value, c: &mut Collector) -> Result<String, String> {
    let values: Vec<&Value> = value
        .as_array()
        .map_or_else(|| vec![value], |items| items.iter().collect());
    if values.is_empty() {
        return Ok("1 = 1".into());
    }
    let mut expressions = Vec::new();
    for item in values {
        expressions.push(array_contains(path, item, c)?);
    }
    Ok(expressions.join(" AND "))
}
fn array_contains(path: &str, v: &Value, c: &mut Collector) -> Result<String, String> {
    let n = c.add(v);
    Ok(format!(
        "JSON_EXISTS(metadata, '{}[*]?(@ == ${n})' PASSING :{n} AS \"{n}\")",
        json_path(path)?
    ))
}
fn elem_match(path: &str, value: &Value, c: &mut Collector) -> Result<String, String> {
    let object = value
        .as_object()
        .ok_or_else(|| "Error: $elemMatch requires an object with conditions".to_owned())?;
    let mut conditions = Vec::new();
    let mut passing = Vec::new();
    for (key, operand) in object {
        if key.starts_with('$') {
            conditions.push(elem_condition("@", key, operand, c, &mut passing)?);
        } else if let Some(fields) = operand.as_object() {
            for (op, val) in fields {
                conditions.push(elem_condition(
                    &json_path_prefix(key)?,
                    op,
                    val,
                    c,
                    &mut passing,
                )?);
            }
        } else {
            conditions.push(elem_condition(
                &json_path_prefix(key)?,
                "$eq",
                operand,
                c,
                &mut passing,
            )?);
        }
    }
    let passing_sql = if passing.is_empty() {
        String::new()
    } else {
        format!(" PASSING {}", passing.join(", "))
    };
    Ok(format!(
        "JSON_EXISTS(metadata, '{}[*]?({})'{passing_sql})",
        json_path(path)?,
        conditions.join(" && ")
    ))
}
fn elem_condition(
    prefix: &str,
    op: &str,
    value: &Value,
    c: &mut Collector,
    passing: &mut Vec<String>,
) -> Result<String, String> {
    let mut bind = |item: &Value| {
        let name = c.add(item);
        passing.push(format!(":{name} AS \"{name}\""));
        format!("${name}")
    };
    let one = |symbol: &str, val: &Value, bind: &mut dyn FnMut(&Value) -> String| {
        format!("{prefix} {symbol} {}", bind(val))
    };
    match op {
        "$eq" => Ok(one("==", value, &mut bind)),
        "$ne" => Ok(one("!=", value, &mut bind)),
        "$gt" => Ok(one(">", value, &mut bind)),
        "$gte" => Ok(one(">=", value, &mut bind)),
        "$lt" => Ok(one("<", value, &mut bind)),
        "$lte" => Ok(one("<=", value, &mut bind)),
        "$in" | "$nin" => {
            let vals: Vec<&Value> = value
                .as_array()
                .map_or_else(|| vec![value], |xs| xs.iter().collect());
            if vals.is_empty() {
                return Ok(if op == "$in" { "false" } else { "true" }.into());
            }
            let mut parts = Vec::new();
            for item in vals {
                parts.push(one(if op == "$in" { "==" } else { "!=" }, item, &mut bind));
            }
            Ok(format!(
                "({})",
                parts.join(if op == "$in" { " || " } else { " && " })
            ))
        }
        _ => Err(format!("Error: Unsupported $elemMatch operator: {op}")),
    }
}
fn json_path_prefix(path: &str) -> Result<String, String> {
    let path = json_path(path)?;
    Ok(path.replacen('$', "@", 1))
}
fn regex(path: &str, pattern: String, flags: String, c: &mut Collector) -> Result<String, String> {
    let insensitive = flags.contains('i') || pattern.starts_with("(?i)");
    let pattern = pattern.strip_prefix("(?i)").unwrap_or(&pattern);
    let name = c.add(&Value::String(pattern.to_owned()));
    Ok(format!(
        "REGEXP_LIKE({}, :{name}{})",
        json_value(path, &Value::String(String::new()))?,
        if insensitive { ", 'i'" } else { "" }
    ))
}
fn contains(path: &str, value: &Value, c: &mut Collector) -> Result<String, String> {
    if value.is_array() {
        return all_expr(path, value, c);
    }
    if let Some(text) = value.as_str() {
        let escaped = text
            .to_lowercase()
            .replace('\\', "\\\\")
            .replace('%', "\\%")
            .replace('_', "\\_");
        let a = c.add(&Value::String(escaped));
        let b = c.add(value);
        let path_sql = json_path(path)?;
        return Ok(format!(
            "(LOWER({}) LIKE '%' || :{a} || '%' ESCAPE '\\' OR JSON_EXISTS(metadata, '{path_sql}[*]?(@ == ${b})' PASSING :{b} AS \"{b}\"))",
            json_value(path, &Value::String(String::new()))?
        ));
    }
    let serialized = serde_json::to_string(value).map_err(|error| format!("Error: {error}"))?;
    let name = c.add(&Value::String(serialized));
    Ok(format!(
        "JSON_SERIALIZE(JSON_QUERY(metadata, '{}' RETURNING CLOB NULL ON ERROR) RETURNING VARCHAR2(4000)) = :{name}",
        json_path(path)?
    ))
}
fn size(path: &str, value: &Value, c: &mut Collector) -> Result<String, String> {
    let n = value
        .as_i64()
        .filter(|n| *n >= 0)
        .ok_or_else(|| "Error: $size requires a non-negative integer".to_owned())?;
    let name = c.add(&Value::Number(Number::from(n)));
    Ok(format!(
        "JSON_EXISTS(metadata, '{}?(@.size() == ${name})' PASSING :{name} AS \"{name}\")",
        json_path(path)?
    ))
}
fn json_value(path: &str, value: &Value) -> Result<String, String> {
    Ok(format!(
        "JSON_VALUE(metadata, '{}' RETURNING {} NULL ON ERROR)",
        json_path(path)?,
        if value.is_number() {
            "NUMBER"
        } else {
            "VARCHAR2(4000)"
        }
    ))
}
fn json_path(path: &str) -> Result<String, String> {
    let mut parts = Vec::new();
    for part in path.split('.') {
        if part.is_empty() {
            return Err(format!("Error: Invalid JSON metadata path: {path}"));
        }
        let valid = part.chars().next().is_some_and(|c| c.is_ascii_alphabetic())
            && part.chars().all(|c| c.is_ascii_alphanumeric() || c == '_');
        if valid {
            parts.push(format!(".{part}"));
        } else if part.chars().any(|c| (c as u32) <= 0x1f) {
            return Err(format!("Error: Invalid JSON metadata path: {part}"));
        } else {
            parts.push(format!(
                ".\"{}\"",
                part.replace('\\', "\\\\")
                    .replace('"', "\\\"")
                    .replace('\'', "''")
            ));
        }
    }
    Ok(format!("${}", parts.join("")))
}
