#[derive(Clone, Debug)]
pub struct Regex {
    expr: Expr,
}

#[derive(Clone, Debug)]
enum Expr {
    Alt(Vec<Vec<Item>>),
}

#[derive(Clone, Debug)]
struct Item {
    atom: Atom,
    quant: Quant,
}

#[derive(Clone, Debug)]
enum Atom {
    Literal(char),
    AnyNonNewline,
    Class(CharClass),
    StartOfText,
    EndOfText,
    Group(Expr),
    Lookahead(Expr, bool),
}

#[derive(Clone, Debug)]
enum CharClass {
    Space,
    NotSpace,
    Digit,
    NotDigit,
    Word,
    NotWord,
    Set {
        negated: bool,
        ranges: Vec<ClassEntry>,
    },
}

#[derive(Clone, Debug)]
enum ClassEntry {
    Single(char),
    Range(char, char),
    Builtin(CharClass),
}

#[derive(Clone, Copy, Debug)]
enum Quant {
    One,
    ZeroOrMore { lazy: bool },
    OneOrMore { lazy: bool },
    ZeroOrOne { lazy: bool },
}

impl CharClass {
    fn matches(&self, ch: char) -> bool {
        match self {
            CharClass::Space => matches!(ch, ' ' | '\t' | '\n' | '\r' | '\x0c' | '\x0b'),
            CharClass::NotSpace => !CharClass::Space.matches(ch),
            CharClass::Digit => ch.is_ascii_digit(),
            CharClass::NotDigit => !ch.is_ascii_digit(),
            CharClass::Word => ch.is_ascii_alphanumeric() || ch == '_',
            CharClass::NotWord => !(ch.is_ascii_alphanumeric() || ch == '_'),
            CharClass::Set { negated, ranges } => {
                let matched = ranges.iter().any(|entry| match entry {
                    ClassEntry::Single(c) => *c == ch,
                    ClassEntry::Range(a, b) => ch >= *a && ch <= *b,
                    ClassEntry::Builtin(cc) => cc.matches(ch),
                });
                if *negated { !matched } else { matched }
            }
        }
    }
}

struct Parser<'a> {
    chars: Vec<char>,
    pos: usize,
    _marker: std::marker::PhantomData<&'a ()>,
}

impl<'a> Parser<'a> {
    fn new(pattern: &'a str) -> Self {
        Self {
            chars: pattern.chars().collect(),
            pos: 0,
            _marker: std::marker::PhantomData,
        }
    }

    fn peek(&self) -> Option<char> {
        self.chars.get(self.pos).copied()
    }

    fn next(&mut self) -> Option<char> {
        let ch = self.chars.get(self.pos).copied()?;
        self.pos += 1;
        Some(ch)
    }

    fn parse_expr(&mut self, stop_at_rparen: bool) -> Result<Expr, String> {
        let mut branches = Vec::new();
        let mut current = Vec::new();
        while let Some(ch) = self.peek() {
            if stop_at_rparen && ch == ')' {
                break;
            }
            if ch == '|' {
                self.next();
                branches.push(current);
                current = Vec::new();
                continue;
            }
            let atom = self.parse_atom()?;
            let quant = self.parse_quant();
            current.push(Item { atom, quant });
        }
        branches.push(current);
        Ok(Expr::Alt(branches))
    }

    fn parse_atom(&mut self) -> Result<Atom, String> {
        let ch = self
            .next()
            .ok_or_else(|| "unexpected end of pattern".to_owned())?;
        match ch {
            '\\' => self.parse_escape(),
            '.' => Ok(Atom::AnyNonNewline),
            '^' => Ok(Atom::StartOfText),
            '$' => Ok(Atom::EndOfText),
            '[' => self.parse_bracket_class(),
            '(' => self.parse_group(),
            ')' => Err("unmatched ')'".to_owned()),
            '*' | '+' | '?' => Err(format!("unexpected quantifier '{ch}'")),
            other => Ok(Atom::Literal(other)),
        }
    }

    fn parse_escape(&mut self) -> Result<Atom, String> {
        let ch = self.next().ok_or_else(|| "trailing backslash".to_owned())?;
        match ch {
            's' => Ok(Atom::Class(CharClass::Space)),
            'S' => Ok(Atom::Class(CharClass::NotSpace)),
            'd' => Ok(Atom::Class(CharClass::Digit)),
            'D' => Ok(Atom::Class(CharClass::NotDigit)),
            'w' => Ok(Atom::Class(CharClass::Word)),
            'W' => Ok(Atom::Class(CharClass::NotWord)),
            'n' => Ok(Atom::Literal('\n')),
            'r' => Ok(Atom::Literal('\r')),
            't' => Ok(Atom::Literal('\t')),
            other => Ok(Atom::Literal(other)),
        }
    }

