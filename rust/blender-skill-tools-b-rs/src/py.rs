//! Typed Python emitter. Blender-side programs are assembled from these values at runtime; no
//! Python source is kept on disk. Expressions and statements render with Python syntax and
//! escaping.

use std::fmt::Write as _;

#[derive(Clone, Debug)]
pub enum Arg {
    Pos(Expr),
    Kw(String, Expr),
    Star(Expr),
    DoubleStar(Expr),
}

#[derive(Clone, Debug)]
pub enum Expr {
    Name(String),
    Int(i64),
    Float(f64),
    Str(String),
    Bool(bool),
    None,
    List(Vec<Expr>),
    Tuple(Vec<Expr>),
    Dict(Vec<(Expr, Expr)>),
    Attr(Box<Expr>, String),
    Index(Box<Expr>, Box<Expr>),
    Slice(Option<Box<Expr>>, Option<Box<Expr>>),
    Call(Box<Expr>, Vec<Arg>),
    Bin(Box<Expr>, &'static str, Box<Expr>),
    Not(Box<Expr>),
    Neg(Box<Expr>),
    Ternary(Box<Expr>, Box<Expr>, Box<Expr>),
    Comp {
        elt: Box<Expr>,
        target: Box<Expr>,
        iter: Box<Expr>,
        cond: Option<Box<Expr>>,
    },
    Lambda(Vec<String>, Box<Expr>),
}

pub fn name(n: &str) -> Expr {
    Expr::Name(n.to_owned())
}
pub fn s(v: &str) -> Expr {
    Expr::Str(v.to_owned())
}
pub fn int(v: i64) -> Expr {
    Expr::Int(v)
}
pub fn float(v: f64) -> Expr {
    Expr::Float(v)
}
pub fn boolean(v: bool) -> Expr {
    Expr::Bool(v)
}
pub fn none() -> Expr {
    Expr::None
}
pub fn list(items: Vec<Expr>) -> Expr {
    Expr::List(items)
}
pub fn tuple(items: Vec<Expr>) -> Expr {
    Expr::Tuple(items)
}
pub fn dict(items: Vec<(Expr, Expr)>) -> Expr {
    Expr::Dict(items)
}
pub fn lambda(params: &[&str], body: Expr) -> Expr {
    Expr::Lambda(
        params.iter().map(|p| (*p).to_owned()).collect(),
        Box::new(body),
    )
}
/// `[elt for target in iter if cond]`
pub fn comp(elt: Expr, target: Expr, iter: Expr, cond: Option<Expr>) -> Expr {
    Expr::Comp {
        elt: Box::new(elt),
        target: Box::new(target),
        iter: Box::new(iter),
        cond: cond.map(Box::new),
    }
}
/// `a if cond else b`
pub fn ternary(cond: Expr, a: Expr, b: Expr) -> Expr {
    Expr::Ternary(Box::new(cond), Box::new(a), Box::new(b))
}
/// `func(args...)` for a free function such as `print` or `max`.
pub fn call(func: &str, args: Vec<Arg>) -> Expr {
    Expr::Call(Box::new(name(func)), args)
}
pub fn pos(e: Expr) -> Arg {
    Arg::Pos(e)
}
pub fn kw(k: &str, e: Expr) -> Arg {
    Arg::Kw(k.to_owned(), e)
}
pub fn star(e: Expr) -> Arg {
    Arg::Star(e)
}
pub fn dstar(e: Expr) -> Arg {
    Arg::DoubleStar(e)
}

impl Expr {
    pub fn attr(self, field: &str) -> Expr {
        Expr::Attr(Box::new(self), field.to_owned())
    }
    pub fn at(self, index: Expr) -> Expr {
        Expr::Index(Box::new(self), Box::new(index))
    }
    pub fn slice(self, lo: Option<Expr>, hi: Option<Expr>) -> Expr {
        Expr::Index(
            Box::new(self),
            Box::new(Expr::Slice(lo.map(Box::new), hi.map(Box::new))),
        )
    }
    pub fn method(self, m: &str, args: Vec<Arg>) -> Expr {
        Expr::Call(Box::new(self.attr(m)), args)
    }
    pub fn call0(self) -> Expr {
        Expr::Call(Box::new(self), Vec::new())
    }
    pub fn bin(self, op: &'static str, rhs: Expr) -> Expr {
        Expr::Bin(Box::new(self), op, Box::new(rhs))
    }
    pub fn not(self) -> Expr {
        Expr::Not(Box::new(self))
    }
    pub fn neg(self) -> Expr {
        Expr::Neg(Box::new(self))
    }
    pub fn eq(self, rhs: Expr) -> Expr {
        self.bin("==", rhs)
    }
    pub fn ne(self, rhs: Expr) -> Expr {
        self.bin("!=", rhs)
    }
    pub fn gt(self, rhs: Expr) -> Expr {
        self.bin(">", rhs)
    }
    pub fn lt(self, rhs: Expr) -> Expr {
        self.bin("<", rhs)
    }
    pub fn ge(self, rhs: Expr) -> Expr {
        self.bin(">=", rhs)
    }
    pub fn le(self, rhs: Expr) -> Expr {
        self.bin("<=", rhs)
    }
    pub fn is_in(self, rhs: Expr) -> Expr {
        self.bin("in", rhs)
    }
    pub fn is_none(self) -> Expr {
        self.bin("is", Expr::None)
    }
    pub fn is_not_none(self) -> Expr {
        self.bin("is not", Expr::None)
    }
    pub fn and(self, rhs: Expr) -> Expr {
        self.bin("and", rhs)
    }
    pub fn or(self, rhs: Expr) -> Expr {
        self.bin("or", rhs)
    }
    pub fn add(self, rhs: Expr) -> Expr {
        self.bin("+", rhs)
    }
    pub fn sub(self, rhs: Expr) -> Expr {
        self.bin("-", rhs)
    }
    pub fn mul(self, rhs: Expr) -> Expr {
        self.bin("*", rhs)
    }
    pub fn div(self, rhs: Expr) -> Expr {
        self.bin("/", rhs)
    }
    pub fn floordiv(self, rhs: Expr) -> Expr {
        self.bin("//", rhs)
    }
    pub fn modulo(self, rhs: Expr) -> Expr {
        self.bin("%", rhs)
    }
    pub fn pow(self, rhs: Expr) -> Expr {
        self.bin("**", rhs)
    }
}

/// Python string literal; escapes keep the emitted source single-line and unambiguous.
pub fn py_str(v: &str) -> String {
    let mut out = String::with_capacity(v.len() + 2);
    out.push('\'');
    for c in v.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '\'' => out.push_str("\\'"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 || c == '\u{7f}' => {
                let _ = write!(out, "\\x{:02x}", c as u32);
            }
            c => out.push(c),
        }
    }
    out.push('\'');
    out
}

