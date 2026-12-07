//! Croner 10 pattern validation for schedule cron expressions.
//!
//! Mirrors `CronPattern.parse` and its `handle*` helpers in `croner/dist/croner.js`
//! (default options, mode `auto`). Checks run in croner's order, so the first failing check
//! yields the exact message the original's `new Cron(cron)` throws. Only the validation
//! path is ported; occurrence bitmaps are not built here.

#[derive(Clone, Copy, PartialEq, Eq)]
enum Part {
    Second,
    Minute,
    Hour,
    Day,
    Month,
    DayOfWeek,
    Year,
}

impl Part {
    fn name(self) -> &'static str {
        match self {
            Self::Second => "second",
            Self::Minute => "minute",
            Self::Hour => "hour",
            Self::Day => "day",
            Self::Month => "month",
            Self::DayOfWeek => "dayOfWeek",
            Self::Year => "year",
        }
    }

    /// Length of croner's backing array for the part (`this[part].length`).
    fn len(self) -> f64 {
        match self {
            Self::Second | Self::Minute => 60.0,
            Self::Hour => 24.0,
            Self::Day => 31.0,
            Self::Month => 12.0,
            Self::DayOfWeek => 7.0,
            Self::Year => 10_000.0,
        }
    }

    /// Offset applied to parsed numbers (`r` in `partToArray`).
    fn offset(self) -> f64 {
        match self {
            Self::Day | Self::Month => -1.0,
            _ => 0.0,
        }
    }
}

/// Returns croner's construction error for `expression`, or `None` when croner accepts it.
pub(super) fn pattern_error(expression: &str) -> Option<String> {
    parse_pattern(expression).err()
}

/// Mirrors `validateCron(cron, timezone)` (schedules-Cc2ek_6p.js:12-23): the message the
/// original throws for the first failing check, or `None` when it accepts the pair. The
/// timezone check runs only after the pattern passes, as in the original.
pub(super) fn validation_error(cron: &str, timezone: Option<&str>) -> Option<String> {
    if cron.trim().is_empty() {
        let received = serde_json::to_string(cron).ok()?;
        return Some(format!(
            "Invalid cron expression: expected a non-empty cron string (e.g. \"0 * * *\"), but received {received}."
        ));
    }
    if let Some(reason) = pattern_error(cron) {
        return Some(format!("Invalid cron expression \"{cron}\": {reason}"));
    }
    let zone = timezone?;
    zone.parse::<chrono_tz::Tz>()
        .is_err()
        .then(|| format!(
            "Invalid timezone \"{zone}\": CronDate: Failed to convert date to timezone '{zone}'. This may happen with invalid timezone names or dates. Original error: toTZ: Invalid timezone '{zone}' or date. Please provide a valid IANA timezone (e.g., 'America/New_York', 'Europe/Stockholm'). Original error: Invalid time zone specified: {zone}"
        ))
}

fn parse_pattern(input: &str) -> Result<(), String> {
    let pattern = if input.contains('@') {
        handle_nicknames(input)?.trim().to_owned()
    } else {
        input.to_owned()
    };
    let fields: Vec<&str> = pattern.split_whitespace().collect();
    let count_error = || {
        format!(
            "CronPattern: invalid configuration format ('{pattern}'), exactly five, six, or seven space separated parts are required."
        )
    };
    if !(5..=7).contains(&fields.len()) {
        return Err(count_error());
    }
    let mut parts: Vec<String> = fields.iter().map(|field| (*field).to_owned()).collect();
    if parts.len() == 5 {
        parts.insert(0, "0".to_owned());
    }
    if parts.len() == 6 {
        parts.push("*".to_owned());
    }
    let [second, minute, hour, day, month, dow, year] = parts.as_slice() else {
        return Err(count_error());
    };
    let (mut day, mut last_day, mut last_weekday) = (day.clone(), false, false);
    if day.eq_ignore_ascii_case("LW") {
        last_weekday = true;
        day.clear();
    } else if day.to_ascii_uppercase().contains('L') {
        day = day.replace(['L', 'l'], "");
        last_day = true;
    }
    let month = if month.len() >= 3 {
        replace_alpha_months(month)
    } else {
        month.clone()
    };
    let mut dow = if dow.len() >= 3 {
        replace_alpha_days(dow)
    } else {
        dow.clone()
    };
    if let Some(rest) = dow.strip_prefix('+') {
        if rest.is_empty() {
            return Err(
                "CronPattern: Day-of-week field cannot be empty after '+' modifier.".to_owned(),
            );
        }
        dow = rest.to_owned();
    }
    let question = |value: &str| value.replace('?', "*");
    let fields = [
        question(second),
        question(minute),
        question(hour),
        question(&day),
        question(&month),
        question(&dow),
        question(year),
    ];
    throw_at_illegal_characters(&fields)?;
    let [second, minute, hour, day, month, dow, year] = &fields;
    let flags = DayFlags {
        last_day,
        last_weekday,
    };
    part_to_array(Part::Second, second, flags)?;
    part_to_array(Part::Minute, minute, flags)?;
    part_to_array(Part::Hour, hour, flags)?;
    part_to_array(Part::Day, day, flags)?;
    part_to_array(Part::Month, month, flags)?;
    part_to_array(Part::DayOfWeek, dow, flags)?;
    part_to_array(Part::Year, year, flags)
}

