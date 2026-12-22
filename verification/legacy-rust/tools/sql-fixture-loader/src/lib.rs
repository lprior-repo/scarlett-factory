use std::collections::{BTreeMap, BTreeSet};
use std::env;
use std::fmt;
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LoaderError {
    Usage(String),
    Io { path: PathBuf, message: String },
    MissingVariable(String),
    IncludeCycle(PathBuf),
    MissingDatabaseUrl,
    PsqlFailed { code: Option<i32> },
}

impl fmt::Display for LoaderError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Usage(msg) => write!(f, "{msg}"),
            Self::Io { path, message } => write!(f, "{}: {message}", path.display()),
            Self::MissingVariable(name) => write!(f, "missing template variable: {name}"),
            Self::IncludeCycle(path) => write!(f, "cyclic \\ir include: {}", path.display()),
            Self::MissingDatabaseUrl => {
                write!(
                    f,
                    "missing database URL: pass --db <url> or set DATABASE_URL"
                )
            }
            Self::PsqlFailed { code } => match code {
                Some(c) => write!(f, "psql exited with status {c}"),
                None => write!(f, "psql terminated by signal"),
            },
        }
    }
}

impl std::error::Error for LoaderError {}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunConfig {
    pub fixture_path: PathBuf,
    pub database_url: Option<String>,
    pub psql_bin: String,
    pub template_vars: BTreeMap<String, String>,
    pub psql_vars: BTreeMap<String, String>,
    pub render_only: bool,
    pub expand_includes: bool,
}

pub fn parse_args<I, S>(args: I) -> Result<RunConfig, LoaderError>
where
    I: IntoIterator<Item = S>,
    S: Into<String>,
{
    let mut iter = args.into_iter().map(Into::into);
    let mut fixture_path: Option<PathBuf> = None;
    let mut database_url: Option<String> = None;
    let mut psql_bin = env::var("PSQL").unwrap_or_else(|_| "psql".to_string());
    let mut template_vars = BTreeMap::new();
    let mut psql_vars = BTreeMap::new();
    let mut render_only = false;
    let mut expand_includes = false;

    while let Some(arg) = iter.next() {
        match arg.as_str() {
            "--db" | "-d" => {
                let val = iter
                    .next()
                    .ok_or_else(|| LoaderError::Usage(format!("missing value for {arg}")))?;
                database_url = Some(val);
            }
            "--psql" => {
                let val = iter
                    .next()
                    .ok_or_else(|| LoaderError::Usage("missing value for --psql".to_string()))?;
                psql_bin = val;
            }
            "--var" => {
                let raw = iter
                    .next()
                    .ok_or_else(|| LoaderError::Usage("missing KEY=VALUE for --var".to_string()))?;
                let (k, v) = parse_key_value(&raw, "--var")?;
                template_vars.insert(k, v);
            }
            "--psql-var" | "-v" => {
                let raw = iter
                    .next()
                    .ok_or_else(|| LoaderError::Usage(format!("missing KEY=VALUE for {arg}")))?;
                let (k, v) = parse_key_value(&raw, &arg)?;
                psql_vars.insert(k, v);
            }
            "--render" => {
                render_only = true;
            }
            "--expand-includes" => {
                expand_includes = true;
            }
            "--help" | "-h" => {
                return Err(LoaderError::Usage(usage_text().to_string()));
            }
            other if other.starts_with('-') => {
                return Err(LoaderError::Usage(format!("unknown flag: {other}")));
            }
            positional => {
                if fixture_path.is_some() {
                    return Err(LoaderError::Usage(format!(
                        "unexpected positional argument: {positional}"
                    )));
                }
                fixture_path = Some(PathBuf::from(positional));
            }
        }
    }

    let fixture_path = fixture_path.ok_or_else(|| LoaderError::Usage(usage_text().to_string()))?;
    if database_url.is_none() {
        database_url = env::var("DATABASE_URL").ok().filter(|v| !v.is_empty());
    }

    Ok(RunConfig {
        fixture_path,
        database_url,
        psql_bin,
        template_vars,
        psql_vars,
        render_only,
        expand_includes,
    })
}

pub fn usage_text() -> &'static str {
    "usage: sql-fixture-loader [--db <url>] [--psql <bin>] [--var KEY=VALUE]... [--psql-var KEY=VALUE]... [--render] [--expand-includes] <fixture.sql>"
}

