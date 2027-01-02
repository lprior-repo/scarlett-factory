use sqlparser::ast::{
    CharacterLength, DataType, DateTimeField, ExactNumberInfo, Ident, ObjectName, TimezoneInfo,
};

use super::compile::Refusal;

const MAX_IDENTIFIER_BYTES: usize = 63;
const MAX_TEXT_LENGTH: u64 = 10_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Kind {
    Scalar,
    FloatScalar,
    GrowingText,
    Keyword,
    Aggregate,
    Window,
    OrderedSet,
}

#[derive(Clone, Copy, Debug)]
pub(super) struct Rule {
    pub kind: Kind,
    pub least: usize,
    pub most: usize,
}

pub(super) fn function_rule(name: &str) -> Option<Rule> {
    use Kind::{Aggregate, FloatScalar, GrowingText, Keyword, OrderedSet, Scalar, Window};
    const MANY: usize = 100;
    let (kind, least, most) = match name {
        "abs" | "ceil" | "ceiling" | "floor" | "sign" | "length" | "char_length"
        | "character_length" | "octet_length" | "lower" | "upper" | "initcap" | "reverse"
        | "md5" => (Scalar, 1, 1),
        "round" | "trunc" | "btrim" | "ltrim" | "rtrim" | "age" | "to_timestamp" => (Scalar, 1, 2),
        "mod" | "left" | "right" | "strpos" | "starts_with" | "date_part" | "to_date" => {
            (Scalar, 2, 2)
        }
        "substr" | "date_trunc" => (Scalar, 2, 3),
        "split_part" | "date_bin" | "make_date" => (Scalar, 3, 3),
        "now" => (Scalar, 0, 0),
        "sqrt" | "ln" | "log" | "exp" => (FloatScalar, 1, 1),
        "power" | "pow" => (FloatScalar, 2, 2),
        "concat" => (GrowingText, 1, MANY),
        "concat_ws" => (GrowingText, 2, MANY),
        "to_char" => (GrowingText, 2, 2),
        "coalesce" | "greatest" | "least" => (Keyword, 1, MANY),
        "nullif" => (Keyword, 2, 2),
        "count" | "sum" | "avg" | "min" | "max" | "bool_and" | "bool_or" | "every" | "stddev"
        | "stddev_pop" | "stddev_samp" | "variance" | "var_pop" | "var_samp" => (Aggregate, 1, 1),
        "row_number" | "rank" | "dense_rank" | "percent_rank" | "cume_dist" => (Window, 0, 0),
        "ntile" | "first_value" | "last_value" => (Window, 1, 1),
        "nth_value" => (Window, 2, 2),
        "lag" | "lead" => (Window, 1, 3),
        "percentile_cont" | "percentile_disc" => (OrderedSet, 1, 1),
        "mode" => (OrderedSet, 0, 0),
        _ => return None,
    };
    Some(Rule { kind, least, most })
}

pub(super) fn bare_keyword(name: &str) -> Option<&'static str> {
    match name {
        "current_date" => Some("CURRENT_DATE"),
        "current_timestamp" => Some("CURRENT_TIMESTAMP"),
        "localtimestamp" => Some("LOCALTIMESTAMP"),
        _ => None,
    }
}

pub(super) fn identifier(ident: &Ident) -> Result<String, Refusal> {
    let name = match ident.quote_style {
        None => ident.value.to_ascii_lowercase(),
        Some('"') => ident.value.clone(),
        Some(_) => return Err(Refusal::not_allowed("This identifier quoting")),
    };
    if name.is_empty() || name.contains('\0') {
        return Err(Refusal::syntax("an identifier is empty or malformed"));
    }
    if name.len() > MAX_IDENTIFIER_BYTES {
        return Err(Refusal::syntax("an identifier is longer than 63 bytes"));
    }
    Ok(name)
}

pub(super) fn object_name(name: &ObjectName) -> Result<Vec<String>, Refusal> {
    name.0
        .iter()
        .map(|part| {
            part.as_ident()
                .ok_or_else(|| Refusal::not_allowed("A computed name"))
                .and_then(identifier)
        })
        .collect()
}

pub(super) fn quote_identifier(name: &str) -> String {
    format!("\"{}\"", name.replace('"', "\"\""))
}

pub(super) fn quote_literal(value: &str) -> Result<String, Refusal> {
    if value.contains('\0') {
        return Err(Refusal::syntax("a text value contains a NUL character"));
    }
    Ok(format!("'{}'", value.replace('\'', "''")))
}

pub(super) struct SqlType {
    pub sql: String,
    pub name: &'static str,
}

