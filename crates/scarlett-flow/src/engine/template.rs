use super::{env, ErrorKind, State};
use serde_json::{Map, Value};
use std::io::{self, Write};
const MAX_TEMPLATE_DEPTH: usize = 64;
const MAX_JSON_DEPTH: usize = 64;
const MAX_OUTPUT_BYTES: usize = 256 * 1024;

pub(super) fn render(
    state: &State,
    node: &crate::graph::Node,
    context: &env::Context<'_>,
) -> Result<Value, ErrorKind> {
    let mut budget = Budget::default();
    render_at(state, node, &node.config, context, 0, &mut budget)
}

fn render_at(
    state: &State,
    node: &crate::graph::Node,
    value: &Value,
    context: &env::Context<'_>,
    depth: usize,
    budget: &mut Budget,
) -> Result<Value, ErrorKind> {
    if depth > MAX_TEMPLATE_DEPTH {
        return Err(ErrorKind::Evaluation);
    }
    match value {
        Value::String(source) => render_string(state, source, context, depth, budget),
        Value::Array(values) => {
            budget.add(1)?;
            let mut rendered = Vec::with_capacity(values.len());
            let child_depth = depth.checked_add(1).ok_or(ErrorKind::Evaluation)?;
            for item in values {
                if !rendered.is_empty() {
                    budget.add(1)?;
                }
                rendered.push(render_at(state, node, item, context, child_depth, budget)?);
            }
            budget.add(1)?;
            Ok(Value::Array(rendered))
        }
        Value::Object(values) => {
            if values.len() == 1 && values.get("$secret").is_some_and(Value::is_string) {
                validate_result_depth(value, depth)?;
                let secret = values.get("$secret").ok_or(ErrorKind::Evaluation)?;
                let secret = match secret {
                    Value::String(value) => Value::String(value.to_owned()),
                    _ => return Err(ErrorKind::Evaluation),
                };
                let result = Value::Object(Map::from_iter([("$secret".to_owned(), secret)]));
                add_serialized(budget, &result)?;
                return Ok(result);
            }
            budget.add(1)?;
            let mut rendered = Map::with_capacity(values.len());
            let child_depth = depth.checked_add(1).ok_or(ErrorKind::Evaluation)?;
            for (key, item) in values {
                if !rendered.is_empty() {
                    budget.add(1)?;
                }
                add_json_string(budget, key)?;
                budget.add(1)?;
                let value = if depth == 0 && node.literal_setting(key) {
                    add_serialized(budget, item)?;
                    item.to_owned()
                } else {
                    render_at(state, node, item, context, child_depth, budget)?
                };
                rendered.insert(key.to_owned(), value);
            }
            budget.add(1)?;
            Ok(Value::Object(rendered))
        }
        Value::Null => {
            let result = Value::Null;
            add_serialized(budget, &result)?;
            Ok(result)
        }
        Value::Bool(value) => {
            let result = Value::Bool(*value);
            add_serialized(budget, &result)?;
            Ok(result)
        }
        Value::Number(value) => {
            let bytes = serde_json::to_vec(value).map_err(|_| ErrorKind::Evaluation)?;
            let result = serde_json::from_slice(&bytes).map_err(|_| ErrorKind::Evaluation)?;
            add_serialized(budget, &result)?;
            Ok(result)
        }
    }
}

fn render_string(
    state: &State,
    source: &str,
    context: &env::Context<'_>,
    depth: usize,
    budget: &mut Budget,
) -> Result<Value, ErrorKind> {
    if !source
        .bytes()
        .any(|byte| matches!(byte, b'$' | b'}' | b'\\'))
    {
        budget.add(serialized_string_len(source)?)?;
        return Ok(Value::String(source.to_owned()));
    }
    let bytes = source.as_bytes();
    if source.starts_with("${{") {
        if let Some(end) = expression_end(bytes, 3) {
            if end == bytes.len() {
                let result = env::eval(state, &source[..end], context)?;
                validate_result_depth(&result, depth)?;
                let serialized_size = serialized_len(&result)?;
                budget.add(serialized_size)?;
                return Ok(result);
            }
        }
    }
    let mut output = RenderedString::new();
    let mut cursor = 0usize;
    while cursor < bytes.len() {
        if bytes[cursor] == b'\\' {
            if bytes.get(cursor + 1) == Some(&b'$') && bytes.get(cursor + 2) == Some(&b'{') {
                output.push("${")?;
                cursor += 3;
            } else if bytes.get(cursor + 1) == Some(&b'}') && bytes.get(cursor + 2) == Some(&b'}') {
                output.push("}}")?;
                cursor += 3;
            } else {
                let next = cursor
                    .checked_add(1)
                    .and_then(|index| {
                        source[index..]
                            .chars()
                            .next()
                            .map(|ch| index + ch.len_utf8())
                    })
                    .ok_or(ErrorKind::Evaluation)?;
                output.push(&source[cursor..next])?;
                cursor = next;
            }
        } else if bytes.get(cursor..cursor + 3) == Some(&b"${{"[..]) {
            let end = expression_end(bytes, cursor + 3).ok_or(ErrorKind::Evaluation)?;
            let value = env::eval(state, &source[cursor..end], context)?;
            append_display(&mut output, &value)?;
            cursor = end;
        } else if bytes.get(cursor..cursor + 2) == Some(b"}}") {
            return Err(ErrorKind::Evaluation);
        } else {
            let next = source[cursor..]
                .chars()
                .next()
                .map(|ch| cursor + ch.len_utf8())
                .ok_or(ErrorKind::Evaluation)?;
            output.push(&source[cursor..next])?;
            cursor = next;
        }
    }
    let result = output.finish()?;
    budget.add(serialized_string_len(&result)?)?;
    Ok(Value::String(result))
}