#[derive(Clone, Copy)]
struct DayFlags {
    last_day: bool,
    last_weekday: bool,
}

pub(super) fn handle_nicknames(input: &str) -> Result<String, String> {
    let trimmed = input.trim().to_ascii_lowercase();
    let replacement = match trimmed.as_str() {
        "@yearly" | "@annually" => "0 0 1 1 *",
        "@monthly" => "0 0 1 * *",
        "@weekly" => "0 0 * * 0",
        "@daily" | "@midnight" => "0 0 * * *",
        "@hourly" => "0 * * * *",
        "@reboot" => {
            return Err("CronPattern: @reboot is not supported in this environment. This is an event-based trigger that requires system startup detection.".to_owned());
        }
        _ => return Ok(input.to_owned()),
    };
    Ok(replacement.to_owned())
}

fn replace_ci(value: &str, from: &str, to: &str) -> String {
    let lower = value.to_ascii_lowercase();
    let mut out = String::with_capacity(value.len());
    let mut last = 0;
    for (index, _) in lower.match_indices(from) {
        out.push_str(&value[last..index]);
        out.push_str(to);
        last = index + from.len();
    }
    out.push_str(&value[last..]);
    out
}

fn replace_alpha_months(value: &str) -> String {
    [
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
    ]
    .iter()
    .fold(value.to_owned(), |acc, (from, to)| {
        replace_ci(&acc, from, to)
    })
}

fn replace_alpha_days(value: &str) -> String {
    [
        ("-sun", "-7"),
        ("sun", "0"),
        ("mon", "1"),
        ("tue", "2"),
        ("wed", "3"),
        ("thu", "4"),
        ("fri", "5"),
        ("sat", "6"),
    ]
    .iter()
    .fold(value.to_owned(), |acc, (from, to)| {
        replace_ci(&acc, from, to)
    })
}

fn throw_at_illegal_characters(fields: &[String]) -> Result<(), String> {
    fields.iter().enumerate().try_for_each(|(index, value)| {
        let extra = match index {
            3 => "WwLl",
            5 => "#Ll",
            _ => "",
        };
        let illegal = value
            .chars()
            .any(|c| !(c.is_ascii_digit() || "*/,-".contains(c) || extra.contains(c)));
        if illegal {
            Err(format!(
                "CronPattern: configuration entry {index} ({value}) contains illegal characters."
            ))
        } else {
            Ok(())
        }
    })
}

fn part_to_array(part: Part, value: &str, flags: DayFlags) -> Result<(), String> {
    let empty_allowed = part == Part::Day && (flags.last_day || flags.last_weekday);
    if value.is_empty() && !empty_allowed {
        return Err(format!(
            "CronPattern: configuration entry {} () is empty, check for trailing spaces.",
            part.name()
        ));
    }
    if value == "*" {
        return Ok(());
    }
    let items: Vec<&str> = value.split(',').collect();
    if items.len() > 1 {
        items
            .iter()
            .try_for_each(|item| part_to_array(part, item, flags))
    } else if value.contains('-') && value.contains('/') {
        handle_range_with_stepping(value, part)
    } else if value.contains('-') {
        handle_range(value, part)
    } else if value.contains('/') {
        handle_stepping(value, part)
    } else if value.is_empty() {
        Ok(())
    } else {
        handle_number(value, part)
    }
}