    fn parse_bracket_class(&mut self) -> Result<Atom, String> {
        let negated = if self.peek() == Some('^') {
            self.next();
            true
        } else {
            false
        };
        let mut ranges = Vec::new();
        let mut first = true;
        while let Some(ch) = self.next() {
            if ch == ']' && !first {
                return Ok(Atom::Class(CharClass::Set { negated, ranges }));
            }
            first = false;
            let entry = if ch == '\\' {
                match self
                    .next()
                    .ok_or_else(|| "unterminated escape in [...]".to_owned())?
                {
                    's' => ClassEntry::Builtin(CharClass::Space),
                    'S' => ClassEntry::Builtin(CharClass::NotSpace),
                    'd' => ClassEntry::Builtin(CharClass::Digit),
                    'D' => ClassEntry::Builtin(CharClass::NotDigit),
                    'w' => ClassEntry::Builtin(CharClass::Word),
                    'W' => ClassEntry::Builtin(CharClass::NotWord),
                    'n' => ClassEntry::Single('\n'),
                    'r' => ClassEntry::Single('\r'),
                    't' => ClassEntry::Single('\t'),
                    esc => ClassEntry::Single(esc),
                }
            } else {
                ClassEntry::Single(ch)
            };
            if let ClassEntry::Single(start) = entry
                && self.peek() == Some('-')
                && self.chars.get(self.pos + 1).copied() != Some(']')
            {
                self.next();
                let end_ch = self
                    .next()
                    .ok_or_else(|| "unterminated range in [...]".to_owned())?;
                let end = if end_ch == '\\' {
                    match self
                        .next()
                        .ok_or_else(|| "unterminated escape in range".to_owned())?
                    {
                        'n' => '\n',
                        'r' => '\r',
                        't' => '\t',
                        esc => esc,
                    }
                } else {
                    end_ch
                };
                ranges.push(ClassEntry::Range(start, end));
            } else {
                ranges.push(entry);
            }
        }
        Err("unterminated '['".to_owned())
    }

    fn parse_group(&mut self) -> Result<Atom, String> {
        let kind = if self.peek() == Some('?') {
            self.next();
            match self.next() {
                Some('=') => 1,
                Some('!') => 2,
                Some(':') => 0,
                Some(other) => return Err(format!("unsupported group modifier '(?{other}'")),
                None => return Err("unterminated group".to_owned()),
            }
        } else {
            0
        };
        let inner = self.parse_expr(true)?;
        if self.next() != Some(')') {
            return Err("unterminated '('".to_owned());
        }
        match kind {
            1 => Ok(Atom::Lookahead(inner, true)),
            2 => Ok(Atom::Lookahead(inner, false)),
            _ => Ok(Atom::Group(inner)),
        }
    }

    fn parse_quant(&mut self) -> Quant {
        let base = match self.peek() {
            Some('*') => {
                self.next();
                1
            }
            Some('+') => {
                self.next();
                2
            }
            Some('?') => {
                self.next();
                3
            }
            _ => return Quant::One,
        };
        let lazy = if self.peek() == Some('?') {
            self.next();
            true
        } else {
            false
        };
        match base {
            1 => Quant::ZeroOrMore { lazy },
            2 => Quant::OneOrMore { lazy },
            _ => Quant::ZeroOrOne { lazy },
        }
    }
}

impl Regex {
    pub fn compile(pattern: &str) -> Result<Self, String> {
        let mut parser = Parser::new(pattern);
        let expr = parser.parse_expr(false)?;
        if parser.pos != parser.chars.len() {
            return Err("unexpected trailing characters in pattern".to_owned());
        }
        Ok(Self { expr })
    }

    pub fn find_all(&self, text: &str) -> Vec<(usize, usize)> {
        let chars: Vec<(usize, char)> = text.char_indices().collect();
        let mut matches = Vec::new();
        let mut idx = 0usize;
        while idx <= chars.len() {
            if let Some(end_idx) = match_expr(&self.expr, &chars, idx) {
                let start_byte = char_idx_to_byte(&chars, text.len(), idx);
                let end_byte = char_idx_to_byte(&chars, text.len(), end_idx);
                matches.push((start_byte, end_byte));
                if end_idx > idx {
                    idx = end_idx;
                } else {
                    idx += 1;
                }
            } else {
                idx += 1;
            }
        }
        matches
    }
}

