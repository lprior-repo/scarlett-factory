use super::compose::{Fields, is_day, is_hour, is_minute, is_month, is_second};
use super::token::{Kind, Scanner, Token, read_milliseconds};

pub(super) enum Es5Exit {
    Done,
    Unhandled(Token),
    Invalid,
}

pub(super) fn parse_es5(scanner: &mut Scanner, fields: &mut Fields) -> Es5Exit {
    if let Err(exit) = date_part(scanner, fields) {
        return exit;
    }
    if scanner.peek().is_keyword_of(Kind::TimeSeparator) {
        if let Err(exit) = time_part(scanner, fields) {
            return exit;
        }
    } else if !scanner.peek().is_end() {
        return Es5Exit::Unhandled(scanner.next_token());
    }
    if fields.zone.is_empty() && fields.time.is_empty() {
        fields.zone.set(0);
    }
    fields.day.set_iso();
    Es5Exit::Done
}

fn date_part(scanner: &mut Scanner, fields: &mut Fields) -> Result<(), Es5Exit> {
    if let Some(sign) = scanner.peek().sign() {
        let sign_token = scanner.next_token();
        let Some((year, _)) = scanner.take_number(Some(6), |_| true) else {
            return Err(Es5Exit::Unhandled(sign_token));
        };
        if sign < 0 && year == 0 {
            return Err(Es5Exit::Unhandled(sign_token));
        }
        fields.day.add(sign * year);
    } else if let Some((year, _)) = scanner.take_number(Some(4), |_| true) {
        fields.day.add(year);
    } else {
        return Err(Es5Exit::Unhandled(scanner.next_token()));
    }
    if scanner.skip_symbol('-') {
        field_or_hand_on(scanner, is_month, fields)?;
        if scanner.skip_symbol('-') {
            field_or_hand_on(scanner, is_day, fields)?;
        }
    }
    Ok(())
}

fn field_or_hand_on(
    scanner: &mut Scanner,
    ok: fn(i64) -> bool,
    fields: &mut Fields,
) -> Result<(), Es5Exit> {
    let Some((value, _)) = scanner.take_number(Some(2), ok) else {
        return Err(Es5Exit::Unhandled(scanner.next_token()));
    };
    fields.day.add(value);
    Ok(())
}

fn time_part(scanner: &mut Scanner, fields: &mut Fields) -> Result<(), Es5Exit> {
    scanner.next_token();
    let (hour, _) = scanner
        .take_number(Some(2), |h| (0..=24).contains(&h))
        .ok_or(Es5Exit::Invalid)?;
    let end_of_day = hour == 24;
    fields.time.add(hour);
    if !scanner.skip_symbol(':') {
        return Err(Es5Exit::Invalid);
    }
    let minute = take_time_field(scanner, is_minute, end_of_day)?;
    fields.time.add(minute);
    if scanner.skip_symbol(':') {
        let second = take_time_field(scanner, is_second, end_of_day)?;
        fields.time.add(second);
        if scanner.skip_symbol('.') {
            let (value, len) = scanner.peek().number().ok_or(Es5Exit::Invalid)?;
            if end_of_day && value > 0 {
                return Err(Es5Exit::Invalid);
            }
            scanner.next_token();
            fields.time.add(read_milliseconds(value, len));
        }
    }
    zone_part(scanner, fields)?;
    if scanner.peek().is_end() {
        Ok(())
    } else {
        Err(Es5Exit::Invalid)
    }
}

fn take_time_field(
    scanner: &mut Scanner,
    ok: fn(i64) -> bool,
    end_of_day: bool,
) -> Result<i64, Es5Exit> {
    scanner
        .take_number(Some(2), |n| ok(n) && !(end_of_day && n > 0))
        .map(|(value, _)| value)
        .ok_or(Es5Exit::Invalid)
}

fn zone_part(scanner: &mut Scanner, fields: &mut Fields) -> Result<(), Es5Exit> {
    if scanner.peek().is_keyword_z() {
        scanner.next_token();
        fields.zone.set(0);
        return Ok(());
    }
    let Some(sign) = scanner.peek().sign() else {
        return Ok(());
    };
    scanner.next_token();
    fields.zone.set_sign(sign);
    if let Some((hhmm, _)) = scanner.take_number(Some(4), |_| true) {
        let (hour, minute) = (hhmm / 100, hhmm % 100);
        if !is_hour(hour) || !is_minute(minute) {
            return Err(Es5Exit::Invalid);
        }
        fields.zone.set_absolute_hour(hour);
        fields.zone.set_absolute_minute(Some(minute));
        return Ok(());
    }
    let (hour, _) = scanner
        .take_number(Some(2), is_hour)
        .ok_or(Es5Exit::Invalid)?;
    fields.zone.set_absolute_hour(hour);
    if !scanner.skip_symbol(':') {
        return Err(Es5Exit::Invalid);
    }
    let (minute, _) = scanner
        .take_number(Some(2), is_minute)
        .ok_or(Es5Exit::Invalid)?;
    fields.zone.set_absolute_minute(Some(minute));
    Ok(())
}
