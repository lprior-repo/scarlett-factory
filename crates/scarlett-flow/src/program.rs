use crate::expr::{Expr, eval, functions, valid_name};
use crate::limits::MAX_PAYLOAD_BYTES;
use arrayvec::ArrayVec;
use serde_json::{Map, Value};
use std::io::{self, Write};

const MAX_DEPTH: usize = 256;
const MAX_OPS: usize = 16_384;
const MAX_LIVE_BYTES: usize = MAX_PAYLOAD_BYTES * 4;
const MAX_TASK_STEPS: usize = MAX_OPS * 4 + 16;
const INLINE_STACK_CAP: usize = 8;

#[derive(Debug, Clone)]
enum Instr {
    Const(Box<Value>, usize),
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
        lower(expr, &mut ops)?;
        validate(&ops)?;
        assert!(
            !ops.is_empty(),
            "compilation must emit at least one operation"
        );
        assert!(
            ops.len() <= MAX_OPS,
            "compilation must respect the operation limit"
        );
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
        assert!(
            !self.ops.is_empty(),
            "compiled program must contain operations"
        );
        assert!(
            self.ops.len() <= MAX_OPS,
            "program operation count must be bounded"
        );
        let mut machine = Machine {
            ops: &self.ops,
            stack: SmallStack::new(),
            sizes: SmallStack::new(),
            live_bytes: 0,
        };
        let mut ip = 0usize;
        while ip < self.ops.len() {
            let previous = ip;
            let jump = machine.step(ip, &resolve, &project)?;
            ip = match jump {
                Some(target) => target,
                None => previous + 1,
            };
            assert!(ip > previous, "instruction pointer must strictly advance");
            assert!(
                ip <= self.ops.len(),
                "instruction pointer must stay in bounds"
            );
        }
        machine.finish()
    }
}

struct Machine<'a> {
    ops: &'a [Instr],
    stack: SmallStack<Value>,
    sizes: SmallStack<usize>,
    live_bytes: usize,
}

impl<'a> Machine<'a> {
    fn step<R, P>(&mut self, ip: usize, resolve: &R, project: &P) -> Result<Option<usize>, String>
    where
        R: Fn(&str) -> Value,
        P: Fn(&str, &str) -> Option<Value>,
    {
        assert!(ip < self.ops.len(), "instruction pointer must be in bounds");
        let instruction = self
            .ops
            .get(ip)
            .ok_or_else(|| "invalid expression bytecode".to_string())?;
        match instruction {
            Instr::Const(value, size) => self.step_const(value, *size, ip),
            Instr::Name(name) => self.step_name(name, ip, resolve, project),
            Instr::Field(field) => self.step_field(field),
            Instr::Index => self.step_index(),
            Instr::Unary(op) => self.step_unary(op),
            Instr::Binary(op) => self.step_binary(op),
            Instr::Call(name, arity) => self.step_call(name, *arity, resolve),
            Instr::Truthy => self.step_truthy(),
            Instr::JumpIfFalse(target) => self.step_jump_if_false(*target),
            Instr::JumpIfTrue(target) => self.step_jump_if_true(*target),
            Instr::JumpIfNotNull(target) => self.step_jump_if_not_null(*target),
            Instr::MakeList(count) => self.step_make_list(*count),
            Instr::MakeObject(keys) => self.step_make_object(keys),
        }
    }

    fn step_const(
        &mut self,
        value: &Value,
        size: usize,
        ip: usize,
    ) -> Result<Option<usize>, String> {
        assert!(
            size <= MAX_LIVE_BYTES,
            "constant size must respect the live limit"
        );
        if let Some(Instr::Binary(op)) = self.ops.get(ip + 1) {
            let left = self.pop()?;
            let result = binary(op, &left, value)?;
            self.push(result)?;
            return Ok(Some(ip + 2));
        }
        let next = self.live_bytes.saturating_add(size);
        assert!(
            next >= self.live_bytes,
            "live byte accounting must not overflow"
        );
        if next > MAX_LIVE_BYTES {
            return Err("expression live value limit exceeded".into());
        }
        self.stack.push(value.clone());
        self.sizes.push(size);
        self.live_bytes = next;
        Ok(None)
    }

