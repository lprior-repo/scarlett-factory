use std::collections::BTreeMap;
use std::fmt;
use std::fs;
use std::path::Path;

pub const EMBEDDED_MANIFEST_TSV: &str = include_str!("../oracles.tsv");

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OracleMode {
    HttpParity,
    TestBinary,
    RecorderParity,
    Delegate,
    WebhookComparison,
}

impl OracleMode {
    pub fn parse(raw: &str) -> Result<Self, String> {
        match raw {
            "http_parity" => Ok(Self::HttpParity),
            "test_binary" => Ok(Self::TestBinary),
            "recorder_parity" => Ok(Self::RecorderParity),
            "delegate" => Ok(Self::Delegate),
            "webhook_comparison" => Ok(Self::WebhookComparison),
            other => Err(format!("unknown oracle mode: {other}")),
        }
    }

    pub fn as_str(&self) -> &'static str {
        match self {
            Self::HttpParity => "http_parity",
            Self::TestBinary => "test_binary",
            Self::RecorderParity => "recorder_parity",
            Self::Delegate => "delegate",
            Self::WebhookComparison => "webhook_comparison",
        }
    }
}

impl fmt::Display for OracleMode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PgEndpoint {
    Tcp(u16),
    UnixSocket,
}

impl PgEndpoint {
    pub fn parse(raw: &str) -> Result<Self, String> {
        if raw == "unix_socket" {
            Ok(Self::UnixSocket)
        } else {
            raw.parse::<u16>()
                .map(Self::Tcp)
                .map_err(|err| format!("invalid pg_port '{raw}': {err}"))
        }
    }

