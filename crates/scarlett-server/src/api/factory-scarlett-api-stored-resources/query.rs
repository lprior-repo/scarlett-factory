use serde_json::{Map, Value};

use super::kind::Kind;
use super::problem::Problem;
use super::validate::{Issue, NUL_REFUSED, bad_option, contains_nul, mismatch};

const MAX_SAFE_INTEGER: u64 = 9_007_199_254_740_991;
const MAX_OFFSET: u64 = MAX_SAFE_INTEGER / 2;
const METADATA_FILTER_LIMIT: usize = 8 * 1024;
const STATUSES: [&str; 3] = ["draft", "published", "archived"];

struct Params(Map<String, Value>);

fn bracketed(key: &str) -> Option<(&str, &str)> {
    let (parent, child) = key.strip_suffix(']')?.split_once('[')?;
    (!parent.is_empty() && !child.is_empty() && !child.contains(']')).then_some((parent, child))
}

impl Params {
    fn parse(query: Option<&str>) -> Result<Self, Problem> {
        let mut issues = Vec::new();
        let mut direct = Map::new();
        let mut groups = Map::new();
        for (key, value) in url::form_urlencoded::parse(query.unwrap_or_default().as_bytes()) {
            if value.contains('\0') {
                issues.push(Issue::new(key.as_ref(), NUL_REFUSED));
                continue;
            }
            if key == "metadata" && value.len() > METADATA_FILTER_LIMIT {
                issues.push(Issue::new(
                    "metadata",
                    "Too big: expected filter to have <=8192 bytes",
                ));
                continue;
            }
            let value = Value::String(value.into_owned());
            if let Some((parent, child)) = bracketed(&key) {
                if let Value::Object(group) = groups
                    .entry(parent)
                    .or_insert_with(|| Value::Object(Map::new()))
                {
                    group.entry(child).or_insert(value);
                }
                continue;
            }
            match direct.entry(key.into_owned()) {
                serde_json::map::Entry::Vacant(slot) => {
                    slot.insert(value);
                }
                serde_json::map::Entry::Occupied(mut slot) => match slot.get_mut() {
                    Value::Array(values) => values.push(value),
                    first => *first = Value::Array(vec![first.take(), value]),
                },
            }
        }
        for (parent, group) in groups {
            direct.entry(parent).or_insert(group);
        }
        accept(issues, Self(direct))
    }

    fn structured(&self, key: &str) -> Option<Value> {
        self.0.get(key).map(|value| match value {
            Value::String(text) => serde_json::from_str(text).unwrap_or_else(|_| value.clone()),
            other => other.clone(),
        })
    }

    fn string(&self, key: &str, issues: &mut Vec<Issue>) -> Option<String> {
        match self.0.get(key)? {
            Value::String(text) => Some(text.clone()),
            other => {
                issues.push(mismatch(key, "string", Some(other)));
                None
            }
        }
    }

    fn page_number(&self, key: &str, default: u64, issues: &mut Vec<Issue>) -> u64 {
        let value = match self.0.get(key) {
            None => return default,
            Some(Value::String(text)) => to_number(text),
            Some(_) => None,
        };
        match page_integer(value) {
            Ok(number) => number,
            Err(message) => {
                issues.push(Issue::new(key, message));
                default
            }
        }
    }
}

fn to_number(text: &str) -> Option<f64> {
    let text = text.trim();
    if text.is_empty() {
        return Some(0.0);
    }
    for (prefix, radix) in [("0x", 16), ("0b", 2), ("0o", 8)] {
        if let Some(digits) = text
            .get(..2)
            .filter(|head| head.eq_ignore_ascii_case(prefix))
            .and_then(|_| text.get(2..))
        {
            return digits
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric())
                .then(|| u64::from_str_radix(digits, radix).ok())
                .flatten()
                .map(|number| number as f64);
        }
    }
    match text {
        "Infinity" | "+Infinity" => return Some(f64::INFINITY),
        "-Infinity" => return Some(f64::NEG_INFINITY),
        _ => (),
    }
    text.bytes()
        .all(|byte| byte.is_ascii_digit() || matches!(byte, b'.' | b'+' | b'-' | b'e' | b'E'))
        .then(|| text.parse().ok())
        .flatten()
}

