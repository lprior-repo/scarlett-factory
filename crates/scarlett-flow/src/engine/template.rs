use super::{ErrorKind, State, env};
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

struct RenderContext<'a, 'b> {
    state: &'a State,
    node: &'a crate::graph::Node,
    context: &'a env::Context<'b>,
}

struct Workspace<'a, 'b> {
    pending: Vec<Work<'a>>,
    results: Vec<Value>,
    budget: &'b mut Budget,
}

enum Work<'a> {
    Render {
        value: &'a Value,
        depth: usize,
        literal: bool,
    },
    FinishArray {
        len: usize,
    },
    FinishObject {
        keys: Vec<String>,
    },
}

fn render_at(
    state: &State,
    node: &crate::graph::Node,
    value: &Value,
    context: &env::Context<'_>,
    depth: usize,
    budget: &mut Budget,
) -> Result<Value, ErrorKind> {
    assert!(depth <= MAX_TEMPLATE_DEPTH);
    assert!(budget.used <= MAX_OUTPUT_BYTES);
    let render = RenderContext {
        state,
        node,
        context,
    };
    let mut workspace = Workspace {
        pending: vec![Work::Render {
            value,
            depth,
            literal: false,
        }],
        results: Vec::new(),
        budget,
    };
    let mut steps = 0usize;
    while let Some(work) = workspace.pending.pop() {
        steps = steps.checked_add(1).ok_or(ErrorKind::Evaluation)?;
        assert!(steps <= MAX_OUTPUT_BYTES);
        match work {
            Work::Render {
                value: current,
                depth: current_depth,
                literal,
            } => render_value(&render, current, current_depth, literal, &mut workspace)?,
            Work::FinishArray { len } => {
                let value = finish_array(&mut workspace.results, len)?;
                push_result(&mut workspace, value)?
            }
            Work::FinishObject { keys } => {
                let value = finish_object(&mut workspace.results, keys)?;
                push_result(&mut workspace, value)?
            }
        }
        assert!(workspace.pending.len() <= MAX_OUTPUT_BYTES);
        assert!(workspace.results.len() <= MAX_OUTPUT_BYTES);
    }
    assert!(workspace.pending.is_empty());
    assert_eq!(workspace.results.len(), 1);
    let result = workspace.results.pop().ok_or(ErrorKind::Evaluation)?;
    assert!(workspace.budget.used <= MAX_OUTPUT_BYTES);
    Ok(result)
}

fn render_value<'a>(
    render: &RenderContext<'_, '_>,
    value: &'a Value,
    depth: usize,
    literal: bool,
    workspace: &mut Workspace<'a, '_>,
) -> Result<(), ErrorKind> {
    assert!(depth <= MAX_TEMPLATE_DEPTH);
    assert!(workspace.budget.used <= MAX_OUTPUT_BYTES);
    if literal {
        let result = value.clone();
        add_serialized(workspace.budget, &result)?;
        push_result(workspace, result)?;
        return Ok(());
    }
    match value {
        Value::String(source) => {
            let result = render_string(
                render.state,
                source,
                render.context,
                depth,
                workspace.budget,
            )?;
            push_result(workspace, result)?;
        }
        Value::Array(values) => schedule_array(render, values, depth, workspace)?,
        Value::Object(values) => {
            if values.len() == 1
                && let Some(secret) = values.get("$secret")
                && let Some(secret_text) = secret_string(secret)
            {
                validate_result_depth(value, depth)?;
                let secret_value = Value::String(secret_text.to_owned());
                let result = Value::Object(Map::from_iter([("$secret".to_owned(), secret_value)]));
                add_serialized(workspace.budget, &result)?;
                push_result(workspace, result)?;
                return Ok(());
            }
            schedule_object(render, values, depth, workspace)?;
        }
        Value::Null => push_scalar(workspace, Value::Null)?,
        Value::Bool(flag) => push_scalar(workspace, Value::Bool(*flag))?,
        Value::Number(number) => push_scalar(workspace, number_value(number)?)?,
    }
    assert!(depth <= MAX_TEMPLATE_DEPTH);
    assert!(workspace.budget.used <= MAX_OUTPUT_BYTES);
    Ok(())
}

