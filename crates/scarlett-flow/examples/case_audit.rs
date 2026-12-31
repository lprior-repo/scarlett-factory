use serde::Deserialize;
use serde_json::{Value, value::RawValue};
use sha2::{Digest, Sha256};
use std::collections::BTreeSet;
use std::env;
use std::fs::File;
use std::io::{self, BufRead, BufReader};
use std::path::Path;

const MAX_LINE: usize = 4 * 1024 * 1024;
const MAX_RECORDS: usize = 2_000_000;
const KINDS: [&str; 6] = ["run", "expr", "validation", "yaml", "splice", "fanout"];

#[derive(Default)]
struct Records {
    families: BTreeSet<String>,
    ids: BTreeSet<String>,
    fingerprints: BTreeSet<[u8; 32]>,
    counts: [usize; KINDS.len()],
    total: usize,
}

#[derive(Default)]
struct Audit {
    shared: Records,
    hidden: Records,
    rules: BTreeSet<&'static str>,
}

#[derive(Deserialize)]
struct WireRecord<'a> {
    id: &'a str,
    family: &'a str,
    kind: &'a str,
    input: Value,
    #[serde(rename = "expected", borrow)]
    _expected: &'a RawValue,
}

fn read_record<R: BufRead>(reader: &mut R, line: &mut Vec<u8>) -> io::Result<Option<()>> {
    line.clear();
    loop {
        let available = reader.fill_buf()?;
        if available.is_empty() {
            if line.is_empty() {
                return Ok(None);
            }
            if line.len() > MAX_LINE {
                return Err(io::Error::new(io::ErrorKind::InvalidData, "input_limit"));
            }
            return Ok(Some(()));
        }
        let newline = available.iter().position(|byte| *byte == b'\n');
        let take = newline.map_or(available.len(), |position| position + 1);
        if line.len().saturating_add(take) > MAX_LINE + 1 {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "input_limit"));
        }
        line.extend_from_slice(&available[..take]);
        reader.consume(take);
        if newline.is_some() {
            if line.len() > MAX_LINE + 1 {
                return Err(io::Error::new(io::ErrorKind::InvalidData, "input_limit"));
            }
            if line.last() == Some(&b'\n') {
                line.pop();
            }
            if line.last() == Some(&b'\r') {
                line.pop();
            }
            return Ok(Some(()));
        }
    }
}

fn canonical(value: &Value, output: &mut String) -> Result<(), ()> {
    match value {
        Value::Null => output.push_str("null"),
        Value::Bool(value) => output.push_str(if *value { "true" } else { "false" }),
        Value::Number(value) => output.push_str(&value.to_string()),
        Value::String(value) => output.push_str(&serde_json::to_string(value).map_err(|_| ())?),
        Value::Array(values) => {
            output.push('[');
            for (index, value) in values.iter().enumerate() {
                if index != 0 {
                    output.push(',');
                }
                canonical(value, output)?;
            }
            output.push(']');
        }
        Value::Object(values) => {
            let mut entries: Vec<_> = values.iter().collect();
            entries.sort_by(|left, right| left.0.cmp(right.0));
            output.push('{');
            for (index, (key, value)) in entries.into_iter().enumerate() {
                if index != 0 {
                    output.push(',');
                }
                output.push_str(&serde_json::to_string(key).map_err(|_| ())?);
                output.push(':');
                canonical(value, output)?;
            }
            output.push('}');
        }
    }
    Ok(())
}

fn fingerprint(kind: &str, input: &Value) -> Result<[u8; 32], ()> {
    let mut canonical_input = String::new();
    canonical(input, &mut canonical_input)?;
    let mut hasher = Sha256::new();
    hasher.update(kind.as_bytes());
    hasher.update([0]);
    hasher.update(canonical_input.as_bytes());
    Ok(hasher.finalize().into())
}

fn read_records<R: BufRead>(mut reader: R) -> io::Result<Records> {
    let mut records = Records::default();
    let mut line = Vec::new();
    while read_record(&mut reader, &mut line)?.is_some() {
        if line.iter().all(u8::is_ascii_whitespace) {
            continue;
        }
        if records.total == MAX_RECORDS {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "record_limit"));
        }
        let record: WireRecord<'_> = serde_json::from_slice(&line)
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "json"))?;
        if record.id.is_empty() || record.family.is_empty() || record.kind.is_empty() {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "record"));
        }
        let kind_index = KINDS
            .iter()
            .position(|candidate| *candidate == record.kind)
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "record"))?;
        if !records.ids.insert(record.id.to_owned()) {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "duplicate_id"));
        }
        records.families.insert(record.family.to_owned());
        let digest = fingerprint(record.kind, &record.input)
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "record"))?;
        if !records.fingerprints.insert(digest) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "duplicate_kind_input",
            ));
        }
        records.counts[kind_index] += 1;
        records.total += 1;
    }
    Ok(records)
}

