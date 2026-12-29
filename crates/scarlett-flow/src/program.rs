use crate::expr::{Expr, eval, functions, valid_name};
use crate::limits::MAX_PAYLOAD_BYTES;
use arrayvec::ArrayVec;
use serde_json::{Map, Value};
use std::io::{self, Write};

const MAX_DEPTH: usize = 256;
const MAX_OPS: usize = 16_384;
const MAX_LIVE_BYTES: usize = MAX_PAYLOAD_BYTES * 4;

#[derive(Debug, Clone)]
enum Instr {
    Const(Value),
    Name(String),
    Field(String),
    Index,
    Unary(String),
    Binary(String),
    Call(String, usize),
    Truthy,
    JumpIfFalse(usize),
    JumpIfTrue(usize),
    JumpIfNotNull(usize),
    MakeList(usize),
    MakeObject(Vec<String>),
}

#[derive(Debug, Clone)]
pub struct Program {
    ops: Vec<Instr>,
}

impl Program {
    pub fn compile(expr: &Expr) -> Result<Self, String> {
        let mut ops = Vec::new();
        lower(expr, &mut ops, 0)?;
        validate(&ops)?;
        Ok(Self { ops })
    }

    pub fn evaluate(&self, ctx: &Value) -> Result<Value, String> {
        self.evaluate_with(|name| eval::resolve_name(ctx, name))
    }

    pub(crate) fn evaluate_with(&self, resolve: impl Fn(&str) -> Value) -> Result<Value, String> {
        self.evaluate_projected(resolve, |_, _| None)
    }

