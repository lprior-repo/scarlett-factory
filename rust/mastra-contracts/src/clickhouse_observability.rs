//! Pure query helpers for Mastra's ClickHouse observability lists.

use std::{fmt, num::NonZeroU64};

mod filters;

pub use filters::{
    DeprecatedSource, EpochMillis, FilterResult, Signal, TimeRange, TraceTime, signal_filters,
    trace_filters,
};

/// An unquoted ASCII identifier, never a pre-rendered SQL fragment.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Identifier<'a>(&'a str);

impl<'a> Identifier<'a> {
    pub fn parse(text: &'a str) -> Result<Self, InvalidIdentifier> {
        let mut bytes = text.bytes();
        if bytes
            .next()
            .is_some_and(|b| b.is_ascii_alphabetic() || b == b'_')
            && bytes.all(|b| b.is_ascii_alphanumeric() || b == b'_')
        {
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

/// The requested text selects an allowlisted column; only validated identifiers enter the SQL.
/// When no allowed column matches, an omitted default selects `timestamp`.
pub fn signal_order_by(
    allowed: &[Identifier<'_>],
    requested: Option<&str>,
    direction: Direction,
    alias: Option<Identifier<'_>>,
    default: Option<Identifier<'_>>,
) -> String {
    let field = requested
        .and_then(|requested| allowed.iter().copied().find(|field| field.0 == requested))
        .or(default)
        .unwrap_or(Identifier("timestamp"));
    order_by(field, direction, alias)
}

/// An integer window for ClickHouse `LIMIT` and `OFFSET` parameters.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Pagination {
    page: u64,
    limit: NonZeroU64,
    offset: u64,
}

impl Pagination {
    /// Defaults to page zero and ten results. Negative input is clamped to the original minima.
    /// Returns an error rather than wrapping an offset that does not fit ClickHouse's `UInt64`.
    pub fn new(page: Option<i64>, per_page: Option<i64>) -> Result<Self, OffsetOverflow> {
        let page = u64::try_from(page.unwrap_or(0)).unwrap_or(0);
        let limit = u64::try_from(per_page.unwrap_or(10))
            .ok()
            .and_then(NonZeroU64::new)
            .unwrap_or(NonZeroU64::MIN);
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