fn char_idx_to_byte(chars: &[(usize, char)], total_bytes: usize, idx: usize) -> usize {
    if idx < chars.len() {
        chars[idx].0
    } else {
        total_bytes
    }
}

fn match_expr(expr: &Expr, chars: &[(usize, char)], pos: usize) -> Option<usize> {
    let Expr::Alt(branches) = expr;
    for branch in branches {
        if let Some(end) = match_seq(branch, chars, pos) {
            return Some(end);
        }
    }
    None
}

fn match_seq(items: &[Item], chars: &[(usize, char)], pos: usize) -> Option<usize> {
    let Some((first, rest)) = items.split_first() else {
        return Some(pos);
    };
    match first.quant {
        Quant::One => {
            let next_pos = match_atom(&first.atom, chars, pos)?;
            match_seq(rest, chars, next_pos)
        }
        Quant::ZeroOrOne { lazy } => {
            if lazy {
                if let Some(end) = match_seq(rest, chars, pos) {
                    return Some(end);
                }
                if let Some(next_pos) = match_atom(&first.atom, chars, pos) {
                    return match_seq(rest, chars, next_pos);
                }
                None
            } else {
                if let Some(next_pos) = match_atom(&first.atom, chars, pos)
                    && let Some(end) = match_seq(rest, chars, next_pos)
                {
                    return Some(end);
                }
                match_seq(rest, chars, pos)
            }
        }
        Quant::ZeroOrMore { lazy } => match_repeat(&first.atom, rest, chars, pos, 0, lazy),
        Quant::OneOrMore { lazy } => match_repeat(&first.atom, rest, chars, pos, 1, lazy),
    }
}

fn match_repeat(
    atom: &Atom,
    rest: &[Item],
    chars: &[(usize, char)],
    pos: usize,
    min: usize,
    lazy: bool,
) -> Option<usize> {
    let mut positions = Vec::new();
    let mut cur = pos;
    if min == 0 {
        positions.push(cur);
    }
    while let Some(next_pos) = match_atom(atom, chars, cur) {
        if next_pos == cur {
            if positions.is_empty() && min <= 1 {
                positions.push(cur);
            }
            break;
        }
        cur = next_pos;
        positions.push(cur);
    }
    if positions.is_empty() {
        return None;
    }
    if lazy {
        for p in positions {
            if let Some(end) = match_seq(rest, chars, p) {
                return Some(end);
            }
        }
    } else {
        for p in positions.into_iter().rev() {
            if let Some(end) = match_seq(rest, chars, p) {
                return Some(end);
            }
        }
    }
    None
}

fn match_atom(atom: &Atom, chars: &[(usize, char)], pos: usize) -> Option<usize> {
    match atom {
        Atom::Literal(expected) => {
            let (_, ch) = *chars.get(pos)?;
            if ch == *expected { Some(pos + 1) } else { None }
        }
        Atom::AnyNonNewline => {
            let (_, ch) = *chars.get(pos)?;
            if ch != '\n' { Some(pos + 1) } else { None }
        }
        Atom::Class(cc) => {
            let (_, ch) = *chars.get(pos)?;
            if cc.matches(ch) { Some(pos + 1) } else { None }
        }
        Atom::StartOfText => {
            if pos == 0 {
                Some(pos)
            } else {
                None
            }
        }
        Atom::EndOfText => {
            if pos == chars.len() || (pos + 1 == chars.len() && chars[pos].1 == '\n') {
                Some(pos)
            } else {
                None
            }
        }
        Atom::Group(inner) => match_expr(inner, chars, pos),
        Atom::Lookahead(inner, positive) => {
            let matched = match_expr(inner, chars, pos).is_some();
            if matched == *positive {
                Some(pos)
            } else {
                None
            }
        }
    }
}

pub fn expand_replacement(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut chars = raw.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '\\' && chars.peek() == Some(&'n') {
            chars.next();
            out.push('\n');
        } else {
            out.push(ch);
        }
    }
    out
}

pub fn replace_single_match(
    text: &str,
    pattern: &str,
    replacement: &str,
) -> Result<String, String> {
    let regex = Regex::compile(pattern)?;
    let matches = regex.find_all(text);
    if matches.len() != 1 {
        return Err(format!("expected one match, got {}", matches.len()));
    }
    let (start, end) = matches[0];
    let rep = expand_replacement(replacement);
    let mut out = String::with_capacity(text.len() - (end - start) + rep.len());
    out.push_str(&text[..start]);
    out.push_str(&rep);
    out.push_str(&text[end..]);
    Ok(out)
}