/// `extractNth`: splits a `#n` nth-weekday or trailing `L` modifier off a token.
fn extract_nth(token: &str, part: Part) -> Result<(&str, Option<&str>), String> {
    if token.contains('#') {
        if part != Part::DayOfWeek {
            return Err("CronPattern: nth (#) only allowed in day-of-week field".to_owned());
        }
        let mut pieces = token.split('#');
        let base = pieces.next().unwrap_or_default();
        let nth = pieces.next().filter(|nth| !nth.is_empty());
        Ok((base, nth))
    } else if let Some(base) = token.strip_suffix(['L', 'l']) {
        if part != Part::DayOfWeek {
            return Err(
                "CronPattern: L modifier only allowed in day-of-week field (use L alone for day-of-month)"
                    .to_owned(),
            );
        }
        Ok((base, Some("L")))
    } else {
        Ok((token, None))
    }
}

/// JavaScript `parseInt(value, 10)`.
fn js_parse_int(value: &str) -> f64 {
    let trimmed = value.trim_start();
    let (sign, digits) = match trimmed.strip_prefix('-') {
        Some(rest) => (-1.0, rest),
        None => (1.0, trimmed.strip_prefix('+').unwrap_or(trimmed)),
    };
    let end = digits.bytes().take_while(u8::is_ascii_digit).count();
    if end == 0 {
        f64::NAN
    } else {
        digits[..end]
            .parse::<f64>()
            .map_or(f64::NAN, |number| sign * number)
    }
}

/// JavaScript `Number(value)` for the operands compared in `setNthWeekdayOfMonth`.
fn js_number(value: &str) -> f64 {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        0.0
    } else if trimmed.chars().any(|c| matches!(c, 'n' | 'N' | 'i' | 'I')) {
        f64::NAN
    } else {
        trimmed.parse::<f64>().unwrap_or(f64::NAN)
    }
}

/// `setPart`: range checks for a parsed value, plus the nth-weekday check for day-of-week.
fn set_part(part: Part, name: &str, value: f64, nth: Option<&str>) -> Result<(), String> {
    if part == Part::DayOfWeek {
        let value = if value == 7.0 { 0.0 } else { value };
        if !(0.0..=6.0).contains(&value) {
            return Err(format!("CronPattern: Invalid value for dayOfWeek: {value}"));
        }
        return set_nth_weekday(nth);
    }
    let (invalid, suffix) = if part == Part::Year {
        (
            !(1.0..10_000.0).contains(&value),
            " (supported range: 1-9999)",
        )
    } else {
        (!(0.0..part.len()).contains(&value), "")
    };
    if invalid {
        Err(format!(
            "CronPattern: Invalid value for {name}: {value}{suffix}"
        ))
    } else {
        Ok(())
    }
}

/// `setNthWeekdayOfMonth` validation; the default (no `#` suffix) is always accepted.
fn set_nth_weekday(nth: Option<&str>) -> Result<(), String> {
    match nth {
        None => Ok(()),
        Some(text) if text.eq_ignore_ascii_case("L") => Ok(()),
        Some(text) => {
            let number = js_number(text);
            if number > 0.0 && number < 6.0 {
                Ok(())
            } else {
                Err(format!(
                    "CronPattern: nth weekday out of range, should be 1-5 or L. Value: {text}, Type: string"
                ))
            }
        }
    }
}

fn validate_range(
    from: f64,
    to: f64,
    step: Option<f64>,
    part: Part,
    token: &str,
) -> Result<(), String> {
    if from > to {
        return Err(format!(
            "CronPattern: From value is larger than to value: '{token}'"
        ));
    }
    match step {
        None => Ok(()),
        Some(0.0) => Err("CronPattern: Syntax error, illegal stepping: 0".to_owned()),
        Some(step) if step > part.len() => Err(format!(
            "CronPattern: Syntax error, steps cannot be greater than maximum value of part ({})",
            part.len()
        )),
        Some(_) => Ok(()),
    }
}

