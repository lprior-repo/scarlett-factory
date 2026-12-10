use std::collections::BTreeSet;
use std::fs;
use std::path::Path;
use std::path::PathBuf;

use serde::Deserialize;
use serde_json::Map;
use serde_json::Value;

use crate::LoopbackError;

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(transparent)]
pub struct MatchSpec(Map<String, Value>);

impl MatchSpec {
    fn matches(&self, request: &Value) -> bool {
        self.0
            .iter()
            .all(|(key, expected)| request.get(key.as_str()) == Some(expected))
    }
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(transparent)]
pub struct ContainsSpec(std::collections::BTreeMap<String, String>);

impl ContainsSpec {
    fn matches(&self, request: &Value) -> bool {
        self.0.iter().all(|(key, needle)| {
            request.get(key.as_str()).is_some_and(|value| match value {
                Value::String(text) => text.contains(needle),
                other => other.to_string().contains(needle),
            })
        })
    }
}

#[derive(Clone, Debug)]
pub struct FixtureEntry {
    match_spec: MatchSpec,
    contains_spec: ContainsSpec,
    response: FixtureResponse,
    times: Option<usize>,
    delay_ms: u64,
}

impl FixtureEntry {
    pub fn matches(&self, request: &Value) -> bool {
        self.match_spec.matches(request) && self.contains_spec.matches(request)
    }

    pub fn response(&self) -> &FixtureResponse {
        &self.response
    }

    pub fn delay_ms(&self) -> u64 {
        self.delay_ms
    }

    fn model(&self) -> Option<&str> {
        self.match_spec.0.get("model").and_then(Value::as_str)
    }
}

#[derive(Clone, Debug)]
pub enum FixtureResponse {
    Stream {
        chunks: Vec<Value>,
    },
    Completion {
        completion: Value,
    },
    Error {
        status: u16,
        message: String,
        error_type: String,
        code: Option<String>,
        param: Option<String>,
    },
}

#[derive(Clone, Debug)]
pub struct Fixtures {
    entries: Vec<FixtureEntry>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawEntry {
    #[serde(rename = "match", default)]
    match_spec: MatchSpec,
    #[serde(rename = "matchContains", default)]
    contains_spec: ContainsSpec,
    #[serde(default)]
    times: Option<usize>,
    #[serde(default, rename = "delayMs")]
    delay_ms: u64,
    response: RawResponse,
}

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum RawResponse {
    Stream {
        chunks: Vec<Value>,
    },
    Completion {
        completion: Value,
    },
    Error {
        status: u16,
        message: String,
        #[serde(rename = "type")]
        error_type: String,
        code: Option<String>,
        param: Option<String>,
    },
}

impl RawResponse {
    fn into_response(self, line: usize) -> Result<FixtureResponse, LoopbackError> {
        match self {
            RawResponse::Stream { chunks } => Ok(FixtureResponse::Stream { chunks }),
            RawResponse::Completion { completion } => {
                Ok(FixtureResponse::Completion { completion })
            }
            RawResponse::Error {
                status,
                message,
                error_type,
                code,
                param,
            } => {
                if !(100..=599).contains(&status) {
                    return Err(LoopbackError::FixtureShape {
                        line,
                        message: format!("error status {status} is outside 100..=599"),
                    });
                }
                Ok(FixtureResponse::Error {
                    status,
                    message,
                    error_type,
                    code,
                    param,
                })
            }
        }
    }
}

impl Fixtures {
    pub fn from_jsonl(text: &str) -> Result<Self, LoopbackError> {
        let entries = text
            .lines()
            .enumerate()
            .filter(|(_, line)| !line.trim().is_empty())
            .map(|(index, line)| parse_entry(index + 1, line))
            .collect::<Result<Vec<FixtureEntry>, LoopbackError>>()?;
        Ok(Self { entries })
    }

    pub fn load_dir(dir: &Path) -> Result<Self, LoopbackError> {
        let read_dir = fs::read_dir(dir).map_err(|source| LoopbackError::FixtureDirectory {
            path: dir.to_path_buf(),
            source,
        })?;
        let mut paths: Vec<PathBuf> = read_dir
            .map(|entry| entry.map(|dir_entry| dir_entry.path()))
            .collect::<Result<Vec<PathBuf>, _>>()
            .map_err(|source| LoopbackError::FixtureDirectory {
                path: dir.to_path_buf(),
                source,
            })?;
        paths.retain(|path| {
            path.extension()
                .is_some_and(|extension| extension == "jsonl")
        });
        paths.sort();
        let parsed = paths
            .iter()
            .map(|path| {
                let text =
                    fs::read_to_string(path).map_err(|source| LoopbackError::FixtureFile {
                        path: path.clone(),
                        source,
                    })?;
                Self::from_jsonl(&text).map(|fixtures| fixtures.entries)
            })
            .collect::<Result<Vec<Vec<FixtureEntry>>, LoopbackError>>()?;
        Ok(Self {
            entries: parsed.into_iter().flatten().collect(),
        })
    }

    pub fn find(&self, request: &Value) -> Option<&FixtureEntry> {
        self.entries.iter().find(|entry| entry.matches(request))
    }

    /// The first entry matching `request` that still has uses left, taking
    /// one use from `used` (a per-entry consumed count).
    pub fn find_taking(&self, request: &Value, used: &mut [usize]) -> Option<usize> {
        let index = self.entries.iter().enumerate().position(|(index, entry)| {
            entry.matches(request) && entry.times.is_none_or(|times| used[index] < times)
        })?;
        used[index] += 1;
        Some(index)
    }

    pub fn response_at(&self, index: usize) -> &FixtureResponse {
        &self.entries[index].response
    }

    pub fn delay_at(&self, index: usize) -> u64 {
        self.entries[index].delay_ms
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn entry_count(&self) -> usize {
        self.entries.len()
    }

    pub fn model_ids(&self) -> Vec<String> {
        let mut models: BTreeSet<String> = BTreeSet::new();
        models.extend(
            self.entries
                .iter()
                .filter_map(FixtureEntry::model)
                .map(str::to_owned),
        );
        models.into_iter().collect()
    }
}

fn parse_entry(line: usize, text: &str) -> Result<FixtureEntry, LoopbackError> {
    let raw: RawEntry =
        serde_json::from_str(text).map_err(|source| LoopbackError::FixtureLine { line, source })?;
    let response = raw.response.into_response(line)?;
    if raw.times == Some(0) {
        return Err(LoopbackError::FixtureShape {
            line,
            message: "times must be at least 1".to_owned(),
        });
    }
    Ok(FixtureEntry {
        match_spec: raw.match_spec,
        contains_spec: raw.contains_spec,
        response,
        times: raw.times,
        delay_ms: raw.delay_ms,
    })
}
