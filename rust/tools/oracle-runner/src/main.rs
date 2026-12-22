mod http;
mod json;
mod manifest;
mod runner;

use std::env;
use std::path::PathBuf;
use std::process::ExitCode;

use crate::manifest::OracleManifest;
use crate::runner::{RunOptions, format_execution_plan, run_oracle};

fn main() -> ExitCode {
    match run_cli(env::args().skip(1).collect()) {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("{err}");
            ExitCode::from(2)
        }
    }
}

fn usage() -> &'static str {
    "usage: oracle-runner [--manifest PATH] <command> [args]\n\
     commands:\n\
       list\n\
       check-manifest\n\
       describe <oracle-id>\n\
       plan <oracle-id> <app-dir> <binary-path> [--parity-dir DIR]\n\
       run <oracle-id> <app-dir> <binary-path> [--parity-dir DIR] [--lab-dir DIR] [--inner]"
}

fn run_cli(args: Vec<String>) -> Result<(), String> {
    let mut idx = 0;
    let mut manifest_path: Option<PathBuf> = None;

    while idx < args.len() {
        if args[idx] == "--manifest" {
            let next = args
                .get(idx + 1)
                .ok_or_else(|| "missing value for --manifest".to_string())?;
            manifest_path = Some(PathBuf::from(next));
            idx += 2;
        } else {
            break;
        }
    }

    let manifest = match manifest_path {
        Some(path) => OracleManifest::load_from_path(&path)?,
        None => OracleManifest::embedded()?,
    };

    let cmd = args
        .get(idx)
        .map(String::as_str)
        .ok_or_else(|| usage().to_string())?;
    idx += 1;

    match cmd {
        "list" => {
            for spec in manifest.all() {
                println!(
                    "{}\t{}\t{}\t{}",
                    spec.id, spec.mode, spec.target, spec.legacy_script
                );
            }
            Ok(())
        }
        "check-manifest" => {
            manifest.validate()?;
            println!("ok: {} oracles validated", manifest.all().len());
            Ok(())
        }
        "describe" => {
            let id = args
                .get(idx)
                .ok_or_else(|| "describe requires <oracle-id>".to_string())?;
            let spec = manifest.resolve_effective(id)?;
            println!("id: {}", spec.id);
            println!("legacy_script: {}", spec.legacy_script);
            println!("mode: {}", spec.mode);
            println!("target: {}", spec.target);
            println!("db_name: {}", spec.db_name);
            if let Some(port) = spec.app_port {
                println!("app_port: {port}");
            }
            println!("fixtures: {}", spec.fixtures.join(","));
            println!("headers: {}", spec.headers.join(","));
            println!("flags: {}", spec.flags.join(","));
            println!("required_tools: {}", spec.required_tools.join(","));
            for (k, v) in &spec.env_vars {
                println!("env: {k}={v}");
            }
            Ok(())
        }
        "plan" => {
            let (id, opts) = parse_run_args(&args[idx..])?;
            let spec = manifest.resolve_effective(&id)?;
            let lab_dir = opts
                .lab_dir
                .clone()
                .unwrap_or_else(|| PathBuf::from("/tmp/oracle-plan-preview"));
            print!("{}", format_execution_plan(&spec, &opts, &lab_dir));
            Ok(())
        }
        "run" => {
            let (id, opts) = parse_run_args(&args[idx..])?;
            run_oracle(&manifest, &id, &opts)
        }
        "-h" | "--help" | "help" => {
            println!("{}", usage());
            Ok(())
        }
        other => Err(format!("unknown command '{other}'\n{}", usage())),
    }
}

