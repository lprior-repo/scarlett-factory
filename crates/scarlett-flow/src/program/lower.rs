use super::*;

pub(super) fn lower(expr: &Expr, ops: &mut Vec<Instr>) -> Result<(), String> {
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

pub(super) fn plan<'a>(expr: &'a Expr, depth: usize, work: &mut Vec<Task<'a>>) -> Result<(), String> {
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

pub(super) fn plan_binary<'a>(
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

pub(super) fn plan_call<'a>(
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

pub(super) fn push(ops: &mut Vec<Instr>, op: Instr) {
    let prior = ops.len();
    ops.push(op);
    assert_eq!(
        ops.len(),
        prior + 1,
        "push must append exactly one instruction"
    );
}

pub(super) fn validate(ops: &[Instr]) -> Result<(), String> {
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
