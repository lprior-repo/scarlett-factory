//! V8's legacy date reader: the loose, token-by-token fallback that runs on whatever the ISO reader
//! left unread (month names, bare numbers, `GMT+0800`-style offsets and so on).

use super::compose::Fields;
use super::token::{Kind, Scanner, Token, read_milliseconds};

/// Reads the rest of the input, starting from `first`. `false` rejects the whole string.
pub(super) fn parse_legacy(scanner: &mut Scanner, first: Token, fields: &mut Fields) -> bool {
    let has_read = !fields.day.is_empty();
    Legacy {
        scanner,
        fields,
        has_read,
    }
    .run(first)
}

struct Legacy<'a> {
    scanner: &'a mut Scanner,
    fields: &'a mut Fields,
    /// Whether a number (or a date word) has been read, which makes stray signs and words illegal.
    has_read: bool,
}

impl Legacy<'_> {
    fn run(&mut self, first: Token) -> bool {
        let mut token = first;
        while !token.is_end() {
            if !self.token(token) {
                return false;
            }
            token = self.scanner.next_token();
        }
        true
    }

    fn token(&mut self, token: Token) -> bool {
        if let Token::Number { value, .. } = token {
            return self.number(value);
        }
        if let Token::Keyword { kind, value, .. } = token {
            return self.keyword(kind, value);
        }
        let after_utc_or_time = self.fields.zone.is_utc() || !self.fields.time.is_empty();
        if let Some(sign) = token.sign().filter(|_| after_utc_or_time) {
            return self.offset(sign);
        }
        // An extra sign or `)` after a number is illegal; anything else is ignored.
        !((token.sign().is_some() || token.is_symbol(')')) && self.has_read)
    }

    fn number(&mut self, value: i64) -> bool {
        self.has_read = true;
        if self.scanner.skip_symbol(':') {
            return self.clock_field(value);
        }
        if self.scanner.skip_symbol('.') && self.fields.time.is_expecting(value) {
            return self.fraction(value);
        }
        if self.fields.zone.is_expecting(value) {
            self.fields.zone.set_absolute_minute(Some(value));
            return true;
        }
        if self.fields.time.is_expecting(value) {
            return self.time_end(value);
        }
        if !self.fields.day.add(value) {
            return false;
        }
        self.scanner.skip_symbol('-');
        true
    }

    /// A number followed by `:`: an hour or minute, or `n::` which fills the time with `n:0`.
    fn clock_field(&mut self, value: i64) -> bool {
        if self.scanner.skip_symbol(':') {
            if !self.fields.time.is_empty() {
                return false;
            }
            self.fields.time.add(value);
            self.fields.time.add(0);
            return true;
        }
        if !self.fields.time.add(value) {
            return false;
        }
        self.scanner.skip_symbol('.');
        true
    }

    /// A seconds field followed by `.`, whose fraction is the milliseconds.
    fn fraction(&mut self, value: i64) -> bool {
        self.fields.time.add(value);
        let Some((digits, len)) = self.scanner.peek().number() else {
            return false;
        };
        self.scanner.next_token();
        self.fields.time.add_final(read_milliseconds(digits, len));
        true
    }

    /// The last time field. It must be followed by the end, white space, `Z` or a sign.
    fn time_end(&mut self, value: i64) -> bool {
        self.fields.time.add_final(value);
        let next = self.scanner.peek();
        next.is_end() || next.is_space() || next.is_keyword_z() || next.sign().is_some()
    }

    fn keyword(&mut self, kind: Kind, value: i64) -> bool {
        if kind == Kind::AmPm && !self.fields.time.is_empty() {
            self.fields.time.set_hour_offset(value);
        } else if kind == Kind::MonthName {
            self.fields.day.set_named_month(value);
            self.scanner.skip_symbol('-');
        } else if kind == Kind::TimeZoneName && self.has_read {
            self.fields.zone.set(value);
        } else {
            // A word before any number must not run into one.
            return !self.has_read && !self.scanner.peek().is_number();
        }
        true
    }

    /// A signed UTC offset, read after `UTC` or a time: `+H`, `+HH`, `+HMM`, `+HHMM` or `+H:MM`.
    fn offset(&mut self, sign: i64) -> bool {
        self.fields.zone.set_sign(sign);
        let (digits, length) = match self.scanner.peek().number() {
            Some(number) => {
                self.scanner.next_token();
                number
            }
            None => (0, 0),
        };
        self.has_read = true;
        if self.scanner.peek().is_symbol(':') {
            self.fields.zone.set_absolute_hour(digits);
            self.fields.zone.set_absolute_minute(None);
        } else if length == 1 || length == 2 {
            self.fields.zone.set_absolute_hour(digits);
            self.fields.zone.set_absolute_minute(Some(0));
        } else if length == 3 || length == 4 {
            self.fields.zone.set_absolute_hour(digits / 100);
            self.fields.zone.set_absolute_minute(Some(digits % 100));
        } else {
            return false;
        }
        true
    }
}
