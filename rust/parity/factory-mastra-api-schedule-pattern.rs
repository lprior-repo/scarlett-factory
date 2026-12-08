//! Croner 10 `CronPattern` occurrence sets for schedule next-run calculation.
//!
//! Mirrors `CronPattern.parse` in `croner` (mode `auto`, `alternativeWeekdays: false`,
//! default `legacyMode` day matching). `schedule_cron_errors::pattern_error` runs first at
//! every call site, so only expressions croner accepts reach this parser.

/// Occurrence sets of one cron expression, in croner's bit layout.
pub(super) struct Pattern {
    pub(super) seconds: u64,
    pub(super) minutes: u64,
    pub(super) hours: u32,
    /// Bit `m` set means month `m` (1-12).
    pub(super) months: u16,
    /// Bit `d` set means day-of-month `d` (1-31).
    pub(super) days: u32,
    /// Bit `d` set means the nearest weekday to day `d` (`dW`).
    pub(super) nearest_weekdays: u32,
    pub(super) last_day: bool,
    pub(super) last_weekday: bool,
    /// Per weekday (0 = Sunday): bits 0-4 are the nth occurrence (`#n`), bit 5 is `L`,
    /// 63 means every occurrence.
    pub(super) weekdays: [u8; 7],
    pub(super) star_dom: bool,
    pub(super) star_dow: bool,
    pub(super) and_logic: bool,
    /// `None` when the year field is `*`.
    pub(super) years: Option<Vec<u32>>,
}

const MONTH_NAMES: [(&str, &str); 12] = [
    ("jan", "1"),
    ("feb", "2"),
    ("mar", "3"),
    ("apr", "4"),
    ("may", "5"),
    ("jun", "6"),
    ("jul", "7"),
    ("aug", "8"),
    ("sep", "9"),
    ("oct", "10"),
    ("nov", "11"),
    ("dec", "12"),
];

const DAY_NAMES: [(&str, &str); 8] = [
    ("-sun", "-7"),
    ("sun", "0"),
    ("mon", "1"),
    ("tue", "2"),
    ("wed", "3"),
    ("thu", "4"),
    ("fri", "5"),
    ("sat", "6"),
];

impl Pattern {
    pub(super) fn parse(expression: &str) -> Result<Self, String> {
        let expanded;
        let expression = if expression.contains('@') {
            expanded = super::schedule_cron_errors::handle_nicknames(expression)?;
            expanded.as_str()
        } else {
            expression
        };
        let mut fields: Vec<String> = expression.split_whitespace().map(str::to_owned).collect();
        match fields.len() {
            5 => {
                fields.insert(0, "0".to_owned());
                fields.push("*".to_owned());
            }
            6 => fields.push("*".to_owned()),
            7 => {}
            _ => return Err(format!("CronPattern: invalid pattern: '{expression}'")),
        }
        let mut day = fields[3].clone();
        let mut last_day = false;
        let mut last_weekday = false;
        if day.eq_ignore_ascii_case("LW") {
            last_weekday = true;
            day.clear();
        } else if day.contains(['L', 'l']) {
            day = day.replace(['L', 'l'], "");
            last_day = true;
        }
        let star_dom = day == "*";
        let mut month = fields[4].clone();
        if month.len() >= 3 {
            for (from, to) in MONTH_NAMES {
                month = replace_ci(&month, from, to);
            }
        }
        let mut weekday = fields[5].clone();
        if weekday.len() >= 3 {
            for (from, to) in DAY_NAMES {
                weekday = replace_ci(&weekday, from, to);
            }
        }
        let and_logic = weekday.starts_with('+');
        if and_logic {
            weekday.remove(0);
        }
        let star_dow = weekday == "*";
        let years = if fields[6] == "*" {
            None
        } else {
            Some(expand(&fields[6].replace('?', "*"), 1, 9999, 9999)?)
        };
        let day = day.replace('?', "*");
        let month = month.replace('?', "*");
        let weekday = weekday.replace('?', "*");
        let seconds = bits64(&expand(&fields[0].replace('?', "*"), 0, 59, 60)?);
        let minutes = bits64(&expand(&fields[1].replace('?', "*"), 0, 59, 60)?);
        let hours = bits64(&expand(&fields[2].replace('?', "*"), 0, 23, 24)?) as u32;
        let months = bits64(&expand(&month, 1, 12, 12)?) as u16;
        let (days, nearest_weekdays) = day_fields(&day, last_day, last_weekday)?;
        let weekdays = weekday_fields(&weekday)?;
        Ok(Self {
            seconds,
            minutes,
            hours,
            months,
            days,
            nearest_weekdays,
            last_day,
            last_weekday,
            weekdays,
            star_dom,
            star_dow,
            and_logic,
            years,
        })
    }
}

fn bits64(values: &[u32]) -> u64 {
    values.iter().fold(0, |bits, value| bits | (1 << value))
}

