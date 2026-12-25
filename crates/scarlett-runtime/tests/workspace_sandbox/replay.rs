use std::collections::BTreeMap;
use std::error::Error;
use std::path::PathBuf;

#[path = "../fixture_yaml.rs"]
mod fixture_yaml;

use scarlett_runtime::workspace_sandbox::local_sandbox::{
    LocalFactorySandbox, SandboxEnv, host_env, resolve_root, scarlett_session_env,
};
use scarlett_runtime::workspace_sandbox::retirement::{
    ProviderError, bounded_error, bounded_error_utf16, is_sandbox_gone_error,
};
use serde_json::Value;

type TestResult = Result<(), Box<dyn Error>>;

fn fixture(name: &str) -> Result<Value, Box<dyn Error>> {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/workspace/fixtures")
        .join(name);
    fixture_yaml::read(path)
}

fn str_of<'a>(value: &'a Value, key: &str) -> Result<&'a str, Box<dyn Error>> {
    value[key]
        .as_str()
        .ok_or_else(|| format!("missing string {key}").into())
}

fn items(value: &Value) -> Result<&[Value], Box<dyn Error>> {
    value
        .as_array()
        .map(Vec::as_slice)
        .ok_or_else(|| "expected a JSON array".into())
}

fn string_map(value: &Value) -> Result<BTreeMap<String, String>, Box<dyn Error>> {
    value
        .as_object()
        .ok_or("env object")?
        .iter()
        .map(|(key, value)| {
            let text = value.as_str().ok_or("env string")?;
            Ok((key.clone(), text.to_owned()))
        })
        .collect()
}

type ScenarioEnv = (Option<String>, Option<String>, BTreeMap<String, String>);

fn scenario_env(label: &str) -> Result<ScenarioEnv, Box<dyn Error>> {
    let process: BTreeMap<&str, &str> = match label {
        "default-host-env" => BTreeMap::from([
            ("HOME", "/home/op"),
            ("USER", "op"),
            ("LANG", "C.UTF-8"),
            ("FACTORY_SECRET", "s3cret"),
            ("DATABASE_URL", "postgres://x"),
            ("EMPTY_VAR", ""),
        ]),
        "root-from-env" => BTreeMap::from([
            ("SCARLETTCODE_LOCAL_SANDBOX_ROOT", "  /srv/sandboxes  "),
            ("HOME", "/home/op"),
        ]),
        "explicit-root" => BTreeMap::new(),
        other => return Err(format!("unknown scenario {other}").into()),
    };
    let env_root = process
        .get("SCARLETTCODE_LOCAL_SANDBOX_ROOT")
        .map(|v| (*v).to_owned());
    let host = host_env(|key| process.get(key).map(|v| (*v).to_owned()));
    let explicit = (label == "explicit-root").then(|| "/data/roots".to_owned());
    Ok((explicit, env_root, host))
}

#[test]
fn local_sandbox_matches_original_specs() -> TestResult {
    for case in items(&fixture("local_sandbox.yaml")?)? {
        let label = str_of(case, "label")?;
        let session = str_of(case, "sessionId")?;
        let (explicit, env_root, host) = scenario_env(label)?;
        let home = host.get("HOME").cloned().unwrap_or_default();
        let root = resolve_root(explicit.as_deref(), env_root.as_deref(), &home);
        let sandbox = LocalFactorySandbox::new(root, SandboxEnv::Host(host));
        let spec = sandbox.create(session);

        assert_eq!(
            LocalFactorySandbox::PROVIDER,
            str_of(case, "provider")?,
            "{label}"
        );
        assert_eq!(
            spec.working_directory,
            str_of(case, "workingDirectory")?,
            "{label}"
        );
        assert_eq!(Some(spec.timeout_ms), case["timeout"].as_u64(), "{label}");
        assert_eq!(spec.env, string_map(&case["env"])?, "{label}");
    }
    Ok(())
}

