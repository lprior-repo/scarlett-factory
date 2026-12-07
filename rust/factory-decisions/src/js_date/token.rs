//! V8's `DateStringTokenizer` (`src/date/dateparser.h`): the token stream both the ES5 and the
//! legacy parser read, with V8's keyword table.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Kind {
    MonthName,
    AmPm,
    TimeZoneName,
    TimeSeparator,
    /// A word outside the keyword table (V8's `INVALID` keyword type).
    Garbage,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Token {
    /// `len` counts the digits written, leading zeros included.
    Number {
        value: i64,
        len: usize,
    },
    Symbol(char),
    Space,
    /// `len` counts the word's UTF-16 units.
    Keyword {
        kind: Kind,
        value: i64,
        len: usize,
    },
    Unknown,
    End,
}

impl Token {
    /// The value and digit count of a number token.
    pub(super) fn number(self) -> Option<(i64, usize)> {
        match self {
            Self::Number { value, len } => Some((value, len)),
            _ => None,
        }
    }

    /// `+1` for `+`, `-1` for `-`.
    pub(super) fn sign(self) -> Option<i64> {
        match self {
            Self::Symbol('+') => Some(1),
            Self::Symbol('-') => Some(-1),
            _ => None,
        }
    }

    pub(super) fn is_symbol(self, c: char) -> bool {
        self == Self::Symbol(c)
    }

    pub(super) fn is_number(self) -> bool {
        self.number().is_some()
    }

    pub(super) fn is_end(self) -> bool {
        self == Self::End
    }

    pub(super) fn is_space(self) -> bool {
        self == Self::Space
    }

    pub(super) fn is_keyword_of(self, wanted: Kind) -> bool {
        matches!(self, Self::Keyword { kind, .. } if kind == wanted)
    }

    /// The `Z` designator (V8 `IsKeywordZ`).
    pub(super) fn is_keyword_z(self) -> bool {
        matches!(
            self,
            Self::Keyword {
                kind: Kind::TimeZoneName,
                value: 0,
                len: 1
            }
        )
    }
}

/// Three-character prefixes; only month names may be longer than their prefix.
const KEYWORDS: [(&str, Kind, i64); 27] = [
    ("jan", Kind::MonthName, 1),
    ("feb", Kind::MonthName, 2),
    ("mar", Kind::MonthName, 3),
    ("apr", Kind::MonthName, 4),
    ("may", Kind::MonthName, 5),
    ("jun", Kind::MonthName, 6),
    ("jul", Kind::MonthName, 7),
    ("aug", Kind::MonthName, 8),
    ("sep", Kind::MonthName, 9),
    ("oct", Kind::MonthName, 10),
    ("nov", Kind::MonthName, 11),
    ("dec", Kind::MonthName, 12),
    ("am", Kind::AmPm, 0),
    ("pm", Kind::AmPm, 12),
    ("ut", Kind::TimeZoneName, 0),
    ("utc", Kind::TimeZoneName, 0),
    ("z", Kind::TimeZoneName, 0),
    ("gmt", Kind::TimeZoneName, 0),
    ("cdt", Kind::TimeZoneName, -5),
    ("cst", Kind::TimeZoneName, -6),
    ("edt", Kind::TimeZoneName, -4),
    ("est", Kind::TimeZoneName, -5),
    ("mdt", Kind::TimeZoneName, -6),
    ("mst", Kind::TimeZoneName, -7),
    ("pdt", Kind::TimeZoneName, -7),
    ("pst", Kind::TimeZoneName, -8),
    ("t", Kind::TimeSeparator, 0),
];

/// V8's `KeywordTable::Lookup`: the lower-cased word's first three characters must name an entry, and
/// a longer word matches only a month name.
fn keyword(word: &str, len: usize) -> Token {
    let prefix: String = word.chars().take(3).collect();
    let found = KEYWORDS
        .iter()
        .find(|(name, kind, _)| *name == prefix && (len <= 3 || *kind == Kind::MonthName));
    match found {
        Some(&(_, kind, value)) => Token::Keyword { kind, value, len },
        None => Token::Keyword {
            kind: Kind::Garbage,
            value: 0,
            len,
        },
    }
}

