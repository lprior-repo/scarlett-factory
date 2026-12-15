use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

use crate::util::{Result, RunnerError};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CaseKind {
    NativeHttp,
    RecorderHttp,
    HttpOracle,
    RawSocket,
}

impl CaseKind {
    pub fn parse(raw: &str) -> Result<Self> {
        match raw {
            "native-http" => Ok(Self::NativeHttp),
            "recorder-http" => Ok(Self::RecorderHttp),
            "http-oracle" => Ok(Self::HttpOracle),
            "raw-socket" => Ok(Self::RawSocket),
            other => Err(RunnerError::usage(format!(
                "Unknown manifest case kind: {other}"
            ))),
        }
    }

    pub fn as_str(&self) -> &'static str {
        match self {
            Self::NativeHttp => "native-http",
            Self::RecorderHttp => "recorder-http",
            Self::HttpOracle => "http-oracle",
            Self::RawSocket => "raw-socket",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DbMode {
    Template,
    Empty,
    Isolated,
}

impl DbMode {
    pub fn parse(raw: &str) -> Result<Self> {
        match raw {
            "template" => Ok(Self::Template),
            "empty" => Ok(Self::Empty),
            "isolated" => Ok(Self::Isolated),
            other => Err(RunnerError::usage(format!(
                "Unknown manifest db_mode: {other}"
            ))),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OracleNorm {
    None,
    UuidTimestamp,
    HeadersSha256,
}

impl OracleNorm {
    pub fn parse(raw: &str) -> Result<Self> {
        match raw {
            "none" | "-" => Ok(Self::None),
            "uuid-timestamp" => Ok(Self::UuidTimestamp),
            "headers-sha256" => Ok(Self::HeadersSha256),
            other => Err(RunnerError::usage(format!(
                "Unknown manifest norm mode: {other}"
            ))),
        }
    }
}

#[derive(Debug, Clone)]
pub struct CaseSpec {
    pub id: String,
    pub kind: CaseKind,
    pub db_mode: DbMode,
    pub inputs: Vec<String>,
    pub fixtures: Vec<String>,
    pub expected_cases: usize,
    pub port: u16,
    pub norm: OracleNorm,
    pub extra: BTreeMap<String, String>,
}

impl CaseSpec {
    pub fn extra_flag(&self, key: &str) -> bool {
        matches!(
            self.extra.get(key).map(String::as_str),
            Some("1" | "true" | "yes")
        )
    }

    pub fn extra_str(&self, key: &str) -> Option<&str> {
        self.extra.get(key).map(String::as_str)
    }
}

pub fn load_manifest(path: &Path) -> Result<Vec<CaseSpec>> {
    let text = fs::read_to_string(path).map_err(|err| {
        RunnerError::usage(format!(
            "Could not read parity manifest {}: {err}",
            path.display()
        ))
    })?;
    parse_manifest(&text)
}

pub fn parse_manifest(text: &str) -> Result<Vec<CaseSpec>> {
    let mut specs = Vec::new();
    for (idx, raw_line) in text.lines().enumerate() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if idx == 0 && line.starts_with("id\t") {
            continue;
        }
        let cols: Vec<&str> = raw_line.split('\t').collect();
        if cols.len() != 9 {
            return Err(RunnerError::usage(format!(
                "Manifest line {} expected 9 TSV columns, got {}",
                idx + 1,
                cols.len()
            )));
        }
        let inputs = split_csv(cols[3]);
        let fixtures = split_csv(cols[4]);
        let expected_cases = cols[5].parse::<usize>().map_err(|_| {
            RunnerError::usage(format!(
                "Manifest line {} invalid expected_cases: {}",
                idx + 1,
                cols[5]
            ))
        })?;
        let port = cols[6].parse::<u16>().map_err(|_| {
            RunnerError::usage(format!(
                "Manifest line {} invalid port: {}",
                idx + 1,
                cols[6]
            ))
        })?;
        let extra = parse_extra(cols[8]);
        specs.push(CaseSpec {
            id: cols[0].to_string(),
            kind: CaseKind::parse(cols[1])?,
            db_mode: DbMode::parse(cols[2])?,
            inputs,
            fixtures,
            expected_cases,
            port,
            norm: OracleNorm::parse(cols[7])?,
            extra,
        });
    }
    Ok(specs)
}

fn split_csv(raw: &str) -> Vec<String> {
    if raw == "-" || raw.trim().is_empty() {
        return Vec::new();
    }
    raw.split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
        .collect()
}

fn parse_extra(raw: &str) -> BTreeMap<String, String> {
    let mut map = BTreeMap::new();
    if raw == "-" || raw.trim().is_empty() {
        return map;
    }
    for pair in raw.split(';') {
        if let Some((k, v)) = pair.split_once('=') {
            map.insert(k.trim().to_string(), v.trim().to_string());
        }
    }
    map
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_manifest_rows() {
        let sample = "id\tkind\tdb_mode\tinputs\tfixtures\texpected_cases\tport\tnorm\textra\n\
                      api-root\trecorder-http\ttemplate\tapi-root-inputs.jsonl\t-\t0\t4171\tnone\tprofile=dev;copy_factory_index=1\n";
        let specs = parse_manifest(sample);
        assert!(specs.is_ok());
        if let Ok(list) = specs {
            assert_eq!(list.len(), 1);
            assert_eq!(list[0].id, "api-root");
            assert_eq!(list[0].kind, CaseKind::RecorderHttp);
            assert_eq!(list[0].port, 4171);
            assert!(list[0].extra_flag("copy_factory_index"));
            assert_eq!(list[0].extra_str("profile"), Some("dev"));
        }
    }
}
