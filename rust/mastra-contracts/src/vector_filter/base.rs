use serde_json::{Map, Value, map};

/// Operators used by the pinned Core validator unless a provider supplies its own set.
pub const DEFAULT_OPERATORS: &[&str] = &[
    "$and",
    "$or",
    "$not",
    "$nor",
    "$eq",
    "$ne",
    "$gt",
    "$gte",
    "$lt",
    "$lte",
    "$in",
    "$nin",
    "$all",
    "$elemMatch",
    "$exists",
    "$regex",
    "$options",
];

fn logical(key: &str, extra: &[&str]) -> bool {
    matches!(key, "$and" | "$or" | "$not" | "$nor") || extra.contains(&key)
}

fn operator(key: &str) -> bool {
    key.starts_with('$')
}

pub(super) fn array_index(key: &str) -> Option<u32> {
    let bytes = key.as_bytes();
    if bytes.is_empty() || (bytes.len() > 1 && bytes.first() == Some(&b'0')) {
        return None;
    }
    if !bytes.iter().all(u8::is_ascii_digit) {
        return None;
    }
    key.parse().ok().filter(|index| *index != u32::MAX)
}

pub(super) struct ObjectFields<'a> {
    indices: std::vec::IntoIter<(u32, &'a str, &'a Value)>,
    fields: map::Iter<'a>,
    has_indices: bool,
}

impl<'a> ObjectFields<'a> {
    pub(super) fn new(fields: &'a Map<String, Value>) -> Self {
        // Object.entries presents canonical array indices before other names, even if the
        // JSON object was parsed in a different order. Ordinary names need no sort or copy.
        let mut indices: Vec<_> = fields
            .iter()
            .filter_map(|(key, value)| array_index(key).map(|index| (index, key.as_str(), value)))
            .collect();
        indices.sort_unstable_by_key(|(index, _, _)| *index);
        Self {
            has_indices: !indices.is_empty(),
            indices: indices.into_iter(),
            fields: fields.iter(),
        }
    }
}

impl<'a> Iterator for ObjectFields<'a> {
    type Item = (&'a str, &'a Value);

    fn next(&mut self) -> Option<Self::Item> {
        if let Some((_, key, value)) = self.indices.next() {
            return Some((key, value));
        }
        let has_indices = self.has_indices;
        self.fields
            .find(|(key, _)| !has_indices || array_index(key).is_none())
            .map(|(key, value)| (key.as_str(), value))
    }
}

enum Children<'a> {
    Array(std::slice::Iter<'a, Value>),
    Object(ObjectFields<'a>),
}

impl<'a> Children<'a> {
    fn new(value: &'a Value) -> Option<Self> {
        match value {
            Value::Array(values) if !values.is_empty() => Some(Self::Array(values.iter())),
            Value::Object(fields) if !fields.is_empty() => {
                Some(Self::Object(ObjectFields::new(fields)))
            }
            _ => None,
        }
    }

    fn next(&mut self) -> Option<(Option<&'a str>, &'a Value)> {
        match self {
            Self::Array(values) => values.next().map(|value| (None, value)),
            Self::Object(fields) => fields.next().map(|(key, value)| (Some(key), value)),
        }
    }
}

struct Frame<'a> {
    children: Children<'a>,
    parent_path_len: usize,
}

#[derive(Default)]
struct Validator<'a> {
    path: String,
    errors: String,
    extra_logical: &'a [&'a str],
}