fn py_float(v: f64) -> String {
    if v.is_nan() {
        "float('nan')".to_owned()
    } else if v.is_infinite() {
        if v > 0.0 {
            "float('inf')".to_owned()
        } else {
            "float('-inf')".to_owned()
        }
    } else {
        // Rust's Display never uses exponent notation for f64, so the literal is valid Python.
        let text = format!("{v}");
        if text.contains('.') {
            text
        } else {
            format!("{text}.0")
        }
    }
}

fn render_expr(e: &Expr) -> String {
    match e {
        Expr::Name(n) => n.clone(),
        Expr::Int(v) => v.to_string(),
        Expr::Float(v) => py_float(*v),
        Expr::Str(v) => py_str(v),
        Expr::Bool(true) => "True".to_owned(),
        Expr::Bool(false) => "False".to_owned(),
        Expr::None => "None".to_owned(),
        Expr::List(items) => format!("[{}]", join(items)),
        Expr::Tuple(items) => match items.len() {
            1 => format!("({},)", render_expr(&items[0])),
            _ => format!("({})", join(items)),
        },
        Expr::Dict(items) => {
            let body: Vec<String> = items
                .iter()
                .map(|(k, v)| format!("{}: {}", render_expr(k), render_expr(v)))
                .collect();
            format!("{{{}}}", body.join(", "))
        }
        Expr::Attr(base, field) => format!("{}.{field}", render_atom(base)),
        Expr::Index(base, idx) => match idx.as_ref() {
            Expr::Tuple(items) if items.len() > 1 => {
                format!("{}[{}]", render_atom(base), join(items))
            }
            _ => format!("{}[{}]", render_atom(base), render_expr(idx)),
        },
        Expr::Slice(lo, hi) => {
            let lo = lo.as_ref().map(|x| render_expr(x)).unwrap_or_default();
            let hi = hi.as_ref().map(|x| render_expr(x)).unwrap_or_default();
            format!("{lo}:{hi}")
        }
        Expr::Call(func, args) => {
            let rendered: Vec<String> = args
                .iter()
                .map(|a| match a {
                    Arg::Pos(e) => render_expr(e),
                    Arg::Kw(k, e) => format!("{k}={}", render_expr(e)),
                    Arg::Star(e) => format!("*{}", render_expr(e)),
                    Arg::DoubleStar(e) => format!("**{}", render_expr(e)),
                })
                .collect();
            format!("{}({})", render_atom(func), rendered.join(", "))
        }
        Expr::Bin(lhs, op, rhs) => format!("({} {op} {})", render_expr(lhs), render_expr(rhs)),
        Expr::Not(x) => format!("(not {})", render_expr(x)),
        Expr::Neg(x) => format!("(-{})", render_atom(x)),
        Expr::Ternary(c, a, b) => {
            format!(
                "({} if {} else {})",
                render_expr(a),
                render_expr(c),
                render_expr(b)
            )
        }
        Expr::Comp {
            elt,
            target,
            iter,
            cond,
        } => {
            let guard = cond
                .as_ref()
                .map(|c| format!(" if {}", render_expr(c)))
                .unwrap_or_default();
            format!(
                "[{} for {} in {}{guard}]",
                render_expr(elt),
                render_expr(target),
                render_expr(iter)
            )
        }
        Expr::Lambda(params, body) => {
            format!("(lambda {}: {})", params.join(", "), render_expr(body))
        }
    }
}

