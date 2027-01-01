use super::{
    Expr,
    lexer::{self, Token},
};

pub(crate) fn parse(source: &str) -> Result<Expr, String> {
    let tokens = lexer::lex(source)?;
    if source.is_empty() || source.len() > 4096 {
        return Err("invalid source length".into());
    }
    if tokens.is_empty() || tokens.len() > 2049 {
        return Err("invalid token count".into());
    }
    let mut p = Parser::new(tokens)?;
    p.parse_top()?;
    if p.pos < 1 || p.pos > p.tokens.len() {
        return Err("invalid parse position".into());
    }
    if !matches!(p.cur(), Token::End) {
        return Err("unexpected trailing token".into());
    }
    if p.vals.len() != 1 || !p.ops.is_empty() || p.expect_operand || p.expect_object_key {
        return Err("invalid expression".into());
    }
    let expr = p
        .vals
        .pop()
        .ok_or_else(|| "expected expression".to_owned())?;
    if !p.vals.is_empty() || !p.ops.is_empty() {
        return Err("invalid expression".into());
    }
    let depth = ast_depth(&expr)?;
    if depth > 256 {
        return Err("expression nesting exceeds 256".into());
    }
    Ok(expr)
}

fn ast_depth(expr: &Expr) -> Result<usize, String> {
    let mut max = 0usize;
    let mut pending: Vec<(&Expr, usize)> = vec![(expr, 0usize)];
    let mut steps = 0usize;
    while let Some((node, depth)) = pending.pop() {
        if steps >= 100000 {
            return Err("expression nesting exceeds 100000".into());
        }
        steps = steps.saturating_add(1);
        if depth > 100000 {
            return Err("expression nesting exceeds 100000".into());
        }
        max = max.max(depth);
        push_children(&mut pending, node, depth)?;
    }
    Ok(max)
}

fn push_children<'a>(
    pending: &mut Vec<(&'a Expr, usize)>,
    node: &'a Expr,
    depth: usize,
) -> Result<(), String> {
    let next_depth = depth.saturating_add(1);
    match node {
        Expr::Field(value, _) | Expr::Unary(_, value) => {
            pending.push((value, next_depth));
        }
        Expr::Index(value, index) | Expr::Binary(_, value, index) => {
            pending.push((value, next_depth));
            pending.push((index, next_depth));
        }
        Expr::Call(_, args) | Expr::List(args) => {
            if args.len() > 100000 {
                return Err("expression nesting exceeds 100000".into());
            }
            pending.extend(args.iter().map(|arg| (arg, next_depth)));
        }
        Expr::Object(items) => {
            if items.len() > 100000 {
                return Err("expression nesting exceeds 100000".into());
            }
            pending.extend(items.iter().map(|(_, value)| (value, next_depth)));
        }
        Expr::Literal(_) | Expr::Name(_) => {}
    }
    Ok(())
}

struct Parser {
    tokens: Vec<Token>,
    pos: usize,
    vals: Vec<Expr>,
    ops: Vec<OpFrame>,
    expect_operand: bool,
    expect_object_key: bool,
}

enum OpFrame {
    Bin {
        op: String,
        prec: u8,
    },
    Unary {
        op: String,
    },
    LParen {
        base: usize,
    },
    Call {
        name: String,
        base: usize,
        args: Vec<Expr>,
    },
    List {
        base: usize,
        items: Vec<Expr>,
    },
    Object {
        base: usize,
        items: Vec<(String, Expr)>,
        key: Option<String>,
    },
    Index {
        base: usize,
        base_expr: Expr,
    },
}

impl Parser {
    fn new(tokens: Vec<Token>) -> Result<Self, String> {
        if tokens.is_empty() || tokens.len() > 2049 {
            return Err("invalid token count".into());
        }
        Ok(Self {
            tokens,
            pos: 0,
            vals: Vec::new(),
            ops: Vec::new(),
            expect_operand: true,
            expect_object_key: false,
        })
    }