    fn step_name<R, P>(
        &mut self,
        name: &str,
        ip: usize,
        resolve: &R,
        project: &P,
    ) -> Result<Option<usize>, String>
    where
        R: Fn(&str) -> Value,
        P: Fn(&str, &str) -> Option<Value>,
    {
        assert!(!name.is_empty(), "resolved names must be non-empty");
        if let Some(Instr::Field(field)) = self.ops.get(ip + 1) {
            if let Some(value) = project(name, field) {
                self.push(value)?;
                return Ok(Some(ip + 2));
            }
        }
        let value = resolve(name);
        self.push(value)?;
        Ok(None)
    }

    fn step_field(&mut self, field: &str) -> Result<Option<usize>, String> {
        assert!(!field.is_empty(), "field names must be non-empty");
        let base = self.pop()?;
        let value = match base {
            Value::Object(mut map) => match map.remove(field) {
                Some(value) => value,
                None => Value::Null,
            },
            Value::Null
            | Value::Bool(_)
            | Value::Number(_)
            | Value::String(_)
            | Value::Array(_) => Value::Null,
        };
        self.push(value)?;
        Ok(None)
    }

    fn step_index(&mut self) -> Result<Option<usize>, String> {
        let index = self.pop()?;
        let base = self.pop()?;
        let value = eval::index_value(&base, &index)?;
        self.push(value)?;
        Ok(None)
    }

    fn step_unary(&mut self, op: &str) -> Result<Option<usize>, String> {
        assert!(
            valid_unary(op),
            "bytecode must carry only valid unary operators"
        );
        let value = self.pop()?;
        let result = eval::unary(op, &value)?;
        self.push(result)?;
        Ok(None)
    }

    fn step_binary(&mut self, op: &str) -> Result<Option<usize>, String> {
        assert!(
            valid_binary(op),
            "bytecode must carry only valid binary operators"
        );
        let right = self.pop()?;
        let left = self.pop()?;
        let result = binary(op, &left, &right)?;
        self.push(result)?;
        Ok(None)
    }

    fn step_truthy(&mut self) -> Result<Option<usize>, String> {
        let value = self.pop()?;
        self.push(Value::Bool(functions::truthy(&value)))?;
        Ok(None)
    }

    fn step_jump_if_false(&mut self, target: usize) -> Result<Option<usize>, String> {
        assert!(target <= self.ops.len(), "jump target must stay in bounds");
        let value = self.pop()?;
        if !functions::truthy(&value) {
            self.push(Value::Bool(false))?;
            return Ok(Some(target));
        }
        Ok(None)
    }

    fn step_jump_if_true(&mut self, target: usize) -> Result<Option<usize>, String> {
        assert!(target <= self.ops.len(), "jump target must stay in bounds");
        let value = self.pop()?;
        if functions::truthy(&value) {
            self.push(Value::Bool(true))?;
            return Ok(Some(target));
        }
        Ok(None)
    }

    fn step_jump_if_not_null(&mut self, target: usize) -> Result<Option<usize>, String> {
        assert!(target <= self.ops.len(), "jump target must stay in bounds");
        assert!(target > 0, "jump target must advance past the jump itself");
        if self.stack.last().is_some_and(|value| !value.is_null()) {
            return Ok(Some(target));
        }
        self.pop()?;
        Ok(None)
    }