    pub(crate) fn evaluate_projected(
        &self,
        resolve: impl Fn(&str) -> Value,
        project: impl Fn(&str, &str) -> Option<Value>,
    ) -> Result<Value, String> {
        let mut stack = SmallStack::new();
        let mut sizes = SmallStack::new();
        let mut live_bytes = 0usize;
        let mut ip = 0usize;
        while ip < self.ops.len() {
            match &self.ops[ip] {
                Instr::Const(v) => {
                    push_checked(&mut stack, &mut sizes, v.clone(), &mut live_bytes)?
                }
                Instr::Name(n) => {
                    if let Some(Instr::Field(field)) = self.ops.get(ip + 1) {
                        if let Some(value) = project(n, field) {
                            push_checked(&mut stack, &mut sizes, value, &mut live_bytes)?;
                            ip += 2;
                            continue;
                        }
                    }
                    push_checked(&mut stack, &mut sizes, resolve(n), &mut live_bytes)?;
                }
                Instr::Field(field) => {
                    let base = pop_checked(&mut stack, &mut sizes, &mut live_bytes)?;
                    push_checked(
                        &mut stack,
                        &mut sizes,
                        base.get(field).cloned().unwrap_or(Value::Null),
                        &mut live_bytes,
                    )?;
                }
                Instr::Index => {
                    let index = pop_checked(&mut stack, &mut sizes, &mut live_bytes)?;
                    let base = pop_checked(&mut stack, &mut sizes, &mut live_bytes)?;
                    push_checked(
                        &mut stack,
                        &mut sizes,
                        eval::index_value(&base, &index)?,
                        &mut live_bytes,
                    )?;
                }
                Instr::Unary(op) => {
                    let v = pop_checked(&mut stack, &mut sizes, &mut live_bytes)?;
                    push_checked(
                        &mut stack,
                        &mut sizes,
                        eval::unary(op, &v)?,
                        &mut live_bytes,
                    )?;
                }
                Instr::Truthy => {
                    let v = pop_checked(&mut stack, &mut sizes, &mut live_bytes)?;
                    push_checked(
                        &mut stack,
                        &mut sizes,
                        Value::Bool(functions::truthy(&v)),
                        &mut live_bytes,
                    )?;
                }
                Instr::Binary(op) => {
                    let b = pop_checked(&mut stack, &mut sizes, &mut live_bytes)?;
                    let a = pop_checked(&mut stack, &mut sizes, &mut live_bytes)?;
                    push_checked(&mut stack, &mut sizes, binary(op, a, b)?, &mut live_bytes)?;
                }
                Instr::Call(name, n) => {
                    if *n > stack.len() {
                        return Err("expression stack underflow".into());
                    }
                    let start = stack.len() - *n;
                    let value = functions::call(name, &stack.as_slice()[start..], &resolve)?;
                    while stack.len() > start {
                        pop_checked(&mut stack, &mut sizes, &mut live_bytes)?;
                    }
                    push_checked(&mut stack, &mut sizes, value, &mut live_bytes)?;
                }
                Instr::JumpIfFalse(target) => {
                    let v = pop_checked(&mut stack, &mut sizes, &mut live_bytes)?;
                    if !functions::truthy(&v) {
                        push_checked(&mut stack, &mut sizes, Value::Bool(false), &mut live_bytes)?;
                        ip = *target;
                        continue;
                    }
                }
                Instr::JumpIfTrue(target) => {
                    let v = pop_checked(&mut stack, &mut sizes, &mut live_bytes)?;
                    if functions::truthy(&v) {
                        push_checked(&mut stack, &mut sizes, Value::Bool(true), &mut live_bytes)?;
                        ip = *target;
                        continue;
                    }
                }
                Instr::JumpIfNotNull(target) => {
                    if stack.last().is_some_and(|v| !v.is_null()) {
                        ip = *target;
                        continue;
                    }
                    pop_checked(&mut stack, &mut sizes, &mut live_bytes)?;
                }
                Instr::MakeList(n) => {
                    if *n > stack.len() {
                        return Err("expression stack underflow".into());
                    }
                    let start = stack.len() - *n;
                    bounded_values(&stack.as_slice()[start..], &[])?;
                    let values = stack.split_off(start).into_vec();
                    let reclaimed = sizes.split_off(start).into_vec().into_iter().sum::<usize>();
                    live_bytes = live_bytes.saturating_sub(reclaimed);
                    let value = Value::Array(values);
                    push_checked(&mut stack, &mut sizes, value, &mut live_bytes)?;
                }
                Instr::MakeObject(keys) => {
                    if keys.len() > stack.len() {
                        return Err("expression stack underflow".into());
                    }
                    let start = stack.len() - keys.len();
                    bounded_values(&stack.as_slice()[start..], keys)?;
                    let vals = stack.split_off(start).into_vec();
                    let reclaimed = sizes.split_off(start).into_vec().into_iter().sum::<usize>();
                    live_bytes = live_bytes.saturating_sub(reclaimed);
                    let mut map = Map::new();
                    for (k, v) in keys.iter().zip(vals) {
                        map.insert(k.clone(), v);
                    }
                    push_checked(&mut stack, &mut sizes, Value::Object(map), &mut live_bytes)?;
                }
            }
            ip += 1;
        }
        match stack.pop() {
            Some(value) if stack.is_empty() => bounded_result(value),
            _ => Err("invalid expression bytecode".into()),
        }
    }
}

fn bounded_values(values: &[Value], keys: &[String]) -> Result<(), String> {
    let mut writer = CountingWriter {
        count: 2,
        limit: MAX_PAYLOAD_BYTES,
    };
    for (index, key) in keys.iter().enumerate() {
        if index > 0 {
            writer.count = writer.count.saturating_add(1);
        }
        serde_json::to_writer(&mut writer, key).map_err(|error| error.to_string())?;
    }
    for (index, value) in values.iter().enumerate() {
        if index > 0 || !keys.is_empty() {
            writer.count = writer.count.saturating_add(1);
        }
        serde_json::to_writer(&mut writer, value).map_err(|error| error.to_string())?;
    }
    Ok(())
}

