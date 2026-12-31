use super::{
    lexer::{self, Token},
    Expr,
};

pub(crate) fn parse(source: &str) -> Result<Expr, String> {
    let mut p = Parser {
        tokens: lexer::lex(source)?,
        pos: 0,
        depth: 0,
    };
    let e = p.expr(0)?;
    if !matches!(p.cur(), Token::End) {
        return Err("unexpected trailing token".into());
    }
    if ast_depth(&e) > 256 {
        return Err("expression nesting exceeds 256".into());
    }
    Ok(e)
}

fn ast_depth(expr: &Expr) -> usize {
    let mut max = 0usize;
    let mut pending = vec![(expr, 0usize)];
    while let Some((node, depth)) = pending.pop() {
        max = max.max(depth);
        match node {
            Expr::Field(value, _) | Expr::Unary(_, value) => pending.push((value, depth + 1)),
            Expr::Index(value, index) | Expr::Binary(_, value, index) => {
                pending.push((value, depth + 1));
                pending.push((index, depth + 1));
            }
            Expr::Call(_, args) | Expr::List(args) => {
                for arg in args {
                    pending.push((arg, depth + 1));
                }
            }
            Expr::Object(items) => {
                for (_, value) in items {
                    pending.push((value, depth + 1));
                }
            }
            Expr::Literal(_) | Expr::Name(_) => {}
        }
    }
    max
}
struct Parser {
    tokens: Vec<Token>,
    pos: usize,
    depth: usize,
}
impl Parser {
    fn cur(&self) -> &Token {
        self.tokens.get(self.pos).unwrap_or(&Token::End)
    }
    fn take(&mut self) -> Token {
        if self.pos >= self.tokens.len() {
            return Token::End;
        }
        let token = std::mem::replace(&mut self.tokens[self.pos], Token::End);
        self.pos = self.pos.saturating_add(1);
        token
    }
    fn expr(&mut self, min: u8) -> Result<Expr, String> {
        let mut left = self.prefix()?;
        let mut left_depth = 1usize;
        loop {
            let (l, r) = match self.cur() {
                Token::Op(x) if x != "not" => binding(x),
                _ => break,
            };
            if l < min {
                break;
            }
            let op = match self.take() {
                Token::Op(op) => op,
                _ => break,
            };
            self.depth += 1;
            if self.depth > 256 {
                self.depth -= 1;
                return Err("expression nesting exceeds 256".into());
            }
            let right = self.expr(r);
            self.depth -= 1;
            let right = right?;
            if left_depth >= 256 {
                return Err("expression nesting exceeds 256".into());
            }
            let op = match op.as_str() {
                "and" => "&&".to_owned(),
                "or" => "||".to_owned(),
                _ => op,
            };
            left = Expr::Binary(op, Box::new(left), Box::new(right));
            left_depth += 1;
        }
        Ok(left)
    }

