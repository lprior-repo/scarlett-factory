use std::{cmp::Ordering, error::Error, fmt, future::Future};

use serde::{Serialize, ser::Error as _, ser::SerializeMap, ser::SerializeSeq, ser::Serializer};
use serde_json::{Map, Number, Value, value::RawValue};

#[path = "../../parity/factory-card-search.rs"]
mod factory_card_search;

mod factory_js_text {
    pub(super) use crate::config::is_js_whitespace as is_whitespace;
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct McpProjectScope<'a> {
    pub org_id: &'a str,
    pub factory_project_id: &'a str,
}

pub trait InspectExecutor<Context>: Sync {
    type Error;

    fn execute<'a>(
        &'a self,
        work_item_id: &'a str,
        context: &'a Context,
    ) -> impl Future<Output = Result<Value, Self::Error>> + Send + 'a;
}

#[derive(Debug)]
pub enum FetchError<InspectError> {
    DetailsUnavailable,
    Inspect(InspectError),
    Serialization(serde_json::Error),
}

impl<InspectError: fmt::Display> fmt::Display for FetchError<InspectError> {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::DetailsUnavailable => formatter.write_str("Work item details are unavailable."),
            Self::Inspect(error) => fmt::Display::fmt(error, formatter),
            Self::Serialization(error) => fmt::Display::fmt(error, formatter),
        }
    }
}

impl<InspectError: Error + 'static> Error for FetchError<InspectError> {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::DetailsUnavailable => None,
            Self::Inspect(error) => Some(error),
            Self::Serialization(error) => Some(error),
        }
    }
}

pub async fn search<'scope, ListShared, ListFuture, ListError>(
    scope: McpProjectScope<'scope>,
    public_origin: &str,
    query: &str,
    list_shared: ListShared,
) -> Result<Value, ListError>
where
    ListShared: FnOnce(McpProjectScope<'scope>) -> ListFuture,
    ListFuture: Future<Output = Result<Vec<Value>, ListError>>,
{
    let matcher = factory_card_search::CardSearch::new(query);
    let items = list_shared(scope).await?;
    let results = items
        .into_iter()
        .filter(|item| matcher.matches(item))
        .take(20)
        .map(|item| search_result(item, public_origin, scope.factory_project_id))
        .collect();
    let mut response = Map::new();
    response.insert("results".to_owned(), Value::Array(results));
    Ok(Value::Object(response))
}

pub async fn fetch<Context, Inspector>(
    scope: McpProjectScope<'_>,
    public_origin: &str,
    work_item_id: &str,
    context: &Context,
    inspector: Option<&Inspector>,
) -> Result<Value, FetchError<Inspector::Error>>
where
    Context: Sync,
    Inspector: InspectExecutor<Context>,
{
    let Some(inspector) = inspector else {
        return Err(FetchError::DetailsUnavailable);
    };
    let details = inspector
        .execute(work_item_id, context)
        .await
        .map_err(FetchError::Inspect)?;
    let title = match details.get("item").and_then(|item| item.get("title")) {
        Some(value) if !value.is_null() => value.clone(),
        _ => Value::String(work_item_id.to_owned()),
    };
    let text =
        serde_json::to_string_pretty(&JsJson(&details)).map_err(FetchError::Serialization)?;
    let mut metadata = Map::new();
    metadata.insert(
        "factoryProjectId".to_owned(),
        Value::String(scope.factory_project_id.to_owned()),
    );
    let mut result = Map::new();
    result.insert("id".to_owned(), Value::String(work_item_id.to_owned()));
    result.insert("title".to_owned(), title);
    result.insert("text".to_owned(), Value::String(text));
    result.insert(
        "url".to_owned(),
        Value::String(work_item_url(
            public_origin,
            scope.factory_project_id,
            work_item_id,
        )),
    );
    result.insert("metadata".to_owned(), Value::Object(metadata));
    Ok(Value::Object(result))
}

fn search_result(item: Value, public_origin: &str, factory_project_id: &str) -> Value {
    let mut item = match item {
        Value::Object(item) => item,
        _ => Map::new(),
    };
    let id = item.shift_remove("id");
    let url = work_item_url(public_origin, factory_project_id, &js_string(id.as_ref()));
    let mut result = Map::new();
    if let Some(id) = id {
        result.insert("id".to_owned(), id);
    }
    if let Some(title) = item.shift_remove("title") {
        result.insert("title".to_owned(), title);
    }
    result.insert("url".to_owned(), Value::String(url));
    Value::Object(result)
}

fn work_item_url(public_origin: &str, factory_project_id: &str, work_item_id: &str) -> String {
    format!(
        "{public_origin}/factory/{}/work-items/{}",
        encode_uri_component(factory_project_id),
        encode_uri_component(work_item_id)
    )
}

fn encode_uri_component(value: &str) -> String {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    let mut encoded = String::with_capacity(value.len());
    for byte in value.bytes() {
        if matches!(
            byte,
            b'A'..=b'Z'
                | b'a'..=b'z'
                | b'0'..=b'9'
                | b'-'
                | b'_'
                | b'.'
                | b'!'
                | b'~'
                | b'*'
                | b'\''
                | b'('
                | b')'
        ) {
            encoded.push(char::from(byte));
        } else {
            encoded.push('%');
            encoded.push(char::from(HEX[usize::from(byte >> 4)]));
            encoded.push(char::from(HEX[usize::from(byte & 0x0f)]));
        }
    }
    encoded
}

fn js_string(value: Option<&Value>) -> String {
    match value {
        None => "undefined".to_owned(),
        Some(Value::Null) => "null".to_owned(),
        Some(Value::Bool(value)) => value.to_string(),
        Some(Value::Number(value)) => js_number_string(value),
        Some(Value::String(value)) => value.clone(),
        Some(Value::Array(values)) => {
            let mut result = String::new();
            for (index, value) in values.iter().enumerate() {
                if index > 0 {
                    result.push(',');
                }
                if !value.is_null() {
                    result.push_str(&js_string(Some(value)));
                }
            }
            result
        }
        Some(Value::Object(_)) => "[object Object]".to_owned(),
    }
}

fn js_number_string(number: &Number) -> String {
    match number.as_f64() {
        Some(value) if value.is_finite() => {
            let mut buffer = ryu_js::Buffer::new();
            buffer.format_finite(value).to_owned()
        }
        _ => "NaN".to_owned(),
    }
}

struct JsJson<'a>(&'a Value);