    fn step_call<R>(
        &mut self,
        name: &str,
        arity: usize,
        resolve: &R,
    ) -> Result<Option<usize>, String>
    where
        R: Fn(&str) -> Value,
    {
        assert!(!name.is_empty(), "called functions must be named");
        if arity > self.stack.len() {
            return Err("expression stack underflow".into());
        }
        let start = self.stack.len() - arity;
        assert!(start <= self.stack.len(), "call window must be in bounds");
        let value = functions::call(name, &self.stack.as_slice()[start..], resolve)?;
        let mut consumed = 0usize;
        while self.stack.len() > start {
            self.pop()?;
            consumed += 1;
            assert!(consumed <= arity, "call must consume only its arguments");
        }
        assert_eq!(consumed, arity, "call must consume exactly its arguments");
        self.push(value)?;
        Ok(None)
    }

    fn step_make_list(&mut self, count: usize) -> Result<Option<usize>, String> {
        if count > self.stack.len() {
            return Err("expression stack underflow".into());
        }
        let start = self.stack.len() - count;
        assert!(start <= self.stack.len(), "list window must be in bounds");
        bounded_values(&self.stack.as_slice()[start..], &[])?;
        let values = self.stack.split_off(start).into_vec();
        let reclaimed = self
            .sizes
            .split_off(start)
            .into_vec()
            .into_iter()
            .sum::<usize>();
        assert!(
            reclaimed <= self.live_bytes,
            "reclaimed bytes must be accounted"
        );
        self.live_bytes = self.live_bytes.saturating_sub(reclaimed);
        self.push(Value::Array(values))?;
        Ok(None)
    }

    fn step_make_object(&mut self, keys: &[String]) -> Result<Option<usize>, String> {
        assert!(
            keys.len() <= self.ops.len(),
            "object keys must stay within bytecode"
        );
        if keys.len() > self.stack.len() {
            return Err("expression stack underflow".into());
        }
        let start = self.stack.len() - keys.len();
        assert!(start <= self.stack.len(), "object window must be in bounds");
        bounded_values(&self.stack.as_slice()[start..], keys)?;
        let values = self.stack.split_off(start).into_vec();
        let reclaimed = self
            .sizes
            .split_off(start)
            .into_vec()
            .into_iter()
            .sum::<usize>();
        assert!(
            reclaimed <= self.live_bytes,
            "reclaimed bytes must be accounted"
        );
        self.live_bytes = self.live_bytes.saturating_sub(reclaimed);
        let mut map = Map::new();
        for (key, value) in keys.iter().zip(values) {
            map.insert(key.clone(), value);
        }
        self.push(Value::Object(map))?;
        Ok(None)
    }

    fn push(&mut self, value: Value) -> Result<(), String> {
        push_checked(
            &mut self.stack,
            &mut self.sizes,
            value,
            &mut self.live_bytes,
        )
    }

    fn pop(&mut self) -> Result<Value, String> {
        pop_checked(&mut self.stack, &mut self.sizes, &mut self.live_bytes)
    }

    fn finish(mut self) -> Result<Value, String> {
        let value = self
            .stack
            .pop()
            .ok_or_else(|| "invalid expression bytecode".to_string())?;
        let size = self
            .sizes
            .pop()
            .ok_or_else(|| "invalid expression bytecode".to_string())?;
        assert!(
            self.stack.is_empty(),
            "evaluation must leave exactly one value"
        );
        assert!(
            self.sizes.is_empty(),
            "size tracking must mirror the value stack"
        );
        assert!(
            size <= MAX_LIVE_BYTES,
            "tracked size must respect the live limit"
        );
        bounded_result(value, size)
    }
}

