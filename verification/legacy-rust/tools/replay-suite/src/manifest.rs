use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};

use crate::json::{self, JsonValue};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReplayKind {
    HttpRecorder,
    HttpDirect,
    CargoTest,
    TestBinary,
    Delegate,
    NodeEval,
    SessionNullRef,
}

impl ReplayKind {
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "http_recorder" => Some(Self::HttpRecorder),
            "http_direct" => Some(Self::HttpDirect),
            "cargo_test" => Some(Self::CargoTest),
            "test_binary" => Some(Self::TestBinary),
            "delegate" => Some(Self::Delegate),
            "node_eval" => Some(Self::NodeEval),
            "session_null_ref" => Some(Self::SessionNullRef),
            _ => None,
        }
    }

    pub fn as_str(&self) -> &'static str {
        match self {
            Self::HttpRecorder => "http_recorder",
            Self::HttpDirect => "http_direct",
            Self::CargoTest => "cargo_test",
            Self::TestBinary => "test_binary",
            Self::Delegate => "delegate",
            Self::NodeEval => "node_eval",
            Self::SessionNullRef => "session_null_ref",
        }
    }
}

impl fmt::Display for ReplayKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CargoTestSpec {
    pub manifest_path: String,
    pub package: Option<String>,
    pub bin: Option<String>,
    pub test_filter: String,
    pub ignored: bool,
    pub expected_pass_count: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReplayCase {
    pub id: String,
    pub retired_script: String,
    pub kind: ReplayKind,
    pub summary: String,
    pub cli_args: Vec<String>,
    pub requires_disposable_db: bool,
    pub requires_loopback_only: bool,
    pub db_name: String,
    pub pg_port: u16,
    pub ports: Vec<u16>,
    pub profiles: Vec<String>,
    pub ready_probe: Option<String>,
    pub ready_timeout_secs: Option<u64>,
    pub input_files: Vec<String>,
    pub sql_files: Vec<String>,
    pub fixture_bundles: Vec<String>,
    pub inline_sql_file: Option<String>,
    pub env_vars: BTreeMap<String, String>,
    pub cargo_test: Option<CargoTestSpec>,
    pub delegate_target: Option<String>,
    pub session_null_ref_field: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FixtureBundle {
    pub id: String,
    pub retired_script: String,
    pub sql_file: String,
    pub functions: Vec<String>,
    pub sql_statement_blocks: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SuiteManifest {
    pub schema_version: u64,
    pub source_commit: String,
    pub retired_replay_scripts: u64,
    pub retired_fixture_scripts: u64,
    pub retired_total: u64,
    pub cases: Vec<ReplayCase>,
    pub fixtures: Vec<FixtureBundle>,
    pub manifest_dir: PathBuf,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ManifestError {
    pub message: String,
}

impl fmt::Display for ManifestError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for ManifestError {}

fn err(msg: impl Into<String>) -> ManifestError {
    ManifestError {
        message: msg.into(),
    }
}

fn req_obj<'a>(
    v: &'a JsonValue,
    ctx: &str,
) -> Result<&'a BTreeMap<String, JsonValue>, ManifestError> {
    v.as_object()
        .ok_or_else(|| err(format!("{ctx}: expected JSON object")))
}

fn req_str(
    obj: &BTreeMap<String, JsonValue>,
    key: &str,
    ctx: &str,
) -> Result<String, ManifestError> {
    obj.get(key)
        .and_then(JsonValue::as_str)
        .map(ToOwned::to_owned)
        .ok_or_else(|| err(format!("{ctx}: missing or invalid string field '{key}'")))
}

fn opt_str(
    obj: &BTreeMap<String, JsonValue>,
    key: &str,
    ctx: &str,
) -> Result<Option<String>, ManifestError> {
    match obj.get(key) {
        None | Some(JsonValue::Null) => Ok(None),
        Some(v) => v
            .as_str()
            .map(|s| Some(s.to_owned()))
            .ok_or_else(|| err(format!("{ctx}: expected string or null for '{key}'"))),
    }
}

fn req_bool(
    obj: &BTreeMap<String, JsonValue>,
    key: &str,
    ctx: &str,
) -> Result<bool, ManifestError> {
    obj.get(key)
        .and_then(JsonValue::as_bool)
        .ok_or_else(|| err(format!("{ctx}: missing or invalid bool field '{key}'")))
}

fn req_u64(obj: &BTreeMap<String, JsonValue>, key: &str, ctx: &str) -> Result<u64, ManifestError> {
    obj.get(key)
        .and_then(JsonValue::as_u64)
        .ok_or_else(|| err(format!("{ctx}: missing or invalid integer field '{key}'")))
}

fn opt_u64(
    obj: &BTreeMap<String, JsonValue>,
    key: &str,
    ctx: &str,
) -> Result<Option<u64>, ManifestError> {
    match obj.get(key) {
        None | Some(JsonValue::Null) => Ok(None),
        Some(v) => v
            .as_u64()
            .map(Some)
            .ok_or_else(|| err(format!("{ctx}: expected integer or null for '{key}'"))),
    }
}

fn req_str_vec(
    obj: &BTreeMap<String, JsonValue>,
    key: &str,
    ctx: &str,
) -> Result<Vec<String>, ManifestError> {
    let arr = obj
        .get(key)
        .and_then(JsonValue::as_array)
        .ok_or_else(|| err(format!("{ctx}: missing or invalid array field '{key}'")))?;
    let mut out = Vec::with_capacity(arr.len());
    for (idx, item) in arr.iter().enumerate() {
        let s = item
            .as_str()
            .ok_or_else(|| err(format!("{ctx}.{key}[{idx}]: expected string")))?;
        out.push(s.to_owned());
    }
    Ok(out)
}

fn req_u16_vec(
    obj: &BTreeMap<String, JsonValue>,
    key: &str,
    ctx: &str,
) -> Result<Vec<u16>, ManifestError> {
    let arr = obj
        .get(key)
        .and_then(JsonValue::as_array)
        .ok_or_else(|| err(format!("{ctx}: missing or invalid array field '{key}'")))?;
    let mut out = Vec::with_capacity(arr.len());
    for (idx, item) in arr.iter().enumerate() {
        let n = item
            .as_u64()
            .ok_or_else(|| err(format!("{ctx}.{key}[{idx}]: expected port integer")))?;
        let port = u16::try_from(n)
            .map_err(|_| err(format!("{ctx}.{key}[{idx}]: port out of range: {n}")))?;
        out.push(port);
    }
    Ok(out)
}

fn req_str_map(
    obj: &BTreeMap<String, JsonValue>,
    key: &str,
    ctx: &str,
) -> Result<BTreeMap<String, String>, ManifestError> {
    let map = obj
        .get(key)
        .and_then(JsonValue::as_object)
        .ok_or_else(|| err(format!("{ctx}: missing or invalid object field '{key}'")))?;
    let mut out = BTreeMap::new();
    for (k, v) in map {
        let s = v
            .as_str()
            .ok_or_else(|| err(format!("{ctx}.{key}.{k}: expected string")))?;
        out.insert(k.clone(), s.to_owned());
    }
    Ok(out)
}

fn parse_cargo_test(v: &JsonValue, ctx: &str) -> Result<Option<CargoTestSpec>, ManifestError> {
    if v.is_null() {
        return Ok(None);
    }
    let obj = req_obj(v, ctx)?;
    Ok(Some(CargoTestSpec {
        manifest_path: req_str(obj, "manifest_path", ctx)?,
        package: opt_str(obj, "package", ctx)?,
        bin: opt_str(obj, "bin", ctx)?,
        test_filter: req_str(obj, "test_filter", ctx)?,
        ignored: req_bool(obj, "ignored", ctx)?,
        expected_pass_count: req_u64(obj, "expected_pass_count", ctx)?,
    }))
}

impl SuiteManifest {
    pub fn default_manifest_dir() -> PathBuf {
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("manifests")
    }

    pub fn load_default() -> Result<Self, ManifestError> {
        Self::load_from_dir(&Self::default_manifest_dir())
    }

    pub fn load_from_dir(manifest_dir: &Path) -> Result<Self, ManifestError> {
        let suite_path = manifest_dir.join("suite.json");
        let suite_raw = fs::read_to_string(&suite_path)
            .map_err(|e| err(format!("failed to read {}: {e}", suite_path.display())))?;
        let suite_val = json::parse(&suite_raw)
            .map_err(|e| err(format!("failed to parse {}: {e}", suite_path.display())))?;
        let suite_obj = req_obj(&suite_val, "suite.json")?;

        let schema_version = req_u64(suite_obj, "schema_version", "suite.json")?;
        let source_commit = req_str(suite_obj, "source_commit", "suite.json")?;
        let retired_replay_scripts = req_u64(suite_obj, "retired_replay_scripts", "suite.json")?;
        let retired_fixture_scripts = req_u64(suite_obj, "retired_fixture_scripts", "suite.json")?;
        let retired_total = req_u64(suite_obj, "retired_total", "suite.json")?;

        let cases_arr = suite_obj
            .get("cases")
            .and_then(JsonValue::as_array)
            .ok_or_else(|| err("suite.json: missing 'cases' array"))?;
        let mut cases = Vec::with_capacity(cases_arr.len());
        for (idx, item) in cases_arr.iter().enumerate() {
            let ctx = format!("suite.json.cases[{idx}]");
            let obj = req_obj(item, &ctx)?;
            let kind_str = req_str(obj, "kind", &ctx)?;
            let kind = ReplayKind::parse(&kind_str)
                .ok_or_else(|| err(format!("{ctx}: unknown kind '{kind_str}'")))?;
            let pg_port_u64 = req_u64(obj, "pg_port", &ctx)?;
            let pg_port = u16::try_from(pg_port_u64)
                .map_err(|_| err(format!("{ctx}: invalid pg_port {pg_port_u64}")))?;
            let cargo_test = match obj.get("cargo_test") {
                None => None,
                Some(v) => parse_cargo_test(v, &format!("{ctx}.cargo_test"))?,
            };
            cases.push(ReplayCase {
                id: req_str(obj, "id", &ctx)?,
                retired_script: req_str(obj, "retired_script", &ctx)?,
                kind,
                summary: req_str(obj, "summary", &ctx)?,
                cli_args: req_str_vec(obj, "cli_args", &ctx)?,
                requires_disposable_db: req_bool(obj, "requires_disposable_db", &ctx)?,
                requires_loopback_only: req_bool(obj, "requires_loopback_only", &ctx)?,
                db_name: req_str(obj, "db_name", &ctx)?,
                pg_port,
                ports: req_u16_vec(obj, "ports", &ctx)?,
                profiles: req_str_vec(obj, "profiles", &ctx)?,
                ready_probe: opt_str(obj, "ready_probe", &ctx)?,
                ready_timeout_secs: opt_u64(obj, "ready_timeout_secs", &ctx)?,
                input_files: req_str_vec(obj, "input_files", &ctx)?,
                sql_files: req_str_vec(obj, "sql_files", &ctx)?,
                fixture_bundles: req_str_vec(obj, "fixture_bundles", &ctx)?,
                inline_sql_file: opt_str(obj, "inline_sql_file", &ctx)?,
                env_vars: req_str_map(obj, "env_vars", &ctx)?,
                cargo_test,
                delegate_target: opt_str(obj, "delegate_target", &ctx)?,
                session_null_ref_field: opt_str(obj, "session_null_ref_field", &ctx)?,
            });
        }

        let fixtures_path = manifest_dir.join("fixtures.json");
        let fixtures_raw = fs::read_to_string(&fixtures_path)
            .map_err(|e| err(format!("failed to read {}: {e}", fixtures_path.display())))?;
        let fixtures_val = json::parse(&fixtures_raw)
            .map_err(|e| err(format!("failed to parse {}: {e}", fixtures_path.display())))?;
        let fixtures_obj = req_obj(&fixtures_val, "fixtures.json")?;
        let bundles_arr = fixtures_obj
            .get("bundles")
            .and_then(JsonValue::as_array)
            .ok_or_else(|| err("fixtures.json: missing 'bundles' array"))?;
        let mut fixtures = Vec::with_capacity(bundles_arr.len());
        for (idx, item) in bundles_arr.iter().enumerate() {
            let ctx = format!("fixtures.json.bundles[{idx}]");
            let obj = req_obj(item, &ctx)?;
            fixtures.push(FixtureBundle {
                id: req_str(obj, "id", &ctx)?,
                retired_script: req_str(obj, "retired_script", &ctx)?,
                sql_file: req_str(obj, "sql_file", &ctx)?,
                functions: req_str_vec(obj, "functions", &ctx)?,
                sql_statement_blocks: req_u64(obj, "sql_statement_blocks", &ctx)?,
            });
        }

        Ok(Self {
            schema_version,
            source_commit,
            retired_replay_scripts,
            retired_fixture_scripts,
            retired_total,
            cases,
            fixtures,
            manifest_dir: manifest_dir.to_path_buf(),
        })
    }

    pub fn validate(&self) -> Result<(), ManifestError> {
        if self.schema_version != 1 {
            return Err(err(format!(
                "unsupported schema_version {}",
                self.schema_version
            )));
        }
        if self.cases.len() as u64 != self.retired_replay_scripts {
            return Err(err(format!(
                "retired_replay_scripts mismatch: header={}, actual={}",
                self.retired_replay_scripts,
                self.cases.len()
            )));
        }
        if self.fixtures.len() as u64 != self.retired_fixture_scripts {
            return Err(err(format!(
                "retired_fixture_scripts mismatch: header={}, actual={}",
                self.retired_fixture_scripts,
                self.fixtures.len()
            )));
        }
        if self.retired_replay_scripts + self.retired_fixture_scripts != self.retired_total {
            return Err(err("retired_total does not equal replay + fixture counts"));
        }

        let mut fixture_ids = BTreeSet::new();
        for bundle in &self.fixtures {
            if !fixture_ids.insert(bundle.id.as_str()) {
                return Err(err(format!("duplicate fixture bundle '{}'", bundle.id)));
            }
            if !bundle.retired_script.starts_with("rust/parity/")
                || !bundle.retired_script.ends_with(".bash")
            {
                return Err(err(format!(
                    "unexpected fixture retired_script '{}'",
                    bundle.retired_script
                )));
            }
            let sql_path = self.manifest_dir.join(&bundle.sql_file);
            let sql_body = fs::read_to_string(&sql_path).map_err(|e| {
                err(format!(
                    "fixture '{}' missing SQL file {}: {e}",
                    bundle.id,
                    sql_path.display()
                ))
            })?;
            if sql_body.trim().is_empty() {
                return Err(err(format!("fixture '{}' SQL file is empty", bundle.id)));
            }
        }

        let mut seen_ids = BTreeSet::new();
        let mut seen_scripts = BTreeSet::new();
        for case in &self.cases {
            if case.id.is_empty() {
                return Err(err("encountered case with empty id"));
            }
            if !seen_ids.insert(case.id.as_str()) {
                return Err(err(format!("duplicate case id '{}'", case.id)));
            }
            if !seen_scripts.insert(case.retired_script.as_str()) {
                return Err(err(format!(
                    "duplicate retired_script '{}'",
                    case.retired_script
                )));
            }
            if !case.retired_script.starts_with("rust/parity/replay-")
                || !case.retired_script.ends_with(".sh")
            {
                return Err(err(format!(
                    "case '{}' has invalid retired_script '{}'",
                    case.id, case.retired_script
                )));
            }
            if case.retired_script == "rust/parity/replay-native-http.sh"
                || case.retired_script == "rust/parity/replay-test-binary.sh"
            {
                return Err(err(format!(
                    "case '{}' must not include patch-10 script '{}'",
                    case.id, case.retired_script
                )));
            }
            for bundle_id in &case.fixture_bundles {
                if !fixture_ids.contains(bundle_id.as_str()) {
                    return Err(err(format!(
                        "case '{}' references unknown fixture bundle '{}'",
                        case.id, bundle_id
                    )));
                }
            }
            if let Some(sql_rel) = &case.inline_sql_file {
                let sql_path = self.manifest_dir.join(sql_rel);
                let sql_body = fs::read_to_string(&sql_path).map_err(|e| {
                    err(format!(
                        "case '{}' missing inline SQL {}: {e}",
                        case.id,
                        sql_path.display()
                    ))
                })?;
                if sql_body.trim().is_empty() {
                    return Err(err(format!(
                        "case '{}' inline SQL {} is empty",
                        case.id, sql_rel
                    )));
                }
            }
            if matches!(case.kind, ReplayKind::CargoTest | ReplayKind::TestBinary)
                && case.cargo_test.is_none()
            {
                return Err(err(format!(
                    "case '{}' of kind '{}' requires cargo_test metadata",
                    case.id, case.kind
                )));
            }
            if case.kind == ReplayKind::SessionNullRef && case.session_null_ref_field.is_none() {
                return Err(err(format!(
                    "case '{}' of kind 'session_null_ref' requires session_null_ref_field",
                    case.id
                )));
            }
            for &port in &case.ports {
                if port < 1024 {
                    return Err(err(format!(
                        "case '{}' has privileged port {port}",
                        case.id
                    )));
                }
            }
        }

        Ok(())
    }

    pub fn find_case(&self, id: &str) -> Option<&ReplayCase> {
        self.cases.iter().find(|c| c.id == id)
    }

    pub fn find_fixture(&self, id: &str) -> Option<&FixtureBundle> {
        self.fixtures.iter().find(|f| f.id == id)
    }

    pub fn load_inline_sql(&self, case: &ReplayCase) -> Result<Option<String>, ManifestError> {
        match &case.inline_sql_file {
            None => Ok(None),
            Some(rel) => {
                let path = self.manifest_dir.join(rel);
                let text = fs::read_to_string(&path)
                    .map_err(|e| err(format!("failed to read {}: {e}", path.display())))?;
                Ok(Some(text))
            }
        }
    }

    pub fn load_fixture_sql(&self, bundle_id: &str) -> Result<String, ManifestError> {
        let bundle = self
            .find_fixture(bundle_id)
            .ok_or_else(|| err(format!("unknown fixture bundle '{bundle_id}'")))?;
        let path = self.manifest_dir.join(&bundle.sql_file);
        fs::read_to_string(&path)
            .map_err(|e| err(format!("failed to read {}: {e}", path.display())))
    }

    pub fn kind_counts(&self) -> BTreeMap<&'static str, usize> {
        let mut counts = BTreeMap::new();
        for case in &self.cases {
            *counts.entry(case.kind.as_str()).or_insert(0) += 1;
        }
        counts
    }
}
