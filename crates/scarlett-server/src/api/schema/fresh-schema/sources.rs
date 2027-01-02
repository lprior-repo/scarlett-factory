use super::StartupSchemaError;

const EXPECTED_STATEMENTS: usize = 305;

const SOURCE_FRAGMENTS: &[&str] = &[
    include_str!("../../../../../../migrations/whole-schema-scarlett.sql"),
    include_str!("../../../../../../migrations/whole-schema-boards.sql"),
    include_str!("../../../../../../migrations/whole-schema-projects-runs.sql"),
    include_str!("../../../../../../migrations/whole-schema-work-items.sql"),
    include_str!("../../../../../../migrations/whole-schema-intake-integrations.sql"),
    include_str!("../../../../../../migrations/factory-provider-fresh-schema.sql"),
    include_str!("../../../../../../migrations/whole-schema-spans.sql"),
    include_str!("../../../../../../migrations/controller-pending-invocations.sql"),
    include_str!("../../../../../../migrations/0210-knowledge.sql"),
    include_str!("../../../../../../migrations/0468-agent-knowledge-config.sql"),
    include_str!("../../../../../../migrations/0290-tool-grants.sql"),
];

pub(super) fn statements() -> Vec<&'static str> {
    SOURCE_FRAGMENTS
        .iter()
        .flat_map(|fragment| split_statements(fragment))
        .collect()
}

pub(super) fn validate(statements: &[&str]) -> Result<(), StartupSchemaError> {
    if statements.len() != EXPECTED_STATEMENTS {
        return Err(StartupSchemaError::InvalidComposition {
            actual: statements.len(),
            expected: EXPECTED_STATEMENTS,
        });
    }
    Ok(())
}

#[cfg(test)]
#[path = "sources-tests.rs"]
mod tests;

#[cfg(test)]
pub(super) fn created_tables() -> Vec<String> {
    statements()
        .iter()
        .filter_map(|statement| table_name(statement))
        .collect()
}

fn split_statements(sql: &'static str) -> Vec<&'static str> {
    let bytes = sql.as_bytes();
    let mut result = Vec::new();
    let mut statement_start = 0;
    let mut cursor = 0;
    let mut single_quote = false;
    let mut double_quote = false;
    let mut line_comment = false;
    let mut block_depth = 0_usize;
    let mut dollar_quote: Option<&[u8]> = None;

    while cursor < bytes.len() {
        if let Some(tag) = dollar_quote {
            if bytes[cursor..].starts_with(tag) {
                cursor += tag.len();
                dollar_quote = None;
            } else {
                cursor += 1;
            }
            continue;
        }
        if line_comment {
            if bytes[cursor] == b'\n' {
                line_comment = false;
            }
            cursor += 1;
            continue;
        }
        if block_depth > 0 {
            if bytes[cursor..].starts_with(b"/*") {
                block_depth += 1;
                cursor += 2;
            } else if bytes[cursor..].starts_with(b"*/") {
                block_depth -= 1;
                cursor += 2;
            } else {
                cursor += 1;
            }
            continue;
        }
        if single_quote {
            if bytes[cursor] == b'\'' {
                if bytes.get(cursor + 1) == Some(&b'\'') {
                    cursor += 2;
                } else {
                    single_quote = false;
                    cursor += 1;
                }
            } else {
                cursor += 1;
            }
            continue;
        }
        if double_quote {
            if bytes[cursor] == b'"' {
                if bytes.get(cursor + 1) == Some(&b'"') {
                    cursor += 2;
                } else {
                    double_quote = false;
                    cursor += 1;
                }
            } else {
                cursor += 1;
            }
            continue;
        }

        match bytes[cursor] {
            b'-' if bytes.get(cursor + 1) == Some(&b'-') => {
                line_comment = true;
                cursor += 2;
            }
            b'/' if bytes.get(cursor + 1) == Some(&b'*') => {
                block_depth = 1;
                cursor += 2;
            }
            b'\'' => {
                single_quote = true;
                cursor += 1;
            }
            b'"' => {
                double_quote = true;
                cursor += 1;
            }
            b'$' => {
                if let Some((tag, end)) = dollar_quote_tag(bytes, cursor) {
                    dollar_quote = Some(tag);
                    cursor = end;
                } else {
                    cursor += 1;
                }
            }
            b';' => {
                let statement = sql[statement_start..=cursor].trim();
                if !statement.is_empty() {
                    result.push(statement);
                }
                statement_start = cursor + 1;
                cursor += 1;
            }
            _ => cursor += 1,
        }
    }

    let trailing = sql[statement_start..].trim();
    if !trailing.is_empty() && !trailing.starts_with("--") && !trailing.starts_with("/*") {
        result.push(trailing);
    }
    result
}

fn dollar_quote_tag(bytes: &[u8], start: usize) -> Option<(&[u8], usize)> {
    let end = (start + 1..bytes.len()).find(|index| bytes[*index] == b'$')?;
    let tag_body = &bytes[start + 1..end];
    let valid = tag_body
        .iter()
        .all(|byte| byte.is_ascii_alphanumeric() || *byte == b'_');
    valid.then_some((&bytes[start..=end], end + 1))
}

#[cfg(test)]
fn table_name(statement: &str) -> Option<String> {
    let upper = statement.to_ascii_uppercase();
    let create_at = upper.find("CREATE TABLE")?;
    let mut remainder = statement[create_at + "CREATE TABLE".len()..].trim_start();
    if remainder.to_ascii_uppercase().starts_with("IF NOT EXISTS") {
        remainder = remainder["IF NOT EXISTS".len()..].trim_start();
    }
    let identifier = remainder.split_whitespace().next()?;
    let name = identifier
        .rsplit('.')
        .next()?
        .trim_matches('"')
        .trim_end_matches('(');
    (!name.is_empty()).then(|| name.to_owned())
}
