use scarlett_flow::expr::parse;
use scarlett_flow::program::Program;
use serde_json::Value;
use std::collections::BTreeMap;
use std::env;
use std::fs::File;
use std::io::{BufRead, BufReader};

const SUPPORTED: &[&str] = &[
    "always",
    "never",
    "success",
    "partial_success",
    "full_success",
    "failure",
    "skipped",
    "cancelled",
    "timed_out",
    "not",
    "len",
    "to_string",
    "normalize_label",
    "split",
    "sort_by_key",
    "pluck",
    "default",
    "get",
    "contains",
    "index_of",
    "matches",
    "concat",
];
const MAX_MISMATCHES: usize = 12;

fn supported(name: &str) -> bool {
    SUPPORTED.contains(&name)
}
fn explicitly_excluded(name: &str) -> bool {
    name.starts_with("loose_")
        || matches!(
            name,
            "cartesian"
                | "contains_ci"
                | "ends_with"
                | "extend_where"
                | "format"
                | "from_json"
                | "get_ci"
                | "join"
                | "keys"
                | "omit"
                | "pluck_present"
                | "reject_where"
                | "starts_with"
                | "to_json"
                | "values"
        )
}
fn source_function(source: &str) -> Option<&str> {
    let source = source.trim();
    let source = source
        .strip_prefix("${{")
        .map_or(source, |s| s.strip_suffix("}}").unwrap_or(s))
        .trim();
    let end = source.find('(')?;
    let name = source[..end].trim();
    (!name.is_empty() && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_'))
        .then_some(name)
}
fn error_kind(error: &str) -> &'static str {
    if error.contains("invalid pattern") {
        "pattern"
    } else if error.contains("unknown function") {
        "unknown_function"
    } else if error.contains("expects") || error.contains("requires") {
        "type"
    } else if error.contains("out of bounds") {
        "bounds"
    } else if error.contains("empty expression") || error.contains("unterminated") {
        "parse"
    } else {
        "runtime"
    }
}
fn field<'a>(o: &'a serde_json::Map<String, Value>, n: &str) -> Result<&'a Value, String> {
    o.get(n).ok_or_else(|| format!("missing {n}"))
}
fn parse_case(line: &str) -> Result<(String, String, String, Value, Value), String> {
    let mut root: Value = serde_json::from_str(line).map_err(|_| "invalid json".to_owned())?;
    let o = root
        .as_object_mut()
        .ok_or_else(|| "case must be an object".to_owned())?;
    if o.len() != 5
        || !o.contains_key("id")
        || !o.contains_key("family")
        || !o.contains_key("kind")
        || !o.contains_key("input")
        || !o.contains_key("expected")
    {
        return Err("invalid case shape".into());
    }
    let id = field(o, "id")?
        .as_str()
        .ok_or_else(|| "id must be text".to_owned())?
        .to_owned();
    if field(o, "kind")?.as_str() != Some("expr") {
        return Err("kind must be expr".into());
    }
    let input = o
        .get_mut("input")
        .and_then(Value::as_object_mut)
        .ok_or_else(|| "input must be an object".to_owned())?;
    let declared = input
        .get("function")
        .and_then(Value::as_str)
        .map(str::to_owned);
    let (source, context) = if input.contains_key("source") {
        if (declared.is_some() && input.len() != 4) || (declared.is_none() && input.len() != 2) {
            return Err("invalid input shape".into());
        }
        if !input.contains_key("context") {
            return Err("missing context".into());
        }
        let mut source = field(input, "source")?
            .as_str()
            .ok_or_else(|| "source must be text".to_owned())?
            .to_owned();
        if let Some(args) = input.get("args").and_then(Value::as_array) {
            for (index, _) in args.iter().enumerate() {
                let needle = format!("arg{index}");
                let replacement = format!("params[{index}]");
                let mut out = String::with_capacity(source.len());
                let chars: Vec<char> = source.chars().collect();
                let mut i = 0;
                while i < chars.len() {
                    if chars[i].is_ascii_alphabetic() || chars[i] == '_' {
                        let start = i;
                        i += 1;
                        while i < chars.len()
                            && (chars[i].is_ascii_alphanumeric() || chars[i] == '_')
                        {
                            i += 1;
                        }
                        let token: String = chars[start..i].iter().collect();
                        out.push_str(if token == needle {
                            &replacement
                        } else {
                            &token
                        });
                    } else {
                        out.push(chars[i]);
                        i += 1;
                    }
                }
                source = out;
            }
        }
        if declared.is_some() && !field(input, "args")?.is_array()
            || !field(input, "context")?.is_object()
        {
            return Err("invalid input values".into());
        }
        let mut context = input
            .remove("context")
            .ok_or_else(|| "missing context".to_owned())?;
        let mut context = if let Some(statics) = context
            .as_object_mut()
            .and_then(|object| object.remove("statics"))
        {
            let mut flat = match statics {
                Value::Object(object) => object,
                _ => return Err("statics must be object".to_owned()),
            };
            if let Some(token) = context
                .as_object_mut()
                .and_then(|object| object.remove("token"))
            {
                flat.insert("token".into(), token);
            }
            Value::Object(flat)
        } else {
            context
        };
        if let Some(args) = input.remove("args") {
            context
                .as_object_mut()
                .ok_or_else(|| "context must be object".to_owned())?
                .insert("params".into(), args);
        }
        (source, context)
    } else {
        if input.len() != 2 || !input.contains_key("args") {
            return Err("invalid input shape".into());
        }
        let args = input
            .get("args")
            .and_then(Value::as_array)
            .ok_or_else(|| "args must be a list".to_owned())?;
        let helper = declared
            .as_deref()
            .ok_or_else(|| "missing function".to_owned())?;
        let source = format!(
            "{}({})",
            helper,
            (0..args.len())
                .map(|i| format!("params[{i}]"))
                .collect::<Vec<_>>()
                .join(",")
        );
        if source_function(&source) != Some(helper) {
            return Err("invalid pinned helper source".into());
        }
        (source, serde_json::json!({ "params": args }))
    };
    let function =
        declared.unwrap_or_else(|| source_function(&source).unwrap_or_default().to_owned());
    if function.is_empty() || source_function(&source) != Some(function.as_str()) {
        return Err("source function does not match declared function".into());
    }
    let expected = o
        .remove("expected")
        .ok_or_else(|| "missing expected".to_owned())?;
    let e = expected
        .as_object()
        .ok_or_else(|| "expected must be an object".to_owned())?;
    if e.len() != 1 || (!e.contains_key("value") && !e.contains_key("error_category")) {
        return Err("invalid expected shape".into());
    }
    if let Some(category) = e.get("error_category") {
        if category.as_str().is_none() {
            return Err("error_category must be text".into());
        }
    }
    Ok((id, function, source, context, expected))
}
fn main() -> Result<(), String> {
    let mut a = env::args();
    let _ = a.next();
    let path = a
        .next()
        .ok_or_else(|| "usage: shared_expr <path>".to_owned())?;
    if a.next().is_some() {
        return Err("usage: shared_expr <path>".into());
    }
    let reader = BufReader::new(File::open(path).map_err(|_| "cannot open input".to_owned())?);
    let mut totals = BTreeMap::<String, (usize, usize)>::new();
    let mut excluded = BTreeMap::<String, usize>::new();
    let mut mismatches = Vec::new();
    let mut coverage = 0;
    for (line_no, line) in reader.lines().enumerate() {
        let line = line.map_err(|_| "cannot read input".to_owned())?;
        if line.trim().is_empty() {
            return Err(format!("line {}: invalid shape", line_no + 1));
        }
        let (id, function, source, context, expected) =
            parse_case(&line).map_err(|e| format!("line {}: {e}", line_no + 1))?;
        if !supported(&function) {
            if !explicitly_excluded(&function) {
                return Err(format!(
                    "line {}: unsupported function {function}",
                    line_no + 1
                ));
            }
            *excluded.entry(function).or_default() += 1;
            continue;
        }
        let actual = parse(&source).and_then(|e| Program::compile(&e)?.evaluate(&context));
        coverage += 1;
        let ok = match (
            actual,
            expected.get("value"),
            expected.get("error_category").and_then(Value::as_str),
        ) {
            (Ok(v), Some(w), _) => v == *w,
            (Err(e), _, Some(k)) => error_kind(&e) == k,
            _ => false,
        };
        if !ok && mismatches.len() < MAX_MISMATCHES {
            mismatches.push(format!(
                "line {} id {} symbol {}",
                line_no + 1,
                id,
                function
            ));
        }
        let t = totals.entry(function).or_default();
        if ok {
            t.0 += 1;
        } else {
            t.1 += 1;
        }
    }
    if coverage == 0 {
        return Err("no in-scope coverage".into());
    }
    for (n, (m, f)) in totals {
        println!("{n}: {m} matched, {f} mismatched");
    }
    for (n, c) in excluded {
        println!("excluded {n}: {c}");
    }
    if !mismatches.is_empty() {
        println!("mismatches:\n{}", mismatches.join("\n"));
        return Err("expression conformance mismatch".into());
    }
    Ok(())
}