impl Serialize for JsJson<'_> {
    fn serialize<SerializerType>(
        &self,
        serializer: SerializerType,
    ) -> Result<SerializerType::Ok, SerializerType::Error>
    where
        SerializerType: Serializer,
    {
        match self.0 {
            Value::Null => serializer.serialize_unit(),
            Value::Bool(value) => serializer.serialize_bool(*value),
            Value::Number(number) => match number.as_f64() {
                Some(value) if value.is_finite() => {
                    let mut buffer = ryu_js::Buffer::new();
                    let number = buffer.format_finite(value).to_owned();
                    let raw =
                        RawValue::from_string(number).map_err(SerializerType::Error::custom)?;
                    raw.serialize(serializer)
                }
                _ => serializer.serialize_unit(),
            },
            Value::String(value) => serializer.serialize_str(value),
            Value::Array(values) => {
                let mut sequence = serializer.serialize_seq(Some(values.len()))?;
                for value in values {
                    sequence.serialize_element(&JsJson(value))?;
                }
                sequence.end()
            }
            Value::Object(values) => {
                let entries = js_ordered_entries(values);
                let mut object = serializer.serialize_map(Some(values.len()))?;
                for (_, _, key, value) in entries {
                    object.serialize_entry(key, &JsJson(value))?;
                }
                object.end()
            }
        }
    }
}

fn js_ordered_entries(values: &Map<String, Value>) -> Vec<(Option<u32>, usize, &str, &Value)> {
    let mut entries = values
        .iter()
        .enumerate()
        .map(|(position, (key, value))| (js_array_index(key), position, key.as_str(), value))
        .collect::<Vec<_>>();
    entries.sort_unstable_by(|left, right| match (left.0, right.0) {
        (Some(left_index), Some(right_index)) => left_index.cmp(&right_index),
        (Some(_), None) => Ordering::Less,
        (None, Some(_)) => Ordering::Greater,
        (None, None) => left.1.cmp(&right.1),
    });
    entries
}

fn js_array_index(key: &str) -> Option<u32> {
    if key == "0" {
        return Some(0);
    }
    if key.is_empty() || key.starts_with('0') || !key.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    match key.parse::<u32>() {
        Ok(index) if index < u32::MAX => Some(index),
        _ => None,
    }
}