fn replace_ci(text: &str, from: &str, to: &str) -> String {
    let lower = text.to_ascii_lowercase();
    let mut out = String::with_capacity(text.len());
    let mut last = 0;
    for (index, _) in lower.match_indices(from) {
        out.push_str(&text[last..index]);
        out.push_str(to);
        last = index + from.len();
    }
    out.push_str(&text[last..]);
    out
}

/// Expands one comma-separated cron field into its values, following croner's
/// `partToArray`, `handleRange`, `handleStepping`, and `handleRangeWithStepping`.
fn expand(text: &str, lo: u32, hi: u32, len: u32) -> Result<Vec<u32>, String> {
    let mut values = Vec::new();
    for part in text.split(',') {
        values.extend(expand_part(part, lo, hi, len)?);
    }
    Ok(values)
}

fn expand_part(part: &str, lo: u32, hi: u32, len: u32) -> Result<Vec<u32>, String> {
    if part == "*" {
        return Ok((lo..=hi).collect());
    }
    if let Some((range, step)) = part.split_once('/') {
        let step = number(step, part)?;
        if step == 0 {
            return Err("CronPattern: Syntax error, illegal stepping: 0".to_owned());
        }
        if step > len {
            return Err(format!(
                "CronPattern: Syntax error, steps cannot be greater than maximum value of part ({len})"
            ));
        }
        let (start, end) = if range == "*" {
            (lo, hi)
        } else {
            let (start, end) = range
                .split_once('-')
                .ok_or_else(|| format!("CronPattern: Syntax error, illegal stepping: '{part}'"))?;
            (number(start, part)?, number(end, part)?)
        };
        if start > end {
            return Err(format!(
                "CronPattern: From value is larger than to value: '{part}'"
            ));
        }
        return Ok((start..=end).step_by(step as usize).collect());
    }
    if let Some((start, end)) = part.split_once('-') {
        let (start, end) = (number(start, part)?, number(end, part)?);
        if start > end {
            return Err(format!(
                "CronPattern: From value is larger than to value: '{part}'"
            ));
        }
        return in_bounds((start..=end).collect(), lo, hi);
    }
    in_bounds(vec![number(part, part)?], lo, hi)
}

fn number(text: &str, part: &str) -> Result<u32, String> {
    text.parse()
        .map_err(|_| format!("CronPattern: Syntax error, illegal value in '{part}'"))
}

fn in_bounds(values: Vec<u32>, lo: u32, hi: u32) -> Result<Vec<u32>, String> {
    match values.iter().find(|value| **value < lo || **value > hi) {
        Some(value) => Err(format!("CronPattern: Invalid value: {value}")),
        None => Ok(values),
    }
}

fn day_fields(text: &str, last_day: bool, last_weekday: bool) -> Result<(u32, u32), String> {
    let mut days = 0_u32;
    let mut nearest = 0_u32;
    for token in text.split(',') {
        if token.is_empty() {
            if last_day || last_weekday {
                continue;
            }
            return Err(
                "CronPattern: configuration entry day () is empty, check for trailing spaces."
                    .to_owned(),
            );
        }
        if token.to_ascii_uppercase().contains('W') {
            if token.contains(['-', '/']) {
                return Err(format!(
                    "CronPattern: Syntax error, W is not allowed in ranges: '{token}'"
                ));
            }
            let digits = token.replace(['W', 'w'], "");
            for day in in_bounds(vec![number(&digits, token)?], 1, 31)? {
                nearest |= 1 << day;
            }
            continue;
        }
        for day in expand_part(token, 1, 31, 31)? {
            days |= 1 << day;
        }
    }
    Ok((days, nearest))
}

fn weekday_fields(text: &str) -> Result<[u8; 7], String> {
    let mut weekdays = [0_u8; 7];
    for token in text.split(',') {
        let mut segments = token.split('#');
        let head = segments.next().unwrap_or(token);
        let (value, nth) = match segments.next() {
            // croner reads only the segment after the first `#`; later `#` segments are ignored,
            // and an empty nth falls back to every occurrence (croner's `i[1] || n`).
            Some(nth) => (head, Some(nth).filter(|nth| !nth.is_empty())),
            None => match token.strip_suffix(['L', 'l']) {
                Some(value) => (value, Some("L")),
                None => (token, None),
            },
        };
        let bits = nth_bits(nth)?;
        for weekday in expand_part(value, 0, 7, 7)? {
            weekdays[(weekday % 7) as usize] |= bits;
        }
    }
    Ok(weekdays)
}

fn nth_bits(nth: Option<&str>) -> Result<u8, String> {
    match nth {
        None => Ok(63),
        Some(nth) if nth.eq_ignore_ascii_case("L") => Ok(32),
        Some(nth) => match nth.parse::<u8>() {
            Ok(number @ 1..=5) => Ok(1 << (number - 1)),
            _ => Err(format!(
                "CronPattern: nth weekday out of range, should be 1-5 or L. Value: {nth}, Type: string"
            )),
        },
    }
}