fn page_integer(value: Option<f64>) -> Result<u64, &'static str> {
    let Some(value) = value else {
        return Err("Invalid input: expected number, received NaN");
    };
    if value.is_infinite() {
        Err("Invalid input: expected number, received Infinity")
    } else if value.fract() != 0.0 {
        Err("Invalid input: expected int, received number")
    } else if value < 0.0 {
        Err("Too small: expected number to be >=0")
    } else if value > MAX_SAFE_INTEGER as f64 {
        Err("Too big: expected int to be <=9007199254740991")
    } else {
        Ok(value as u64)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Order {
    pub(super) column: &'static str,
    pub(super) direction: &'static str,
}

impl Order {
    fn parse(params: &Params, columns: &'static [&'static str], issues: &mut Vec<Issue>) -> Self {
        let value = params.structured("orderBy");
        let object = match &value {
            None => None,
            Some(Value::Object(object)) => Some(object),
            other => {
                issues.push(mismatch("orderBy", "object", other.as_ref()));
                None
            }
        };
        let mut pick = |key: &str, options: &'static [&'static str]| {
            let value = object?.get(key)?;
            let found = options
                .iter()
                .copied()
                .find(|option| value.as_str() == Some(option));
            if found.is_none() {
                issues.push(bad_option(
                    &format!("orderBy.{key}"),
                    options.iter().copied(),
                ));
            }
            found
        };
        Self {
            column: pick("field", columns).unwrap_or(columns[0]),
            direction: pick("direction", &["ASC", "DESC"]).unwrap_or("DESC"),
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub(super) struct Page {
    pub(super) number: u64,
    pub(super) size: u64,
    pub(super) offset: u64,
}

impl Page {
    fn new(number: u64, size: u64) -> Result<Self, Problem> {
        number
            .checked_mul(size)
            .filter(|offset| *offset <= MAX_OFFSET)
            .map(|offset| Self {
                number,
                size,
                offset,
            })
            .ok_or(Problem::PageOverflow)
    }
}

fn status(params: &Params, issues: &mut Vec<Issue>) -> Option<&'static str> {
    let value = params.0.get("status")?;
    let found = STATUSES
        .into_iter()
        .find(|status| value.as_str() == Some(status));
    if found.is_none() {
        issues.push(bad_option("status", STATUSES));
    }
    found
}

fn accept<T>(issues: Vec<Issue>, value: T) -> Result<T, Problem> {
    if issues.is_empty() {
        Ok(value)
    } else {
        Err(Problem::Query(issues))
    }
}

pub(super) struct ListQuery {
    pub(super) page: Page,
    pub(super) order: Order,
    pub(super) status: Option<&'static str>,
    pub(super) author: Option<String>,
    pub(super) metadata: Option<Value>,
}

pub(super) fn list(kind: Kind, query: Option<&str>) -> Result<ListQuery, Problem> {
    let params = Params::parse(query)?;
    let mut issues = Vec::new();
    let number = params.page_number("page", 0, &mut issues);
    let size = params.page_number("perPage", 100, &mut issues);
    let order = Order::parse(&params, &["createdAt", "updatedAt"], &mut issues);
    let status = status(&params, &mut issues).or(kind.list_default_status());
    let author = params.string("authorId", &mut issues);
    let metadata = params.structured("metadata");
    if metadata.as_ref().is_some_and(|value| !value.is_object()) {
        issues.push(mismatch("metadata", "record", metadata.as_ref()));
    }
    if metadata.as_ref().is_some_and(contains_nul) {
        issues.push(Issue::new("metadata", NUL_REFUSED));
    }
    accept(issues, ())?;
    Ok(ListQuery {
        page: Page::new(number, size)?,
        order,
        status,
        author,
        metadata,
    })
}

pub(super) fn version_list(query: Option<&str>) -> Result<(Page, Order), Problem> {
    let params = Params::parse(query)?;
    let mut issues = Vec::new();
    let number = params.page_number("page", 0, &mut issues);
    let size = params.page_number("perPage", 20, &mut issues);
    let order = Order::parse(&params, &["versionNumber", "createdAt"], &mut issues);
    accept(issues, ())?;
    Ok((Page::new(number, size)?, order))
}

pub(super) fn resolution(query: Option<&str>) -> Result<&'static str, Problem> {
    let mut issues = Vec::new();
    let status = status(&Params::parse(query)?, &mut issues).unwrap_or("published");
    accept(issues, status)
}

pub(super) fn comparison(query: Option<&str>) -> Result<(String, String), Problem> {
    let params = Params::parse(query)?;
    let mut issues = Vec::new();
    let mut required = |key: &str| {
        if !params.0.contains_key(key) {
            issues.push(mismatch(key, "string", None));
        }
        params.string(key, &mut issues)
    };
    match (required("from"), required("to")) {
        (Some(from), Some(to)) => Ok((from, to)),
        _ => Err(Problem::Query(issues)),
    }
}