impl Validator<'_> {
    fn issue(&mut self, parts: &[&str]) {
        begin_issue(&mut self.errors);
        parts.iter().for_each(|part| self.errors.push_str(part));
    }

    fn clause_issue(&mut self, before_path: &[&str], key: &str) {
        begin_issue(&mut self.errors);
        before_path
            .iter()
            .for_each(|part| self.errors.push_str(part));
        if !self.path.is_empty() {
            self.errors.push_str(&self.path);
            self.errors.push('.');
        }
        self.errors.push_str(key);
    }

    // Return false when the pinned validator consumes this clause without visiting its value.
    fn descend(&mut self, key: &str, value: &Value, supported: &[&str]) -> Result<bool, String> {
        if !operator(key) {
            return Ok(true);
        }
        if !supported.contains(&key) {
            self.issue(&["Unsupported operator: ", key]);
            return Ok(false);
        }
        if !logical(key, self.extra_logical) && self.path.is_empty() {
            self.issue(&["Invalid top-level operator: ", key]);
            return Ok(false);
        }
        if key == "$elemMatch" && !(value.is_object() || value.is_null()) {
            self.issue(&["$elemMatch requires an object with conditions"]);
            return Ok(false);
        }
        if key == "$not" {
            match value {
                Value::Null => self.issue(&["$not operator cannot be empty"]),
                Value::Object(fields) if fields.is_empty() => {
                    self.issue(&["$not operator cannot be empty"])
                }
                Value::Object(_) => {}
                _ => self.issue(&["$not operator requires an object"]),
            }
            return Ok(false);
        }
        if logical(key, self.extra_logical) {
            return self.logical_clause(key, value);
        }
        Ok(true)
    }

    fn logical_clause(&mut self, key: &str, value: &Value) -> Result<bool, String> {
        let parent_is_logical = self
            .path
            .rsplit('.')
            .next()
            .is_some_and(|part| logical(part, self.extra_logical));
        if !self.path.is_empty() && !parent_is_logical {
            self.clause_issue(
                &["Logical operator ", key, " cannot be used at field level: "],
                key,
            );
            return Ok(false);
        }
        if let Some(result) = value.as_array().and_then(|clauses| {
            clauses
                .iter()
                .find_map(|clause| direct_operator(clause, self.extra_logical))
        }) {
            result?;
            self.clause_issue(
                &["Logical operators must contain field conditions, not direct operators: "],
                key,
            );
            return Ok(false);
        }
        Ok(true)
    }
}

fn begin_issue(errors: &mut String) {
    errors.push_str(if errors.is_empty() { "Error: " } else { ", " });
}

fn direct_operator(clause: &Value, extra_logical: &[&str]) -> Option<Result<(), String>> {
    if clause.is_null() {
        return Some(Err(
            "TypeError: Cannot convert undefined or null to object".to_owned()
        ));
    }
    let fields = clause.as_object()?;
    if fields.len() == 1
        && fields
            .keys()
            .next()
            .is_some_and(|key| operator(key) && !logical(key, extra_logical))
    {
        Some(Ok(()))
    } else {
        None
    }
}

/// Validate a JSON filter using the operand and location rules of Mastra Core.
///
/// Returns the exact first fatal error or the combined validation messages in property order.
/// The walk is bounded by the number of nodes in `filter`, with no recursive calls.
///
/// # Errors
/// Returns the original type error or validation error for unsupported or misplaced operators.
pub fn validate(filter: &Value, supported: &[&str]) -> Result<(), String> {
    validate_with_logical(filter, supported, &[])
}

pub(super) fn validate_with_logical(
    filter: &Value,
    supported: &[&str],
    extra_logical: &[&str],
) -> Result<(), String> {
    let Some(children) = Children::new(filter) else {
        return Ok(());
    };
    let mut validator = Validator {
        extra_logical,
        ..Validator::default()
    };
    let mut current = Frame {
        children,
        parent_path_len: 0,
    };
    let mut parents = Vec::new();
    loop {
        let Some((key, value)) = current.children.next() else {
            let Some(parent) = parents.pop() else {
                break;
            };
            validator.path.truncate(current.parent_path_len);
            current = parent;
            continue;
        };
        if let Some(key) = key
            && !validator.descend(key, value, supported)?
        {
            continue;
        }
        let Some(children) = Children::new(value) else {
            continue;
        };
        let parent_path_len = validator.path.len();
        if let Some(key) = key {
            if !validator.path.is_empty() {
                validator.path.push('.');
            }
            validator.path.push_str(key);
        }
        parents.push(std::mem::replace(
            &mut current,
            Frame {
                children,
                parent_path_len,
            },
        ));
    }
    if validator.errors.is_empty() {
        Ok(())
    } else {
        Err(validator.errors)
    }
}