enum Task<'a> {
    Plan(&'a Expr, usize),
    Emit(Emit<'a>),
}

enum Emit<'a> {
    Literal(&'a Value),
    Name(&'a str),
    Field(String),
    Index,
    Unary(String),
    Binary(String),
    Call {
        name: String,
        arity: usize,
    },
    MakeList(usize),
    MakeObject {
        keys: Vec<String>,
    },
    Jump {
        is_and: bool,
        right: &'a Expr,
        depth: usize,
    },
    PatchJump {
        at: usize,
        is_and: bool,
    },
    JumpNotNull {
        right: &'a Expr,
        depth: usize,
    },
    PatchJumpNotNull {
        at: usize,
    },
}

fn lower(expr: &Expr, ops: &mut Vec<Instr>) -> Result<(), String> {
    let mut work: Vec<Task<'_>> = Vec::new();
    work.push(Task::Plan(expr, 0));
    let mut steps = 0usize;
    while !work.is_empty() {
        steps += 1;
        assert!(
            steps <= MAX_TASK_STEPS,
            "lowering must terminate within bounds"
        );
        assert!(
            work.len() <= MAX_TASK_STEPS,
            "lowering work stack must stay bounded"
        );
        let Some(task) = work.pop() else {
            return Err("expression lowering failed".into());
        };
        match task {
            Task::Plan(node, depth) => plan(node, depth, &mut work)?,
            Task::Emit(emit) => execute(emit, ops, &mut work)?,
        }
    }
    assert!(work.is_empty(), "lowering work stack must drain completely");
    assert!(
        !ops.is_empty(),
        "lowering must emit at least one instruction"
    );
    Ok(())
}

fn plan<'a>(expr: &'a Expr, depth: usize, work: &mut Vec<Task<'a>>) -> Result<(), String> {
    if depth > MAX_DEPTH {
        return Err("expression nesting exceeds 256".into());
    }
    match expr {
        Expr::Literal(value) => work.push(Task::Emit(Emit::Literal(value))),
        Expr::Name(name) => work.push(Task::Emit(Emit::Name(name))),
        Expr::Field(base, field) => {
            work.push(Task::Emit(Emit::Field(String::from(field))));
            work.push(Task::Plan(base, depth + 1));
        }
        Expr::Index(base, index) => {
            work.push(Task::Emit(Emit::Index));
            work.push(Task::Plan(index, depth + 1));
            work.push(Task::Plan(base, depth + 1));
        }
        Expr::Unary(op, value) => {
            work.push(Task::Emit(Emit::Unary(String::from(op))));
            work.push(Task::Plan(value, depth + 1));
        }
        Expr::Binary(op, left, right) if op == "&&" || op == "||" => {
            work.push(Task::Emit(Emit::Jump {
                is_and: op == "&&",
                right,
                depth: depth + 1,
            }));
            work.push(Task::Plan(left, depth + 1));
        }
        Expr::Binary(op, left, right) => plan_binary(op, left, right, depth, work)?,
        Expr::Call(name, args) => plan_call(name, args, depth, work)?,
        Expr::List(items) => {
            work.push(Task::Emit(Emit::MakeList(items.len())));
            for item in items.iter().rev() {
                work.push(Task::Plan(item, depth + 1));
            }
        }
        Expr::Object(entries) => {
            let keys: Vec<String> = entries.iter().map(|(key, _)| String::from(key)).collect();
            work.push(Task::Emit(Emit::MakeObject { keys }));
            for (_, value) in entries.iter().rev() {
                work.push(Task::Plan(value, depth + 1));
            }
        }
    }
    Ok(())
}

fn plan_binary<'a>(
    op: &str,
    left: &'a Expr,
    right: &'a Expr,
    depth: usize,
    work: &mut Vec<Task<'a>>,
) -> Result<(), String> {
    if !valid_binary(op) {
        return Err(format!("unknown binary operator {op}"));
    }
    work.push(Task::Emit(Emit::Binary(String::from(op))));
    work.push(Task::Plan(right, depth + 1));
    work.push(Task::Plan(left, depth + 1));
    Ok(())
}

fn plan_call<'a>(
    name: &str,
    args: &'a [Expr],
    depth: usize,
    work: &mut Vec<Task<'a>>,
) -> Result<(), String> {
    if name == "default" && args.len() == 2 {
        let value = args
            .first()
            .ok_or_else(|| "missing default value".to_string())?;
        let fallback = args
            .get(1)
            .ok_or_else(|| "missing default fallback".to_string())?;
        work.push(Task::Emit(Emit::JumpNotNull {
            right: fallback,
            depth: depth + 1,
        }));
        work.push(Task::Plan(value, depth + 1));
        return Ok(());
    }
    let (min, max) =
        functions::arity(name).ok_or_else(|| format!("unknown function: {name}"))?;
    if args.len() < min || args.len() > max {
        return Err(format!("function {name} expects {min}..{max} arguments"));
    }
    work.push(Task::Emit(Emit::Call {
        name: String::from(name),
        arity: args.len(),
    }));
    for arg in args.iter().rev() {
        work.push(Task::Plan(arg, depth + 1));
    }
    Ok(())
}