fn schedule_array<'a>(
    render: &RenderContext<'_, '_>,
    values: &'a [Value],
    depth: usize,
    workspace: &mut Workspace<'a, '_>,
) -> Result<(), ErrorKind> {
    assert!(depth < MAX_TEMPLATE_DEPTH);
    assert!(workspace.budget.used <= MAX_OUTPUT_BYTES);
    let child_depth = depth.checked_add(1).ok_or(ErrorKind::Evaluation)?;
    assert!(child_depth <= MAX_TEMPLATE_DEPTH);
    workspace.budget.add(1)?;
    let mut separator_remaining = if values.is_empty() {
        0
    } else {
        values.len().checked_sub(1).ok_or(ErrorKind::Evaluation)?
    };
    while separator_remaining > 0 {
        assert!(separator_remaining <= values.len());
        workspace.budget.add(1)?;
        separator_remaining = separator_remaining
            .checked_sub(1)
            .ok_or(ErrorKind::Evaluation)?;
    }
    assert_eq!(separator_remaining, 0);
    workspace.budget.add(1)?;
    push_work(workspace, Work::FinishArray { len: values.len() })?;
    let mut remaining = values.len();
    let mut items = values.iter().rev();
    while remaining > 0 {
        assert!(remaining <= values.len());
        let item = items.next().ok_or(ErrorKind::Evaluation)?;
        push_work(
            workspace,
            Work::Render {
                value: item,
                depth: child_depth,
                literal: false,
            },
        )?;
        remaining = remaining.checked_sub(1).ok_or(ErrorKind::Evaluation)?;
    }
    assert_eq!(remaining, 0);
    assert!(items.next().is_none());
    let _ = render;
    Ok(())
}

fn schedule_object<'a>(
    render: &RenderContext<'_, '_>,
    values: &'a Map<String, Value>,
    depth: usize,
    workspace: &mut Workspace<'a, '_>,
) -> Result<(), ErrorKind> {
    assert!(depth < MAX_TEMPLATE_DEPTH);
    assert!(workspace.budget.used <= MAX_OUTPUT_BYTES);
    let child_depth = depth.checked_add(1).ok_or(ErrorKind::Evaluation)?;
    assert!(child_depth <= MAX_TEMPLATE_DEPTH);
    let mut keys = Vec::with_capacity(values.len());
    let mut key_iter = values.keys();
    let mut remaining = values.len();
    while remaining > 0 {
        assert!(remaining <= values.len());
        let key = key_iter.next().ok_or(ErrorKind::Evaluation)?;
        keys.push(key.to_owned());
        remaining = remaining.checked_sub(1).ok_or(ErrorKind::Evaluation)?;
    }
    assert_eq!(remaining, 0);
    assert!(key_iter.next().is_none());
    workspace.budget.add(1)?;
    let mut separator_remaining = if values.is_empty() {
        0
    } else {
        values.len().checked_sub(1).ok_or(ErrorKind::Evaluation)?
    };
    while separator_remaining > 0 {
        assert!(separator_remaining <= values.len());
        workspace.budget.add(1)?;
        separator_remaining = separator_remaining
            .checked_sub(1)
            .ok_or(ErrorKind::Evaluation)?;
    }
    assert_eq!(separator_remaining, 0);
    let mut key_budget_iter = keys.iter();
    let mut key_budget_remaining = keys.len();
    while key_budget_remaining > 0 {
        assert!(key_budget_remaining <= keys.len());
        let key = key_budget_iter.next().ok_or(ErrorKind::Evaluation)?;
        add_json_string(workspace.budget, key)?;
        workspace.budget.add(1)?;
        key_budget_remaining = key_budget_remaining
            .checked_sub(1)
            .ok_or(ErrorKind::Evaluation)?;
    }
    assert_eq!(key_budget_remaining, 0);
    assert!(key_budget_iter.next().is_none());
    workspace.budget.add(1)?;
    push_work(workspace, Work::FinishObject { keys })?;
    let mut remaining = values.len();
    let mut items = values.iter().rev();
    while remaining > 0 {
        assert!(remaining <= values.len());
        let (key, item) = items.next().ok_or(ErrorKind::Evaluation)?;
        let literal = depth == 0 && render.node.literal_setting(key);
        push_work(
            workspace,
            Work::Render {
                value: item,
                depth: child_depth,
                literal,
            },
        )?;
        remaining = remaining.checked_sub(1).ok_or(ErrorKind::Evaluation)?;
    }
    assert_eq!(remaining, 0);
    assert!(items.next().is_none());
    Ok(())
}

