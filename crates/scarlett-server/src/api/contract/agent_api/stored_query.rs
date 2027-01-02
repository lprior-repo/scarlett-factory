use axum::{
    http::{HeaderMap, StatusCode},
    response::Response,
};
use serde_json::{Map, Value, json};

use crate::units::native_json;

const MAX_SAFE_INTEGER: f64 = 9_007_199_254_740_991.0;
const METADATA_BYTES: usize = 8_192;
pub(crate) const STATUSES: &[&str] = &["draft", "published", "archived"];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Page {
    pub page: i64,
    pub per_page: i64,
}

impl Page {
    pub(crate) const fn offset(self) -> i64 {
        self.page.saturating_mul(self.per_page)
    }

    pub(crate) const fn has_more(self, total: i64) -> bool {
        self.offset().saturating_add(self.per_page) < total
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Order {
    pub field: &'static str,
    pub direction: &'static str,
}

pub(crate) struct QueryReader {
    pairs: Vec<(String, String)>,
    issues: Vec<Value>,
}

impl QueryReader {
    pub(crate) fn new(query: Option<&str>) -> Self {
        Self {
            pairs: form_urlencoded::parse(query.unwrap_or_default().as_bytes())
                .into_owned()
                .collect(),
            issues: Vec::new(),
        }
    }

    pub(crate) fn finish(self, headers: &HeaderMap) -> Result<(), Box<Response>> {
        if self.issues.is_empty() {
            return Ok(());
        }
        Err(Box::new(native_json(
            StatusCode::BAD_REQUEST,
            json!({"error":"Invalid query parameters","issues":self.issues}),
            headers,
        )))
    }

    fn issue(&mut self, field: &str, message: impl Into<String>) {
        self.issues
            .push(json!({"field":field,"message":message.into()}));
    }

    fn one(&mut self, key: &str, expected: &str) -> Option<String> {
        let mut values = self.pairs.iter().filter(|(name, _)| name == key);
        let first = values.next().map(|(_, value)| value.clone());
        if values.next().is_some() {
            self.issue(
                key,
                format!("Invalid input: expected {expected}, received array"),
            );
            return None;
        }
        if first.as_deref().is_some_and(|value| value.contains('\0')) {
            self.issue(key, "Invalid input: NUL characters are not allowed");
            return None;
        }
        first
    }

    fn first(&self, key: &str) -> Option<String> {
        self.pairs
            .iter()
            .find(|(name, _)| name == key)
            .map(|(_, value)| value.clone())
    }

    pub(crate) fn text(&mut self, key: &str) -> Option<String> {
        self.one(key, "string")
    }

    pub(crate) fn required_text(&mut self, key: &str) -> String {
        let repeated = self.issues.len();
        let value = self.text(key);
        if value.is_none() && self.issues.len() == repeated {
            self.issue(key, "Invalid input: expected string, received undefined");
        } else if value.as_deref() == Some("") {
            self.issue(key, "Too small: expected string to have >=1 characters");
        }
        value.unwrap_or_default()
    }

    fn whole(&mut self, key: &str, default: i64) -> i64 {
        let Some(raw) = self.one(key, "number") else {
            return default;
        };
        let text = raw.trim();
        let number = if text.is_empty() {
            Some(0.0)
        } else {
            text.parse::<f64>().ok().filter(|number| number.is_finite())
        };
        let message = match number {
            None => "Invalid input: expected number, received NaN",
            Some(number) if number.fract() != 0.0 => "Invalid input: expected int, received number",
            Some(number) if number < 0.0 => "Too small: expected number to be >=0",
            Some(number) if number > MAX_SAFE_INTEGER => {
                "Too big: expected int to be <=9007199254740991"
            }
            Some(number) => return number as i64,
        };
        self.issue(key, message);
        default
    }

    pub(crate) fn page(&mut self, default_per_page: i64) -> Page {
        Page {
            page: self.whole("page", 0),
            per_page: self.whole("perPage", default_per_page),
        }
    }

    pub(crate) fn agent_page(&mut self, default_per_page: i64) -> Page {
        let page = self.page(default_per_page);
        if page.per_page == 0 {
            self.issue("perPage", "Too small: expected number to be >=1");
        } else if page.page.checked_mul(page.per_page).is_none() {
            self.issue("page", "Page offset is too large");
        }
        page
    }

    fn choice(
        &mut self,
        field: &str,
        value: Option<&str>,
        default: &'static str,
        allowed: &[&'static str],
    ) -> &'static str {
        let Some(value) = value else {
            return default;
        };
        if let Some(known) = allowed.iter().find(|known| **known == value) {
            return known;
        }
        let expected = allowed
            .iter()
            .map(|known| format!("\"{known}\""))
            .collect::<Vec<_>>()
            .join("|");
        self.issue(field, format!("Invalid option: expected one of {expected}"));
        default
    }

    pub(crate) fn status(&mut self) -> Option<&'static str> {
        let value = self.text("status")?;
        Some(self.choice("status", Some(&value), STATUSES[1], STATUSES))
    }

    pub(crate) fn public_only(&mut self) -> bool {
        let value = self.text("visibility");
        if value.as_deref().is_some_and(|value| value != "public") {
            self.issue("visibility", "Invalid input: expected \"public\"");
        }
        value.as_deref() == Some("public")
    }

    pub(crate) fn flag(&mut self, key: &str) -> bool {
        let Some(value) = self.text(key) else {
            return false;
        };
        match value.to_lowercase().as_str() {
            "true" | "1" | "yes" | "on" | "y" | "enabled" => true,
            "false" | "0" | "no" | "off" | "n" | "disabled" => false,
            _ => {
                self.issue(
                    key,
                    "Invalid option: expected one of \"true\"|\"1\"|\"yes\"|\"on\"|\"y\"|\"enabled\"|\"false\"|\"0\"|\"no\"|\"off\"|\"n\"|\"disabled\"",
                );
                false
            }
        }
    }

    fn object(&mut self, key: &str) -> Option<Map<String, Value>> {
        let text = self.one(key, "object")?;
        match serde_json::from_str(&text) {
            Ok(Value::Object(object)) => Some(object),
            _ => {
                self.issue(key, "Invalid input: expected object, received string");
                None
            }
        }
    }

    pub(crate) fn metadata(&mut self) -> Option<Value> {
        let oversized = self
            .first("metadata")
            .is_some_and(|raw| raw.len() > METADATA_BYTES);
        if oversized {
            self.issue(
                "metadata",
                format!("Too big: expected at most {METADATA_BYTES} bytes"),
            );
            return None;
        }
        let metadata = self.object("metadata").map(Value::Object)?;
        if contains_nul(&metadata) {
            self.issue("metadata", "Invalid input: NUL characters are not allowed");
            return None;
        }
        metadata
            .as_object()
            .is_some_and(|object| !object.is_empty())
            .then_some(metadata)
    }

    pub(crate) fn order(
        &mut self,
        fields: &[&'static str],
        default_field: &'static str,
        flat: bool,
    ) -> Order {
        let object = self.object("orderBy");
        let mut part = |name: &str| match &object {
            Some(object) => object.get(name).map(|value| {
                value
                    .as_str()
                    .map_or_else(|| value.to_string(), str::to_owned)
            }),
            None => self
                .first(&format!("orderBy[{name}]"))
                .or_else(|| self.first(&format!("orderBy.{name}")))
                .or_else(|| flat.then(|| self.text(name)).flatten()),
        };
        let (field, direction) = (part("field"), part("direction"));
        Order {
            field: self.choice("orderBy.field", field.as_deref(), default_field, fields),
            direction: self.choice(
                "orderBy.direction",
                direction.as_deref(),
                "DESC",
                &["ASC", "DESC"],
            ),
        }
    }
}

fn contains_nul(value: &Value) -> bool {
    match value {
        Value::String(text) => text.contains('\0'),
        Value::Array(items) => items.iter().any(contains_nul),
        Value::Object(map) => map
            .iter()
            .any(|(key, value)| key.contains('\0') || contains_nul(value)),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn page_numbers_follow_the_coerced_integer_rules() {
        for (query, valid) in [
            ("perPage=0", true),
            ("page=2&perPage=5", true),
            ("perPage=-1", false),
            ("perPage=1.5", false),
            ("perPage=many", false),
            ("perPage=1&perPage=2", false),
        ] {
            let mut reader = QueryReader::new(Some(query));
            reader.page(100);
            assert_eq!(reader.issues.is_empty(), valid, "{query}");
        }
    }

    #[test]
    fn a_full_final_page_has_nothing_after_it() {
        let page = Page {
            page: 1,
            per_page: 5,
        };
        assert!(page.has_more(11));
        assert!(!page.has_more(10));
    }

    fn issues(query: &str, read: impl FnOnce(&mut QueryReader)) -> usize {
        let mut reader = QueryReader::new(Some(query));
        read(&mut reader);
        reader.issues.len()
    }

    #[test]
    fn ordering_accepts_json_or_brackets_and_prefers_the_plain_key() {
        let order = |query: &str| {
            QueryReader::new(Some(query)).order(&["createdAt", "updatedAt"], "createdAt", false)
        };
        let json = order("orderBy=%7B%22field%22%3A%22updatedAt%22%7D&orderBy[field]=createdAt");
        assert_eq!((json.field, json.direction), ("updatedAt", "DESC"));
        let repeated =
            order("orderBy[field]=updatedAt&orderBy[field]=bogus&orderBy[direction]=ASC");
        assert_eq!((repeated.field, repeated.direction), ("updatedAt", "ASC"));
        for bad in [
            "orderBy=updatedAt",
            "orderBy[field]=id",
            "orderBy[direction]=asc",
        ] {
            let count = issues(bad, |reader| {
                reader.order(&["createdAt"], "createdAt", false);
            });
            assert_eq!(count, 1, "{bad}");
        }
    }

    #[test]
    fn metadata_filters_are_bounded_and_refuse_nul() {
        let metadata = |query: &str| QueryReader::new(Some(query)).metadata();
        assert_eq!(metadata("metadata=%7B%7D"), None);
        assert_eq!(metadata(r#"metadata={"a":1}"#), Some(json!({"a":1})));
        let refused = |query: &str| {
            issues(query, |reader| {
                reader.metadata();
            }) == 1
        };
        assert!(refused(r#"metadata={"a":["\u0000"]}"#));
        assert!(refused(r#"metadata={"\u0000":1}"#));
        let filled = |bytes: usize| format!(r#"metadata={{"a":"{}"}}"#, "x".repeat(bytes - 8));
        assert!(!refused(&filled(METADATA_BYTES)));
        assert!(refused(&filled(METADATA_BYTES + 1)));
    }
}