    pub fn format_database_url(&self, db_name: &str, with_password: bool) -> String {
        let scheme = concat!("postgres:", "/", "/");
        match self {
            Self::Tcp(port) => {
                if with_password {
                    format!("{scheme}factory:factory@127.0.0.1:{port}/{db_name}")
                } else {
                    format!("{scheme}factory@127.0.0.1:{port}/{db_name}")
                }
            }
            Self::UnixSocket => format!("{scheme}factory@/{db_name}"),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OracleSpec {
    pub id: String,
    pub legacy_script: String,
    pub mode: OracleMode,
    pub target: String,
    pub app_port: Option<u16>,
    pub pg_endpoint: PgEndpoint,
    pub db_name: String,
    pub fixtures: Vec<String>,
    pub env_vars: BTreeMap<String, String>,
    pub headers: Vec<String>,
    pub flags: Vec<String>,
    pub required_tools: Vec<String>,
}

impl OracleSpec {
    pub fn has_flag(&self, flag: &str) -> bool {
        self.flags.iter().any(|item| item == flag)
    }

    pub fn delegate_target(&self) -> Option<&str> {
        self.target.strip_prefix("delegate:")
    }

    pub fn jsonl_fixtures(&self) -> Vec<&str> {
        self.fixtures
            .iter()
            .filter(|item| item.ends_with(".jsonl"))
            .map(String::as_str)
            .collect()
    }

    pub fn sql_fixtures(&self) -> Vec<&str> {
        self.fixtures
            .iter()
            .filter(|item| item.ends_with(".sql"))
            .map(String::as_str)
            .collect()
    }
}

#[derive(Debug, Clone)]
pub struct OracleManifest {
    oracles: Vec<OracleSpec>,
    index: BTreeMap<String, usize>,
}

impl OracleManifest {
    pub fn embedded() -> Result<Self, String> {
        let manifest = Self::parse(EMBEDDED_MANIFEST_TSV)?;
        let workspace_root = Path::new(env!("CARGO_MANIFEST_DIR"))
            .ancestors()
            .nth(3)
            .ok_or_else(|| "cannot locate verification workspace root".to_string())?
            .to_owned();
        manifest.validate_on_disk(&workspace_root)?;
        Ok(manifest)
    }

    pub fn load_from_path(path: &Path) -> Result<Self, String> {
        let raw = fs::read_to_string(path)
            .map_err(|err| format!("failed to read manifest {}: {err}", path.display()))?;
        Self::parse(&raw)
    }

    pub fn parse(raw: &str) -> Result<Self, String> {
        let mut lines = raw.lines();
        let header = lines
            .next()
            .ok_or_else(|| "manifest is empty".to_string())?;
        let expected_header = [
            "id",
            "legacy_script",
            "mode",
            "target",
            "app_port",
            "pg_port",
            "db_name",
            "fixtures",
            "env_vars",
            "headers",
            "flags",
            "required_tools",
        ]
        .join("\t");
        if header != expected_header {
            return Err(format!(
                "unexpected manifest header: got '{header}', expected '{expected_header}'"
            ));
        }

        let mut oracles = Vec::new();
        let mut index = BTreeMap::new();

        for (line_idx, line) in lines.enumerate() {
            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }
            let cols: Vec<&str> = line.split('\t').collect();
            if cols.len() != 12 {
                return Err(format!(
                    "manifest line {} has {} columns (expected 12)",
                    line_idx + 2,
                    cols.len()
                ));
            }
            let id = cols[0].to_string();
            if id.is_empty() {
                return Err(format!("manifest line {} has empty id", line_idx + 2));
            }
            if index.contains_key(&id) {
                return Err(format!("duplicate oracle id '{id}'"));
            }

            let legacy_script = cols[1].to_string();
            let mode = OracleMode::parse(cols[2])?;
            let target = cols[3].to_string();
            let app_port = if cols[4] == "-" {
                None
            } else {
                Some(
                    cols[4]
                        .parse::<u16>()
                        .map_err(|err| format!("invalid app_port for '{id}': {err}"))?,
                )
            };
            let pg_endpoint = PgEndpoint::parse(cols[5])?;
            let db_name = cols[6].to_string();
            let fixtures = parse_csv(cols[7]);
            let env_vars = parse_env_map(cols[8], &id)?;
            let headers = parse_csv(cols[9]);
            let flags = parse_csv(cols[10]);
            let required_tools = parse_csv(cols[11]);

            index.insert(id.clone(), oracles.len());
            oracles.push(OracleSpec {
                id,
                legacy_script,
                mode,
                target,
                app_port,
                pg_endpoint,
                db_name,
                fixtures,
                env_vars,
                headers,
                flags,
                required_tools,
            });
        }

        let manifest = Self { oracles, index };
        manifest.validate()?;
        Ok(manifest)
    }

    pub fn validate(&self) -> Result<(), String> {
        for spec in &self.oracles {
            if spec.mode == OracleMode::Delegate {
                let target_id = spec.delegate_target().ok_or_else(|| {
                    format!("delegate oracle '{}' missing delegate: prefix", spec.id)
                })?;
                if !self.index.contains_key(target_id) {
                    return Err(format!(
                        "delegate oracle '{}' points to unknown target '{target_id}'",
                        spec.id
                    ));
                }
            }
            if spec.db_name.is_empty() {
                return Err(format!("oracle '{}' has empty db_name", spec.id));
            }
            if !spec.legacy_script.starts_with("rust/parity/") {
                return Err(format!(
                    "oracle '{}' legacy_script '{}' must live under rust/parity/",
                    spec.id, spec.legacy_script
                ));
            }
        }
        Ok(())
    }

    /// Detects harness drift: every non-delegate oracle must name a run script
    /// that actually exists, otherwise the oracle fleet silently shrinks while
    /// the manifest keeps claiming full coverage.
    pub fn validate_on_disk(&self, workspace_root: &Path) -> Result<(), String> {
        for spec in &self.oracles {
            if spec.mode == OracleMode::Delegate {
                continue;
            }
            let script_path = workspace_root.join(&spec.legacy_script);
            if !script_path.is_file() {
                return Err(format!(
                    "oracle '{}' legacy_script '{}' does not exist under {}; harness drift",
                    spec.id,
                    spec.legacy_script,
                    workspace_root.display()
                ));
            }
        }
        Ok(())
    }

    pub fn all(&self) -> &[OracleSpec] {
        &self.oracles
    }

    pub fn get(&self, id: &str) -> Option<&OracleSpec> {
        self.index.get(id).map(|&idx| &self.oracles[idx])
    }

    pub fn resolve_effective(&self, id: &str) -> Result<OracleSpec, String> {
        let spec = self
            .get(id)
            .ok_or_else(|| format!("unknown oracle id: {id}"))?;
        if spec.mode != OracleMode::Delegate {
            return Ok(spec.clone());
        }
        let target_id = spec
            .delegate_target()
            .ok_or_else(|| format!("delegate oracle '{}' has invalid target", spec.id))?;
        let mut effective = self.resolve_effective(target_id)?;
        effective.id = spec.id.clone();
        effective.legacy_script = spec.legacy_script.clone();
        for (k, v) in &spec.env_vars {
            effective.env_vars.insert(k.clone(), v.clone());
        }
        if !spec.fixtures.is_empty() {
            effective.fixtures = spec.fixtures.clone();
        }
        for flag in &spec.flags {
            if !effective.flags.contains(flag) {
                effective.flags.push(flag.clone());
            }
        }
        for tool in &spec.required_tools {
            if !effective.required_tools.contains(tool) {
                effective.required_tools.push(tool.clone());
            }
        }
        effective.required_tools.sort();
        Ok(effective)
    }
}

fn parse_csv(raw: &str) -> Vec<String> {
    if raw == "-" || raw.is_empty() {
        return Vec::new();
    }
    raw.split(',')
        .map(str::trim)
        .filter(|item| !item.is_empty())
        .map(String::from)
        .collect()
}

fn parse_env_map(raw: &str, oracle_id: &str) -> Result<BTreeMap<String, String>, String> {
    let mut map = BTreeMap::new();
    if raw == "-" || raw.is_empty() {
        return Ok(map);
    }
    for entry in raw.split(';') {
        if entry.is_empty() {
            continue;
        }
        let (key, val) = entry
            .split_once('=')
            .ok_or_else(|| format!("invalid env entry '{entry}' in oracle '{oracle_id}'"))?;
        map.insert(key.to_string(), val.to_string());
    }
    Ok(map)
}
