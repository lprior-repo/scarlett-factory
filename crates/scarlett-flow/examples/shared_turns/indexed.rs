use super::Res;
use serde_json::{Map, Value};

const MAX_DEPTH: usize = 64;
const MAX_RENDER: usize = 65_536;
const MAX_WORK: usize = 1_000_000;

fn fail(message: &str) -> Res<Value> {
    Err(message.to_owned())
}
fn expression_error<T>(message: &str) -> Result<T, String> {
    Err(message.to_owned())
}

fn index(value: &Value, exprs: &[Value]) -> Res<usize> {
    let number = value
        .as_u64()
        .ok_or_else(|| "expression index must be non-negative integer".to_owned())?;
    let index = usize::try_from(number).map_err(|_| "expression index overflow".to_owned())?;
    if index < exprs.len() {
        Ok(index)
    } else {
        Err("unknown expression index".to_owned())
    }
}

#[derive(Clone, Copy)]
struct Rendered {
    precedence: u8,
}

fn precedence(operator: &str) -> Option<u8> {
    match operator {
        "Or" => Some(2),
        "And" => Some(3),
        "Eq" | "Ne" | "Lt" | "Le" | "Gt" | "Ge" => Some(4),
        "Concat" => Some(5),
        "Add" | "Sub" => Some(6),
        "Mul" | "Div" | "Rem" => Some(7),
        _ => None,
    }
}
fn operator_symbol(operator: &str) -> Option<&'static str> {
    match operator {
        "Eq" => Some("=="),
        "Ne" => Some("!="),
        "Lt" => Some("<"),
        "Le" => Some("<="),
        "Gt" => Some(">"),
        "Ge" => Some(">="),
        "And" => Some("&&"),
        "Or" => Some("||"),
        "Add" => Some("+"),
        "Sub" => Some("-"),
        "Mul" => Some("*"),
        "Div" => Some("/"),
        "Rem" => Some("%"),
        "Concat" => Some("~"),
        _ => None,
    }
}
fn quoted(value: &str) -> Res<String> {
    serde_json::to_string(value).map_err(|error| error.to_string())
}
fn identifier(value: &str) -> bool {
    let mut chars = value.chars();
    match chars.next() {
        Some(first) if first == '_' || first.is_ascii_alphabetic() => {}
        _ => return false,
    }
    chars.all(|character| character == '_' || character.is_ascii_alphanumeric())
}
fn variable_identifier(value: &str) -> bool {
    identifier(value) && !matches!(value, "true" | "false" | "null")
}
fn paren(value: String, child: Rendered, required: u8) -> String {
    if child.precedence < required {
        format!("({value})")
    } else {
        value
    }
}

