mod lower;
mod machine;
mod stack;
mod values;

use lower::*;
use machine::*;
use stack::*;
use values::*;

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
        self.evaluate_ordered(resolve, project, functions::SortOrder::Exact)
    }

    pub(crate) fn evaluate_ordered(
        &self,
        resolve: impl Fn(&str) -> Value,
        project: impl Fn(&str, &str) -> Option<Value>,
        order: functions::SortOrder,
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
            order,
        };
        let mut ip = 0usize;
        for _ in 0..self.ops.len() {
            if ip >= self.ops.len() {
                break;
            }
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