fn parse_run_args(args: &[String]) -> Result<(String, RunOptions), String> {
    if args.len() < 3 {
        return Err(usage().to_string());
    }
    let id = args[0].clone();
    let app_dir = PathBuf::from(&args[1]);
    let binary_path = PathBuf::from(&args[2]);
    let mut parity_dir = PathBuf::from("rust/parity");
    let mut lab_dir = None;
    let mut inner = false;

    let mut i = 3;
    while i < args.len() {
        match args[i].as_str() {
            "--parity-dir" => {
                let val = args
                    .get(i + 1)
                    .ok_or_else(|| "missing value for --parity-dir".to_string())?;
                parity_dir = PathBuf::from(val);
                i += 2;
            }
            "--lab-dir" => {
                let val = args
                    .get(i + 1)
                    .ok_or_else(|| "missing value for --lab-dir".to_string())?;
                lab_dir = Some(PathBuf::from(val));
                i += 2;
            }
            "--inner" => {
                inner = true;
                i += 1;
            }
            other => return Err(format!("unknown option '{other}'")),
        }
    }

    Ok((
        id,
        RunOptions {
            app_dir,
            binary_path,
            parity_dir,
            inner,
            lab_dir,
        },
    ))
}

#[cfg(test)]
#[allow(clippy::expect_used)]
mod tests {
    use std::collections::BTreeMap;
    use std::fs;
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::os::unix::fs::PermissionsExt;
    use std::path::PathBuf;
    use std::thread;
    use std::time::{Duration, SystemTime, UNIX_EPOCH};

    use crate::http::{
        HttpRequestSpec, filter_headers, format_recorded_response, parse_http_response,
        send_request, wait_for_health,
    };
    use crate::json::{canonicalize_jsonl, parse_json};
    use crate::manifest::{OracleManifest, OracleMode, PgEndpoint};
    use crate::runner::{
        RunOptions, build_bwrap_args, build_native_env, build_original_env, check_executable,
        check_no_runtime_env_files, compare_jsonl_streams,
    };

    fn unique_temp_dir(label: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let dir = std::env::temp_dir().join(format!(
            "oracle-runner-test-{label}-{}-{nanos}",
            std::process::id()
        ));
        fs::create_dir_all(&dir).expect("create temp dir");
        dir
    }

    #[test]
    fn embedded_manifest_loads_all_42_oracles() {
        let manifest = OracleManifest::embedded().expect("embedded manifest should parse");
        assert_eq!(manifest.all().len(), 42);
        for spec in manifest.all() {
            assert!(
                !spec
                    .required_tools
                    .iter()
                    .any(|t| matches!(t.as_str(), "bash" | "sh" | "node" | "npm")),
                "oracle {} must not require bash/sh/node/npm",
                spec.id
            );
            assert!(
                spec.legacy_script.starts_with("rust/parity/run-factory-"),
                "unexpected legacy script path: {}",
                spec.legacy_script
            );
        }
    }

    #[test]
    fn delegate_oracles_resolve_to_targets() {
        let manifest = OracleManifest::embedded().expect("manifest");

        let attn = manifest
            .resolve_effective("factory-attention-gate-http-oracle")
            .expect("resolve attention gate");
        assert_eq!(attn.mode, OracleMode::HttpParity);
        assert_eq!(attn.app_port, Some(4127));
        assert!(
            attn.fixtures
                .contains(&"factory-attention-gate-inputs.jsonl".to_string())
        );
        assert!(attn.has_flag("rsync_app_copy"));

        let stream_mem = manifest
            .resolve_effective("factory-scarlett-api-agent-stream-memory-http-oracle")
            .expect("resolve stream memory");
        assert_eq!(stream_mem.mode, OracleMode::HttpParity);
        assert_eq!(
            stream_mem
                .env_vars
                .get("STREAM_MEMORY_ORACLE")
                .map(String::as_str),
            Some("yes")
        );
        assert!(stream_mem.has_flag("stream_memory"));
    }