fn finish_array(results: &mut Vec<Value>, len: usize) -> Result<Value, ErrorKind> {
    assert!(results.len() >= len);
    assert!(len <= MAX_OUTPUT_BYTES);
    let start = results
        .len()
        .checked_sub(len)
        .ok_or(ErrorKind::Evaluation)?;
    let rendered = results.split_off(start);
    assert_eq!(rendered.len(), len);
    assert!(rendered.len() <= MAX_OUTPUT_BYTES);
    Ok(Value::Array(rendered))
}

fn finish_object(results: &mut Vec<Value>, keys: Vec<String>) -> Result<Value, ErrorKind> {
    assert!(results.len() >= keys.len());
    assert!(keys.len() <= MAX_OUTPUT_BYTES);
    let count = keys.len();
    let start = results
        .len()
        .checked_sub(count)
        .ok_or(ErrorKind::Evaluation)?;
    let rendered = results.split_off(start);
    assert_eq!(rendered.len(), count);
    let mut rendered_map = Map::with_capacity(count);
    let mut key_iter = keys.into_iter();
    let mut value_iter = rendered.into_iter();
    let mut remaining = count;
    while remaining > 0 {
        assert!(remaining <= count);
        let key = key_iter.next().ok_or(ErrorKind::Evaluation)?;
        let value = value_iter.next().ok_or(ErrorKind::Evaluation)?;
        rendered_map.insert(key, value);
        remaining = remaining.checked_sub(1).ok_or(ErrorKind::Evaluation)?;
    }
    assert_eq!(remaining, 0);
    assert!(key_iter.next().is_none());
    assert!(value_iter.next().is_none());
    Ok(Value::Object(rendered_map))
}

fn push_work<'a>(workspace: &mut Workspace<'a, '_>, work: Work<'a>) -> Result<(), ErrorKind> {
    assert!(workspace.pending.len() <= MAX_OUTPUT_BYTES);
    let new_len = workspace
        .pending
        .len()
        .checked_add(1)
        .ok_or(ErrorKind::Evaluation)?;
    assert!(new_len <= MAX_OUTPUT_BYTES);
    workspace
        .pending
        .try_reserve(1)
        .map_err(|_| ErrorKind::Evaluation)?;
    workspace.pending.push(work);
    assert_eq!(workspace.pending.len(), new_len);
    assert!(workspace.pending.len() <= MAX_OUTPUT_BYTES);
    Ok(())
}

fn push_result(workspace: &mut Workspace<'_, '_>, value: Value) -> Result<(), ErrorKind> {
    assert!(workspace.results.len() <= MAX_OUTPUT_BYTES);
    let new_len = workspace
        .results
        .len()
        .checked_add(1)
        .ok_or(ErrorKind::Evaluation)?;
    assert!(new_len <= MAX_OUTPUT_BYTES);
    workspace
        .results
        .try_reserve(1)
        .map_err(|_| ErrorKind::Evaluation)?;
    workspace.results.push(value);
    assert_eq!(workspace.results.len(), new_len);
    assert!(workspace.results.len() <= MAX_OUTPUT_BYTES);
    Ok(())
}

fn push_scalar(workspace: &mut Workspace<'_, '_>, value: Value) -> Result<(), ErrorKind> {
    assert!(workspace.budget.used <= MAX_OUTPUT_BYTES);
    add_serialized(workspace.budget, &value)?;
    push_result(workspace, value)
}

fn number_value(number: &serde_json::Number) -> Result<Value, ErrorKind> {
    let bytes = serde_json::to_vec(number).map_err(|_| ErrorKind::Evaluation)?;
    let result = serde_json::from_slice::<Value>(&bytes).map_err(|_| ErrorKind::Evaluation)?;
    assert!(bytes.len() <= MAX_OUTPUT_BYTES);
    assert!(result.is_number());
    Ok(result)
}

fn secret_string(value: &Value) -> Option<&str> {
    match value {
        Value::String(text) => Some(text),
        _ => None,
    }
}

