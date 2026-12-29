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
    let source = source.trim();
    let source = if let Some(inner) = source.strip_prefix("${{") {
        inner
            .strip_suffix("}}")
            .ok_or_else(|| "unterminated expression wrapper".to_owned())?
            .trim()
    } else {
        source
    };
    if source.is_empty() {
        return Err("empty expression".to_owned());
    }
    parser::parse(source)
}

pub fn evaluate(expr: &Expr, ctx: &Value) -> Result<Value, String> {
    Program::compile(expr)?.evaluate(ctx)
}