    #[test]
    fn test_binary_and_special_oracles_preserve_exact_parameters() {
        let manifest = OracleManifest::embedded().expect("manifest");

        let cred = manifest
            .get("factory-model-credential-reads-oracle")
            .expect("credential reads oracle");
        assert_eq!(cred.mode, OracleMode::TestBinary);
        assert_eq!(cred.target, "matches_installed_factory_credential_reads");
        assert_eq!(cred.db_name, "scarlett_credential_reads");
        assert_eq!(cred.pg_endpoint, PgEndpoint::Tcp(54339));

        let policy = manifest
            .get("factory-session-model-context-oracle")
            .expect("session policy oracle");
        assert_eq!(policy.mode, OracleMode::TestBinary);
        assert_eq!(policy.target, "replay_installed_postgres_policy");
        assert_eq!(policy.db_name, "scarlett_session_policy");

        let webhook = manifest
            .get("factory-webhook-ingress-comparison")
            .expect("webhook comparison");
        assert_eq!(webhook.mode, OracleMode::WebhookComparison);
        assert_eq!(webhook.pg_endpoint, PgEndpoint::UnixSocket);
        assert!(
            webhook
                .fixtures
                .contains(&"webhook-ingress-cases.txt".to_string())
        );
        assert!(
            webhook
                .fixtures
                .contains(&"webhook-ingress-gitlab-cases.txt".to_string())
        );

        let work_items = manifest
            .get("factory-work-item-routes-http-oracle")
            .expect("work item routes");
        assert_eq!(work_items.mode, OracleMode::RecorderParity);
        assert!(
            work_items
                .required_tools
                .contains(&"rust-anything".to_string())
        );

        let intake = manifest
            .get("factory-intake-catalog-http-oracle")
            .expect("intake catalog");
        assert_eq!(intake.app_port, Some(4129));
    }

    #[test]
    fn json_canonicalization_and_diffing() {
        let a = "{\"b\":1,\"a\":[true,null,\"hi\\n\"]}";
        let b = "{ \"a\" : [ true , null , \"hi\\n\" ] , \"b\" : 1 }";
        let parsed_a = parse_json(a).expect("parse a");
        let parsed_b = parse_json(b).expect("parse b");
        assert_eq!(
            parsed_a.to_canonical_string(),
            parsed_b.to_canonical_string()
        );
        assert_eq!(
            parsed_a.to_canonical_string(),
            "{\"a\":[true,null,\"hi\\n\"],\"b\":1}"
        );

        let lines = canonicalize_jsonl(&format!("{a}\n\n{b}\n")).expect("jsonl");
        assert_eq!(lines.len(), 2);
        assert_eq!(lines[0], lines[1]);

        compare_jsonl_streams(a, b).expect("equivalent streams must match");
        let err = compare_jsonl_streams(a, "{\"a\":1}").expect_err("mismatch must fail");
        assert!(err.contains("JSONL parity mismatch"));
    }