    fn nested(&mut self, min: u8) -> Result<Expr, String> {
        self.depth += 1;
        if self.depth > 256 {
            self.depth -= 1;
            return Err("expression nesting exceeds 256".into());
        }
        let result = self.expr(min);
        self.depth -= 1;
        result
    }
    fn prefix(&mut self) -> Result<Expr, String> {
        let mut e = match self.take() {
            Token::Value(v) => Expr::Literal(v),
            Token::Name(n) => {
                if matches!(self.cur(), Token::LParen) {
                    self.nested_call(n)?
                } else if super::valid_name(&n) {
                    Expr::Name(n)
                } else {
                    return Err(format!("unknown identifier: {n}"));
                }
            }
            Token::Op(op) if op == "!" || op == "not" || op == "-" => {
                let inner = if matches!(self.cur(), Token::LParen) {
                    self.take();
                    let value = self.nested(0)?;
                    if !matches!(self.take(), Token::RParen) {
                        return Err("expected ')'".into());
                    }
                    value
                } else {
                    self.nested(13)?
                };
                Expr::Unary(op, Box::new(inner))
            }
            Token::LParen => {
                let x = self.nested(0)?;
                if !matches!(self.take(), Token::RParen) {
                    return Err("expected ')'".into());
                }
                x
            }
            Token::LBracket => self.nested_list()?,
            Token::LBrace => self.nested_object()?,
            _ => return Err("expected expression".into()),
        };
        let mut postfix_depth = 0usize;
        loop {
            e = match self.cur() {
                Token::Dot => {
                    self.take();
                    postfix_depth += 1;
                    if postfix_depth > 256 {
                        return Err("expression nesting exceeds 256".into());
                    }
                    let n = match self.take() {
                        Token::Name(n) => n,
                        _ => return Err("expected field name".into()),
                    };
                    Expr::Field(Box::new(e), n)
                }
                Token::LBracket => {
                    self.take();
                    postfix_depth += 1;
                    if postfix_depth > 256 {
                        return Err("expression nesting exceeds 256".into());
                    }
                    let i = self.nested(0)?;
                    if !matches!(self.take(), Token::RBracket) {
                        return Err("expected ']'".into());
                    }
                    Expr::Index(Box::new(e), Box::new(i))
                }
                _ => break,
            }
        }
        Ok(e)
    }
    fn nested_call(&mut self, name: String) -> Result<Expr, String> {
        self.depth += 1;
        if self.depth > 256 {
            self.depth -= 1;
            return Err("expression nesting exceeds 256".into());
        }
        let result = self.call(name);
        self.depth -= 1;
        result
    }

    fn nested_list(&mut self) -> Result<Expr, String> {
        self.depth += 1;
        if self.depth > 256 {
            self.depth -= 1;
            return Err("expression nesting exceeds 256".into());
        }
        let result = self.list();
        self.depth -= 1;
        result
    }

    fn nested_object(&mut self) -> Result<Expr, String> {
        self.depth += 1;
        if self.depth > 256 {
            self.depth -= 1;
            return Err("expression nesting exceeds 256".into());
        }
        let result = self.object();
        self.depth -= 1;
        result
    }

    fn call(&mut self, name: String) -> Result<Expr, String> {
        let (minimum, maximum) =
            super::functions::arity(&name).ok_or_else(|| format!("unknown function: {name}"))?;
        self.take();
        let mut args = Vec::new();
        if !matches!(self.cur(), Token::RParen) {
            loop {
                args.push(self.expr(0)?);
                if matches!(self.cur(), Token::Comma) {
                    self.take();
                    continue;
                }
                break;
            }
        }
        if !matches!(self.take(), Token::RParen) {
            return Err("expected ')'".into());
        }
        if args.len() < minimum || args.len() > maximum {
            return Err(format!("wrong arity for {name}"));
        }
        Ok(Expr::Call(name, args))
    }
    fn list(&mut self) -> Result<Expr, String> {
        let mut a = Vec::new();
        if matches!(self.cur(), Token::RBracket) {
            self.take();
            return Ok(Expr::List(a));
        }
        loop {
            a.push(self.expr(0)?);
            match self.take() {
                Token::Comma => {}
                Token::RBracket => break,
                _ => return Err("expected ',' or ']'".into()),
            }
        }
        Ok(Expr::List(a))
    }
    fn object(&mut self) -> Result<Expr, String> {
        let mut a = Vec::new();
        if matches!(self.cur(), Token::RBrace) {
            self.take();
            return Ok(Expr::Object(a));
        }
        loop {
            let k = match self.take() {
                Token::Name(n) => n,
                Token::Value(serde_json::Value::String(s)) => s,
                _ => return Err("expected object key".into()),
            };
            if !matches!(self.take(), Token::Colon) {
                return Err("expected ':'".into());
            }
            a.push((k, self.expr(0)?));
            match self.take() {
                Token::Comma => {}
                Token::RBrace => break,
                _ => return Err("expected ',' or '}'".into()),
            }
        }
        Ok(Expr::Object(a))
    }
}
fn binding(op: &str) -> (u8, u8) {
    match op {
        "or" | "||" => (1, 2),
        "and" | "&&" => (3, 4),
        "==" | "!=" | "in" => (5, 6),
        "<" | "<=" | ">" | ">=" => (7, 8),
        "+" | "-" => (9, 10),
        "*" | "/" | "%" => (11, 12),
        _ => (0, 0),
    }
}