fn execute<'a>(
    emit: Emit<'a>,
    ops: &mut Vec<Instr>,
    work: &mut Vec<Task<'a>>,
) -> Result<(), String> {
    match emit {
        Emit::Literal(value) => {
            let mut counter = CountingWriter {
                count: 0,
                limit: usize::MAX,
            };
            serde_json::to_writer(&mut counter, value).map_err(|error| error.to_string())?;
            assert!(
                counter.count > 0,
                "literals must serialize to at least one byte"
            );
            push(ops, Instr::Const(Box::new(value.to_owned()), counter.count));
        }
        Emit::Name(name) => {
            if !valid_name(name) {
                return Err(format!("unknown name: {name}"));
            }
            push(ops, Instr::Name(String::from(name)));
        }
        Emit::Field(field) => push(ops, Instr::Field(field)),
        Emit::Index => push(ops, Instr::Index),
        Emit::Unary(op) => {
            if !valid_unary(&op) {
                return Err(format!("unknown unary operator {op}"));
            }
            push(ops, Instr::Unary(op));
        }
        Emit::Binary(op) => {
            assert!(
                valid_binary(&op),
                "planning must accept only known binary operators"
            );
            push(ops, Instr::Binary(op));
        }
        Emit::Call { name, arity } => {
            assert!(!name.is_empty(), "emitted calls must be named");
            push(ops, Instr::Call(name, arity));
        }
        Emit::MakeList(count) => {
            push(ops, Instr::MakeList(count));
        }
        Emit::MakeObject { keys } => {
            push(ops, Instr::MakeObject(keys));
        }
        Emit::Jump {
            is_and,
            right,
            depth,
        } => execute_jump(is_and, right, depth, ops, work),
        Emit::PatchJump { at, is_and } => execute_patch_jump(at, is_and, ops),
        Emit::JumpNotNull { right, depth } => execute_jump_not_null(right, depth, ops, work),
        Emit::PatchJumpNotNull { at } => execute_patch_jump_not_null(at, ops),
    }
    Ok(())
}

fn execute_jump<'a>(
    is_and: bool,
    right: &'a Expr,
    depth: usize,
    ops: &mut Vec<Instr>,
    work: &mut Vec<Task<'a>>,
) {
    let at = ops.len();
    if is_and {
        push(ops, Instr::JumpIfFalse(0));
    } else {
        push(ops, Instr::JumpIfTrue(0));
    }
    work.push(Task::Emit(Emit::PatchJump { at, is_and }));
    work.push(Task::Plan(right, depth));
}

fn execute_patch_jump(at: usize, is_and: bool, ops: &mut Vec<Instr>) {
    push(ops, Instr::Truthy);
    let end = ops.len();
    assert!(end > at, "patched jumps must target a later instruction");
    if is_and {
        ops[at] = Instr::JumpIfFalse(end);
    } else {
        ops[at] = Instr::JumpIfTrue(end);
    }
}

fn execute_jump_not_null<'a>(
    right: &'a Expr,
    depth: usize,
    ops: &mut Vec<Instr>,
    work: &mut Vec<Task<'a>>,
) {
    let at = ops.len();
    push(ops, Instr::JumpIfNotNull(0));
    work.push(Task::Emit(Emit::PatchJumpNotNull { at }));
    work.push(Task::Plan(right, depth));
}

fn execute_patch_jump_not_null(at: usize, ops: &mut Vec<Instr>) {
    let end = ops.len();
    assert!(end > at, "patched jumps must target a later instruction");
    ops[at] = Instr::JumpIfNotNull(end);
}

