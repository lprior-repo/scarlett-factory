
use super::{
    MARKER, Policy, Redactor,
    patterns::{PREFIXES, WORDLIKE},
    span::{
        changed, ends_inside_key, is_number_char, literal_across, open_key_body, open_prefix,
        open_token, separates_digits,
    },
};

pub(super) const SCHEMES: [&str; 2] = ["bearer", "basic"];

const HALF_FROM: usize = 5;
const ENDINGS: [(&str, &str); 4] = [
    (
        "7qXm2B9vT4kR8wN3pL6sD5hFj1Zc7Yg2Qe9Ua4Wo8Ti3Mx6Kb5Vn1Rd7Hs2Jf9Pl4Cy8Gu3Ez6At5Bw1Sq7Lk2Nv9X",
        "",
    ),
    (
        "7f2c9a4e8b3d6015c7e2f9a48b3d60157f2c9a4e8b3d6015c7e2f9a48b3d6015",
        "",
    ),
    ("7qXm2B9vT4kR@h/x", "@h/x"),
    ("7qXm2B9vT4kR.com", ""),
];

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Skip {
    Nothing,
    Token,
    Literal,
    Number,
    PrivateKey,
}

#[derive(Clone, Copy, Default)]
pub(super) struct Value {
    quote: Option<u8>,
    pub(super) begun: bool,
}

impl Value {
    pub(super) fn at(text: &str, start: usize) -> Self {
        let before = text.as_bytes()[..start].last().copied();
        Self {
            quote: before.filter(|b| b"'\"`".contains(b)),
            begun: text[start..].bytes().any(|b| b.is_ascii_alphanumeric()),
        }
    }

    pub(super) fn is_over(self, next: u8) -> bool {
        self.begun
            && match self.quote {
                Some(quote) => next == quote || next == b'\\',
                None => next.is_ascii_whitespace() || b"'\"`,;\\".contains(&next),
            }
    }

    pub(super) fn len_in(self, text: &str) -> usize {
        let mut value = Self {
            begun: false,
            ..self
        };
        text.bytes()
            .position(|b| {
                value.begun |= b.is_ascii_alphanumeric();
                b != b'\\' && value.is_over(b)
            })
            .unwrap_or(text.len())
    }
}

pub(super) struct Half {
    pub(super) start: usize,
    pub(super) skip: Skip,
    pub(super) value: Value,
    pub(super) literal_rests: Vec<String>,
    pub(super) or_number: bool,
    pub(super) abroad: bool,
}

pub(super) fn half_a_secret(redactor: &Redactor, context: &str, held: &str) -> Option<Half> {
    let sent = context.len();
    let joined = format!("{context}{held}");
    let half = |start, skip| Half {
        start,
        skip,
        value: Value::at(&joined, start),
        literal_rests: Vec::new(),
        or_number: false,
        abroad: joined[..start].ends_with('+'),
    };
    if let Some(body) = open_key_body(&joined) {
        let key = half(body, Skip::PrivateKey);
        let start = body.saturating_sub(sent);
        return (start < held.len()).then_some(Half { start, ..key });
    }
    let number = (redactor.policy == Policy::SecretsAndPii)
        .then(|| open_number(redactor, &joined))
        .flatten()
        .map(|start| half(start, Skip::Number));
    let known = open_token(&joined, 0, &PREFIXES, &WORDLIKE)
        .or_else(|| unfinished_secret(redactor, &joined));
    let is_known = known.is_some();
    let token = known
        .or_else(|| {
            number
                .as_ref()
                .and_then(|_| open_prefix(&joined, &PREFIXES))
        })
        .map(|start| {
            if ends_inside_key(&joined) {
                half(start, Skip::PrivateKey)
            } else {
                half(start, Skip::Token)
            }
        });
    let literal = unfinished_literal(redactor, &joined).filter(|literal| {
        token
            .as_ref()
            .is_none_or(|token| literal.start <= token.start)
    });
    let has_number = number.is_some();
    let halves: Vec<_> = [literal, token, number]
        .into_iter()
        .flatten()
        .filter(|half| has_number || joined.len() - half.start >= HALF_FROM)
        .collect();
    let start = halves.iter().map(|half| half.start).min()?;
    let half = halves.into_iter().next()?;
    let start = start.saturating_sub(sent);
    (start < held.len()).then_some(Half {
        start,
        or_number: has_number && (half.skip == Skip::Literal || !is_known),
        ..half
    })
}

fn unfinished_literal(redactor: &Redactor, text: &str) -> Option<Half> {
    let open: Vec<_> = redactor
        .literals()
        .filter_map(|literal| {
            let start = literal_across(text, literal, text.len())?;
            Some((start, literal.get(text.len() - start..)?))
        })
        .collect();
    let start = open.iter().map(|(start, _)| *start).min()?;
    Some(Half {
        start,
        skip: Skip::Literal,
        value: Value::default(),
        or_number: false,
        abroad: false,
        literal_rests: open
            .into_iter()
            .filter(|(at, _)| *at == start)
            .map(|(_, rest)| rest.to_owned())
            .collect(),
    })
}