fn parse_key_value(raw: &str, flag: &str) -> Result<(String, String), LoaderError> {
    let Some((k, v)) = raw.split_once('=') else {
        return Err(LoaderError::Usage(format!(
            "expected KEY=VALUE for {flag}, got: {raw}"
        )));
    };
    if !is_valid_var_name(k) {
        return Err(LoaderError::Usage(format!(
            "invalid variable name for {flag}: {k}"
        )));
    }
    Ok((k.to_string(), v.to_string()))
}

fn is_valid_var_name(name: &str) -> bool {
    let mut chars = name.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    if !(first.is_ascii_alphabetic() || first == '_') {
        return false;
    }
    chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

pub fn find_placeholders(input: &str) -> BTreeSet<String> {
    let mut found = BTreeSet::new();
    let bytes = input.as_bytes();
    let mut i = 0;
    while i + 4 < bytes.len() {
        if bytes[i] == b'{'
            && bytes[i + 1] == b'{'
            && let Some(rel_end) = input[i + 2..].find("}}")
        {
            let candidate = &input[i + 2..i + 2 + rel_end];
            if is_valid_var_name(candidate) {
                found.insert(candidate.to_string());
                i = i + 2 + rel_end + 2;
                continue;
            }
        }
        i += 1;
    }
    found
}

pub fn render_template(
    input: &str,
    vars: &BTreeMap<String, String>,
) -> Result<String, LoaderError> {
    let mut out = String::with_capacity(input.len());
    let bytes = input.as_bytes();
    let mut i = 0;
    let mut last = 0;
    while i + 4 < bytes.len() {
        if bytes[i] == b'{'
            && bytes[i + 1] == b'{'
            && let Some(rel_end) = input[i + 2..].find("}}")
        {
            let candidate = &input[i + 2..i + 2 + rel_end];
            if is_valid_var_name(candidate) {
                let value = vars
                    .get(candidate)
                    .ok_or_else(|| LoaderError::MissingVariable(candidate.to_string()))?;
                out.push_str(&input[last..i]);
                out.push_str(value);
                i = i + 2 + rel_end + 2;
                last = i;
                continue;
            }
        }
        i += 1;
    }
    out.push_str(&input[last..]);
    Ok(out)
}

pub fn load_sql_text(
    path: &Path,
    vars: &BTreeMap<String, String>,
    expand_includes: bool,
) -> Result<String, LoaderError> {
    if !expand_includes {
        let raw = fs::read_to_string(path).map_err(|e| LoaderError::Io {
            path: path.to_path_buf(),
            message: e.to_string(),
        })?;
        return render_template(&raw, vars);
    }
    let mut stack = BTreeSet::new();
    expand_includes_recursive(path, vars, &mut stack)
}

fn expand_includes_recursive(
    path: &Path,
    vars: &BTreeMap<String, String>,
    stack: &mut BTreeSet<PathBuf>,
) -> Result<String, LoaderError> {
    let canonical = fs::canonicalize(path).map_err(|e| LoaderError::Io {
        path: path.to_path_buf(),
        message: e.to_string(),
    })?;
    if !stack.insert(canonical.clone()) {
        return Err(LoaderError::IncludeCycle(canonical));
    }

    let raw = fs::read_to_string(&canonical).map_err(|e| LoaderError::Io {
        path: canonical.clone(),
        message: e.to_string(),
    })?;
    let parent = canonical.parent().unwrap_or_else(|| Path::new("."));
    let mut out = String::with_capacity(raw.len());

    for line in raw.split_inclusive('\n') {
        let trimmed = line.trim();
        if let Some(rest) = trimmed.strip_prefix("\\ir ") {
            let target = rest.trim().trim_matches('\'').trim_matches('"');
            let include_path = parent.join(target);
            let included = expand_includes_recursive(&include_path, vars, stack)?;
            out.push_str(&included);
            if !included.ends_with('\n') {
                out.push('\n');
            }
        } else {
            let rendered = render_template(line, vars)?;
            out.push_str(&rendered);
        }
    }

    stack.remove(&canonical);
    Ok(out)
}

pub fn build_psql_args(
    database_url: &str,
    psql_vars: &BTreeMap<String, String>,
    file_arg: Option<&Path>,
) -> Vec<String> {
    let mut args = vec![
        "-Xq".to_string(),
        "-v".to_string(),
        "ON_ERROR_STOP=1".to_string(),
    ];
    for (k, v) in psql_vars {
        args.push("-v".to_string());
        args.push(format!("{k}={v}"));
    }
    args.push(database_url.to_string());
    if let Some(path) = file_arg {
        args.push("-f".to_string());
        args.push(path.to_string_lossy().into_owned());
    }
    args
}

pub fn run(config: &RunConfig) -> Result<Option<String>, LoaderError> {
    if config.render_only {
        let rendered = load_sql_text(
            &config.fixture_path,
            &config.template_vars,
            config.expand_includes,
        )?;
        return Ok(Some(rendered));
    }

    let database_url = config
        .database_url
        .as_deref()
        .ok_or(LoaderError::MissingDatabaseUrl)?;

    let raw = fs::read_to_string(&config.fixture_path).map_err(|e| LoaderError::Io {
        path: config.fixture_path.clone(),
        message: e.to_string(),
    })?;
    let needs_render = !find_placeholders(&raw).is_empty() || config.expand_includes;

    if !needs_render {
        let args = build_psql_args(database_url, &config.psql_vars, Some(&config.fixture_path));
        let status = Command::new(&config.psql_bin)
            .args(&args)
            .status()
            .map_err(|e| LoaderError::Io {
                path: PathBuf::from(&config.psql_bin),
                message: e.to_string(),
            })?;
        if !status.success() {
            return Err(LoaderError::PsqlFailed {
                code: status.code(),
            });
        }
        return Ok(None);
    }

    let rendered = load_sql_text(&config.fixture_path, &config.template_vars, true)?;
    let args = build_psql_args(database_url, &config.psql_vars, None);
    let mut child = Command::new(&config.psql_bin)
        .args(&args)
        .stdin(Stdio::piped())
        .spawn()
        .map_err(|e| LoaderError::Io {
            path: PathBuf::from(&config.psql_bin),
            message: e.to_string(),
        })?;

    if let Some(mut stdin) = child.stdin.take()
        && let Err(e) = stdin.write_all(rendered.as_bytes())
        && e.kind() != io::ErrorKind::BrokenPipe
    {
        return Err(LoaderError::Io {
            path: PathBuf::from(&config.psql_bin),
            message: e.to_string(),
        });
    }

    let status = child.wait().map_err(|e| LoaderError::Io {
        path: PathBuf::from(&config.psql_bin),
        message: e.to_string(),
    })?;
    if !status.success() {
        return Err(LoaderError::PsqlFailed {
            code: status.code(),
        });
    }
    Ok(None)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn unique_temp_dir(label: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = env::temp_dir().join(format!(
            "sql-fixture-loader-{label}-{}-{nanos}",
            std::process::id()
        ));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn render_preserves_static_sql_and_json() {
        let sql = "INSERT INTO t VALUES ('{\"nested\":{\"k\":\"v\"}}', $$body$$);\n";
        let vars = BTreeMap::new();
        assert_eq!(find_placeholders(sql), BTreeSet::new());
        assert_eq!(render_template(sql, &vars).unwrap(), sql);
    }

    #[test]
    fn render_substitutes_placeholders() {
        let sql = "SELECT '{{PROJECT_ID}}', '{{ORG_ID}}', '{{PROJECT_ID}}';\n";
        let mut vars = BTreeMap::new();
        vars.insert("PROJECT_ID".to_string(), "proj-1".to_string());
        vars.insert("ORG_ID".to_string(), "local".to_string());
        assert_eq!(
            find_placeholders(sql),
            BTreeSet::from(["ORG_ID".to_string(), "PROJECT_ID".to_string()])
        );
        assert_eq!(
            render_template(sql, &vars).unwrap(),
            "SELECT 'proj-1', 'local', 'proj-1';\n"
        );
    }

    #[test]
    fn render_errors_on_missing_variable() {
        let sql = "SELECT '{{MISSING_VAR}}';\n";
        let err = render_template(sql, &BTreeMap::new()).unwrap_err();
        assert_eq!(err, LoaderError::MissingVariable("MISSING_VAR".to_string()));
    }

    #[test]
    fn expand_includes_resolves_relative_ir_and_detects_cycles() {
        let dir = unique_temp_dir("includes");
        let base = dir.join("base.sql");
        let child = dir.join("child.sql");
        fs::write(&base, "SELECT '{{BASE_VAL}}';\n").unwrap();
        fs::write(&child, "\\ir base.sql\nSELECT '{{CHILD_VAL}}';\n").unwrap();

        let mut vars = BTreeMap::new();
        vars.insert("BASE_VAL".to_string(), "one".to_string());
        vars.insert("CHILD_VAL".to_string(), "two".to_string());

        let expanded = load_sql_text(&child, &vars, true).unwrap();
        assert_eq!(expanded, "SELECT 'one';\nSELECT 'two';\n");

        let a = dir.join("a.sql");
        let b = dir.join("b.sql");
        fs::write(&a, "\\ir b.sql\n").unwrap();
        fs::write(&b, "\\ir a.sql\n").unwrap();
        let err = load_sql_text(&a, &BTreeMap::new(), true).unwrap_err();
        assert!(matches!(err, LoaderError::IncludeCycle(_)));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn parse_args_and_build_psql_args() {
        let cfg = parse_args([
            "--db",
            "host=localhost dbname=test",
            "--psql",
            "/usr/bin/psql",
            "--var",
            "PROJECT_ID=p1",
            "--psql-var",
            "scope=s1",
            "--render",
            "fixture.sql",
        ])
        .unwrap();

        assert_eq!(cfg.fixture_path, PathBuf::from("fixture.sql"));
        assert_eq!(
            cfg.database_url.as_deref(),
            Some("host=localhost dbname=test")
        );
        assert_eq!(cfg.psql_bin, "/usr/bin/psql");
        assert_eq!(
            cfg.template_vars.get("PROJECT_ID").map(String::as_str),
            Some("p1")
        );
        assert_eq!(cfg.psql_vars.get("scope").map(String::as_str), Some("s1"));
        assert!(cfg.render_only);

        let args = build_psql_args(
            "host=localhost dbname=test",
            &cfg.psql_vars,
            Some(Path::new("fixture.sql")),
        );
        assert_eq!(
            args,
            vec![
                "-Xq",
                "-v",
                "ON_ERROR_STOP=1",
                "-v",
                "scope=s1",
                "host=localhost dbname=test",
                "-f",
                "fixture.sql",
            ]
        );
    }

    #[test]
    fn run_render_only_reads_fixture() {
        let dir = unique_temp_dir("render");
        let file = dir.join("sample.sql");
        fs::write(&file, "BEGIN;\nSELECT '{{ID}}';\nCOMMIT;\n").unwrap();

        let cfg = RunConfig {
            fixture_path: file,
            database_url: None,
            psql_bin: "psql".to_string(),
            template_vars: BTreeMap::from([("ID".to_string(), "42".to_string())]),
            psql_vars: BTreeMap::new(),
            render_only: true,
            expand_includes: false,
        };
        let rendered = run(&cfg).unwrap().unwrap();
        assert_eq!(rendered, "BEGIN;\nSELECT '42';\nCOMMIT;\n");

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn run_pipes_to_executable_without_shell() {
        let dir = unique_temp_dir("pipe");
        let file = dir.join("param.sql");
        fs::write(&file, "SELECT '{{VAL}}';\n").unwrap();

        let cfg = RunConfig {
            fixture_path: file,
            database_url: Some("host=localhost dbname=unused".to_string()),
            psql_bin: "/bin/true".to_string(),
            template_vars: BTreeMap::from([("VAL".to_string(), "ok".to_string())]),
            psql_vars: BTreeMap::new(),
            render_only: false,
            expand_includes: false,
        };
        assert_eq!(run(&cfg).unwrap(), None);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn all_parity_sql_fixtures_have_no_unsubstituted_placeholders() {
        let sql_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../parity/sql");
        let mut count = 0usize;
        for entry in fs::read_dir(&sql_dir).unwrap() {
            let path = entry.unwrap().path();
            if path.extension().and_then(|s| s.to_str()) == Some("sql") {
                let text = fs::read_to_string(&path).unwrap();
                assert!(
                    find_placeholders(&text).is_empty(),
                    "unexpected placeholder in {}",
                    path.display()
                );
                count += 1;
            }
        }
        assert!(
            count >= 72,
            "expected at least 72 sql fixtures, got {count}"
        );
    }
}