fn render_string(
    state: &State,
    source: &str,
    context: &env::Context<'_>,
    depth: usize,
    budget: &mut Budget,
) -> Result<Value, ErrorKind> {
    assert!(depth <= MAX_TEMPLATE_DEPTH);
    assert!(budget.used <= MAX_OUTPUT_BYTES);
    if !has_template_syntax(source) {
        budget.add(serialized_string_len(source)?)?;
        return Ok(Value::String(source.to_owned()));
    }
    let bytes = source.as_bytes();
    if source.starts_with("${{")
        && let Some(end) = expression_end(bytes, 3)
        && end == bytes.len()
    {
        let result = env::eval(
            state,
            source.get(..end).ok_or(ErrorKind::Evaluation)?,
            context,
        )?;
        validate_result_depth(&result, depth)?;
        let serialized_size = serialized_len(&result)?;
        budget.add(serialized_size)?;
        return Ok(result);
    }
    let mut output = RenderedString::new();
    let mut cursor = 0usize;
    let mut steps = 0usize;
    while cursor < bytes.len() {
        steps = steps.checked_add(1).ok_or(ErrorKind::Evaluation)?;
        assert!(steps <= bytes.len());
        assert!(cursor < bytes.len());
        if bytes_match(bytes, cursor, b"\\${") {
            output.push("${")?;
            cursor = cursor.checked_add(3).ok_or(ErrorKind::Evaluation)?;
        } else if bytes_match(bytes, cursor, b"\\}}") {
            output.push("}}")?;
            cursor = cursor.checked_add(3).ok_or(ErrorKind::Evaluation)?;
        } else if bytes_match(bytes, cursor, b"${{") {
            let start = cursor.checked_add(3).ok_or(ErrorKind::Evaluation)?;
            let end = expression_end(bytes, start).ok_or(ErrorKind::Evaluation)?;
            let value = env::eval(
                state,
                source.get(cursor..end).ok_or(ErrorKind::Evaluation)?,
                context,
            )?;
            append_display(&mut output, &value)?;
            cursor = end;
        } else if bytes_match(bytes, cursor, b"}}") {
            return Err(ErrorKind::Evaluation);
        } else {
            let next = next_char_index(source, cursor)?;
            output.push(source.get(cursor..next).ok_or(ErrorKind::Evaluation)?)?;
            cursor = next;
        }
    }
    assert_eq!(cursor, bytes.len());
    assert!(steps <= bytes.len());
    let result = output.finish()?;
    budget.add(serialized_string_len(&result)?)?;
    Ok(Value::String(result))
}

fn has_template_syntax(source: &str) -> bool {
    let bytes = source.as_bytes();
    let mut steps = 0usize;
    while steps < bytes.len() {
        assert!(steps < bytes.len());
        let byte = bytes.get(steps).ok_or(ErrorKind::Evaluation).unwrap_or(&0);
        if byte == &b'$' {
            return true;
        }
        if byte == &b'}' {
            return true;
        }
        if byte == &b'\\' {
            return true;
        }
        steps = steps.saturating_add(1);
    }
    assert_eq!(steps, bytes.len());
    false
}

fn bytes_match(bytes: &[u8], cursor: usize, expected: &[u8]) -> bool {
    let Some(end) = cursor.checked_add(expected.len()) else {
        return false;
    };
    bytes.get(cursor..end) == Some(expected)
}

fn next_char_index(source: &str, cursor: usize) -> Result<usize, ErrorKind> {
    let tail = source.get(cursor..).ok_or(ErrorKind::Evaluation)?;
    let ch = tail.chars().next().ok_or(ErrorKind::Evaluation)?;
    let next = cursor
        .checked_add(ch.len_utf8())
        .ok_or(ErrorKind::Evaluation)?;
    assert!(next > cursor);
    assert!(next <= source.len());
    Ok(next)
}

fn validate_result_depth(value: &Value, base_depth: usize) -> Result<(), ErrorKind> {
    assert!(base_depth <= MAX_TEMPLATE_DEPTH);
    let nested = json_nesting(value)?;
    assert!(nested <= MAX_JSON_DEPTH);
    let total = base_depth
        .checked_add(nested)
        .ok_or(ErrorKind::Evaluation)?;
    assert!(total >= base_depth);
    assert!(total.checked_sub(base_depth) == Some(nested));
    if total > MAX_JSON_DEPTH {
        return Err(ErrorKind::Evaluation);
    }
    Ok(())
}

