use crate::expr::{Expr, eval, functions, valid_name};
use crate::limits::MAX_PAYLOAD_BYTES;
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
        let mut stack = Vec::new();
        let mut live_bytes = 0usize;
        let mut ip = 0usize;
        while ip < self.ops.len() {
            match &self.ops[ip] {
                Instr::Const(v) => push_checked(&mut stack, v.clone(), &mut live_bytes)?,
                Instr::Name(n) => push_checked(&mut stack, resolve(n), &mut live_bytes)?,
                Instr::Field(field) => {
                    let base = pop_checked(&mut stack, &mut live_bytes)?;
                    push_checked(
                        &mut stack,
                        base.get(field).cloned().unwrap_or(Value::Null),
                        &mut live_bytes,
                    )?;
                }
                Instr::Index => {
                    let index = pop_checked(&mut stack, &mut live_bytes)?;
                    let base = pop_checked(&mut stack, &mut live_bytes)?;
                    push_checked(
                        &mut stack,
                        eval::index_value(&base, &index)?,
                        &mut live_bytes,
                    )?;
                }
                Instr::Unary(op) => {
                    let v = pop_checked(&mut stack, &mut live_bytes)?;
                    push_checked(&mut stack, eval::unary(op, &v)?, &mut live_bytes)?;
                }
                Instr::Truthy => {
                    let v = pop_checked(&mut stack, &mut live_bytes)?;
                    push_checked(
                        &mut stack,
                        Value::Bool(functions::truthy(&v)),
                        &mut live_bytes,
                    )?;
                }
                Instr::Binary(op) => {
                    let b = pop_checked(&mut stack, &mut live_bytes)?;
                    let a = pop_checked(&mut stack, &mut live_bytes)?;
                    push_checked(&mut stack, binary(op, a, b)?, &mut live_bytes)?;
                }
                Instr::Call(name, n) => {
                    if *n > stack.len() {
                        return Err("expression stack underflow".into());
                    }
                    let start = stack.len() - *n;
                    let value = functions::call(name, &stack[start..], &resolve)?;
                    while stack.len() > start {
                        pop_checked(&mut stack, &mut live_bytes)?;
                    }
                    push_checked(&mut stack, value, &mut live_bytes)?;
                }
                Instr::JumpIfFalse(target) => {
                    let v = pop_checked(&mut stack, &mut live_bytes)?;
                    if !functions::truthy(&v) {
                        push_checked(&mut stack, Value::Bool(false), &mut live_bytes)?;
                        ip = *target;
                        continue;
                    }
                }
                Instr::JumpIfTrue(target) => {
                    let v = pop_checked(&mut stack, &mut live_bytes)?;
                    if functions::truthy(&v) {
                        push_checked(&mut stack, Value::Bool(true), &mut live_bytes)?;
                        ip = *target;
                        continue;
                    }
                }
                Instr::JumpIfNotNull(target) => {
                    if stack.last().is_some_and(|v| !v.is_null()) {
                        ip = *target;
                        continue;
                    }
                    pop_checked(&mut stack, &mut live_bytes)?;
                }
                Instr::MakeList(n) => {
                    if *n > stack.len() {
                        return Err("expression stack underflow".into());
                    }
                    let start = stack.len() - *n;
                    bounded_values(&stack[start..], &[])?;
                    let values = stack.split_off(start);
                    stack.push(Value::Array(values));
                }
                Instr::MakeObject(keys) => {
                    if keys.len() > stack.len() {
                        return Err("expression stack underflow".into());
                    }
                    let start = stack.len() - keys.len();
                    bounded_values(&stack[start..], keys)?;
                    let vals = stack.split_off(start);
                    let mut map = Map::new();
                    for (k, v) in keys.iter().zip(vals) {
                        map.insert(k.clone(), v);
                    }
                    stack.push(Value::Object(map));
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
    let mut writer = CountingWriter {
        count: 0,
        limit: MAX_LIVE_BYTES,
    };
    serde_json::to_writer(&mut writer, value).map_err(|error| error.to_string())?;
    Ok(writer.count)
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
    stack: &mut Vec<Value>,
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
    Ok(())
}

fn pop_checked(stack: &mut Vec<Value>, live_bytes: &mut usize) -> Result<Value, String> {
    let value = stack
        .pop()
        .ok_or_else(|| "expression stack underflow".to_string())?;
    *live_bytes = live_bytes.saturating_sub(json_size(&value)?);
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