fn audit(shared: Records, hidden: Records) -> Audit {
    let mut result = Audit {
        shared,
        hidden,
        ..Audit::default()
    };
    if result
        .shared
        .families
        .iter()
        .any(|value| result.hidden.families.contains(value))
    {
        result.rules.insert("disjoint_family");
    }
    if result
        .shared
        .ids
        .iter()
        .any(|value| result.hidden.ids.contains(value))
    {
        result.rules.insert("disjoint_id");
    }
    if result
        .shared
        .fingerprints
        .iter()
        .any(|value| result.hidden.fingerprints.contains(value))
    {
        result.rules.insert("disjoint_kind_input");
    }
    result
}

fn run(shared_path: &Path, hidden_path: &Path) -> io::Result<()> {
    let shared = read_records(BufReader::new(File::open(shared_path)?))?;
    let hidden = read_records(BufReader::new(File::open(hidden_path)?))?;
    let result = audit(shared, hidden);
    for (index, kind) in KINDS.iter().enumerate() {
        println!(
            "count {kind} shared={} hidden={}",
            result.shared.counts[index], result.hidden.counts[index]
        );
    }
    if result.rules.is_empty() {
        println!("audit ok");
        Ok(())
    } else {
        for rule in &result.rules {
            eprintln!("rule {rule}");
        }
        Err(io::Error::new(io::ErrorKind::InvalidData, "audit"))
    }
}

fn main() {
    let args: Vec<_> = env::args_os().collect();
    if args.len() != 3 {
        eprintln!("usage: case_audit <shared.jsonl> <hidden.jsonl>");
        std::process::exit(2);
    }
    if let Err(error) = run(Path::new(&args[1]), Path::new(&args[2])) {
        let message = error.to_string();
        let category = match message.as_str() {
            "duplicate_id"
            | "duplicate_kind_input"
            | "input_limit"
            | "record_limit"
            | "json"
            | "record"
            | "audit" => message.as_str(),
            _ => "io",
        };
        eprintln!("{category}");
        std::process::exit(1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    fn records(input: &str) -> Records {
        read_records(Cursor::new(input.as_bytes())).unwrap()
    }

    #[test]
    fn counts_and_canonical_input() {
        let left = records(
            r#"{"id":"a","family":"one","kind":"run","input":{"b":2,"a":1},"expected":null}
{"id":"b","family":"two","kind":"expr","input":[],"expected":null}"#,
        );
        let right =
            records(r#"{"id":"c","family":"three","kind":"yaml","input":null,"expected":null}"#);
        assert_eq!(left.total, 2);
        assert_eq!(left.counts[0], 1);
        assert_ne!(left.fingerprints, right.fingerprints);
        assert!(
            left.fingerprints
                .contains(&fingerprint("run", &serde_json::json!({"a":1,"b":2})).unwrap())
        );
    }

    #[test]
    fn reports_only_rule_names_for_overlap() {
        let left =
            records(r#"{"id":"same","family":"one","kind":"run","input":{"a":1},"expected":null}"#);
        let right =
            records(r#"{"id":"same","family":"one","kind":"run","input":{"a":1},"expected":null}"#);
        let result = audit(left, right);
        assert_eq!(
            result.rules,
            ["disjoint_family", "disjoint_id", "disjoint_kind_input"]
                .into_iter()
                .collect()
        );
    }

    #[test]
    fn enforces_limits() {
        let too_many = format!("{}\n", "x".repeat(MAX_LINE + 1));
        assert!(read_records(Cursor::new(too_many.as_bytes())).is_err());
    }

    #[test]
    fn requires_expected_and_rejects_partition_duplicates() {
        assert!(
            read_records(Cursor::new(
                br#"{"id":"a","family":"f","kind":"run","input":null}"#
            ))
            .is_err()
        );
        let duplicate_id = br#"{"id":"a","family":"f","kind":"run","input":1,"expected":null}
{"id":"a","family":"g","kind":"expr","input":2,"expected":null}"#;
        assert_eq!(
            read_records(Cursor::new(duplicate_id))
                .err()
                .map(|error| error.to_string()),
            Some("duplicate_id".into())
        );
        let duplicate_input =
            br#"{"id":"a","family":"f","kind":"run","input":{"x":1,"y":2},"expected":null}
{"id":"b","family":"g","kind":"run","input":{"y":2,"x":1},"expected":null}"#;
        assert_eq!(
            read_records(Cursor::new(duplicate_input))
                .err()
                .map(|error| error.to_string()),
            Some("duplicate_kind_input".into())
        );
    }
}