fn json_size(value: &Value) -> Result<usize, String> {
    let scalar = match value {
        Value::Null => Some(4),
        Value::Bool(true) => Some(4),
        Value::Bool(false) => Some(5),
        Value::Number(number) => number
            .as_i64()
            .map(decimal_len_i64)
            .or_else(|| number.as_u64().map(decimal_len_u64)),
        Value::String(text) if text.is_empty() => Some(2),
        _ => None,
    };
    if let Some(size) = scalar {
        return Ok(size);
    }
    let mut writer = CountingWriter {
        count: 0,
        limit: MAX_LIVE_BYTES,
    };
    serde_json::to_writer(&mut writer, value).map_err(|error| error.to_string())?;
    Ok(writer.count)
}

fn decimal_len_i64(value: i64) -> usize {
    decimal_len_u64(value.unsigned_abs()) + usize::from(value < 0)
}

fn decimal_len_u64(mut value: u64) -> usize {
    let mut len = 1;
    while value >= 10 {
        value /= 10;
        len += 1;
    }
    len
}

fn bounded_result(value: Value) -> Result<Value, String> {
    if matches!(value, Value::Null | Value::Bool(_)) {
        return Ok(value);
    }
    let mut writer = CountingWriter {
        count: 0,
        limit: MAX_PAYLOAD_BYTES,
    };
    serde_json::to_writer(&mut writer, &value).map_err(|error| error.to_string())?;
    if writer.count > MAX_PAYLOAD_BYTES {
        Err("expression output exceeds byte limit".into())
    } else {
        Ok(value)
    }
}

const INLINE_STACK_CAP: usize = 8;

struct SmallStack<T> {
    inline: ArrayVec<T, INLINE_STACK_CAP>,
    spill: Option<Vec<T>>,
}

impl<T> SmallStack<T> {
    fn new() -> Self {
        Self {
            inline: ArrayVec::new(),
            spill: None,
        }
    }

    fn len(&self) -> usize {
        self.spill.as_ref().map_or(self.inline.len(), Vec::len)
    }

    fn is_empty(&self) -> bool {
        self.len() == 0
    }

    fn as_slice(&self) -> &[T] {
        self.spill.as_deref().unwrap_or(&self.inline)
    }

    fn last(&self) -> Option<&T> {
        self.as_slice().last()
    }

    fn push(&mut self, value: T) {
        if let Some(spill) = self.spill.as_mut() {
            spill.push(value);
        } else if self.inline.len() < INLINE_STACK_CAP {
            self.inline.push(value);
        } else {
            let mut spill = Vec::with_capacity(INLINE_STACK_CAP * 2);
            spill.extend(self.inline.drain(..));
            spill.push(value);
            self.spill = Some(spill);
        }
    }

    fn pop(&mut self) -> Option<T> {
        let value = if let Some(spill) = self.spill.as_mut() {
            spill.pop()
        } else {
            self.inline.pop()
        };
        self.refill_inline();
        value
    }

    fn split_off(&mut self, at: usize) -> Self {
        if let Some(spill) = self.spill.take() {
            if at == 0 {
                self.inline = ArrayVec::new();
                return Self::from_vec(spill);
            }
            if at == spill.len() {
                self.spill = Some(spill);
                self.refill_inline();
                return Self::new();
            }
            let mut tail = spill;
            let prefix = tail.split_off(at);
            self.spill = if tail.len() > INLINE_STACK_CAP {
                Some(tail)
            } else {
                self.inline = tail.into_iter().collect();
                None
            };
            Self::from_vec(prefix)
        } else {
            let tail = self.inline.drain(at..).collect();
            Self {
                inline: tail,
                spill: None,
            }
        }
    }

    fn refill_inline(&mut self) {
        let Some(mut spill) = self.spill.take() else {
            return;
        };
        if spill.len() <= INLINE_STACK_CAP {
            self.inline = spill.drain(..).collect();
        } else {
            self.spill = Some(spill);
        }
    }