fn render(
    exprs: &[Value],
    value: &Value,
    active: &mut Vec<usize>,
    depth: usize,
    work: &mut usize,
) -> Res<(String, Rendered)> {
    if depth > MAX_DEPTH {
        return expression_error("expression depth limit exceeded");
    }
    *work = work
        .checked_add(1)
        .ok_or_else(|| "expression work limit exceeded".to_owned())?;
    if *work > MAX_WORK {
        return expression_error("expression work limit exceeded");
    }
    if value.is_number() {
        let id = index(value, exprs)?;
        if active.contains(&id) {
            return expression_error("expression cycle detected");
        }
        active.push(id);
        let result = render(exprs, &exprs[id], active, depth + 1, work);
        active.pop();
        return result;
    }
    let object = value
        .as_object()
        .ok_or_else(|| "unknown expression shape".to_owned())?;
    if object.len() != 1 {
        return expression_error("unknown expression shape");
    }
    if let Some(name) = object.get("Var") {
        let name = name
            .as_str()
            .ok_or_else(|| "Var must be string".to_owned())?;
        if !variable_identifier(name) {
            return expression_error("Var must be identifier");
        }
        return Ok((name.to_owned(), Rendered { precedence: 9 }));
    }
    if let Some(literal) = object.get("Lit") {
        return serde_json::to_string(literal)
            .map(|text| (text, Rendered { precedence: 9 }))
            .map_err(|error| error.to_string());
    }
    if let Some(field) = object.get("Field") {
        let pair = field
            .as_array()
            .ok_or_else(|| "Field must be pair".to_owned())?;
        if pair.len() != 2 {
            return expression_error("Field must contain base and name");
        }
        let (base, bp) = render(exprs, &pair[0], active, depth + 1, work)?;
        let name = pair[1]
            .as_str()
            .ok_or_else(|| "Field name must be string".to_owned())?;
        let out = if identifier(name) {
            format!("{}.{}", paren(base, bp, 9), name)
        } else {
            format!("{}[{}]", paren(base, bp, 9), quoted(name)?)
        };
        return Ok((out, Rendered { precedence: 9 }));
    }
    if let Some(item) = object.get("Index") {
        let pair = item
            .as_array()
            .ok_or_else(|| "Index must be pair".to_owned())?;
        if pair.len() != 2 {
            return expression_error("Index must contain base and index");
        }
        let (base, bp) = render(exprs, &pair[0], active, depth + 1, work)?;
        let (idx, _) = render(exprs, &pair[1], active, depth + 1, work)?;
        return Ok((
            format!("{}[{idx}]", paren(base, bp, 9)),
            Rendered { precedence: 9 },
        ));
    }
    if let Some(unary) = object.get("Unary") {
        let pair = unary
            .as_array()
            .ok_or_else(|| "Unary must be pair".to_owned())?;
        if pair.len() != 2 {
            return expression_error("Unary must contain operator and argument");
        }
        let symbol = match pair[0]
            .as_str()
            .ok_or_else(|| "Unary operator must be string".to_owned())?
        {
            "Not" => "!",
            "Neg" => "-",
            _ => return expression_error("unsupported unary operator"),
        };
        let (arg, ap) = render(exprs, &pair[1], active, depth + 1, work)?;
        return Ok((
            format!("{symbol}{}", paren(arg, ap, 8)),
            Rendered { precedence: 8 },
        ));
    }
    if let Some(binary) = object.get("Binary") {
        let triple = binary
            .as_array()
            .ok_or_else(|| "Binary must be triple".to_owned())?;
        if triple.len() != 3 {
            return expression_error("Binary must contain operator and two arguments");
        }
        let op = triple[0]
            .as_str()
            .ok_or_else(|| "Binary operator must be string".to_owned())?;
        let level = precedence(op).ok_or_else(|| "unsupported binary operator".to_owned())?;
        let symbol = operator_symbol(op).ok_or_else(|| "unsupported binary operator".to_owned())?;
        let (left, lp) = render(exprs, &triple[1], active, depth + 1, work)?;
        let (right, rp) = render(exprs, &triple[2], active, depth + 1, work)?;
        let rr = level + 1;
        return Ok((
            format!(
                "{} {symbol} {}",
                paren(left, lp, level + 1),
                paren(right, rp, rr)
            ),
            Rendered { precedence: level },
        ));
    }
    if let Some(cond) = object.get("Cond") {
        let fields = cond
            .as_object()
            .ok_or_else(|| "Cond must be object".to_owned())?;
        if fields.len() != 3 {
            return expression_error("Cond must contain cond, then, and otherwise");
        }
        let (c, cp) = render(
            exprs,
            fields
                .get("cond")
                .ok_or_else(|| "Cond missing cond".to_owned())?,
            active,
            depth + 1,
            work,
        )?;
        let (t, tp) = render(
            exprs,
            fields
                .get("then")
                .ok_or_else(|| "Cond missing then".to_owned())?,
            active,
            depth + 1,
            work,
        )?;
        let (o, op) = render(
            exprs,
            fields
                .get("otherwise")
                .ok_or_else(|| "Cond missing otherwise".to_owned())?,
            active,
            depth + 1,
            work,
        )?;
        return Ok((
            format!(
                "{} ? {} : {}",
                paren(c, cp, 2),
                paren(t, tp, 1),
                paren(o, op, 1)
            ),
            Rendered { precedence: 1 },
        ));
    }
    if let Some(items) = object.get("Array") {
        let items = items
            .as_array()
            .ok_or_else(|| "Array must be array".to_owned())?;
        let mut out = Vec::with_capacity(items.len());
        for item in items {
            out.push(render(exprs, item, active, depth + 1, work)?.0);
        }
        return Ok((format!("[{}]", out.join(", ")), Rendered { precedence: 9 }));
    }
    if let Some(items) = object.get("Object") {
        let items = items
            .as_array()
            .ok_or_else(|| "Object must be array".to_owned())?;
        let mut out = Vec::with_capacity(items.len());
        for item in items {
            let pair = item
                .as_array()
                .ok_or_else(|| "Object field must be pair".to_owned())?;
            if pair.len() != 2 {
                return expression_error("Object field must contain key and value");
            }
            let key = pair[0]
                .as_str()
                .ok_or_else(|| "Object key must be string".to_owned())?;
            out.push(format!(
                "{}: {}",
                quoted(key)?,
                render(exprs, &pair[1], active, depth + 1, work)?.0
            ));
        }
        return Ok((
            format!("{{{}}}", out.join(", ")),
            Rendered { precedence: 9 },
        ));
    }
    if let Some(call) = object.get("Call") {
        let pair = call
            .as_array()
            .ok_or_else(|| "Call must be pair".to_owned())?;
        if pair.len() != 2 {
            return expression_error("Call must contain name and arguments");
        }
        let name = pair[0]
            .as_str()
            .ok_or_else(|| "Call name must be string".to_owned())?;
        if !identifier(name) {
            return expression_error("Call name must be identifier");
        }
        let args = pair[1]
            .as_array()
            .ok_or_else(|| "Call arguments must be array".to_owned())?;
        let mut out = Vec::with_capacity(args.len());
        for arg in args {
            out.push(render(exprs, arg, active, depth + 1, work)?.0);
        }
        return Ok((
            format!("{name}({})", out.join(", ")),
            Rendered { precedence: 9 },
        ));
    }
    expression_error("unknown expression shape")
}