fn handle_number(token: &str, part: Part) -> Result<(), String> {
    let (base, nth) = extract_nth(token, part)?;
    let is_weekday = token.to_ascii_uppercase().contains('W');
    if part != Part::Day && is_weekday {
        return Err(
            "CronPattern: Nearest weekday modifier (W) only allowed in day-of-month.".to_owned(),
        );
    }
    let name = if is_weekday {
        "nearestWeekdays"
    } else {
        part.name()
    };
    let value = js_parse_int(base) + part.offset();
    if value.is_nan() {
        return Err(format!("CronPattern: {name} is not a number: '{token}'"));
    }
    set_part(part, name, value, nth)
}

fn handle_range(token: &str, part: Part) -> Result<(), String> {
    if token.to_ascii_uppercase().contains('W') {
        return Err("CronPattern: Syntax error, W is not allowed in a range.".to_owned());
    }
    let (base, nth) = extract_nth(token, part)?;
    let bounds: Vec<&str> = base.split('-').collect();
    let [lower, upper] = bounds.as_slice() else {
        return Err(format!(
            "CronPattern: Syntax error, illegal range: '{token}'"
        ));
    };
    let from = js_parse_int(lower) + part.offset();
    let to = js_parse_int(upper) + part.offset();
    if from.is_nan() {
        return Err("CronPattern: Syntax error, illegal lower range (NaN)".to_owned());
    }
    if to.is_nan() {
        return Err("CronPattern: Syntax error, illegal upper range (NaN)".to_owned());
    }
    validate_range(from, to, None, part, token)?;
    let mut value = from;
    while value <= to {
        set_part(part, part.name(), value, nth)?;
        value += 1.0;
    }
    Ok(())
}

fn handle_range_with_stepping(token: &str, part: Part) -> Result<(), String> {
    if token.to_ascii_uppercase().contains('W') {
        return Err(
            "CronPattern: Syntax error, W is not allowed in ranges with stepping.".to_owned(),
        );
    }
    let (base, nth) = extract_nth(token, part)?;
    let Some((lower, upper, step)) = parse_range_with_step(base) else {
        return Err(format!(
            "CronPattern: Syntax error, illegal range with stepping: '{token}'"
        ));
    };
    let from = lower + part.offset();
    let to = upper + part.offset();
    validate_range(from, to, Some(step), part, token)?;
    let mut value = from;
    while value <= to {
        set_part(part, part.name(), value, nth)?;
        value += step;
    }
    Ok(())
}

/// Matches `^(\d+)-(\d+)/(\d+)$`.
fn parse_range_with_step(base: &str) -> Option<(f64, f64, f64)> {
    let (lower, rest) = base.split_once('-')?;
    let (upper, step) = rest.split_once('/')?;
    let all_digits = |text: &str| !text.is_empty() && text.bytes().all(|b| b.is_ascii_digit());
    (all_digits(lower) && all_digits(upper) && all_digits(step))
        .then(|| (js_parse_int(lower), js_parse_int(upper), js_parse_int(step)))
}

fn handle_stepping(token: &str, part: Part) -> Result<(), String> {
    if token.to_ascii_uppercase().contains('W') {
        return Err(
            "CronPattern: Syntax error, W is not allowed in parts with stepping.".to_owned(),
        );
    }
    let (base, nth) = extract_nth(token, part)?;
    let pieces: Vec<&str> = base.split('/').collect();
    let [prefix, step_text] = pieces.as_slice() else {
        return Err(format!(
            "CronPattern: Syntax error, illegal stepping: '{token}'"
        ));
    };
    if prefix.is_empty() {
        return Err(format!(
            "CronPattern: Syntax error, stepping with missing prefix ('{token}') is not allowed. Use wildcard (*/step) or range (min-max/step) instead."
        ));
    }
    if *prefix != "*" {
        return Err(format!(
            "CronPattern: Syntax error, stepping with numeric prefix ('{token}') is not allowed. Use wildcard (*/step) or range (min-max/step) instead."
        ));
    }
    let step = js_parse_int(step_text);
    if step.is_nan() {
        return Err("CronPattern: Syntax error, illegal stepping: (NaN)".to_owned());
    }
    validate_range(0.0, part.len() - 1.0, Some(step), part, token)?;
    let mut value = 0.0;
    while value < part.len() {
        set_part(part, part.name(), value, nth)?;
        value += step;
    }
    Ok(())
}
