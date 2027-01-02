use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use jiff::Timestamp;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::error::ApiError;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct PageCursor {
    pub created_at: Timestamp,
    pub id: Uuid,
}

impl PageCursor {
    pub fn encode(self) -> String {
        let bytes = serde_json::to_vec(&self).unwrap_or_default();
        format!("v1.{}", URL_SAFE_NO_PAD.encode(bytes))
    }

    pub fn decode(value: &str) -> Result<Self, ApiError> {
        let encoded = value
            .strip_prefix("v1.")
            .ok_or_else(|| ApiError::bad_request("Invalid page cursor"))?;
        let bytes = URL_SAFE_NO_PAD
            .decode(encoded)
            .map_err(|_| ApiError::bad_request("Invalid page cursor"))?;
        if bytes.len() > 256 {
            return Err(ApiError::bad_request("Invalid page cursor"));
        }
        serde_json::from_slice(&bytes).map_err(|_| ApiError::bad_request("Invalid page cursor"))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PageRequest {
    pub limit: usize,
    pub cursor: Option<PageCursor>,
}

impl PageRequest {
    pub fn new(limit: usize, cursor: Option<&str>, maximum: usize) -> Result<Self, ApiError> {
        if limit == 0 || limit > maximum || maximum == 0 {
            return Err(ApiError::bad_request("Invalid page limit"));
        }
        let cursor = cursor.map(PageCursor::decode).transpose()?;
        Ok(Self { limit, cursor })
    }

    pub fn fetch_limit(self) -> Result<usize, ApiError> {
        self.limit
            .checked_add(1)
            .ok_or_else(|| ApiError::bad_request("Invalid page limit"))
    }

    pub fn keyset_predicate(self) -> &'static str {
        if self.cursor.is_some() {
            "(created_at, id) < ($1, $2)"
        } else {
            "TRUE"
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Page<T> {
    pub items: Vec<T>,
    pub has_more: bool,
    pub next_cursor: Option<PageCursor>,
}

impl<T> Page<T> {
    pub fn from_rows(rows: Vec<T>, limit: usize, cursor: impl Fn(&T) -> PageCursor) -> Self {
        let has_more = rows.len() > limit;
        let mut items = rows;
        items.truncate(limit);
        let next_cursor = if has_more {
            items.last().map(cursor)
        } else {
            None
        };
        Self {
            items,
            has_more,
            next_cursor,
        }
    }

    pub fn run_api_meta(&self, total: Option<u64>) -> serde_json::Value {
        let mut meta = serde_json::Map::new();
        meta.insert("has_more".into(), serde_json::json!(self.has_more));
        if let Some(total) = total {
            meta.insert("total".into(), serde_json::json!(total));
        }
        if let Some(cursor) = self.next_cursor {
            meta.insert("next_cursor".into(), serde_json::json!(cursor.encode()));
        }
        serde_json::Value::Object(meta)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cursor_round_trip_and_tamper_rejection() {
        let cursor = PageCursor {
            created_at: Timestamp::new(1_700_000_000, 123)
                .unwrap_or_else(|error| panic!("timestamp: {error}")),
            id: Uuid::nil(),
        };
        assert_eq!(PageCursor::decode(&cursor.encode()).ok(), Some(cursor));
        assert!(PageCursor::decode("v2.anything").is_err());
        assert!(PageCursor::decode("v1.not-base64!").is_err());
    }

    #[test]
    fn page_is_bounded_and_exposes_only_a_continuation_when_needed() {
        let rows = vec![1, 2, 3];
        let cursor = |value: &i32| PageCursor {
            created_at: Timestamp::from_second(i64::from(*value))
                .unwrap_or_else(|error| panic!("timestamp: {error}")),
            id: Uuid::nil(),
        };
        let page = Page::from_rows(rows, 2, cursor);
        assert_eq!(page.items, vec![1, 2]);
        assert!(page.has_more);
        assert!(page.next_cursor.is_some());
        assert_eq!(page.run_api_meta(Some(3))["total"], 3);
        assert!(PageRequest::new(0, None, 100).is_err());
        assert!(PageRequest::new(101, None, 100).is_err());
        assert!(
            PageRequest::new(usize::MAX, None, usize::MAX)
                .unwrap()
                .fetch_limit()
                .is_err()
        );
        assert_eq!(
            PageRequest::new(10, None, 100)
                .unwrap()
                .fetch_limit()
                .unwrap(),
            11
        );
    }
}