fn validate_result_depth(value: &Value, base_depth: usize) -> Result<(), ErrorKind> {
    let nested = json_nesting(value)?;
    if base_depth
        .checked_add(nested)
        .is_none_or(|depth| depth > MAX_JSON_DEPTH)
    {
        return Err(ErrorKind::Evaluation);
    }
    Ok(())
}

fn json_nesting(value: &Value) -> Result<usize, ErrorKind> {
    let mut pending = vec![(value, 0usize)];
    let mut deepest = 0usize;
    while let Some((current, depth)) = pending.pop() {
        deepest = deepest.max(depth);
        let child_depth = match current {
            Value::Array(_) | Value::Object(_) => {
                depth.checked_add(1).ok_or(ErrorKind::Evaluation)?
            }
            Value::Null | Value::Bool(_) | Value::Number(_) | Value::String(_) => continue,
        };
        match current {
            Value::Array(values) => pending.extend(values.iter().map(|item| (item, child_depth))),
            Value::Object(values) => {
                pending.extend(values.values().map(|item| (item, child_depth)))
            }
            Value::Null | Value::Bool(_) | Value::Number(_) | Value::String(_) => {}
        }
    }
    Ok(deepest)
}

fn append_display(output: &mut RenderedString, value: &Value) -> Result<(), ErrorKind> {
    match value {
        Value::Null => Ok(()),
        Value::String(value) => output.push(value),
        Value::Bool(value) => output.push(if *value { "true" } else { "false" }),
        Value::Number(value) => output.push(&value.to_string()),
        Value::Array(_) | Value::Object(_) => {
            let mut writer = DisplayWriter { output };
            serde_json::to_writer(&mut writer, value).map_err(|_| ErrorKind::Evaluation)
        }
    }
}

fn expression_end(bytes: &[u8], mut cursor: usize) -> Option<usize> {
    let mut nested = 0usize;
    let mut quote = None;
    while cursor < bytes.len() {
        let byte = bytes[cursor];
        if byte == b'\\' {
            cursor = cursor.checked_add(2)?;
            continue;
        }
        if let Some(mark) = quote {
            if byte == mark {
                quote = None;
            }
            cursor += 1;
            continue;
        }
        if byte == b'\'' || byte == b'"' {
            quote = Some(byte);
        } else if byte == b'{' {
            nested = nested.checked_add(1)?;
        } else if byte == b'}' {
            if nested > 0 {
                nested -= 1;
            } else if bytes.get(cursor + 1) == Some(&b'}') {
                return Some(cursor + 2);
            }
        }
        cursor += 1;
    }
    None
}

#[derive(Default)]
struct Budget {
    used: usize,
}

impl Budget {
    fn add(&mut self, amount: usize) -> Result<(), ErrorKind> {
        self.used = self
            .used
            .checked_add(amount)
            .filter(|size| *size <= MAX_OUTPUT_BYTES)
            .ok_or(ErrorKind::Evaluation)?;
        Ok(())
    }
}

struct CountingWriter {
    size: usize,
}

