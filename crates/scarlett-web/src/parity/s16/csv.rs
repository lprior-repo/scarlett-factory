use serde_json::{Map, Value, json};
use std::collections::BTreeMap;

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

pub fn parse_csv(input: &str) -> Result<CsvTable, String> {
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
            }
            '\n' | '\r' => {
                if character == '\r' && chars.peek() == Some(&'\n') {
                    chars.next();
                }
                record.push(std::mem::take(&mut field));
                if record.iter().any(|field| !field.is_empty()) {
                    records.push(std::mem::take(&mut record));
                } else {
                    record.clear();
                }
            }
            _ => field.push(character),
        }
    }
    if quoted {
        return Err("CSV contains an unterminated quoted field".to_owned());
    }
    if !field.is_empty() || !record.is_empty() {
        record.push(field);
        records.push(record);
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