fn valid_unary(op: &str) -> bool {
    op == "!" || op == "+" || op == "-" || op == "not"
}

fn valid_binary(op: &str) -> bool {
    op == "=="
        || op == "!="
        || op == "in"
        || op == "+"
        || op == "-"
        || op == "*"
        || op == "/"
        || op == "%"
        || op == "<"
        || op == "<="
        || op == ">"
        || op == ">="
}

fn bounded_values(values: &[Value], keys: &[String]) -> Result<(), String> {
    let mut writer = CountingWriter {
        count: 2,
        limit: MAX_PAYLOAD_BYTES,
    };
    let mut seen_keys = 0usize;
    for key in keys.iter() {
        if seen_keys > 0 {
            writer.count = writer.count.saturating_add(1);
        }
        seen_keys += 1;
        serde_json::to_writer(&mut writer, key).map_err(|error| error.to_string())?;
    }
    assert_eq!(seen_keys, keys.len(), "every key must be counted");
    let mut seen_values = 0usize;
    for value in values.iter() {
        if seen_values > 0 || !keys.is_empty() {
            writer.count = writer.count.saturating_add(1);
        }
        seen_values += 1;
        serde_json::to_writer(&mut writer, value).map_err(|error| error.to_string())?;
    }
    assert_eq!(seen_values, values.len(), "every value must be counted");
    Ok(())
}

fn json_size(value: &Value) -> Result<usize, String> {
    let scalar = match value {
        Value::Null => Some(4),
        Value::Bool(true) => Some(4),
        Value::Bool(false) => Some(5),
        Value::Number(number) => Some(number.as_str().len()),
        Value::String(text) if text.is_empty() => Some(2),
        Value::String(_) | Value::Array(_) | Value::Object(_) => None,
    };
    if let Some(size) = scalar {
        assert!(size > 0, "scalar sizes must be positive");
        return Ok(size);
    }
    let mut writer = CountingWriter {
        count: 0,
        limit: MAX_LIVE_BYTES,
    };
    serde_json::to_writer(&mut writer, value).map_err(|error| error.to_string())?;
    assert!(writer.count > 0, "non-scalar values must serialize");
    Ok(writer.count)
}