#[test]
fn explicit_empty_root_is_kept_while_blank_env_root_falls_back() {
    assert_eq!(resolve_root(Some(""), Some("/srv"), "/home/op"), "");
    assert_eq!(
        resolve_root(None, Some("   "), "/home/op"),
        "/home/op/.scarlettcode/web/sandboxes"
    );
}

#[test]
fn per_session_env_points_tmpdir_inside_the_session() {
    let host = BTreeMap::from([("HOME".to_owned(), "/home/op".to_owned())]);
    let (tmpdir, env) = scarlett_session_env(&host, "/srv/isolated", "sess-9");
    assert_eq!(tmpdir, "/srv/isolated/sess-9/.tmp");
    assert_eq!(env["TMPDIR"], "/srv/isolated/sess-9/.tmp");
    assert_eq!(env["HOME"], "/home/op");

    let sandbox = LocalFactorySandbox::new(
        "/srv/isolated",
        SandboxEnv::PerSession(Box::new(move |id| {
            scarlett_session_env(&host, "/srv/isolated", id).1
        })),
    );
    let spec = sandbox.create("sess-9");
    assert_eq!(spec.env["TMPDIR"], "/srv/isolated/sess-9/.tmp");
}

fn gone_input(input: &Value) -> ProviderError<'_> {
    match input {
        Value::Object(map) => ProviderError {
            status: map.get("status").and_then(Value::as_i64),
            code: map.get("code").and_then(Value::as_str),
        },
        _ => ProviderError {
            status: None,
            code: None,
        },
    }
}

#[test]
fn sandbox_gone_matches_original_classification() -> TestResult {
    let retirement = fixture("retirement.yaml")?;
    for case in items(&retirement["gone"])? {
        let expected = case["expected"].as_bool().ok_or("expected bool")?;
        assert_eq!(
            is_sandbox_gone_error(gone_input(&case["input"])),
            expected,
            "input {}",
            case["input"]
        );
    }
    Ok(())
}

#[test]
fn bounded_error_matches_original_units() -> TestResult {
    let retirement = fixture("retirement.yaml")?;
    for case in items(&retirement["bounded"])? {
        let input = str_of(case, "input")?;
        let expected: Vec<u16> = items(&case["expectedUtf16"])?
            .iter()
            .map(|unit| {
                let raw = unit.as_u64().ok_or("unit")?;
                Ok(u16::try_from(raw)?)
            })
            .collect::<Result<_, Box<dyn Error>>>()?;
        let units: Vec<u16> = input.encode_utf16().collect();
        let actual = bounded_error_utf16(&units);
        assert_eq!(actual, expected, "input length {}", units.len());
    }
    Ok(())
}

#[test]
fn bounded_error_string_form_matches_original_units() -> TestResult {
    let retirement = fixture("retirement.yaml")?;
    for case in items(&retirement["bounded"])? {
        let input = str_of(case, "input")?;
        let expected: Vec<u16> = items(&case["expectedUtf16"])?
            .iter()
            .map(|unit| {
                let raw = unit.as_u64().ok_or("unit")?;
                Ok(u16::try_from(raw)?)
            })
            .collect::<Result<_, Box<dyn Error>>>()?;
        assert_eq!(
            bounded_error(input),
            String::from_utf16_lossy(&expected),
            "input {input:?}"
        );
    }
    Ok(())
}

#[test]
fn six_hundred_emoji_are_under_the_unit_limit_and_kept_whole() {
    let emoji = "😀".repeat(600);
    assert_eq!(emoji.len(), 2400);
    assert_eq!(bounded_error(&emoji), emoji);
}

#[test]
fn bounded_error_string_form_keeps_short_details_and_stays_valid_utf8() {
    assert_eq!(bounded_error("short detail"), "short detail");
    let long = format!("{}😀{}", "a".repeat(199), "b".repeat(2_000));
    let shortened = bounded_error(&long);
    assert!(shortened.starts_with(&"a".repeat(199)));
    assert!(shortened.ends_with(&"b".repeat(1_797)));
}