    fn cur(&self) -> &Token {
        match self.tokens.get(self.pos) {
            Some(token) => token,
            None => &Token::End,
        }
    }

    fn take(&mut self) -> Result<Token, String> {
        let next = self.pos.checked_add(1).ok_or("invalid parse position")?;
        if next <= self.pos || next > self.tokens.len() {
            return Err("invalid parse position".into());
        }
        match self.tokens.get_mut(self.pos) {
            Some(t) => {
                let token = std::mem::replace(t, Token::End);
                self.pos = next;
                assert!(self.pos <= self.tokens.len());
                assert!(self.pos > 0);
                Ok(token)
            }
            None => Ok(Token::End),
        }
    }

    fn check_depth(&self, delimiter: bool) -> Result<(), String> {
        assert!(self.ops.len() <= self.pos);
        assert!(self.pos <= self.tokens.len());
        let depth = self
            .ops
            .iter()
            .filter(|frame| !matches!(frame, OpFrame::Unary { .. } | OpFrame::Bin { .. }))
            .count();
        if delimiter && depth >= 256 {
            return Err("expression nesting exceeds 256".into());
        }
        Ok(())
    }

    fn push_primary(&mut self, e: Expr) -> Result<(), String> {
        if self.vals.len() > 100000 {
            return Err("expression nesting exceeds 100000".into());
        }
        self.vals.push(e);
        self.expect_operand = false;
        Ok(())
    }

    fn pop_val(&mut self) -> Result<Expr, String> {
        if self.vals.len() > 100000 {
            return Err("expression nesting exceeds 100000".into());
        }
        self.vals.pop().ok_or_else(|| "expected expression".into())
    }

    fn apply_top_bin(&mut self) -> Result<(), String> {
        if self.ops.is_empty() || self.ops.len() > 100000 {
            return Err("expected expression".into());
        }
        if self.vals.len() < 2 || self.vals.len() > 100000 {
            return Err("expected expression".into());
        }
        let Some(OpFrame::Bin { op, prec }) = self.ops.pop() else {
            return Err("expected expression".into());
        };
        if !(1..=12).contains(&prec) {
            return Err("expected expression".into());
        }
        let right = self.pop_val()?;
        let left = self.pop_val()?;
        self.vals.push(Expr::Binary(
            normalize_op(op),
            Box::new(left),
            Box::new(right),
        ));
        Ok(())
    }

    fn apply_top_unary(&mut self) -> Result<(), String> {
        if self.ops.is_empty() || self.ops.len() > 100000 {
            return Err("expected expression".into());
        }
        if self.vals.is_empty() || self.vals.len() > 100000 {
            return Err("expected expression".into());
        }
        let Some(OpFrame::Unary { op }) = self.ops.pop() else {
            return Err("expected expression".into());
        };
        let inner = self.pop_val()?;
        self.vals.push(Expr::Unary(op, Box::new(inner)));
        Ok(())
    }

    fn reduce_prec(&mut self, prec: u8) -> Result<(), String> {
        if !(1..=12).contains(&prec) {
            return Err("expected expression".into());
        }
        let mut steps = 0usize;
        while steps < 100000 {
            if self.ops.len() > 100000 {
                return Err("expression nesting exceeds 100000".into());
            }
            if !self.reduce_step(prec)? {
                break;
            }
            steps = steps.saturating_add(1);
        }
        if steps >= 100000 {
            return Err("expression nesting exceeds 100000".into());
        }
        Ok(())
    }

    fn reduce_step(&mut self, prec: u8) -> Result<bool, String> {
        match self.ops.last() {
            Some(OpFrame::Bin { prec: p, .. }) => {
                if !(1..=12).contains(p) {
                    return Err("expected expression".into());
                }
                if *p < prec {
                    return Ok(false);
                }
                self.apply_top_bin()?;
                Ok(true)
            }
            Some(OpFrame::Unary { .. }) => {
                self.apply_top_unary()?;
                Ok(true)
            }
            _ => Ok(false),
        }
    }

