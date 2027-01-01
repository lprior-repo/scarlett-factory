use serde::Serialize;
use serde_json::{Map, Value, json};

use super::error::{ApiError, Context, Issue};

pub(crate) const DEFAULT_LIMIT: u32 = 20;
pub(crate) const MAX_LIMIT: u32 = 100;
pub(crate) const MAX_OFFSET: u32 = 1_000_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct PageRequest {
    limit: u32,
    offset: u32,
}

impl PageRequest {
    pub(crate) fn new(limit: u32, offset: u32) -> Self {
        Self {
            limit: limit.clamp(1, MAX_LIMIT),
            offset: offset.min(MAX_OFFSET),
        }
    }

    pub(crate) fn from_fabro_query(query: Option<&str>) -> Result<Self, ApiError> {
        let mut limit = DEFAULT_LIMIT;
        let mut offset = 0;
        for (key, value) in form_urlencoded::parse(query.unwrap_or_default().as_bytes()) {
            match key.as_ref() {
                "page[limit]" => limit = parse_u32(&key, &value)?,
                "page[offset]" => offset = parse_u32(&key, &value)?,
                _ => {}
            }
        }
        Ok(Self::new(limit, offset))
    }

    pub(crate) fn limit(&self) -> u32 {
        self.limit
    }

    pub(crate) fn offset(&self) -> u32 {
        self.offset
    }

    pub(crate) fn fetch_limit(&self) -> i64 {
        i64::from(self.limit) + 1
    }
}

fn parse_u32(key: &str, value: &str) -> Result<u32, ApiError> {
    value.parse::<u32>().map_err(|_| {
        ApiError::BadRequest(format!(
            "Failed to deserialize query string: {key}: invalid digit found in string"
        ))
    })
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Page<T> {
    items: Vec<T>,
    has_more: bool,
    total: Option<u64>,
}

impl<T> Page<T> {
    pub(crate) fn fetched(mut rows: Vec<T>, request: PageRequest, total: Option<u64>) -> Self {
        let limit = request.limit() as usize;
        let has_more = rows.len() > limit;
        rows.truncate(limit);
        Self {
            items: rows,
            has_more,
            total,
        }
    }

    pub(crate) fn counted(items: Vec<T>, total: u64, offset: u64) -> Self {
        let seen = offset.saturating_add(items.len() as u64);
        Self {
            has_more: seen < total,
            items,
            total: Some(total),
        }
    }

    pub(crate) fn items(&self) -> &[T] {
        &self.items
    }

    pub(crate) fn has_more(&self) -> bool {
        self.has_more
    }

    pub(crate) fn total(&self) -> Option<u64> {
        self.total
    }

    pub(crate) fn map<U>(self, convert: impl FnMut(T) -> U) -> Page<U> {
        Page {
            items: self.items.into_iter().map(convert).collect(),
            has_more: self.has_more,
            total: self.total,
        }
    }
}

impl<T: Serialize> Page<T> {
    pub(crate) fn fabro_body(&self) -> Result<Value, ApiError> {
        let mut meta = Map::new();
        meta.insert("has_more".to_owned(), json!(self.has_more));
        if let Some(total) = self.total {
            meta.insert("total".to_owned(), json!(total));
        }
        Ok(json!({"data": to_value(&self.items)?, "meta": meta}))
    }

    pub(crate) fn mastra_body(
        &self,
        items_key: &str,
        request: MastraPageRequest,
    ) -> Result<Value, ApiError> {
        let total = self
            .total
            .ok_or_else(|| ApiError::internal("page has no total"))?;
        let mut body = Map::new();
        body.insert(items_key.to_owned(), to_value(&self.items)?);
        body.insert("total".to_owned(), json!(total));
        body.insert("page".to_owned(), json!(request.page));
        body.insert("perPage".to_owned(), request.per_page.json());
        body.insert("hasMore".to_owned(), json!(self.has_more));
        Ok(Value::Object(body))
    }
}

fn to_value<T: Serialize>(items: &[T]) -> Result<Value, ApiError> {
    serde_json::to_value(items).map_err(|_| ApiError::internal("page items are not serializable"))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PerPage {
    Count(u32),
    All,
}

impl PerPage {
    fn json(self) -> Value {
        match self {
            PerPage::Count(count) => json!(count),
            PerPage::All => json!(false),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct MastraPageRequest {
    page: u64,
    per_page: PerPage,
}

impl MastraPageRequest {
    pub(crate) fn from_query(
        query: Option<&str>,
        default_per_page: Option<u32>,
    ) -> Result<Self, ApiError> {
        let mut page = 0;
        let mut per_page = default_per_page.map_or(PerPage::All, PerPage::Count);
        let mut issues = Vec::new();
        for (key, value) in form_urlencoded::parse(query.unwrap_or_default().as_bytes()) {
            match key.as_ref() {
                "page" => match non_negative(&key, &value) {
                    Ok(number) => page = number,
                    Err(issue) => issues.push(issue),
                },
                "perPage" => match non_negative(&key, &value) {
                    Ok(number) => per_page = PerPage::Count(number.min(u64::from(u32::MAX)) as u32),
                    Err(issue) => issues.push(issue),
                },
                _ => {}
            }
        }
        if issues.is_empty() {
            Ok(Self { page, per_page })
        } else {
            Err(ApiError::Validation {
                context: Context::Query,
                issues,
            })
        }
    }

    pub(crate) fn page(&self) -> u64 {
        self.page
    }

    pub(crate) fn per_page(&self) -> PerPage {
        self.per_page
    }

    pub(crate) fn offset(&self) -> u64 {
        match self.per_page {
            PerPage::Count(count) => self.page.saturating_mul(u64::from(count)),
            PerPage::All => 0,
        }
    }

    pub(crate) fn limit(&self) -> Option<u32> {
        match self.per_page {
            PerPage::Count(count) => Some(count),
            PerPage::All => None,
        }
    }
}

fn non_negative(field: &str, value: &str) -> Result<u64, Issue> {
    let issue = |message: &str| Issue {
        field: field.to_owned(),
        message: message.to_owned(),
    };
    let number: f64 = value
        .trim()
        .parse()
        .map_err(|_| issue("Invalid input: expected number, received NaN"))?;
    if !number.is_finite() {
        return Err(issue("Invalid input: expected number, received NaN"));
    }
    if number.fract() != 0.0 {
        return Err(issue("Invalid input: expected int, received number"));
    }
    if number < 0.0 {
        return Err(issue("Too small: expected number to be >=0"));
    }
    if number > 9_007_199_254_740_991.0 {
        return Err(issue("Too big: expected number to be <=9007199254740991"));
    }
    Ok(number as u64)
}

#[cfg(test)]
#[path = "page_tests.rs"]
mod tests;