#[test]
fn local_command_matches_original_vectors() -> TestResult {
    use scarlett_runtime::workspace_sandbox::local_command::{CommandOptions, execute};
    use scarlett_runtime::workspace_sandbox::local_sandbox::LocalSandboxSpec;

    let host_path = std::env::var("PATH").ok();
    // The vectors come from a host whose /bin/sh is bash. Debian and Ubuntu use
    // dash, which words a missing command differently.
    let dash = std::fs::canonicalize("/bin/sh")?.ends_with("dash");
    for case in items(&fixture("local_command.yaml")?)? {
        let name = str_of(case, "name")?;
        let command = str_of(case, "command")?;
        let owned_args: Vec<String> = items(&case["args"])?
            .iter()
            .map(|arg| arg.as_str().unwrap_or_default().to_owned())
            .collect();
        let args: Vec<&str> = owned_args.iter().map(String::as_str).collect();
        let spec = LocalSandboxSpec {
            id: "tests/workspace_sandbox/fixtures".to_owned(),
            working_directory: "/".to_owned(),
            timeout_ms: 30_000,
            env: BTreeMap::from([("SANDBOX".to_owned(), "yes".to_owned())]),
        };
        let options = CommandOptions {
            cwd: case["opts"]["cwd"].as_str(),
            env: None,
            timeout_ms: case["opts"]["timeoutMs"].as_u64(),
        };
        let expected = &case["result"];
        if expected.get("threw").is_some() {
            assert!(
                execute(host_path.as_deref(), &spec, command, &args, options).is_err(),
                "{name}: original rejects the call"
            );
            continue;
        }
        let result = execute(host_path.as_deref(), &spec, command, &args, options)?;
        assert_eq!(result.command, str_of(expected, "command")?, "{name}");
        assert_eq!(
            i64::from(result.exit_code),
            expected["exitCode"].as_i64().ok_or("exitCode")?,
            "{name}"
        );
        assert_eq!(
            result.success,
            expected["success"].as_bool().ok_or("success")?,
            "{name}"
        );
        assert_eq!(
            result.killed,
            expected["killed"].as_bool().ok_or("killed")?,
            "{name}"
        );
        assert_eq!(
            result.timed_out,
            expected["timedOut"].as_bool().ok_or("timedOut")?,
            "{name}"
        );
        let mut stderr = str_of(expected, "stderr")?.to_owned();
        if dash {
            stderr = stderr
                .replace("/bin/sh: line 1: ", "/bin/sh: 1: ")
                .replace(": command not found\n", ": not found\n");
        }
        assert_eq!(result.stderr, stderr, "{name}");
        assert_eq!(
            result.stdout_truncated,
            expected["stdoutTruncated"]
                .as_bool()
                .ok_or("stdoutTruncated")?,
            "{name}"
        );
        assert_eq!(
            result.stderr_truncated,
            expected["stderrTruncated"]
                .as_bool()
                .ok_or("stderrTruncated")?,
            "{name}"
        );
        assert_eq!(
            result.stdout_dropped_bytes as u64,
            expected["stdoutDroppedBytes"]
                .as_u64()
                .ok_or("stdoutDroppedBytes")?,
            "{name}"
        );
        assert_eq!(
            result.stderr_dropped_bytes as u64,
            expected["stderrDroppedBytes"]
                .as_u64()
                .ok_or("stderrDroppedBytes")?,
            "{name}"
        );
        match &expected["stdout"] {
            Value::Object(summary) => {
                let bytes = result.stdout.len() as u64;
                assert_eq!(Some(bytes), summary["bytes"].as_u64(), "{name}");
                assert_eq!(
                    Some(result.stdout.chars().count() as u64),
                    summary["chars"].as_u64(),
                    "{name}"
                );
                assert!(
                    result
                        .stdout
                        .starts_with(str_of(&expected["stdout"], "head")?),
                    "{name}"
                );
                assert!(
                    result
                        .stdout
                        .ends_with(str_of(&expected["stdout"], "tail")?),
                    "{name}"
                );
            }
            _ => assert_eq!(result.stdout, str_of(expected, "stdout")?, "{name}"),
        }
    }
    Ok(())
}