/// Expressions that bind tighter than any operator need no parentheses as a base.
fn render_atom(e: &Expr) -> String {
    match e {
        Expr::Name(_)
        | Expr::Attr(..)
        | Expr::Bin(..)
        | Expr::Not(_)
        | Expr::Neg(_)
        | Expr::Ternary(..)
        | Expr::Index(..)
        | Expr::Call(..)
        | Expr::Str(_)
        | Expr::Int(_)
        | Expr::Float(_)
        | Expr::List(_)
        | Expr::Dict(_)
        | Expr::Tuple(_)
        | Expr::Bool(_)
        | Expr::None
        | Expr::Comp { .. } => render_expr(e),
        _ => format!("({})", render_expr(e)),
    }
}

fn join(items: &[Expr]) -> String {
    items.iter().map(render_expr).collect::<Vec<_>>().join(", ")
}

#[derive(Clone, Debug)]
pub enum Stmt {
    Assign(Expr, Expr),
    AugAssign(Expr, &'static str, Expr),
    Expr(Expr),
    If(Vec<(Expr, Block)>, Option<Block>),
    For(Expr, Expr, Block),
    While(Expr, Block),
    With(Expr, Option<Expr>, Block),
    Try(Block, String, Block),
    TryExc(Block, String, String, Block),
    TryFinally(Block, Block),
    Def(String, Vec<String>, Block),
    Import(String, Option<String>),
    ImportFrom(String, Vec<String>),
    Raise(Expr),
    Return(Expr),
    Break,
    Continue,
    Pass,
    Comment(String),
}

#[derive(Clone, Debug, Default)]
pub struct Block(pub Vec<Stmt>);

impl Block {
    pub fn new() -> Self {
        Self(Vec::new())
    }
    pub fn push(&mut self, st: Stmt) -> &mut Self {
        self.0.push(st);
        self
    }
    pub fn assign(&mut self, target: Expr, value: Expr) -> &mut Self {
        self.push(Stmt::Assign(target, value))
    }
    /// `var = value` for a plain variable.
    pub fn set(&mut self, var: &str, value: Expr) -> &mut Self {
        self.push(Stmt::Assign(name(var), value))
    }
    pub fn aug(&mut self, target: Expr, op: &'static str, value: Expr) -> &mut Self {
        self.push(Stmt::AugAssign(target, op, value))
    }
    pub fn expr(&mut self, e: Expr) -> &mut Self {
        self.push(Stmt::Expr(e))
    }
    pub fn comment(&mut self, text: &str) -> &mut Self {
        self.push(Stmt::Comment(text.to_owned()))
    }
    pub fn pass(&mut self) -> &mut Self {
        self.push(Stmt::Pass)
    }
    pub fn brk(&mut self) -> &mut Self {
        self.push(Stmt::Break)
    }
    pub fn cont(&mut self) -> &mut Self {
        self.push(Stmt::Continue)
    }
    pub fn raise(&mut self, e: Expr) -> &mut Self {
        self.push(Stmt::Raise(e))
    }
    pub fn ret(&mut self, e: Expr) -> &mut Self {
        self.push(Stmt::Return(e))
    }
    pub fn import(&mut self, module: &str) -> &mut Self {
        self.push(Stmt::Import(module.to_owned(), None))
    }
    pub fn import_from(&mut self, module: &str, items: &[&str]) -> &mut Self {
        self.push(Stmt::ImportFrom(
            module.to_owned(),
            items.iter().map(|i| (*i).to_owned()).collect(),
        ))
    }
    pub fn if_(&mut self, cond: Expr, then: impl FnOnce(&mut Block)) -> &mut Self {
        let mut body = Block::new();
        then(&mut body);
        self.push(Stmt::If(vec![(cond, body)], None))
    }
    pub fn if_else(
        &mut self,
        cond: Expr,
        then: impl FnOnce(&mut Block),
        otherwise: impl FnOnce(&mut Block),
    ) -> &mut Self {
        let mut a = Block::new();
        then(&mut a);
        let mut b = Block::new();
        otherwise(&mut b);
        self.push(Stmt::If(vec![(cond, a)], Some(b)))
    }
    pub fn for_(&mut self, target: Expr, iter: Expr, body: impl FnOnce(&mut Block)) -> &mut Self {
        let mut blk = Block::new();
        body(&mut blk);
        self.push(Stmt::For(target, iter, blk))
    }
    pub fn while_(&mut self, cond: Expr, body: impl FnOnce(&mut Block)) -> &mut Self {
        let mut blk = Block::new();
        body(&mut blk);
        self.push(Stmt::While(cond, blk))
    }
    pub fn with_(
        &mut self,
        ctx: Expr,
        target: Option<Expr>,
        body: impl FnOnce(&mut Block),
    ) -> &mut Self {
        let mut blk = Block::new();
        body(&mut blk);
        self.push(Stmt::With(ctx, target, blk))
    }
    /// `try: ... except Exception as <var>: ...`
    pub fn try_(
        &mut self,
        var: &str,
        body: impl FnOnce(&mut Block),
        handler: impl FnOnce(&mut Block),
    ) -> &mut Self {
        let mut a = Block::new();
        body(&mut a);
        let mut b = Block::new();
        handler(&mut b);
        self.push(Stmt::Try(a, var.to_owned(), b))
    }
    /// `try: ... except <exc> as <var>: ...`
    pub fn try_exc(
        &mut self,
        exc: &str,
        var: &str,
        body: impl FnOnce(&mut Block),
        handler: impl FnOnce(&mut Block),
    ) -> &mut Self {
        let mut a = Block::new();
        body(&mut a);
        let mut b = Block::new();
        handler(&mut b);
        self.push(Stmt::TryExc(a, exc.to_owned(), var.to_owned(), b))
    }
    /// `try: ... finally: ...`
    pub fn try_finally(
        &mut self,
        body: impl FnOnce(&mut Block),
        fin: impl FnOnce(&mut Block),
    ) -> &mut Self {
        let mut a = Block::new();
        body(&mut a);
        let mut f = Block::new();
        fin(&mut f);
        self.push(Stmt::TryFinally(a, f))
    }
    pub fn def(
        &mut self,
        fname: &str,
        params: &[&str],
        body: impl FnOnce(&mut Block),
    ) -> &mut Self {
        let mut blk = Block::new();
        body(&mut blk);
        self.push(Stmt::Def(
            fname.to_owned(),
            params.iter().map(|p| (*p).to_owned()).collect(),
            blk,
        ))
    }
}

fn render_block(out: &mut String, block: &Block, depth: usize) {
    if block.0.is_empty() {
        line(out, depth, "pass");
        return;
    }
    for st in &block.0 {
        render_stmt(out, st, depth);
    }
}

fn line(out: &mut String, depth: usize, text: &str) {
    for _ in 0..depth {
        out.push_str("    ");
    }
    out.push_str(text);
    out.push('\n');
}

fn render_stmt(out: &mut String, st: &Stmt, d: usize) {
    match st {
        Stmt::Assign(t, v) => line(out, d, &format!("{} = {}", render_expr(t), render_expr(v))),
        Stmt::AugAssign(t, op, v) => {
            line(
                out,
                d,
                &format!("{} {op}= {}", render_expr(t), render_expr(v)),
            );
        }
        Stmt::Expr(e) => line(out, d, &render_expr(e)),
        Stmt::If(arms, otherwise) => {
            for (i, (cond, body)) in arms.iter().enumerate() {
                let kw = if i == 0 { "if" } else { "elif" };
                line(out, d, &format!("{kw} {}:", render_expr(cond)));
                render_block(out, body, d + 1);
            }
            if let Some(body) = otherwise {
                line(out, d, "else:");
                render_block(out, body, d + 1);
            }
        }
        Stmt::For(t, it, body) => {
            line(
                out,
                d,
                &format!("for {} in {}:", render_expr(t), render_expr(it)),
            );
            render_block(out, body, d + 1);
        }
        Stmt::While(c, body) => {
            line(out, d, &format!("while {}:", render_expr(c)));
            render_block(out, body, d + 1);
        }
        Stmt::With(ctx, target, body) => {
            let head = match target {
                Some(t) => format!("with {} as {}:", render_expr(ctx), render_expr(t)),
                None => format!("with {}:", render_expr(ctx)),
            };
            line(out, d, &head);
            render_block(out, body, d + 1);
        }
        Stmt::Try(body, var, handler) => {
            line(out, d, "try:");
            render_block(out, body, d + 1);
            line(out, d, &format!("except Exception as {var}:"));
            render_block(out, handler, d + 1);
        }
        Stmt::TryExc(body, exc, var, handler) => {
            line(out, d, "try:");
            render_block(out, body, d + 1);
            line(out, d, &format!("except {exc} as {var}:"));
            render_block(out, handler, d + 1);
        }
        Stmt::TryFinally(body, fin) => {
            line(out, d, "try:");
            render_block(out, body, d + 1);
            line(out, d, "finally:");
            render_block(out, fin, d + 1);
        }
        Stmt::Def(fname, params, body) => {
            line(out, d, &format!("def {fname}({}):", params.join(", ")));
            render_block(out, body, d + 1);
        }
        Stmt::Import(m, alias) => match alias {
            Some(a) => line(out, d, &format!("import {m} as {a}")),
            None => line(out, d, &format!("import {m}")),
        },
        Stmt::ImportFrom(m, items) => {
            line(out, d, &format!("from {m} import {}", items.join(", ")));
        }
        Stmt::Raise(e) => line(out, d, &format!("raise {}", render_expr(e))),
        Stmt::Return(e) => line(out, d, &format!("return {}", render_expr(e))),
        Stmt::Break => line(out, d, "break"),
        Stmt::Continue => line(out, d, "continue"),
        Stmt::Pass => line(out, d, "pass"),
        Stmt::Comment(text) => {
            for part in text.lines() {
                line(out, d, &format!("# {part}"));
            }
        }
    }
}

/// Renders a top-level block to Python source.
pub fn render(block: &Block) -> String {
    let mut out = String::new();
    render_block(&mut out, block, 0);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strings_escape_quotes_backslashes_and_newlines() {
        assert_eq!(py_str("a'b\\c\nd"), "'a\\'b\\\\c\\nd'");
    }

    #[test]
    fn floats_stay_python_floats() {
        assert_eq!(render(&Block(vec![Stmt::Expr(float(2.0))])), "2.0\n");
        assert_eq!(render(&Block(vec![Stmt::Expr(float(0.125))])), "0.125\n");
        assert_eq!(
            render(&Block(vec![Stmt::Expr(float(f64::NAN))])),
            "float('nan')\n"
        );
    }

    #[test]
    fn attribute_chains_over_compound_bases_are_parenthesized() {
        let mut b = Block::new();
        b.expr(name("a").add(name("b")).attr("c"));
        assert_eq!(render(&b), "(a + b).c\n");
    }

    #[test]
    fn nested_blocks_indent_and_empty_bodies_get_pass() {
        let mut b = Block::new();
        b.if_(name("x"), |t| {
            t.expr(call("print", vec![pos(s("y"))]));
        });
        b.for_(name("i"), name("xs"), |_| {});
        assert_eq!(
            render(&b),
            "if x:\n    print('y')\nfor i in xs:\n    pass\n"
        );
    }
}