fn json_nesting(value: &Value) -> Result<usize, ErrorKind> {
    let mut pending = vec![(value, 0usize)];
    let mut deepest = 0usize;
    let mut steps = 0usize;
    while let Some((current, depth)) = pending.pop() {
        steps = steps.checked_add(1).ok_or(ErrorKind::Evaluation)?;
        assert!(steps <= MAX_OUTPUT_BYTES);
        if depth > MAX_JSON_DEPTH {
            return Err(ErrorKind::Evaluation);
        }
        deepest = deepest.max(depth);
        match current {
            Value::Array(values) => self_extend(&mut pending, values.iter(), depth)?,
            Value::Object(values) => {
                self_extend(&mut pending, values.values(), depth)?;
            }
            Value::Null | Value::Bool(_) | Value::Number(_) | Value::String(_) => {}
        }
    }
    assert!(pending.is_empty());
    assert!(steps <= MAX_OUTPUT_BYTES);
    Ok(deepest)
}

fn self_extend<'a, I>(
    pending: &mut Vec<(&'a Value, usize)>,
    items: I,
    depth: usize,
) -> Result<(), ErrorKind>
where
    I: Iterator<Item = &'a Value>,
{
    let child_depth = depth.checked_add(1).ok_or(ErrorKind::Evaluation)?;
    if child_depth > MAX_JSON_DEPTH {
        return Err(ErrorKind::Evaluation);
    }
    let items: Vec<&Value> = items.collect();
    reserve_pending(pending, items.len())?;
    pending.extend(items.into_iter().map(|item| (item, child_depth)));
    Ok(())
}

fn reserve_pending(pending: &mut Vec<(&Value, usize)>, amount: usize) -> Result<(), ErrorKind> {
    assert!(pending.len() <= MAX_OUTPUT_BYTES);
    assert!(amount <= MAX_OUTPUT_BYTES);
    let new_len = pending
        .len()
        .checked_add(amount)
        .ok_or(ErrorKind::Evaluation)?;
    assert!(new_len <= MAX_OUTPUT_BYTES);
    pending
        .try_reserve(amount)
        .map_err(|_| ErrorKind::Evaluation)?;
    Ok(())
}

fn append_display(output: &mut RenderedString, value: &Value) -> Result<(), ErrorKind> {
    match value {
        Value::Null => Ok(()),
        Value::String(value) => output.push(value),
        Value::Bool(value) => output.push(if *value { "true" } else { "false" }),
        Value::Number(value) => output.push(&value.to_string()),
        Value::Array(_) => {
            let mut writer = DisplayWriter { output };
            serde_json::to_writer(&mut writer, value).map_err(|_| ErrorKind::Evaluation)
        }
        Value::Object(_) => {
            let mut writer = DisplayWriter { output };
            serde_json::to_writer(&mut writer, value).map_err(|_| ErrorKind::Evaluation)
        }
    }
}

fn expression_end(bytes: &[u8], mut cursor: usize) -> Option<usize> {
    let mut nested = 0usize;
    let mut quote = None;
    let mut steps = 0usize;
    while cursor < bytes.len() {
        steps = steps.checked_add(1)?;
        assert!(steps <= bytes.len());
        assert!(cursor < bytes.len());
        let byte = *bytes.get(cursor)?;
        if byte == b'\\' {
            cursor = cursor.checked_add(2)?;
            continue;
        }
        if let Some(mark) = quote {
            if byte == mark {
                quote = None;
            }
            cursor = cursor.checked_add(1)?;
            continue;
        }
        if byte == b'\'' || byte == b'"' {
            quote = Some(byte);
        } else if byte == b'{' {
            nested = nested.checked_add(1)?;
            assert!(nested <= MAX_OUTPUT_BYTES);
        } else if byte == b'}' && nested == 0 && bytes.get(cursor.checked_add(1)?) == Some(&b'}') {
            let end = cursor.checked_add(2)?;
            assert!(end <= bytes.len());
            assert!(steps <= bytes.len());
            return Some(end);
        } else if byte == b'}' {
            nested = nested.checked_sub(1)?;
        }
        cursor = cursor.checked_add(1)?;
    }
    assert!(cursor <= bytes.len());
    assert!(steps <= bytes.len());
    None
}

#[derive(Default)]
struct Budget {
    used: usize,
}