    fn reduce_until_delim(&mut self) -> Result<(), String> {
        if self.ops.len() > 100000 {
            return Err("expression nesting exceeds 100000".into());
        }
        let mut steps = 0usize;
        while steps < 100000 {
            if self.ops.len() > 100000 {
                return Err("expression nesting exceeds 100000".into());
            }
            if !self.reduce_until_step()? {
                break;
            }
            steps = steps.saturating_add(1);
        }
        if steps >= 100000 {
            return Err("expression nesting exceeds 100000".into());
        }
        Ok(())
    }

    fn reduce_until_step(&mut self) -> Result<bool, String> {
        match self.ops.last() {
            Some(OpFrame::Bin { .. }) => {
                self.apply_top_bin()?;
                Ok(true)
            }
            Some(OpFrame::Unary { .. }) => {
                self.apply_top_unary()?;
                Ok(true)
            }
            _ => Ok(false),
        }
    }

    fn parse_top(&mut self) -> Result<(), String> {
        if self.tokens.is_empty() || self.tokens.len() > 2049 {
            return Err("invalid token count".into());
        }
        let mut steps = 0usize;
        while steps < 100000 {
            if self.pos > self.tokens.len() {
                return Err("invalid parse position".into());
            }
            let start = self.pos;
            if self.expect_object_key {
                self.object_key()?;
            } else if self.expect_operand {
                self.primary()?;
            } else if !self.infix()? {
                break;
            }
            if self.pos <= start || self.pos > self.tokens.len() {
                return Err("invalid parse position".into());
            }
            steps = steps.saturating_add(1);
        }
        if steps >= 100000 {
            return Err("expression nesting exceeds 100000".into());
        }
        if !matches!(self.cur(), Token::End) {
            return Err("unexpected trailing token".into());
        }
        Ok(())
    }

    fn object_key(&mut self) -> Result<(), String> {
        if !self.expect_object_key {
            return Err("expected object key".into());
        }
        if self.ops.is_empty() || self.ops.len() > 100000 {
            return Err("expected object key".into());
        }
        let key = match self.take()? {
            Token::Name(n) => n,
            Token::Value(serde_json::Value::String(s)) => s,
            Token::Value(_) => return Err("expected object key".into()),
            Token::Op(_) => return Err("expected object key".into()),
            Token::LParen => return Err("expected object key".into()),
            Token::RParen => return Err("expected object key".into()),
            Token::LBracket => return Err("expected object key".into()),
            Token::RBracket => return Err("expected object key".into()),
            Token::LBrace => return Err("expected object key".into()),
            Token::RBrace => return Err("expected object key".into()),
            Token::Comma => return Err("expected object key".into()),
            Token::Colon => return Err("expected object key".into()),
            Token::Dot => return Err("expected object key".into()),
            Token::End => return Err("expected object key".into()),
        };
        if key.len() > 4096 {
            return Err("invalid object key".into());
        }
        match self.take()? {
            Token::Colon => {}
            Token::Value(_) => return Err("expected ':'".into()),
            Token::Name(_) => return Err("expected ':'".into()),
            Token::Op(_) => return Err("expected ':'".into()),
            Token::LParen => return Err("expected ':'".into()),
            Token::RParen => return Err("expected ':'".into()),
            Token::LBracket => return Err("expected ':'".into()),
            Token::RBracket => return Err("expected ':'".into()),
            Token::LBrace => return Err("expected ':'".into()),
            Token::RBrace => return Err("expected ':'".into()),
            Token::Comma => return Err("expected ':'".into()),
            Token::Dot => return Err("expected ':'".into()),
            Token::End => return Err("expected ':'".into()),
        }
        match self.ops.last_mut() {
            Some(OpFrame::Object { key: slot, .. }) => *slot = Some(key),
            Some(_) => return Err("expected object key".into()),
            None => return Err("expected object key".into()),
        }
        self.expect_object_key = false;
        self.expect_operand = true;
        Ok(())
    }