impl Write for CountingWriter {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.size = self
            .size
            .checked_add(bytes.len())
            .ok_or_else(|| io::Error::other("size overflow"))?;
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

fn serialized_len(value: &Value) -> Result<usize, ErrorKind> {
    let mut writer = CountingWriter { size: 0 };
    serde_json::to_writer(&mut writer, value).map_err(|_| ErrorKind::Evaluation)?;
    Ok(writer.size)
}

fn add_serialized(budget: &mut Budget, value: &Value) -> Result<(), ErrorKind> {
    budget.add(serialized_len(value)?)
}

fn add_json_string(budget: &mut Budget, value: &str) -> Result<(), ErrorKind> {
    budget.add(serialized_string_len(value)?)
}

fn serialized_string_len(value: &str) -> Result<usize, ErrorKind> {
    let mut writer = CountingWriter { size: 0 };
    serde_json::to_writer(&mut writer, value).map_err(|_| ErrorKind::Evaluation)?;
    Ok(writer.size)
}

struct RenderedString {
    value: String,
    serialized_size: usize,
}

impl RenderedString {
    fn new() -> Self {
        Self {
            value: String::new(),
            serialized_size: 2,
        }
    }

    fn push(&mut self, value: &str) -> Result<(), ErrorKind> {
        let fragment = serialized_string_len(value)?
            .checked_sub(2)
            .ok_or(ErrorKind::Evaluation)?;
        self.serialized_size = self
            .serialized_size
            .checked_add(fragment)
            .filter(|size| *size <= MAX_OUTPUT_BYTES)
            .ok_or(ErrorKind::Evaluation)?;
        self.value.push_str(value);
        Ok(())
    }

    fn finish(self) -> Result<String, ErrorKind> {
        Ok(self.value)
    }
}

struct DisplayWriter<'a> {
    output: &'a mut RenderedString,
}

impl Write for DisplayWriter<'_> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        let text = std::str::from_utf8(bytes)
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "invalid utf8"))?;
        self.output
            .push(text)
            .map_err(|_| io::Error::other("output limit exceeded"))?;
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::{render_at, Budget, ErrorKind, MAX_TEMPLATE_DEPTH};
    use crate::check::check;
    use crate::engine::{start, State, Token};
    use crate::graph::{Graph, Node};
    use crate::ids::{EdgeId, FiringId, NodeId};
    use std::rc::Rc;
    use serde_json::{json, Value};

    fn nested_value(levels: usize) -> Value {
        let mut value = Value::Null;
        for index in (0..levels).rev() {
            value = json!({format!("level{index}"): value});
        }
        value
    }

    fn context_for(value: Value) -> Option<(&'static State, super::env::Context<'static>)> {
        let mut graph = Graph::default();
        let mut entry = Node::new("entry");
        entry.config = Rc::new(json!({"template": "${{ input }}"}));
        graph.nodes.push(entry);
        graph.entries.push(NodeId::new(0));
        let checked = match check(graph) {
            Ok(graph) => graph,
            Err(_) => return None,
        };
        let state = Box::leak(Box::new(start(checked)));
        let token = Token {
            edge: EdgeId::new(0),
            from: FiringId::new(1),
            generation: 0,
            payload: Rc::new(value),
        };
        let tokens = Box::leak(vec![token].into_boxed_slice());
        let context = super::env::inputs(state, NodeId::new(0), 0, tokens, 0);
        Some((state, context))
    }
    #[test]
    fn exact_nested_interpolation_uses_parent_depth() {
        let expected = nested_value(7);
        let Some((state, context)) = context_for(nested_value(7)) else {
            assert!(false, "valid graph rejected");
            return;
        };
        let source = Value::String("${{ input }}".to_owned());
        let mut budget = Budget::default();
        let node = &state.live().graph().nodes[0];
        let result = match render_at(
            state,
            node,
            &source,
            &context,
            MAX_TEMPLATE_DEPTH - 7,
            &mut budget,
        ) {
            Ok(value) => value,
            Err(_) => {
                assert!(false, "boundary depth rejected");
                return;
            }
        };
        assert_eq!(result, expected);
        let mut budget = Budget::default();
        assert_eq!(
            render_at(
                state,
                node,
                &source,
                &context,
                MAX_TEMPLATE_DEPTH - 6,
                &mut budget
            ),
            Err(ErrorKind::Evaluation)
        );
        assert_eq!(
            render_at(
                state,
                node,
                &json!({"$secret": "**redacted**"}),
                &context,
                MAX_TEMPLATE_DEPTH - 1,
                &mut Budget::default()
            ),
            Ok(json!({"$secret": "**redacted**"})),
        );
        assert_eq!(
            render_at(
                state,
                node,
                &json!({"$secret": "**redacted**"}),
                &context,
                MAX_TEMPLATE_DEPTH,
                &mut Budget::default()
            ),
            Err(ErrorKind::Evaluation),
        );
    }
}