fn open_number(redactor: &Redactor, text: &str) -> Option<usize> {
    let wide = text
        .trim_end_matches(|c| is_number_char(c) || c == '/')
        .len();
    let from = text[wide..].rfind('+').map_or_else(
        || text.trim_end_matches(is_number_char).len(),
        |at| wide + at,
    );
    let first = from + text[from..].find(|c: char| c.is_ascii_digit())?;
    let digits: Vec<usize> = text[first..]
        .bytes()
        .enumerate()
        .filter(|(_, b)| b.is_ascii_digit())
        .map(|(at, _)| first + at)
        .collect();
    if digits.len() < 2 {
        return None;
    }
    let abroad = text[..first].ends_with('+');
    if let Some(clean) = redactor.text(text) {
        let (prefix, suffix) = changed(text, &clean);
        if prefix + usize::from(abroad) < first && first < text.len() - suffix {
            return None;
        }
    }
    let groups: Vec<usize> = text[first..]
        .split(|c: char| !c.is_ascii_digit())
        .map(str::len)
        .filter(|len| *len > 0)
        .collect();
    let mut completions: Vec<String> = Vec::new();
    let pad = |group: usize, to: usize| "9".repeat(to.saturating_sub(group));
    let opening = text[..first].ends_with('(');
    let closing = text[first..].contains(')');
    let in_parens = opening || closing;
    if in_parens && groups.as_slice() == [3] {
        completions.push(if closing { " 123-4567" } else { ") 123-4567" }.to_owned());
    }
    match groups.as_slice() {
        [first] if *first < 3 => completions.push(format!("{}-123-4567", pad(*first, 3))),
        [first] if *first == 3 && !in_parens => completions.push("-123-4567".to_owned()),
        [_, last] if *last < 3 => completions.push(format!("{}-4567", pad(*last, 3))),
        [_, last] if *last == 3 => completions.push("-4567".to_owned()),
        [_, _, last] if *last < 4 => completions.push(pad(*last, 4)),
        _ => {}
    }
    let least: usize = if text[first..].starts_with('1') {
        11
    } else {
        9
    };
    if abroad && digits.len() < 15 {
        completions.push("9".repeat(least.saturating_sub(digits.len()).max(1)));
    }
    let dots = text[first..].bytes().filter(|b| *b == b'.').count();
    let dotted = text[first..]
        .bytes()
        .all(|b| b.is_ascii_digit() || b == b'.');
    if dotted && (1..=3).contains(&dots) {
        let octet = if text.ends_with('.') { "1" } else { "" };
        completions.push(format!("{octet}{}", ".1".repeat(3 - dots)));
    }
    let joined_ending = |ending: &str| -> String {
        if text.ends_with(separates_digits) {
            ending.trim_start_matches(separates_digits).to_owned()
        } else {
            ending.to_owned()
        }
    };
    if matches!(text.as_bytes().get(first), Some(b'3'..=b'6')) {
        for total in [15, 16] {
            if digits.len() < total {
                completions.push(card_ending(&digits, text, total));
            }
        }
    }
    completions
        .iter()
        .any(|ending| {
            let joined = format!("{text}{}", joined_ending(ending));
            let Some(clean) = redactor.text(&joined) else {
                return false;
            };
            let (prefix, suffix) = changed(&joined, &clean);
            prefix <= first && suffix == 0 && clean != joined
        })
        .then_some(first)
}

fn card_ending(digits: &[usize], text: &str, total: usize) -> String {
    let mut ending = "1".repeat(total - digits.len() - 1);
    let sum = |last: u32| -> u32 {
        digits
            .iter()
            .map(|at| u32::from(text.as_bytes()[*at] - b'0'))
            .chain(ending.bytes().map(|b| u32::from(b - b'0')))
            .chain(std::iter::once(last))
            .rev()
            .enumerate()
            .map(|(i, d)| match (i % 2, d) {
                (0, d) => d,
                (_, d) if d > 4 => d * 2 - 9,
                (_, d) => d * 2,
            })
            .sum()
    };
    let last = (0..10).find(|last| sum(*last) % 10 == 0).unwrap_or(0);
    ending.push(char::from_digit(last, 10).unwrap_or('0'));
    ending
}

pub(super) fn common_start(a: &str, b: &str) -> usize {
    a.chars()
        .zip(b.chars())
        .take_while(|(a, b)| a.eq_ignore_ascii_case(b))
        .map(|(a, _)| a.len_utf8())
        .sum()
}

fn unfinished_secret(redactor: &Redactor, text: &str) -> Option<usize> {
    let now = redactor.text(text);
    let now = now.as_deref().unwrap_or(text);
    ENDINGS
        .iter()
        .filter_map(|(ending, rest)| {
            let later = redactor.text(&format!("{text}{ending}"))?;
            let before = later.strip_suffix(rest)?.strip_suffix(MARKER)?;
            let open = text
                .strip_prefix(before)
                .or_else(|| now.strip_prefix(before))?;
            let word = WORDLIKE.iter().any(|p| open.starts_with(p))
                || SCHEMES.iter().any(|s| common_start(s, open) == open.len());
            (!word && !open.contains(MARKER) && text.ends_with(open))
                .then(|| text.len() - open.len())
        })
        .min()
}
