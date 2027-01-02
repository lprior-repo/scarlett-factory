use super::*;

pub(super) struct Machine<'a> {
    pub(super) ops: &'a [Instr],
    pub(super) stack: SmallStack<Value>,
    pub(super) sizes: SmallStack<usize>,
    pub(super) live_bytes: usize,
    pub(super) order: functions::SortOrder,
}

impl<'a> Machine<'a> {
    pub(super) fn step<R, P>(
        &mut self,
        ip: usize,
        resolve: &R,
        project: &P,
    ) -> Result<Option<usize>, String>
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

    pub(super) fn step_const(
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

    pub(super) fn step_name<R, P>(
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
        if let Some(Instr::Const(key, _)) = self.ops.get(ip + 1) {
            if let Some(field) = key.as_str() {
                if let Some(Instr::Index) = self.ops.get(ip + 2) {
                    if let Some(value) = project(name, field) {
                        self.push(value)?;
                        return Ok(Some(ip + 3));
                    }
                }
            }
        }
        let value = resolve(name);
        self.push(value)?;
        Ok(None)
    }

    pub(super) fn step_field(&mut self, field: &str) -> Result<Option<usize>, String> {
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

    pub(super) fn step_index(&mut self) -> Result<Option<usize>, String> {
        let index = self.pop()?;
        let base = self.pop()?;
        let value = eval::index_value(&base, &index)?;
        self.push(value)?;
        Ok(None)
    }

    pub(super) fn step_unary(&mut self, op: &str) -> Result<Option<usize>, String> {
        assert!(
            valid_unary(op),
            "bytecode must carry only valid unary operators"
        );
        let value = self.pop()?;
        let result = eval::unary(op, &value)?;
        self.push(result)?;
        Ok(None)
    }

    pub(super) fn step_binary(&mut self, op: &str) -> Result<Option<usize>, String> {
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

    pub(super) fn step_truthy(&mut self) -> Result<Option<usize>, String> {
        let value = self.pop()?;
        self.push(Value::Bool(functions::truthy(&value)))?;
        Ok(None)
    }

    pub(super) fn step_jump_if_false(&mut self, target: usize) -> Result<Option<usize>, String> {
        assert!(target <= self.ops.len(), "jump target must stay in bounds");
        let value = self.pop()?;
        if !functions::truthy(&value) {
            self.push(Value::Bool(false))?;
            return Ok(Some(target));
        }
        Ok(None)
    }

    pub(super) fn step_jump_if_true(&mut self, target: usize) -> Result<Option<usize>, String> {
        assert!(target <= self.ops.len(), "jump target must stay in bounds");
        let value = self.pop()?;
        if functions::truthy(&value) {
            self.push(Value::Bool(true))?;
            return Ok(Some(target));
        }
        Ok(None)
    }

    pub(super) fn step_jump_if_not_null(&mut self, target: usize) -> Result<Option<usize>, String> {
        assert!(target <= self.ops.len(), "jump target must stay in bounds");
        assert!(target > 0, "jump target must advance past the jump itself");
        if self.stack.last().is_some_and(|value| !value.is_null()) {
            return Ok(Some(target));
        }
        self.pop()?;
        Ok(None)
    }

    pub(super) fn step_call<R>(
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
        let value = functions::call(name, &self.stack.as_slice()[start..], resolve, self.order)?;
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

    pub(super) fn step_make_list(&mut self, count: usize) -> Result<Option<usize>, String> {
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

    pub(super) fn step_make_object(&mut self, keys: &[String]) -> Result<Option<usize>, String> {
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

    pub(super) fn push(&mut self, value: Value) -> Result<(), String> {
        push_checked(
            &mut self.stack,
            &mut self.sizes,
            value,
            &mut self.live_bytes,
        )
    }

    pub(super) fn pop(&mut self) -> Result<Value, String> {
        pop_checked(&mut self.stack, &mut self.sizes, &mut self.live_bytes)
    }

    pub(super) fn finish(mut self) -> Result<Value, String> {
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

pub(super) enum Task<'a> {
    Plan(&'a Expr, usize),
    Emit(Emit<'a>),
}

pub(super) enum Emit<'a> {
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

pub(super) fn execute<'a>(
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

pub(super) fn execute_jump<'a>(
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

pub(super) fn execute_patch_jump(at: usize, is_and: bool, ops: &mut Vec<Instr>) {
    push(ops, Instr::Truthy);
    let end = ops.len();
    assert!(end > at, "patched jumps must target a later instruction");
    if is_and {
        ops[at] = Instr::JumpIfFalse(end);
    } else {
        ops[at] = Instr::JumpIfTrue(end);
    }
}

pub(super) fn execute_jump_not_null<'a>(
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

pub(super) fn execute_patch_jump_not_null(at: usize, ops: &mut Vec<Instr>) {
    let end = ops.len();
    assert!(end > at, "patched jumps must target a later instruction");
    ops[at] = Instr::JumpIfNotNull(end);
}