    fn primary(&mut self) -> Result<(), String> {
        if !self.expect_operand {
            return Err("expected expression".into());
        }
        if self.tokens.is_empty() || self.tokens.len() > 2049 {
            return Err("invalid token count".into());
        }
        match self.take()? {
            Token::Value(v) => {
                self.push_primary(Expr::Literal(v))?;
                Ok(())
            }
            Token::Name(n) => self.primary_name(n),
            Token::Op(op) => self.prefix_op(op),
            Token::LParen => {
                self.check_depth(true)?;
                self.ops.push(OpFrame::LParen {
                    base: self.vals.len(),
                });
                Ok(())
            }
            Token::LBracket => {
                self.check_depth(true)?;
                self.ops.push(OpFrame::List {
                    base: self.vals.len(),
                    items: Vec::new(),
                });
                if matches!(self.cur(), Token::RBracket) {
                    self.close_rbracket()?;
                    assert!(!self.expect_operand);
                }
                Ok(())
            }
            Token::LBrace => {
                self.check_depth(true)?;
                self.ops.push(OpFrame::Object {
                    base: self.vals.len(),
                    items: Vec::new(),
                    key: None,
                });
                if matches!(self.cur(), Token::RBrace) {
                    self.close_rbrace()?;
                    assert!(!self.expect_operand);
                } else {
                    self.expect_object_key = true;
                }
                Ok(())
            }
            Token::RParen => Err("expected expression".into()),
            Token::RBracket => Err("expected expression".into()),
            Token::RBrace => Err("expected expression".into()),
            Token::Comma => Err("expected expression".into()),
            Token::Colon => Err("expected expression".into()),
            Token::Dot => Err("expected expression".into()),
            Token::End => Err("expected expression".into()),
        }
    }

    fn primary_name(&mut self, n: String) -> Result<(), String> {
        if n.is_empty() || n.len() > 4096 {
            return Err(format!("invalid identifier: {n}"));
        }
        if matches!(self.cur(), Token::LParen) {
            let arity =
                super::functions::arity(&n).ok_or_else(|| format!("unknown function: {n}"))?;
            if arity.0 > 100000 || arity.1 > 100000 {
                return Err(format!("invalid arity for {n}"));
            }
            self.check_depth(true)?;
            self.take()?;
            self.ops.push(OpFrame::Call {
                name: n,
                base: self.vals.len(),
                args: Vec::new(),
            });
            self.expect_operand = true;
            if matches!(self.cur(), Token::RParen) {
                self.close_rparen()?;
                assert!(!self.expect_operand);
            }
            Ok(())
        } else if super::valid_name(&n) {
            self.push_primary(Expr::Name(n))?;
            Ok(())
        } else {
            Err(format!("unknown identifier: {n}"))
        }
    }

    fn prefix_op(&mut self, op: String) -> Result<(), String> {
        if op.is_empty() || op.len() >= 10 {
            return Err("expected expression".into());
        }
        if is_unary_op(&op) {
            self.check_depth(false)?;
            self.ops.push(OpFrame::Unary { op });
            self.expect_operand = true;
            Ok(())
        } else {
            Err("expected expression".into())
        }
    }

    fn push_binary(&mut self, op: String) -> Result<(), String> {
        let (left_prec, right_prec) = binding(&op);
        if !(1..=12).contains(&left_prec) || right_prec.checked_sub(left_prec) != Some(1) {
            return Err("expected expression".into());
        }
        self.reduce_prec(left_prec)?;
        self.check_depth(false)?;
        self.ops.push(OpFrame::Bin {
            op,
            prec: left_prec,
        });
        self.expect_operand = true;
        Ok(())
    }

    fn infix(&mut self) -> Result<bool, String> {
        if self.expect_operand || self.expect_object_key {
            return Err("expected expression".into());
        }
        match self.cur() {
            Token::Dot => {
                self.dot()?;
                Ok(true)
            }
            Token::LBracket => {
                self.start_index()?;
                Ok(true)
            }
            Token::Op(_) => self.op_infix(),
            Token::RParen => self.close_rparen(),
            Token::RBracket => self.close_rbracket(),
            Token::RBrace => self.close_rbrace(),
            Token::Comma => self.comma(),
            Token::Value(_) => self.unexpected(),
            Token::Name(_) => self.unexpected(),
            Token::LParen => self.unexpected(),
            Token::LBrace => self.unexpected(),
            Token::Colon => self.unexpected(),
            Token::End => self.unexpected(),
        }
    }