pub(super) fn expression(exprs: &[Value], value: &Value) -> Res<String> {
    let (rendered, _) = render(exprs, value, &mut Vec::new(), 0, &mut 0)?;
    if rendered.len() > MAX_RENDER {
        expression_error("expression render limit exceeded")
    } else {
        Ok(rendered)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn rejects_literal_words_as_variables() {
        for name in ["true", "false", "null"] {
            let result = expression(&[], &json!({"Var": name}));
            assert!(result.is_err());
        }
    }

    #[test]
    fn preserves_literal_words_in_other_expression_positions() {
        assert_eq!(
            expression(&[], &json!({"Field": [{"Var": "input"}, "true"]})),
            Ok("input.true".to_owned())
        );
        assert_eq!(
            expression(&[], &json!({"Object": [["true", {"Lit": true}]]})),
            Ok("{\"true\": true}".to_owned())
        );
        assert_eq!(
            expression(&[], &json!({"Call": ["true", [{"Lit": null}]]})),
            Ok("true(null)".to_owned())
        );
    }

    #[test]
    fn renders_non_reserved_variables() {
        assert_eq!(
            expression(&[], &json!({"Var": "truth"})),
            Ok("truth".to_owned())
        );
    }
}

fn lower(exprs: &[Value], value: &Value, depth: usize) -> Res<Value> {
    if depth > MAX_DEPTH {
        return fail("configuration depth limit exceeded");
    }
    match value {
        Value::Array(values) => values
            .iter()
            .map(|item| lower(exprs, item, depth + 1))
            .collect::<Res<Vec<_>>>()
            .map(Value::Array),
        Value::Object(object) => {
            if object.len() == 1 && object.contains_key("$expr") {
                let source = expression(
                    exprs,
                    object
                        .get("$expr")
                        .ok_or_else(|| "missing $expr".to_owned())?,
                )?;
                return Ok(Value::String(format!("${{{{ {source} }}}}")));
            }
            let mut lowered = Map::with_capacity(object.len());
            for (key, item) in object {
                lowered.insert(key.as_str().to_owned(), lower(exprs, item, depth + 1)?);
            }
            Ok(Value::Object(lowered))
        }
        Value::Null => Ok(Value::Null),
        Value::Bool(value) => Ok(Value::Bool(*value)),
        Value::String(value) => Ok(Value::String(value.as_str().to_owned())),
        Value::Number(value) => Ok(Value::Number(value.to_owned())),
    }
}
pub(super) fn config(exprs: &[Value], value: &Value) -> Res<Value> {
    lower(exprs, value, 0)
}