impl Budget {
    fn add(&mut self, amount: usize) -> Result<(), ErrorKind> {
        let previous = self.used;
        let next = self
            .used
            .checked_add(amount)
            .filter(|size| *size <= MAX_OUTPUT_BYTES)
            .ok_or(ErrorKind::Evaluation)?;
        assert!(next >= previous);
        assert!(next <= MAX_OUTPUT_BYTES);
        self.used = next;
        assert_eq!(self.used, next);
        Ok(())
    }
}

struct CountingWriter {
    size: usize,
}

impl Write for CountingWriter {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        let previous = self.size;
        let next = self
            .size
            .checked_add(bytes.len())
            .ok_or_else(|| io::Error::other("size overflow"))?;
        assert!(next >= previous);
        assert!(next.checked_sub(previous) == Some(bytes.len()));
        self.size = next;
        assert_eq!(self.size, next);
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
        let previous = self.serialized_size;
        let fragment = serialized_string_len(value)?
            .checked_sub(2)
            .ok_or(ErrorKind::Evaluation)?;
        let next = self
            .serialized_size
            .checked_add(fragment)
            .filter(|size| *size <= MAX_OUTPUT_BYTES)
            .ok_or(ErrorKind::Evaluation)?;
        assert!(next >= previous);
        assert!(next.checked_sub(previous) == Some(fragment));
        self.serialized_size = next;
        self.value.push_str(value);
        assert_eq!(self.serialized_size, next);
        Ok(())
    }

    fn finish(self) -> Result<String, ErrorKind> {
        assert!(self.serialized_size <= MAX_OUTPUT_BYTES);
        assert!(self.value.len() <= MAX_OUTPUT_BYTES);
        Ok(self.value)
    }
}

struct DisplayWriter<'a> {
    output: &'a mut RenderedString,
}

impl Write for DisplayWriter<'_> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        assert!(self.output.serialized_size <= MAX_OUTPUT_BYTES);
        assert!(self.output.value.len() <= MAX_OUTPUT_BYTES);
        let text = std::str::from_utf8(bytes)
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "invalid utf8"))?;
        self.output
            .push(text)
            .map_err(|_| io::Error::other("output limit exceeded"))?;
        assert!(self.output.serialized_size <= MAX_OUTPUT_BYTES);
        assert!(self.output.value.len() <= MAX_OUTPUT_BYTES);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::{Budget, ErrorKind, MAX_TEMPLATE_DEPTH, render_at};
    use crate::check::check;
    use crate::engine::{State, Token, start};
    use crate::graph::{Graph, Node};
    use crate::ids::{EdgeId, FiringId, NodeId};
    use serde_json::{Value, json};
    use std::rc::Rc;

    fn nested_value(levels: usize) -> Value {
        let mut value = Value::Null;
        for index in 0..levels {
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
            Ok(checked_graph) => checked_graph,
            Err(_error) => return None,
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
            panic!("valid graph rejected");
        };
        let source = Value::String("${{ input }}".to_owned());
        let Some(node) = state.live().graph().nodes.first() else {
            panic!("node missing");
        };
        let Some(depth_seven) = MAX_TEMPLATE_DEPTH.checked_sub(7) else {
            panic!("depth underflow");
        };
        let mut budget_seven = Budget::default();
        let result = match render_at(
            state,
            node,
            &source,
            &context,
            depth_seven,
            &mut budget_seven,
        ) {
            Ok(value) => value,
            Err(_error) => panic!("boundary depth rejected"),
        };
        assert_eq!(result, expected);
        let Some(depth_six) = MAX_TEMPLATE_DEPTH.checked_sub(6) else {
            panic!("depth underflow");
        };
        let mut budget_six = Budget::default();
        assert_eq!(
            render_at(state, node, &source, &context, depth_six, &mut budget_six),
            Err(ErrorKind::Evaluation)
        );
        let Some(depth_one) = MAX_TEMPLATE_DEPTH.checked_sub(1) else {
            panic!("depth underflow");
        };
        assert_eq!(
            render_at(
                state,
                node,
                &json!({"$secret": "**redacted**"}),
                &context,
                depth_one,
                &mut Budget::default()
            ),
            Ok(json!({"$secret": "**redacted**"}))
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
            Err(ErrorKind::Evaluation)
        );
    }
}