    fn op_infix(&mut self) -> Result<bool, String> {
        if self.expect_operand || self.expect_object_key {
            return Err("expected expression".into());
        }
        match self.take()? {
            Token::Op(op) => {
                if op.is_empty() || op.len() >= 10 {
                    return Err("expected expression".into());
                }
                if is_binary_op(&op) {
                    self.push_binary(op)?;
                    Ok(true)
                } else {
                    Err("expected binary operator".into())
                }
            }
            Token::Value(_) => Ok(false),
            Token::Name(_) => Ok(false),
            Token::LParen => Ok(false),
            Token::RParen => Ok(false),
            Token::LBracket => Ok(false),
            Token::RBracket => Ok(false),
            Token::LBrace => Ok(false),
            Token::RBrace => Ok(false),
            Token::Comma => Ok(false),
            Token::Colon => Ok(false),
            Token::Dot => Ok(false),
            Token::End => Ok(false),
        }
    }

    fn unexpected(&mut self) -> Result<bool, String> {
        if self.ops.len() > 100000 {
            return Err("expression nesting exceeds 100000".into());
        }
        self.reduce_until_delim()?;
        match self.ops.last() {
            Some(OpFrame::LParen { .. }) => Err("expected ')'".into()),
            Some(OpFrame::Call { .. }) => Err("expected ')'".into()),
            Some(OpFrame::List { .. }) => Err("expected ',' or ']'".into()),
            Some(OpFrame::Object { .. }) => Err("expected ',' or '}'".into()),
            Some(OpFrame::Index { .. }) => Err("expected ']'".into()),
            Some(OpFrame::Bin { .. }) => Ok(false),
            Some(OpFrame::Unary { .. }) => Ok(false),
            None => Ok(false),
        }
    }

    fn close_rparen(&mut self) -> Result<bool, String> {
        self.take()?;
        if self.ops.is_empty() || self.ops.len() > 100000 {
            return Err("expected ')'".into());
        }
        self.reduce_until_delim()?;
        match self.ops.pop() {
            Some(OpFrame::LParen { base }) => {
                if self.vals.len() <= base || self.vals.len() > 100000 {
                    return Err("expected expression".into());
                }
                let e = self.pop_val()?;
                self.push_primary(e)?;
                Ok(true)
            }
            Some(OpFrame::Call { name, base, args }) => {
                if self.vals.len() < base || self.vals.len() > 100000 {
                    return Err("expected expression".into());
                }
                let mut args = args;
                if self.vals.len() > base {
                    let e = self.pop_val()?;
                    args.push(e);
                }
                let arity = super::functions::arity(&name)
                    .ok_or_else(|| format!("unknown function: {name}"))?;
                if arity.0 > 100000 || arity.1 > 100000 {
                    return Err(format!("invalid arity for {name}"));
                }
                if args.len() < arity.0 || args.len() > arity.1 {
                    return Err(format!("wrong arity for {name}"));
                }
                self.push_primary(Expr::Call(name, args))?;
                Ok(true)
            }
            Some(OpFrame::List { .. }) => Err("expected ',' or ']'".into()),
            Some(OpFrame::Object { .. }) => Err("expected ',' or '}'".into()),
            Some(OpFrame::Index { .. }) => Err("expected ']'".into()),
            Some(OpFrame::Bin { .. }) => Err("expected ')'".into()),
            Some(OpFrame::Unary { .. }) => Err("expected ')'".into()),
            None => Ok(false),
        }
    }

