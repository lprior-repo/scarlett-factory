pub(crate) mod eval;
pub(crate) mod functions;
mod lexer;
mod parser;

use crate::program::Program;
use serde_json::Value;

#[derive(Debug, PartialEq)]
pub enum Expr {
    Literal(Value),
    Name(String),
    Field(Box<Expr>, String),
    Index(Box<Expr>, Box<Expr>),
    Unary(String, Box<Expr>),
    Binary(String, Box<Expr>, Box<Expr>),
    Call(String, Vec<Expr>),
    List(Vec<Expr>),
    Object(Vec<(String, Expr)>),
}

pub(crate) fn valid_name(n: &str) -> bool {
    matches!(
        n,
        "token"
            | "input"
            | "inputs"
            | "nodes"
            | "kv"
            | "env"
            | "params"
            | "status"
            | "output"
            | "outcome"
            | "item"
            | "index"
            | "generation"
            | "attempt"
            | "node"
            | "run"
            | "scope_cancelled"
    )
}

pub fn parse(source: &str) -> Result<Expr, String> {
    let source_trimmed = source.trim();
    let inner_trimmed = if let Some(inner) = source_trimmed.strip_prefix("${{") {
        let inner_unwrapped = inner
            .strip_suffix("}}")
            .ok_or_else(|| "unterminated expression wrapper".to_owned())?;
        inner_unwrapped.trim()
    } else {
        source_trimmed
    };
    if inner_trimmed.is_empty() {
        return Err("empty expression".to_owned());
    }
    parser::parse(inner_trimmed)
}

pub fn evaluate(expr: &Expr, ctx: &Value) -> Result<Value, String> {
    Program::compile(expr)?.evaluate(ctx)
}
