//! Dates outside the ISO 8601 grammar, read as V8's `Date.parse` reads them.
//! Webhooks send some, such as `2013-12-03 17:15:43 UTC`.

use super::compose::Fields;
use super::token::{Kind, Scanner, Token, read_milliseconds};

pub(super) fn parse_free_form(scanner: &mut Scanner, first: Token, fields: &mut Fields) -> bool {
    let has_read = !fields.day.is_empty();
    FreeForm {
        scanner,
        fields,
        has_read,
    }
    .run(first)
}

struct FreeForm<'a> {
    scanner: &'a mut Scanner,
    fields: &'a mut Fields,
    has_read: bool,
}

impl FreeForm<'_> {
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

    fn fraction(&mut self, value: i64) -> bool {
        self.fields.time.add(value);
        let Some((digits, len)) = self.scanner.peek().number() else {
            return false;
        };
        self.scanner.next_token();
        self.fields.time.add_final(read_milliseconds(digits, len));
        true
    }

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
            return !self.has_read && !self.scanner.peek().is_number();
        }
        true
    }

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