    fn close_rbracket(&mut self) -> Result<bool, String> {
        self.take()?;
        if self.ops.is_empty() || self.ops.len() > 100000 {
            return Err("expected ']'".into());
        }
        self.reduce_until_delim()?;
        match self.ops.pop() {
            Some(OpFrame::List { base, items }) => {
                if self.vals.len() < base || self.vals.len() > 100000 {
                    return Err("expected expression".into());
                }
                let mut items = items;
                if self.vals.len() > base {
                    let e = self.pop_val()?;
                    items.push(e);
                }
                self.push_primary(Expr::List(items))?;
                Ok(true)
            }
            Some(OpFrame::Index { base, base_expr }) => {
                if self.vals.len() <= base || self.vals.len() > 100000 {
                    return Err("expected expression".into());
                }
                let e = self.pop_val()?;
                self.push_primary(Expr::Index(Box::new(base_expr), Box::new(e)))?;
                Ok(true)
            }
            Some(OpFrame::LParen { .. }) => Err("expected ')'".into()),
            Some(OpFrame::Call { .. }) => Err("expected ')'".into()),
            Some(OpFrame::Object { .. }) => Err("expected ',' or '}'".into()),
            Some(OpFrame::Bin { .. }) => Err("expected ']'".into()),
            Some(OpFrame::Unary { .. }) => Err("expected ']'".into()),
            None => Ok(false),
        }
    }

    fn close_rbrace(&mut self) -> Result<bool, String> {
        self.take()?;
        if self.ops.is_empty() || self.ops.len() > 100000 {
            return Err("expected '}'".into());
        }
        self.reduce_until_delim()?;
        match self.ops.pop() {
            Some(OpFrame::Object { base, items, key }) => {
                if self.vals.len() < base || self.vals.len() > 100000 {
                    return Err("expected expression".into());
                }
                let mut items = items;
                if self.vals.len() > base {
                    let e = self.pop_val()?;
                    let Some(k) = key else {
                        return Err("expected object key".into());
                    };
                    items.push((k, e));
                }
                self.push_primary(Expr::Object(items))?;
                Ok(true)
            }
            Some(OpFrame::LParen { .. }) => Err("expected ')'".into()),
            Some(OpFrame::Call { .. }) => Err("expected ')'".into()),
            Some(OpFrame::List { .. }) => Err("expected ',' or ']'".into()),
            Some(OpFrame::Index { .. }) => Err("expected ']'".into()),
            Some(OpFrame::Bin { .. }) => Err("expected '}'".into()),
            Some(OpFrame::Unary { .. }) => Err("expected '}'".into()),
            None => Ok(false),
        }
    }

    fn comma(&mut self) -> Result<bool, String> {
        self.take()?;
        if self.ops.is_empty() || self.ops.len() > 100000 {
            return Err("expected ','".into());
        }
        self.reduce_until_delim()?;
        match self.ops.last() {
            Some(OpFrame::Call { .. }) => self.comma_call(),
            Some(OpFrame::List { .. }) => self.comma_list(),
            Some(OpFrame::Object { .. }) => self.comma_object(),
            Some(OpFrame::LParen { .. }) => Err("expected ')'".into()),
            Some(OpFrame::Index { .. }) => Err("expected ']'".into()),
            Some(OpFrame::Bin { .. }) => Ok(false),
            Some(OpFrame::Unary { .. }) => Ok(false),
            None => Ok(false),
        }
    }

    fn comma_call(&mut self) -> Result<bool, String> {
        if self.ops.is_empty() || self.ops.len() > 100000 {
            return Err("expected ',' or ')'".into());
        }
        let e = self.pop_val()?;
        match self.ops.pop() {
            Some(OpFrame::Call {
                name,
                base,
                mut args,
            }) => {
                if self.vals.len() < base || self.vals.len() > 100000 {
                    return Err("expected ',' or ')'".into());
                }
                args.push(e);
                self.ops.push(OpFrame::Call { name, base, args });
                self.expect_operand = true;
                Ok(true)
            }
            Some(_) => Err("expected ',' or ')'".into()),
            None => Ok(false),
        }
    }