/// ECMAScript `WhiteSpace` and `LineTerminator`.
fn is_js_whitespace(c: char) -> bool {
    matches!(
        c,
        '\t' | '\n' | '\u{b}' | '\u{c}' | '\r' | ' ' | '\u{a0}' | '\u{1680}' | '\u{2000}'
            ..='\u{200a}'
                | '\u{2028}'
                | '\u{2029}'
                | '\u{202f}'
                | '\u{205f}'
                | '\u{3000}'
                | '\u{feff}'
    )
}

/// Milliseconds from a fraction, reading its first three significant digits (V8 `ReadMilliseconds`).
pub(super) fn read_milliseconds(value: i64, len: usize) -> i64 {
    match len {
        1 => value * 100,
        2 => value * 10,
        3 => value,
        _ => value / 10_i64.pow(u32::try_from(len.min(9) - 3).unwrap_or(0)),
    }
}

/// Reads one token ahead, as V8's tokenizer does.
pub(super) struct Scanner {
    chars: Vec<char>,
    at: usize,
    next: Token,
}

impl Scanner {
    pub(super) fn new(input: &str) -> Self {
        let mut scanner = Self {
            chars: input.chars().collect(),
            at: 0,
            next: Token::End,
        };
        scanner.next = scanner.scan();
        scanner
    }

    pub(super) fn peek(&self) -> Token {
        self.next
    }

    pub(super) fn next_token(&mut self) -> Token {
        let token = self.next;
        self.next = self.scan();
        token
    }

    pub(super) fn skip_symbol(&mut self, c: char) -> bool {
        let hit = self.next.is_symbol(c);
        if hit {
            self.next_token();
        }
        hit
    }

    /// Consumes the next token if it is a number accepted by `ok`, returning its value.
    pub(super) fn take_number(
        &mut self,
        len: Option<usize>,
        ok: impl Fn(i64) -> bool,
    ) -> Option<(i64, usize)> {
        let (value, digits) = self.next.number()?;
        if len.is_some_and(|wanted| wanted != digits) || !ok(value) {
            return None;
        }
        self.next_token();
        Some((value, digits))
    }

    fn ch(&self) -> Option<char> {
        self.chars.get(self.at).copied()
    }

    fn scan(&mut self) -> Token {
        let Some(c) = self.ch() else {
            return Token::End;
        };
        if c.is_ascii_digit() {
            return self.number();
        }
        if matches!(c, ':' | '-' | '+' | '.' | ')') {
            self.at += 1;
            return Token::Symbol(c);
        }
        if c >= 'A' && !is_js_whitespace(c) {
            return self.word();
        }
        if is_js_whitespace(c) {
            return self.white_space();
        }
        if c == '(' {
            return self.parentheses();
        }
        self.at += 1;
        Token::Unknown
    }

    /// Digits after the leading zeros; the value keeps the first nine significant digits.
    fn number(&mut self) -> Token {
        let start = self.at;
        while self.ch() == Some('0') {
            self.at += 1;
        }
        let mut value = 0_i64;
        let mut significant = 0;
        while let Some(digit) = self.ch().and_then(|c| c.to_digit(10)) {
            if significant < 9 {
                value = value * 10 + i64::from(digit);
            }
            significant += 1;
            self.at += 1;
        }
        Token::Number {
            value,
            len: self.at - start,
        }
    }

    fn word(&mut self) -> Token {
        let mut word = String::new();
        let mut len = 0;
        while let Some(c) = self.ch().filter(|c| *c >= 'A' && !is_js_whitespace(*c)) {
            word.push(c.to_ascii_lowercase());
            len += c.len_utf16();
            self.at += 1;
        }
        keyword(&word, len)
    }

    fn white_space(&mut self) -> Token {
        while self.ch().is_some_and(is_js_whitespace) {
            self.at += 1;
        }
        Token::Space
    }

    /// A parenthesised comment, through its matching `)` or the end of input.
    fn parentheses(&mut self) -> Token {
        let mut depth = 0_i32;
        loop {
            match self.ch() {
                Some('(') => depth += 1,
                Some(')') => depth -= 1,
                _ => {}
            }
            self.at += 1;
            if depth <= 0 || self.ch().is_none() {
                return Token::Unknown;
            }
        }
    }
}