    #[test]
    fn http_chunked_head_and_header_filtering() {
        let raw_chunked = b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nTransfer-Encoding: chunked\r\nX-Ignored: 1\r\nAccess-Control-Allow-Origin: *\r\n\r\n7\r\n{\"ok\":1\r\n1\r\n}\r\n0\r\n\r\n";
        let resp = parse_http_response(raw_chunked, false).expect("parse chunked");
        assert_eq!(resp.status, 200);
        assert_eq!(resp.body, b"{\"ok\":1}");

        let allow = vec!["content-type".to_string(), "access-control-*".to_string()];
        let filtered = filter_headers(&resp.headers, &allow);
        assert_eq!(filtered.len(), 2);
        assert_eq!(
            filtered.get("content-type").map(String::as_str),
            Some("application/json")
        );
        assert_eq!(
            filtered
                .get("access-control-allow-origin")
                .map(String::as_str),
            Some("*")
        );

        let head_req = HttpRequestSpec {
            name: "head-check".to_string(),
            method: "HEAD".to_string(),
            path: "/health".to_string(),
            headers: BTreeMap::new(),
            body: None,
        };
        let recorded = format_recorded_response(&head_req, &resp, &allow);
        assert!(recorded.to_canonical_string().contains("\"body\":null"));
    }

    #[test]
    fn live_loopback_http_client_and_health_poll() {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback");
        let port = listener.local_addr().expect("local addr").port();

        let server = thread::spawn(move || {
            for _ in 0..2 {
                let (mut stream, _) = listener.accept().expect("accept");
                let mut buf = [0u8; 1024];
                let n = stream.read(&mut buf).expect("read");
                let req_str = String::from_utf8_lossy(&buf[..n]);
                if req_str.starts_with("GET /health") {
                    let reply = "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 11\r\n\r\n{\"ok\":true}";
                    stream.write_all(reply.as_bytes()).expect("write health");
                } else {
                    let reply = "HTTP/1.1 201 Created\r\nContent-Type: application/json\r\nVary: Origin\r\nContent-Length: 14\r\n\r\n{\"saved\":true}";
                    stream.write_all(reply.as_bytes()).expect("write api");
                }
            }
        });

        wait_for_health("127.0.0.1", port, Duration::from_secs(3)).expect("health ok");

        let spec = HttpRequestSpec::from_jsonl_line(
            "{\"name\":\"create\",\"method\":\"POST\",\"path\":\"/api/test\",\"headers\":{\"content-type\":\"application/json\"},\"body\":\"{\\\"x\\\":1}\"}",
        )
        .expect("parse req spec");
        let resp =
            send_request("127.0.0.1", port, &spec, Duration::from_secs(3)).expect("send request");
        assert_eq!(resp.status, 201);
        assert_eq!(resp.body, b"{\"saved\":true}");
        server.join().expect("server thread");
    }

    #[test]
    fn preflight_checks_and_bwrap_has_zero_shell_calls() {
        let tmp = unique_temp_dir("preflight");
        fs::write(tmp.join(".env.example"), "FOO=bar\n").expect("write env example");
        check_no_runtime_env_files(&tmp).expect(".env.example must be allowed");

        fs::write(tmp.join(".env.local"), "SECRET=1\n").expect("write env local");
        assert!(check_no_runtime_env_files(&tmp).is_err());

        let bin = tmp.join("dummy-bin");
        fs::write(&bin, b"#!/bin/true\n").expect("write dummy");
        fs::set_permissions(&bin, fs::Permissions::from_mode(0o644)).expect("chmod 644");
        assert!(check_executable(&bin).is_err());
        fs::set_permissions(&bin, fs::Permissions::from_mode(0o755)).expect("chmod 755");
        check_executable(&bin).expect("executable check");

        let manifest = OracleManifest::embedded().expect("manifest");
        let spec = manifest
            .resolve_effective("factory-webhooks-http-oracle")
            .expect("webhooks spec");
        let opts = RunOptions {
            app_dir: tmp.join("app"),
            binary_path: bin.clone(),
            parity_dir: tmp.join("parity"),
            inner: false,
            lab_dir: None,
        };
        let lab = tmp.join("lab");
        let bwrap_args = build_bwrap_args(&spec, &bin, &opts, &lab, "/usr/bin:/bin");
        assert!(
            !bwrap_args
                .iter()
                .any(|a| a.ends_with("/bash") || a == "bash" || a.ends_with("/sh") || a == "sh")
        );
        assert!(bwrap_args.iter().any(|a| a == "--inner"));

        let orig_env = build_original_env(&spec, &lab, "/usr/bin:/bin");
        let nat_env = build_native_env(&spec, &lab);
        assert_eq!(
            nat_env.get("PATH").map(String::as_str),
            Some("/nonexistent")
        );
        assert_eq!(
            nat_env
                .get("SCARLETT_PARITY_NATIVE_ONLY")
                .map(String::as_str),
            Some("yes")
        );
        assert!(!orig_env.contains_key("SCARLETT_PARITY_NATIVE_ONLY"));

        let _ = fs::remove_dir_all(&tmp);
    }
}