    fn comma_list(&mut self) -> Result<bool, String> {
        if self.ops.is_empty() || self.ops.len() > 100000 {
            return Err("expected ',' or ']'".into());
        }
        let e = self.pop_val()?;
        match self.ops.pop() {
            Some(OpFrame::List { base, mut items }) => {
                if self.vals.len() < base || self.vals.len() > 100000 {
                    return Err("expected ',' or ']'".into());
                }
                items.push(e);
                self.ops.push(OpFrame::List { base, items });
                self.expect_operand = true;
                Ok(true)
            }
            Some(_) => Err("expected ',' or '] '".into()),
            None => Ok(false),
        }
    }

    fn comma_object(&mut self) -> Result<bool, String> {
        if self.ops.is_empty() || self.ops.len() > 100000 {
            return Err("expected ',' or '}'".into());
        }
        let e = self.pop_val()?;
        match self.ops.pop() {
            Some(OpFrame::Object {
                base,
                mut items,
                key,
            }) => {
                if self.vals.len() < base || self.vals.len() > 100000 {
                    return Err("expected ',' or '}'".into());
                }
                let Some(k) = key else {
                    return Err("expected object key".into());
                };
                items.push((k, e));
                self.ops.push(OpFrame::Object {
                    base,
                    items,
                    key: None,
                });
                self.expect_object_key = true;
                self.expect_operand = true;
                Ok(true)
            }
            Some(_) => Err("expected ',' or '}'".into()),
            None => Ok(false),
        }
    }

    fn dot(&mut self) -> Result<(), String> {
        if self.vals.is_empty() || self.vals.len() > 100000 {
            return Err("expected field name".into());
        }
        self.take()?;
        let base = self.pop_val()?;
        match self.take()? {
            Token::Name(n) => {
                if n.is_empty() || n.len() > 4096 {
                    return Err("expected field name".into());
                }
                self.push_primary(Expr::Field(Box::new(base), n))?;
                Ok(())
            }
            Token::Value(_) => Err("expected field name".into()),
            Token::Op(_) => Err("expected field name".into()),
            Token::LParen => Err("expected field name".into()),
            Token::RParen => Err("expected field name".into()),
            Token::LBracket => Err("expected field name".into()),
            Token::RBracket => Err("expected field name".into()),
            Token::LBrace => Err("expected field name".into()),
            Token::RBrace => Err("expected field name".into()),
            Token::Comma => Err("expected field name".into()),
            Token::Colon => Err("expected field name".into()),
            Token::Dot => Err("expected field name".into()),
            Token::End => Err("expected field name".into()),
        }
    }

    fn start_index(&mut self) -> Result<(), String> {
        if self.vals.is_empty() || self.vals.len() > 100000 {
            return Err("expected expression".into());
        }
        self.take()?;
        let base_expr = self.pop_val()?;
        self.check_depth(true)?;
        self.ops.push(OpFrame::Index {
            base: self.vals.len(),
            base_expr,
        });
        self.expect_operand = true;
        Ok(())
    }
}

fn is_unary_op(op: &str) -> bool {
    if op.is_empty() || op.len() >= 10 {
        return false;
    }
    matches!(op, "!" | "not" | "-")
}

fn is_binary_op(op: &str) -> bool {
    if op.is_empty() || op.len() >= 10 {
        return false;
    }
    matches!(
        op,
        "or" | "||"
            | "and"
            | "&&"
            | "=="
            | "!="
            | "in"
            | "<"
            | "<="
            | ">"
            | ">="
            | "+"
            | "-"
            | "*"
            | "/"
            | "%"
    )
}

fn binding(op: &str) -> (u8, u8) {
    if op.is_empty() || op.len() >= 10 {
        return (0, 0);
    }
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

fn normalize_op(op: String) -> String {
    if op.is_empty() || op.len() >= 10 {
        return op;
    }
    match op.as_str() {
        "and" => "&&".to_owned(),
        "or" => "||".to_owned(),
        _ => op,
    }
}
