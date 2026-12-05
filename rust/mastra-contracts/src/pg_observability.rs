//! Parameterized predicates shared by Mastra's PostgreSQL observability signals.

use std::{fmt, num::NonZeroUsize, ops::Bound};

use chrono::{DateTime, Datelike, Utc};
use serde_json::{Map, Value};

const COMMON_FIELDS: [&str; 21] = [
    "traceId",
    "spanId",
    "entityType",
    "entityName",
    "entityVersionId",
    "parentEntityType",
    "parentEntityName",
    "parentEntityVersionId",
    "rootEntityType",
    "rootEntityName",
    "rootEntityVersionId",
    "userId",
    "organizationId",
    "resourceId",
    "runId",
    "sessionId",
    "threadId",
    "requestId",
    "experimentId",
    "environment",
    "serviceName",
];

/// An ASCII identifier, not a pre-rendered SQL fragment.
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
        f.write_str("expected an ASCII SQL identifier")
    }
}

impl std::error::Error for InvalidIdentifier {}

#[derive(Clone, Copy, Debug, Default)]
pub struct FilterOptions<'a> {
    /// Alias of the table containing the columns, as declared unquoted in the query.
    pub qualifier: Option<Identifier<'a>>,
    pub timestamp_column: Option<Identifier<'a>>,
}

pub type TimestampBounds = (Bound<DateTime<Utc>>, Bound<DateTime<Utc>>);

pub enum SingleOrArray<'a> {
    Single(&'a str),
    Array(&'a [String]),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct BindIndexOverflow;

impl fmt::Display for BindIndexOverflow {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("PostgreSQL bind index overflow")
    }
}

impl std::error::Error for BindIndexOverflow {}

/// Builds clauses and a separate ordered bind list; does not touch a database.
#[derive(Debug)]
pub struct Filters {
    conditions: Vec<String>,
    params: Vec<Value>,
    next: NonZeroUsize,
}

impl Filters {
    pub fn new(start: NonZeroUsize) -> Self {
        Self {
            conditions: Vec::new(),
            params: Vec::new(),
            next: start,
        }
    }

    pub fn conditions(&self) -> &[String] {
        &self.conditions
    }

    pub fn params(&self) -> &[Value] {
        &self.params
    }

    pub fn next_index(&self) -> NonZeroUsize {
        self.next
    }

    pub fn where_clause(&self) -> String {
        if self.conditions.is_empty() {
            String::new()
        } else {
            format!("WHERE {}", self.conditions.join(" AND "))
        }
    }

    /// Adds common predicates in their original bind order. Time boundaries arrive as UTC dates,
    /// rather than through an untyped JSON field or a recorder-specific date marker.
    pub fn add_common(
        &mut self,
        fields: &Map<String, Value>,
        (start, end): TimestampBounds,
        options: FilterOptions<'_>,
    ) -> Result<(), BindIndexOverflow> {
        let source = fields
            .get("executionSource")
            .filter(|value| !value.is_null())
            .or_else(|| fields.get("source"));
        let tags = fields
            .get("tags")
            .filter(|value| value.as_array().is_some_and(|tags| !tags.is_empty()));
        let selected = COMMON_FIELDS.map(|name| fields.get(name).map(|value| (name, value)));
        let count = selected.iter().flatten().count()
            + usize::from(source.is_some())
            + usize::from(tags.is_some())
            + usize::from(!matches!(start, Bound::Unbounded))
            + usize::from(!matches!(end, Bound::Unbounded));
        let mut index = self.reserve(count)?;
        let timestamp_column = options
            .timestamp_column
            .map_or("timestamp", |column| column.0);
        let qualifier = options.qualifier;
        for (bound, inclusive, exclusive) in [(start, ">=", ">"), (end, "<=", "<")] {
            let (date, op) = match bound {
                Bound::Included(date) => (date, inclusive),
                Bound::Excluded(date) => (date, exclusive),
                Bound::Unbounded => continue,
            };
            self.push(
                qualifier,
                timestamp_column,
                op,
                index,
                "",
                iso_date(date).into(),
            );
            index += 1;
        }
        for (field, value) in selected
            .into_iter()
            .flatten()
            .chain(source.map(|value| ("executionSource", value)))
        {
            self.push(qualifier, field, "=", index, "", value.clone());
            index += 1;
        }
        if let Some(tags) = tags {
            self.push(qualifier, "tags", "@>", index, "::text[]", tags.clone());
        }
        Ok(())
    }

    pub fn add_single_or_array(
        &mut self,
        column: Identifier<'_>,
        value: Option<SingleOrArray<'_>>,
        qualifier: Option<Identifier<'_>>,
    ) -> Result<(), BindIndexOverflow> {
        use std::fmt::Write as _;

        match value {
            Some(SingleOrArray::Single(text)) => {
                let index = self.reserve(1)?;
                self.push(qualifier, column.0, "=", index, "", text.into());
            }
            Some(SingleOrArray::Array(values)) if !values.is_empty() => {
                let first = self.reserve(values.len())?;
                let mut clause = format!("{} IN (", Column(qualifier, column.0));
                for index in first..self.next.get() {
                    if index != first {
                        clause.push_str(", ");
                    }
                    // Writing into a String is infallible.
                    let _ = write!(&mut clause, "${index}");
                }
                clause.push(')');
                self.conditions.push(clause);
                self.params
                    .extend(values.iter().map(|value| Value::from(value.as_str())));
            }
            _ => {}
        }
        Ok(())
    }

    fn reserve(&mut self, count: usize) -> Result<usize, BindIndexOverflow> {
        let first = self.next;
        self.next = first.checked_add(count).ok_or(BindIndexOverflow)?;
        Ok(first.get())
    }

    fn push(
        &mut self,
        alias: Option<Identifier<'_>>,
        column: &str,
        op: &str,
        bind: usize,
        cast: &str,
        value: Value,
    ) {
        self.conditions
            .push(format!("{} {op} ${bind}{cast}", Column(alias, column)));
        self.params.push(value);
    }
}

struct Column<'a>(Option<Identifier<'a>>, &'a str);

impl fmt::Display for Column<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if let Some(alias) = self.0 {
            write!(f, "{}.", alias.0)?;
        }
        write!(f, "\"{}\"", self.1)
    }
}

fn iso_date(date: DateTime<Utc>) -> String {
    let year = date.year();
    let rest = date.format("%m-%dT%H:%M:%S%.3fZ");
    if (0..=9999).contains(&year) {
        format!("{year:04}-{rest}")
    } else {
        format!("{year:+07}-{rest}")
    }
}