fn bounded_result(value: Value, size: usize) -> Result<Value, String> {
    assert!(
        size <= MAX_LIVE_BYTES,
        "result size must respect the live limit"
    );
    if size > MAX_PAYLOAD_BYTES {
        Err("expression output exceeds byte limit".into())
    } else {
        Ok(value)
    }
}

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
        let prior = self.len();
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
        assert_eq!(self.len(), prior + 1, "push must grow the stack by one");
    }

    fn pop(&mut self) -> Option<T> {
        let prior = self.len();
        let value = if let Some(spill) = self.spill.as_mut() {
            spill.pop()
        } else {
            self.inline.pop()
        };
        self.refill_inline();
        assert!(
            self.len() + 1 == prior || value.is_none(),
            "pop must shrink the stack by one"
        );
        value
    }

    fn split_off(&mut self, at: usize) -> Self {
        assert!(at <= self.len(), "split point must be within the stack");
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
            assert!(!prefix.is_empty(), "interior splits must produce a prefix");
            self.spill = if tail.len() > INLINE_STACK_CAP {
                Some(tail)
            } else {
                self.inline = tail.into_iter().collect();
                None
            };
            return Self::from_vec(prefix);
        }
        let tail = self.inline.drain(at..).collect();
        Self {
            inline: tail,
            spill: None,
        }
    }

    fn refill_inline(&mut self) {
        let Some(mut spill) = self.spill.take() else {
            return;
        };
        if spill.len() <= INLINE_STACK_CAP {
            self.inline = spill.drain(..).collect();
            assert!(self.spill.is_none(), "drained spill must not be restored");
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
        let added = bytes.len();
        self.count = self.count.saturating_add(added);
        assert!(self.count >= added, "byte count must not overflow");
        if self.count > self.limit {
            return Err(io::Error::other("expression output exceeds byte limit"));
        }
        Ok(added)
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
    assert!(
        next >= *live_bytes,
        "live byte accounting must not overflow"
    );
    if next > MAX_LIVE_BYTES {
        return Err("expression live value limit exceeded".into());
    }
    *live_bytes = next;
    stack.push(value);
    sizes.push(size);
    assert_eq!(
        stack.len(),
        sizes.len(),
        "size tracking must mirror the stack"
    );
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
    assert!(
        size <= *live_bytes,
        "popped size must be accounted in live bytes"
    );
    *live_bytes = live_bytes.saturating_sub(size);
    assert_eq!(
        stack.len(),
        sizes.len(),
        "size tracking must mirror the stack"
    );
    Ok(value)
}

fn binary(op: &str, a: &Value, b: &Value) -> Result<Value, String> {
    assert!(!op.is_empty(), "binary operators must be named");
    match op {
        "==" => Ok(Value::Bool(eval::exact_equal(a, b))),
        "!=" => Ok(Value::Bool(!eval::exact_equal(a, b))),
        "+" => eval::add(a, b),
        "-" | "*" | "/" | "%" => eval::arithmetic(op, a, b),
        "<" | "<=" | ">" | ">=" => eval::compare(op, a, b),
        "in" => contains(a, b),
        other => Err(format!("unknown binary operator {other}")),
    }
}

fn contains(needle: &Value, haystack: &Value) -> Result<Value, String> {
    match haystack {
        Value::Array(items) => Ok(Value::Bool(
            items.iter().any(|item| eval::exact_equal(needle, item)),
        )),
        Value::String(text) => {
            let needle_text = needle
                .as_str()
                .ok_or_else(|| "`in` on a string requires a string needle".to_string())?;
            Ok(Value::Bool(text.contains(needle_text)))
        }
        Value::Object(map) => {
            let key = needle
                .as_str()
                .ok_or_else(|| "`in` on an object requires a string needle".to_string())?;
            Ok(Value::Bool(map.contains_key(key)))
        }
        other => Err(format!("`in` is not defined for {other:?}")),
    }
}

fn push(ops: &mut Vec<Instr>, op: Instr) {
    let prior = ops.len();
    ops.push(op);
    assert_eq!(
        ops.len(),
        prior + 1,
        "push must append exactly one instruction"
    );
}

fn validate(ops: &[Instr]) -> Result<(), String> {
    assert!(!ops.is_empty(), "validation requires emitted bytecode");
    if ops.len() > MAX_OPS {
        return Err("expression bytecode exceeds operation limit".into());
    }
    let mut jumps = 0usize;
    for instruction in ops.iter() {
        let target = match instruction {
            Instr::JumpIfFalse(target)
            | Instr::JumpIfTrue(target)
            | Instr::JumpIfNotNull(target) => *target,
            Instr::Const(_, _)
            | Instr::Name(_)
            | Instr::Field(_)
            | Instr::Index
            | Instr::Unary(_)
            | Instr::Binary(_)
            | Instr::Call(_, _)
            | Instr::Truthy
            | Instr::MakeList(_)
            | Instr::MakeObject(_) => continue,
        };
        jumps += 1;
        assert!(
            jumps <= ops.len(),
            "jump count must stay within bytecode size"
        );
        if target > ops.len() {
            return Err("invalid expression jump target".into());
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{MAX_PAYLOAD_BYTES, Program};
    use crate::expr::Expr;
    use serde_json::{Value, json};

    #[test]
    fn projected_field_matches_fallback() -> Result<(), String> {
        let expression = Expr::Field(Box::new(Expr::Name("input".to_owned())), "value".to_owned());
        let program = Program::compile(&expression)?;
        let expected = program.evaluate_with(|_| json!({"value": 7}))?;
        let actual = program.evaluate_projected(
            |_| json!(null),
            |name, field| (name == "input" && field == "value").then_some(json!(7)),
        )?;
        assert_eq!(actual, expected);
        let fallback = program.evaluate_projected(|_| json!({"value": 7}), |_, _| None)?;
        assert_eq!(fallback, expected);
        Ok(())
    }

    #[test]
    fn projected_field_preserves_short_circuit() -> Result<(), String> {
        let expression = Expr::Binary(
            "&&".to_owned(),
            Box::new(Expr::Literal(json!(false))),
            Box::new(Expr::Field(
                Box::new(Expr::Name("input".to_owned())),
                "value".to_owned(),
            )),
        );
        let program = Program::compile(&expression)?;
        let value = program.evaluate_projected(|_| json!(null), |_, _| None)?;
        assert_eq!(value, json!(false));
        Ok(())
    }

    #[test]
    fn nested_lists_do_not_double_count_child_bytes() -> Result<(), String> {
        let projected = Expr::Field(Box::new(Expr::Name("input".to_owned())), "value".to_owned());
        let resolver_data = || json!({"text": "y".repeat(MAX_PAYLOAD_BYTES - 17 * 1024)});
        let leaf = Expr::List(vec![projected, Expr::Name("params".to_owned())]);
        let expression = (0..40).fold(leaf, |value, _| Expr::List(vec![value]));
        let program = Program::compile(&expression)?;
        let value = program.evaluate_projected(
            |name| {
                (name == "params")
                    .then_some(resolver_data())
                    .unwrap_or(Value::Null)
            },
            |name, field| {
                (name == "input" && field == "value").then_some(json!("x".repeat(16 * 1024)))
            },
        )?;
        assert!(value.is_array());
        let mut leaf = &value;
        for _ in 0..40 {
            leaf = leaf
                .get(0)
                .ok_or_else(|| "missing nested list value".to_string())?;
        }
        assert_eq!(leaf.get(0), Some(&json!("x".repeat(16 * 1024))));
        assert_eq!(leaf.get(1), Some(&resolver_data()));
        let bytes = serde_json::to_vec(&value).map_err(|error| error.to_string())?;
        assert!(bytes.len() > MAX_PAYLOAD_BYTES - 2048);
        assert!(bytes.len() <= MAX_PAYLOAD_BYTES);
        Ok(())
    }

    #[test]
    fn nested_objects_do_not_double_count_child_bytes() -> Result<(), String> {
        let projected = Expr::Field(Box::new(Expr::Name("input".to_owned())), "value".to_owned());
        let resolver_data = || json!({"text": "y".repeat(MAX_PAYLOAD_BYTES - 17 * 1024)});
        let leaf = Expr::Object(vec![
            ("projected".to_owned(), projected),
            ("resolved".to_owned(), Expr::Name("params".to_owned())),
        ]);
        let expression = (0..40).fold(leaf, |value, index| {
            Expr::Object(vec![(format!("k{index}"), value)])
        });
        let program = Program::compile(&expression)?;
        let value = program.evaluate_projected(
            |name| {
                (name == "params")
                    .then_some(resolver_data())
                    .unwrap_or(Value::Null)
            },
            |name, field| {
                (name == "input" && field == "value").then_some(json!("x".repeat(16 * 1024)))
            },
        )?;
        assert!(value.is_object());
        let mut leaf = &value;
        for index in (0..40).rev() {
            leaf = leaf
                .get(format!("k{index}"))
                .ok_or_else(|| "missing nested object value".to_string())?;
        }
        assert_eq!(leaf.get("projected"), Some(&json!("x".repeat(16 * 1024))));
        assert_eq!(leaf.get("resolved"), Some(&resolver_data()));
        let bytes = serde_json::to_vec(&value).map_err(|error| error.to_string())?;
        assert!(bytes.len() > MAX_PAYLOAD_BYTES - 2048);
        assert!(bytes.len() <= MAX_PAYLOAD_BYTES);
        Ok(())
    }
}