    fn from_vec(mut values: Vec<T>) -> Self {
        if values.len() <= INLINE_STACK_CAP {
            Self {
                inline: values.drain(..).collect(),
                spill: None,
            }
        } else {
            Self {
                inline: ArrayVec::new(),
                spill: Some(values),
            }
        }
    }

    fn into_vec(self) -> Vec<T> {
        match self.spill {
            Some(spill) => spill,
            None => self.inline.into_iter().collect(),
        }
    }
}

impl<T> Default for SmallStack<T> {
    fn default() -> Self {
        Self::new()
    }
}

struct CountingWriter {
    count: usize,
    limit: usize,
}

impl Write for CountingWriter {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.count = self.count.saturating_add(bytes.len());
        if self.count > self.limit {
            return Err(io::Error::other("expression output exceeds byte limit"));
        }
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

fn push_checked(
    stack: &mut SmallStack<Value>,
    sizes: &mut SmallStack<usize>,
    value: Value,
    live_bytes: &mut usize,
) -> Result<(), String> {
    let size = json_size(&value)?;
    let next = live_bytes.saturating_add(size);
    if next > MAX_LIVE_BYTES {
        return Err("expression live value limit exceeded".into());
    }
    *live_bytes = next;
    stack.push(value);
    sizes.push(size);
    Ok(())
}

fn pop_checked(
    stack: &mut SmallStack<Value>,
    sizes: &mut SmallStack<usize>,
    live_bytes: &mut usize,
) -> Result<Value, String> {
    let value = stack
        .pop()
        .ok_or_else(|| "expression stack underflow".to_string())?;
    let size = sizes
        .pop()
        .ok_or_else(|| "expression stack underflow".to_string())?;
    *live_bytes = live_bytes.saturating_sub(size);
    Ok(value)
}

fn binary(op: &str, a: Value, b: Value) -> Result<Value, String> {
    match op {
        "==" => Ok(Value::Bool(eval::exact_equal(&a, &b))),
        "!=" => Ok(Value::Bool(!eval::exact_equal(&a, &b))),
        "+" => eval::add(&a, &b),
        "-" | "*" | "/" | "%" => eval::arithmetic(op, &a, &b),
        "<" | "<=" | ">" | ">=" => eval::compare(op, &a, &b),
        _ => Err(format!("unknown binary operator {op}")),
    }
}

fn push(ops: &mut Vec<Instr>, op: Instr) {
    ops.push(op);
}

fn validate(ops: &[Instr]) -> Result<(), String> {
    if ops.len() > MAX_OPS {
        return Err("expression bytecode exceeds operation limit".into());
    }
    for instruction in ops {
        let target = match instruction {
            Instr::JumpIfFalse(target)
            | Instr::JumpIfTrue(target)
            | Instr::JumpIfNotNull(target) => *target,
            _ => continue,
        };
        if target > ops.len() {
            return Err("invalid expression jump target".into());
        }
    }
    Ok(())
}
fn lower(e: &Expr, ops: &mut Vec<Instr>, depth: usize) -> Result<(), String> {
    if depth > MAX_DEPTH {
        return Err("expression nesting exceeds 256".into());
    }
    match e {
        Expr::Literal(v) => {
            push(ops, Instr::Const(v.clone()));
            Ok(())
        }
        Expr::Name(n) => {
            if !valid_name(n) {
                return Err(format!("unknown name: {n}"));
            }
            push(ops, Instr::Name(n.clone()));
            Ok(())
        }
        Expr::Field(b, f) => {
            lower(b, ops, depth + 1)?;
            push(ops, Instr::Field(f.clone()));
            Ok(())
        }
        Expr::Index(b, i) => {
            lower(b, ops, depth + 1)?;
            lower(i, ops, depth + 1)?;
            push(ops, Instr::Index);
            Ok(())
        }
        Expr::Unary(o, v) => {
            if o != "!" && o != "+" && o != "-" {
                return Err(format!("unknown unary operator {o}"));
            }
            lower(v, ops, depth + 1)?;
            push(ops, Instr::Unary(o.clone()));
            Ok(())
        }
        Expr::Binary(o, l, r) if o == "&&" || o == "||" => {
            lower(l, ops, depth + 1)?;
            let at = ops.len();
            push(
                ops,
                if o == "&&" {
                    Instr::JumpIfFalse(0)
                } else {
                    Instr::JumpIfTrue(0)
                },
            );
            lower(r, ops, depth + 1)?;
            push(ops, Instr::Truthy);
            let end = ops.len();
            ops[at] = if o == "&&" {
                Instr::JumpIfFalse(end)
            } else {
                Instr::JumpIfTrue(end)
            };
            Ok(())
        }
        Expr::Binary(o, l, r) => {
            if !matches!(
                o.as_str(),
                "==" | "!=" | "+" | "-" | "*" | "/" | "%" | "<" | "<=" | ">" | ">="
            ) {
                return Err(format!("unknown binary operator {o}"));
            }
            lower(l, ops, depth + 1)?;
            lower(r, ops, depth + 1)?;
            push(ops, Instr::Binary(o.clone()));
            Ok(())
        }
        Expr::Call(n, args) if n == "default" && args.len() == 2 => {
            lower(&args[0], ops, depth + 1)?;
            let at = ops.len();
            push(ops, Instr::JumpIfNotNull(0));
            lower(&args[1], ops, depth + 1)?;
            let end = ops.len();
            ops[at] = Instr::JumpIfNotNull(end);
            Ok(())
        }
        Expr::Call(n, args) => {
            let (min, max) = functions::arity(n).ok_or_else(|| format!("unknown function: {n}"))?;
            if args.len() < min || args.len() > max {
                return Err(format!("function {n} expects {min}..{max} arguments"));
            }
            for a in args {
                lower(a, ops, depth + 1)?;
            }
            push(ops, Instr::Call(n.clone(), args.len()));
            Ok(())
        }
        Expr::List(xs) => {
            for x in xs {
                lower(x, ops, depth + 1)?;
            }
            push(ops, Instr::MakeList(xs.len()));
            Ok(())
        }
        Expr::Object(xs) => {
            let mut keys = Vec::with_capacity(xs.len());
            for (k, v) in xs {
                keys.push(k.clone());
                lower(v, ops, depth + 1)?;
            }
            push(ops, Instr::MakeObject(keys));
            Ok(())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{MAX_PAYLOAD_BYTES, Program};
    use crate::expr::Expr;
    use serde_json::json;

    #[test]
    fn projected_field_matches_fallback() {
        let expression = Expr::Field(Box::new(Expr::Name("input".to_owned())), "value".to_owned());
        let program =
            Program::compile(&expression).unwrap_or_else(|error| panic!("compile failed: {error}"));
        let expected = program
            .evaluate_with(|_| json!({"value": 7}))
            .unwrap_or_else(|error| panic!("evaluate failed: {error}"));
        let actual = program
            .evaluate_projected(
                |_| panic!("unrequested name resolution"),
                |name, field| (name == "input" && field == "value").then_some(json!(7)),
            )
            .unwrap_or_else(|error| panic!("evaluate failed: {error}"));
        assert_eq!(actual, expected);
        let fallback = program
            .evaluate_projected(|_| json!({"value": 7}), |_, _| None)
            .unwrap_or_else(|error| panic!("evaluate failed: {error}"));
        assert_eq!(fallback, expected);
    }

    #[test]
    fn projected_field_preserves_short_circuit() {
        let expression = Expr::Binary(
            "&&".to_owned(),
            Box::new(Expr::Literal(json!(false))),
            Box::new(Expr::Field(
                Box::new(Expr::Name("input".to_owned())),
                "value".to_owned(),
            )),
        );
        let program =
            Program::compile(&expression).unwrap_or_else(|error| panic!("compile failed: {error}"));
        let value = program
            .evaluate_projected(
                |_| panic!("short circuit resolved an unrequested name"),
                |_, _| panic!("short circuit projected an unrequested field"),
            )
            .unwrap_or_else(|error| panic!("evaluate failed: {error}"));
        assert_eq!(value, json!(false));
    }

    #[test]
    fn nested_lists_do_not_double_count_child_bytes() {
        let projected = Expr::Field(Box::new(Expr::Name("input".to_owned())), "value".to_owned());
        let resolver_data = json!({"text": "y".repeat(MAX_PAYLOAD_BYTES - 17 * 1024)});
        let leaf = Expr::List(vec![projected, Expr::Name("params".to_owned())]);
        let expression = (0..40).fold(leaf, |value, _| Expr::List(vec![value]));
        let program =
            Program::compile(&expression).unwrap_or_else(|error| panic!("compile failed: {error}"));
        let value = program
            .evaluate_projected(
                |name| {
                    (name == "params")
                        .then_some(resolver_data.clone())
                        .unwrap_or_else(|| panic!("unexpected name: {name}"))
                },
                |name, field| {
                    (name == "input" && field == "value").then_some(json!("x".repeat(16 * 1024)))
                },
            )
            .unwrap_or_else(|error| panic!("evaluate failed: {error}"));
        assert!(value.is_array());
        let mut leaf = &value;
        for _ in 0..40 {
            leaf = leaf
                .get(0)
                .unwrap_or_else(|| panic!("missing nested list value"));
        }
        assert_eq!(leaf.get(0), Some(&json!("x".repeat(16 * 1024))));
        assert_eq!(leaf.get(1), Some(&resolver_data));
        let bytes =
            serde_json::to_vec(&value).unwrap_or_else(|error| panic!("serialize failed: {error}"));
        assert!(bytes.len() > MAX_PAYLOAD_BYTES - 2048);
        assert!(bytes.len() <= MAX_PAYLOAD_BYTES);
    }

    #[test]
    fn nested_objects_do_not_double_count_child_bytes() {
        let projected = Expr::Field(Box::new(Expr::Name("input".to_owned())), "value".to_owned());
        let resolver_data = json!({"text": "y".repeat(MAX_PAYLOAD_BYTES - 17 * 1024)});
        let leaf = Expr::Object(vec![
            ("projected".to_owned(), projected),
            ("resolved".to_owned(), Expr::Name("params".to_owned())),
        ]);
        let expression = (0..40).fold(leaf, |value, index| {
            Expr::Object(vec![(format!("k{index}"), value)])
        });
        let program =
            Program::compile(&expression).unwrap_or_else(|error| panic!("compile failed: {error}"));
        let value = program
            .evaluate_projected(
                |name| {
                    (name == "params")
                        .then_some(resolver_data.clone())
                        .unwrap_or_else(|| panic!("unexpected name: {name}"))
                },
                |name, field| {
                    (name == "input" && field == "value").then_some(json!("x".repeat(16 * 1024)))
                },
            )
            .unwrap_or_else(|error| panic!("evaluate failed: {error}"));
        assert!(value.is_object());
        let mut leaf = &value;
        for index in (0..40).rev() {
            leaf = leaf
                .get(format!("k{index}"))
                .unwrap_or_else(|| panic!("missing nested object value"));
        }
        assert_eq!(leaf.get("projected"), Some(&json!("x".repeat(16 * 1024))));
        assert_eq!(leaf.get("resolved"), Some(&resolver_data));
        let bytes =
            serde_json::to_vec(&value).unwrap_or_else(|error| panic!("serialize failed: {error}"));
        assert!(bytes.len() > MAX_PAYLOAD_BYTES - 2048);
        assert!(bytes.len() <= MAX_PAYLOAD_BYTES);
    }
}