pub(super) fn sql_type(data_type: &DataType) -> Result<SqlType, Refusal> {
    let name = match data_type {
        DataType::Text => "text",
        DataType::Uuid => "uuid",
        DataType::Bool | DataType::Boolean => "bool",
        DataType::Date => "date",
        DataType::SmallInt(None) | DataType::Int2(None) => "int2",
        DataType::Int(None) | DataType::Integer(None) | DataType::Int4(None) => "int4",
        DataType::BigInt(None) | DataType::Int8(None) => "int8",
        DataType::Real | DataType::Float4 => "float4",
        DataType::Float(ExactNumberInfo::None)
        | DataType::Float8
        | DataType::Double(ExactNumberInfo::None)
        | DataType::DoublePrecision => "float8",
        DataType::Timestamp(None, TimezoneInfo::None | TimezoneInfo::WithoutTimeZone) => {
            "timestamp"
        }
        DataType::Timestamp(None, TimezoneInfo::WithTimeZone | TimezoneInfo::Tz) => "timestamptz",
        DataType::Time(None, TimezoneInfo::None | TimezoneInfo::WithoutTimeZone) => "time",
        DataType::Interval {
            fields: None,
            precision: None,
        } => "interval",
        DataType::Numeric(info) | DataType::Decimal(info) | DataType::Dec(info) => {
            return numeric(info);
        }
        DataType::Varchar(length) | DataType::CharacterVarying(length) => {
            return sized("varchar", length.as_ref());
        }
        DataType::Char(length) | DataType::Character(length) => {
            return sized("bpchar", Some(length.as_ref().unwrap_or(&ONE)));
        }
        _ => return Err(Refusal::not_allowed(format!("The type {data_type}"))),
    };
    Ok(SqlType {
        sql: format!("pg_catalog.{name}"),
        name,
    })
}

const ONE: CharacterLength = CharacterLength::IntegerLength {
    length: 1,
    unit: None,
};

fn numeric(info: &ExactNumberInfo) -> Result<SqlType, Refusal> {
    let sql = match info {
        ExactNumberInfo::None => "pg_catalog.numeric".to_owned(),
        ExactNumberInfo::Precision(precision) if *precision <= 1_000 => {
            format!("pg_catalog.numeric({precision})")
        }
        ExactNumberInfo::PrecisionAndScale(precision, scale)
            if *precision <= 1_000 && (-1_000..=1_000).contains(scale) =>
        {
            format!("pg_catalog.numeric({precision}, {scale})")
        }
        _ => return Err(Refusal::not_allowed("This numeric precision")),
    };
    Ok(SqlType {
        sql,
        name: "numeric",
    })
}

fn sized(name: &'static str, length: Option<&CharacterLength>) -> Result<SqlType, Refusal> {
    let sql = match length {
        None => format!("pg_catalog.{name}"),
        Some(CharacterLength::IntegerLength { length, unit: None })
            if (1..=MAX_TEXT_LENGTH).contains(length) =>
        {
            format!("pg_catalog.{name}({length})")
        }
        Some(_) => return Err(Refusal::not_allowed("This text length")),
    };
    Ok(SqlType { sql, name })
}

pub(super) fn extract_field(field: &DateTimeField) -> Result<&'static str, Refusal> {
    Ok(match field {
        DateTimeField::Year | DateTimeField::Years => "year",
        DateTimeField::Month | DateTimeField::Months => "month",
        DateTimeField::Week(None) | DateTimeField::Weeks => "week",
        DateTimeField::Day | DateTimeField::Days => "day",
        DateTimeField::Hour | DateTimeField::Hours => "hour",
        DateTimeField::Minute | DateTimeField::Minutes => "minute",
        DateTimeField::Second | DateTimeField::Seconds => "second",
        DateTimeField::Century => "century",
        DateTimeField::Decade => "decade",
        DateTimeField::Dow => "dow",
        DateTimeField::Doy => "doy",
        DateTimeField::Epoch => "epoch",
        DateTimeField::Isodow => "isodow",
        DateTimeField::Isoyear => "isoyear",
        DateTimeField::Microsecond | DateTimeField::Microseconds => "microseconds",
        DateTimeField::Millisecond | DateTimeField::Milliseconds => "milliseconds",
        DateTimeField::Quarter => "quarter",
        _ => return Err(Refusal::not_allowed("This date field")),
    })
}

pub(super) fn interval_unit(field: &DateTimeField) -> Result<&'static str, Refusal> {
    Ok(match field {
        DateTimeField::Year => "YEAR",
        DateTimeField::Month => "MONTH",
        DateTimeField::Day => "DAY",
        DateTimeField::Hour => "HOUR",
        DateTimeField::Minute => "MINUTE",
        DateTimeField::Second => "SECOND",
        _ => return Err(Refusal::not_allowed("This interval unit")),
    })
}
