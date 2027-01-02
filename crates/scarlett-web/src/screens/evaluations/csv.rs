use serde_json::{Map, Value, json};
use std::collections::BTreeMap;

pub(super) const MAX_CSV_BYTES: usize = 4_000_000;
pub const MAX_CSV_ROWS: usize = 10_000;
pub const MAX_CSV_FIELDS: usize = 100;

#[derive(Clone, Debug, PartialEq)]
pub struct CsvTable {
    pub headers: Vec<String>,
    pub rows: Vec<Vec<String>>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CsvMapping {
    pub input: usize,
    pub ground_truth: Option<usize>,
    pub metadata: BTreeMap<String, usize>,
}

fn finish_record(
    records: &mut Vec<Vec<String>>,
    record: &mut Vec<String>,
    field: &mut String,
) -> Result<(), String> {
    record.push(std::mem::take(field));
    if record.len() > MAX_CSV_FIELDS {
        return Err(format!("CSV rows are limited to {MAX_CSV_FIELDS} fields"));
    }
    if record.iter().any(|field| !field.is_empty()) {
        records.push(std::mem::take(record));
        if records.len() > MAX_CSV_ROWS + 1 {
            return Err(format!("CSV import is limited to {MAX_CSV_ROWS} data rows"));
        }
    } else {
        record.clear();
    }
    Ok(())
}

pub fn parse_csv(input: &str) -> Result<CsvTable, String> {
    if input.len() > MAX_CSV_BYTES {
        return Err(format!("CSV file must be at most {MAX_CSV_BYTES} bytes"));
    }
    let mut records = Vec::<Vec<String>>::new();
    let mut record = Vec::<String>::new();
    let mut field = String::new();
    let mut chars = input.chars().peekable();
    let mut quoted = false;
    while let Some(character) = chars.next() {
        if quoted {
            if character == '"' {
                if chars.peek() == Some(&'"') {
                    chars.next();
                    field.push('"');
                } else {
                    quoted = false;
                }
            } else {
                field.push(character);
            }
            continue;
        }
        match character {
            '"' if field.is_empty() => quoted = true,
            ',' => {
                record.push(std::mem::take(&mut field));
                if record.len() >= MAX_CSV_FIELDS {
                    return Err(format!("CSV rows are limited to {MAX_CSV_FIELDS} fields"));
                }
            }
            '\n' | '\r' => {
                if character == '\r' && chars.peek() == Some(&'\n') {
                    chars.next();
                }
                finish_record(&mut records, &mut record, &mut field)?;
            }
            _ => field.push(character),
        }
    }
    if quoted {
        return Err("CSV contains an unterminated quoted field".to_owned());
    }
    if !field.is_empty() || !record.is_empty() {
        finish_record(&mut records, &mut record, &mut field)?;
    }
    let Some(headers) = records.first().cloned() else {
        return Err("CSV needs a header row".to_owned());
    };
    if headers.is_empty() || headers.iter().any(String::is_empty) {
        return Err("Every CSV column needs a header".to_owned());
    }
    let width = headers.len();
    if records.iter().skip(1).any(|row| row.len() != width) {
        return Err("Every CSV row must have the same number of columns as the header".to_owned());
    }
    Ok(CsvTable {
        headers,
        rows: records.into_iter().skip(1).collect(),
    })
}

pub fn default_mapping(headers: &[String]) -> CsvMapping {
    let input = headers
        .iter()
        .position(|header| header.eq_ignore_ascii_case("input"))
        .unwrap_or(0);
    let ground_truth = headers.iter().position(|header| {
        header.eq_ignore_ascii_case("groundTruth")
            || header.eq_ignore_ascii_case("ground_truth")
            || header.eq_ignore_ascii_case("expected")
    });
    CsvMapping {
        input,
        ground_truth,
        metadata: BTreeMap::new(),
    }
}

pub fn mapped_items(table: &CsvTable, mapping: &CsvMapping) -> Result<Vec<Value>, String> {
    if mapping.input >= table.headers.len()
        || mapping
            .ground_truth
            .is_some_and(|index| index >= table.headers.len())
        || mapping
            .metadata
            .values()
            .any(|index| *index >= table.headers.len())
    {
        return Err("CSV mapping refers to a missing column".to_owned());
    }
    table
        .rows
        .iter()
        .map(|row| {
            let mut body = Map::new();
            body.insert("input".to_owned(), json!(row[mapping.input]));
            if let Some(index) = mapping.ground_truth {
                body.insert("groundTruth".to_owned(), json!(row[index]));
            }
            if !mapping.metadata.is_empty() {
                let metadata = mapping
                    .metadata
                    .iter()
                    .map(|(name, index)| (name.clone(), json!(row[*index])))
                    .collect::<Map<_, _>>();
                body.insert("metadata".to_owned(), Value::Object(metadata));
            }
            Ok(Value::Object(body))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn csv_preserves_quoted_delimiters_newlines_and_quotes() {
        let table = parse_csv(
            "input,groundTruth,note\r\n\"hello, world\",\"line 1\nline 2\",\"a \"\"quote\"\"\"\r\n",
        )
        .unwrap();
        assert_eq!(
            table.rows,
            vec![vec!["hello, world", "line 1\nline 2", "a \"quote\""]]
        );
    }

    #[test]
    fn mapping_controls_which_columns_become_metadata() {
        let table = parse_csv("question,answer,source,ignored\nq,a,s,x\n").unwrap();
        let mut mapping = default_mapping(&table.headers);
        mapping.input = 0;
        mapping.ground_truth = Some(1);
        mapping.metadata.insert("source".to_owned(), 2);
        let items = mapped_items(&table, &mapping).unwrap();
        assert_eq!(
            items[0],
            json!({"input":"q","groundTruth":"a","metadata":{"source":"s"}})
        );
    }

    #[test]
    fn csv_enforces_row_and_field_limits_at_the_boundary() {
        let at_row_limit = format!("input\n{}\n", "x\n".repeat(MAX_CSV_ROWS));
        assert_eq!(parse_csv(&at_row_limit).unwrap().rows.len(), MAX_CSV_ROWS);
        let over_row_limit = format!("{at_row_limit}x\n");
        assert!(parse_csv(&over_row_limit).is_err());

        let headers = (0..MAX_CSV_FIELDS)
            .map(|index| format!("h{index}"))
            .collect::<Vec<_>>()
            .join(",");
        let values = vec!["x"; MAX_CSV_FIELDS].join(",");
        assert!(parse_csv(&format!("{headers}\n{values}\n")).is_ok());
        let extra_headers = format!("{headers},extra");
        let extra_values = format!("{values},x");
        assert!(parse_csv(&format!("{extra_headers}\n{extra_values}\n")).is_err());
    }

    #[test]
    fn malformed_csv_is_visible() {
        assert!(parse_csv("a,b\n1\n").is_err());
        assert!(parse_csv("a\n\"unterminated").is_err());
        assert!(
            mapped_items(
                &parse_csv("a\n1\n").unwrap(),
                &CsvMapping {
                    input: 2,
                    ground_truth: None,
                    metadata: BTreeMap::new()
                }
            )
            .is_err()
        );
    }
}
