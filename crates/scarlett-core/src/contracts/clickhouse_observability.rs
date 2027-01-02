use std::{fmt, num::NonZeroU64};

mod filters;

pub use filters::{
    DeprecatedSource, EpochMillis, FilterResult, Signal, TimeRange, TraceTime, signal_filters,
    trace_filters,
};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Identifier<'a>(&'a str);

impl<'a> Identifier<'a> {
    pub fn parse(text: &'a str) -> Result<Self, InvalidIdentifier> {
        if super::is_ascii_identifier(text) {
            Ok(Self(text))
        } else {
            Err(InvalidIdentifier)
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct InvalidIdentifier;

impl fmt::Display for InvalidIdentifier {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("expected an ASCII ClickHouse identifier")
    }
}

impl std::error::Error for InvalidIdentifier {}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum TraceOrderField {
    #[default]
    StartedAt,
    EndedAt,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum Direction {
    Asc,
    #[default]
    Desc,
}

fn order_by(field: Identifier<'_>, direction: Direction, alias: Option<Identifier<'_>>) -> String {
    let direction = match direction {
        Direction::Asc => "ASC",
        Direction::Desc => "DESC",
    };
    match alias {
        Some(Identifier(alias)) => format!("{alias}.{} {direction}", field.0),
        None => format!("{} {direction}", field.0),
    }
}

pub fn trace_order_by(
    field: TraceOrderField,
    direction: Direction,
    alias: Option<Identifier<'_>>,
) -> String {
    let field = match field {
        TraceOrderField::StartedAt => "startedAt",
        TraceOrderField::EndedAt => "endedAt",
    };
    order_by(Identifier(field), direction, alias)
}

pub fn signal_order_by(
    allowed: &[Identifier<'_>],
    requested: Option<&str>,
    direction: Direction,
    alias: Option<Identifier<'_>>,
    default: Option<Identifier<'_>>,
) -> String {
    let field = match requested
        .and_then(|requested| allowed.iter().copied().find(|field| field.0 == requested))
        .or(default)
    {
        Some(field) => field,
        None => Identifier("timestamp"),
    };
    order_by(field, direction, alias)
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Pagination {
    page: u64,
    limit: NonZeroU64,
    offset: u64,
}

impl Pagination {
    pub fn new(page: Option<i64>, per_page: Option<i64>) -> Result<Self, OffsetOverflow> {
        let page = match page {
            Some(page) => match u64::try_from(page) {
                Ok(page) => page,
                Err(_) => 0,
            },
            None => 0,
        };
        let limit = match per_page {
            Some(per_page) => match u64::try_from(per_page) {
                Ok(limit) => match NonZeroU64::new(limit) {
                    Some(limit) => limit,
                    None => NonZeroU64::MIN,
                },
                Err(_) => NonZeroU64::MIN,
            },
            None => match NonZeroU64::new(10) {
                Some(limit) => limit,
                None => NonZeroU64::MIN,
            },
        };
        let offset = page.checked_mul(limit.get()).ok_or(OffsetOverflow)?;
        Ok(Self {
            page,
            limit,
            offset,
        })
    }

    pub fn page(self) -> u64 {
        self.page
    }

    pub fn limit(self) -> NonZeroU64 {
        self.limit
    }

    pub fn offset(self) -> u64 {
        self.offset
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct OffsetOverflow;

impl fmt::Display for OffsetOverflow {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("ClickHouse query offset exceeds UInt64")
    }
}

impl std::error::Error for OffsetOverflow {}
