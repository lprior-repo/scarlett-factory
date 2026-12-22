use std::collections::BTreeMap;
use std::env;
use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream, ToSocketAddrs};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitCode, Stdio};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, bail, ensure};
use rustix::process::{Pid, Signal, kill_process_group};
use serde_json::{Map, Value, json};

const OUTPUT_NAME: &str = "factory-scarlett-listing.json";
const ENCRYPTION_KEY: &str = "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=";

fn free_port() -> Result<u16> {
    let listener = TcpListener::bind(("127.0.0.1", 0)).context("bind ephemeral port")?;
    Ok(listener.local_addr()?.port())
}

fn make_temp_dir(prefix: &str) -> Result<PathBuf> {
    let base = env::var_os("TMPDIR")
        .map(PathBuf::from)
        .unwrap_or_else(env::temp_dir);
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let pid = std::process::id();
    for attempt in 0..64u32 {
        let candidate = base.join(format!("{prefix}-{pid}-{stamp}-{attempt}"));
        if fs::create_dir(&candidate).is_ok() {
            return Ok(candidate);
        }
    }
    bail!("failed to create temporary directory")
}

fn run_cmd(program: &str, args: &[&str]) -> Result<String> {
    let output = Command::new(program)
        .args(args)
        .output()
        .with_context(|| format!("spawn {program}"))?;
    ensure!(
        output.status.success(),
        "{program} failed: {}",
        if output.stderr.is_empty() {
            String::from_utf8_lossy(&output.stdout).into_owned()
        } else {
            String::from_utf8_lossy(&output.stderr).into_owned()
        }
    );
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

struct PostgresLab {
    root: PathBuf,
    pgdata: PathBuf,
    server: Option<Child>,
}

impl Drop for PostgresLab {
    fn drop(&mut self) {
        if let Some(mut child) = self.server.take() {
            if let Ok(raw) = i32::try_from(child.id())
                && let Some(pid) = Pid::from_raw(raw)
            {
                let _ = kill_process_group(pid, Signal::TERM);
            }
            let _ = child.wait();
        }
        let _ = Command::new("pg_ctl")
            .arg("-D")
            .arg(&self.pgdata)
            .args(["-w", "stop", "-m", "fast"])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
        let _ = fs::remove_dir_all(&self.root);
    }
}

fn parse_http_base(base: &str) -> Result<(String, u16)> {
    let trimmed = base.trim_end_matches('/');
    let rest = trimmed
        .strip_prefix("http://")
        .with_context(|| format!("unsupported base url: {base}"))?;
    match rest.rsplit_once(':') {
        Some((host, port)) => Ok((host.to_owned(), port.parse()?)),
        None => Ok((rest.to_owned(), 80)),
    }
}

fn http_get(host: &str, port: u16, path: &str, timeout: Duration) -> Result<(u16, Vec<u8>)> {
    let addr = (host, port)
        .to_socket_addrs()
        .with_context(|| format!("resolve {host}:{port}"))?
        .next()
        .context("no resolved address")?;
    let mut stream = TcpStream::connect_timeout(&addr, timeout)?;
    stream.set_read_timeout(Some(timeout))?;
    stream.set_write_timeout(Some(timeout))?;
    write!(
        stream,
        "GET {path} HTTP/1.1\r\nHost: {host}:{port}\r\nAccept: application/json\r\nConnection: close\r\n\r\n"
    )?;
    stream.flush()?;
    let mut reader = BufReader::new(stream);
    let mut status_line = String::new();
    let n = reader.read_line(&mut status_line)?;
    ensure!(n > 0, "empty http response for {path}");
    let status: u16 = status_line
        .split_whitespace()
        .nth(1)
        .context("missing http status")?
        .parse()?;
    let mut headers = BTreeMap::new();
    loop {
        let mut line = String::new();
        let read = reader.read_line(&mut line)?;
        if read == 0 || line == "\r\n" || line == "\n" {
            break;
        }
        if let Some((k, v)) = line.split_once(':') {
            headers.insert(k.trim().to_ascii_lowercase(), v.trim().to_owned());
        }
    }
    let chunked = headers
        .get("transfer-encoding")
        .is_some_and(|v| v.to_ascii_lowercase().contains("chunked"));
    if chunked {
        let mut out = Vec::new();
        loop {
            let mut size_line = String::new();
            if reader.read_line(&mut size_line)? == 0 {
                break;
            }
            let hex = size_line.trim().split(';').next().unwrap_or("").trim();
            let size = usize::from_str_radix(hex, 16)?;
            if size == 0 {
                break;
            }
            let mut chunk = vec![0u8; size];
            reader.read_exact(&mut chunk)?;
            out.extend_from_slice(&chunk);
            let mut crlf = [0u8; 2];
            reader.read_exact(&mut crlf)?;
        }
        return Ok((status, out));
    }
    if let Some(len) = headers.get("content-length") {
        let length: usize = len.parse()?;
        let mut buf = vec![0u8; length];
        reader.read_exact(&mut buf)?;
        return Ok((status, buf));
    }
    let mut buf = Vec::new();
    reader.read_to_end(&mut buf)?;
    Ok((status, buf))
}

fn project_tools(raw: &Value) -> Vec<Value> {
    let mut out = Vec::new();
    if let Some(arr) = raw.as_array() {
        for item in arr {
            if let Some(id) = item.get("id").and_then(Value::as_str) {
                let mut entry = Map::new();
                entry.insert("id".to_owned(), Value::String(id.to_owned()));
                if let Some(desc) = item.get("description") {
                    entry.insert("description".to_owned(), desc.clone());
                }
                if let Some(input) = item.get("inputSchema") {
                    entry.insert("inputSchema".to_owned(), input.clone());
                }
                if let Some(output) = item.get("outputSchema") {
                    entry.insert("outputSchema".to_owned(), output.clone());
                }
                out.push(Value::Object(entry));
            }
        }
    } else if let Some(obj) = raw.as_object() {
        for (key, item) in obj {
            let id = item
                .get("id")
                .and_then(Value::as_str)
                .unwrap_or(key.as_str());
            let mut entry = Map::new();
            entry.insert("id".to_owned(), Value::String(id.to_owned()));
            if let Some(desc) = item.get("description") {
                entry.insert("description".to_owned(), desc.clone());
            }
            if let Some(input) = item.get("inputSchema") {
                entry.insert("inputSchema".to_owned(), input.clone());
            }
            if let Some(output) = item.get("outputSchema") {
                entry.insert("outputSchema".to_owned(), output.clone());
            }
            out.push(Value::Object(entry));
        }
    }
    out
}

fn project_workflows(raw: &Value) -> Vec<Value> {
    let mut out = Vec::new();
    if let Some(arr) = raw.as_array() {
        for item in arr {
            if let Some(id) = item.get("id").and_then(Value::as_str) {
                out.push(json!({ "id": id }));
            }
        }
    } else if let Some(obj) = raw.as_object() {
        for (key, item) in obj {
            let id = item
                .get("id")
                .and_then(Value::as_str)
                .unwrap_or(key.as_str());
            out.push(json!({ "id": id }));
        }
    }
    out
}

fn query_live_listing(host: &str, port: u16) -> Result<String> {
    let timeout = Duration::from_secs(10);
    let (tools_status, tools_bytes) = http_get(host, port, "/api/tools", timeout)?;
    ensure!(
        (200..300).contains(&tools_status),
        "GET /api/tools returned {tools_status}"
    );
    let tools_raw: Value = serde_json::from_slice(&tools_bytes).context("parse /api/tools")?;

    let (wf_status, wf_bytes) = http_get(host, port, "/api/workflows", timeout)?;
    ensure!(
        (200..300).contains(&wf_status),
        "GET /api/workflows returned {wf_status}"
    );
    let wf_raw: Value = serde_json::from_slice(&wf_bytes).context("parse /api/workflows")?;

    let listing = json!({
        "list-available-tools": {
            "tools": project_tools(&tools_raw),
        },
        "list-available-workflows": {
            "workflows": project_workflows(&wf_raw),
        },
        "list-available-classifiers": {
            "classifiers": [],
        },
    });
    Ok(format!("{}\n", serde_json::to_string_pretty(&listing)?))
}

fn generate_from_native_binary(binary: &Path) -> Result<String> {
    let binary = binary
        .canonicalize()
        .with_context(|| format!("resolve native binary {}", binary.display()))?;
    let pg_port = free_port()?;
    let http_port = free_port()?;
    let root = make_temp_dir("scarlett-listing")?;
    let pgdata = root.join("pgdata");
    let home = root.join("home");
    let socket = root.join("sock");
    let pg_log = root.join("pg.log");
    let app_log = root.join("native.log");
    fs::create_dir_all(&home)?;
    fs::create_dir_all(&socket)?;
    let mut lab = PostgresLab {
        root: root.clone(),
        pgdata: pgdata.clone(),
        server: None,
    };
    let pgdata_str = pgdata.display().to_string();
    let pg_log_str = pg_log.display().to_string();
    let pg_opts = format!("-h 127.0.0.1 -p {pg_port} -k {}", socket.display());
    run_cmd(
        "initdb",
        &["-D", &pgdata_str, "--auth=trust", "--username=factory"],
    )?;
    run_cmd(
        "pg_ctl",
        &[
            "-D",
            &pgdata_str,
            "-w",
            "-t",
            "20",
            "-o",
            &pg_opts,
            "-l",
            &pg_log_str,
            "start",
        ],
    )?;
    let pg_port_str = pg_port.to_string();
    run_cmd(
        "createdb",
        &[
            "-h",
            "127.0.0.1",
            "-p",
            &pg_port_str,
            "-U",
            "factory",
            "scarlett_listing",
        ],
    )?;
    let db_url = format!("postgres://factory:factory@127.0.0.1:{pg_port}/scarlett_listing");
    let log_file = fs::File::create(&app_log)?;
    let log_err = log_file.try_clone()?;
    let mut cmd = Command::new(&binary);
    cmd.env_clear()
        .env("PATH", "/nonexistent")
        .env("HOME", &home)
        .env("DATABASE_URL", &db_url)
        .env("SCARLETT_PARITY_DISPOSABLE_DB", "yes")
        .env("SCARLETT_PARITY_NATIVE_ONLY", "yes")
        .env("SCARLETT_TELEMETRY_DISABLED", "1")
        .env("FACTORY_CREDENTIAL_ENCRYPTION_KEY", ENCRYPTION_KEY)
        .env("FACTORY_STATE_SECRET", "oracle-local-only")
        .env("SCARLETT_AUTO_REFRESH_PROVIDERS", "false")
        .env("PORT", http_port.to_string())
        .stdin(Stdio::null())
        .stdout(Stdio::from(log_file))
        .stderr(Stdio::from(log_err))
        .process_group(0);
    let mut child = cmd
        .spawn()
        .with_context(|| format!("spawn {}", binary.display()))?;
    let deadline = Instant::now() + Duration::from_secs(60);
    let mut ready = false;
    while Instant::now() < deadline {
        if let Ok((status, _)) = http_get("127.0.0.1", http_port, "/health", Duration::from_secs(1))
            && (200..300).contains(&status)
        {
            ready = true;
            break;
        }
        if let Some(status) = child.try_wait()? {
            let log = fs::read_to_string(&app_log).unwrap_or_default();
            bail!("native server exited early ({status}):\n{log}");
        }
        thread::sleep(Duration::from_millis(150));
    }
    lab.server = Some(child);
    if !ready {
        let log = fs::read_to_string(&app_log).unwrap_or_default();
        bail!("native server did not become ready:\n{log}");
    }
    query_live_listing("127.0.0.1", http_port)
}

fn validate_existing_listing(out_path: &Path) -> Result<String> {
    let raw =
        fs::read_to_string(out_path).with_context(|| format!("read {}", out_path.display()))?;
    let value: Value =
        serde_json::from_str(&raw).with_context(|| format!("parse {}", out_path.display()))?;
    ensure!(
        value
            .pointer("/list-available-tools/tools")
            .and_then(Value::as_array)
            .is_some(),
        "missing list-available-tools.tools array in {}",
        out_path.display()
    );
    ensure!(
        value
            .pointer("/list-available-workflows/workflows")
            .and_then(Value::as_array)
            .is_some(),
        "missing list-available-workflows.workflows array in {}",
        out_path.display()
    );
    ensure!(
        value
            .pointer("/list-available-classifiers/classifiers")
            .and_then(Value::as_array)
            .is_some(),
        "missing list-available-classifiers.classifiers array in {}",
        out_path.display()
    );
    Ok(format!("{}\n", serde_json::to_string_pretty(&value)?))
}

fn usage() -> ExitCode {
    eprintln!(
        "usage: generate-scarlett-listing [--native-binary <bin> | --base <url> | --lab <lab-dir>] [--parity-dir <dir>] [--out <path>] [--check]"
    );
    ExitCode::from(2)
}

fn main() -> ExitCode {
    let mut lab: Option<PathBuf> = None;
    let mut native_binary: Option<PathBuf> = None;
    let mut base: Option<String> = None;
    let mut parity = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../parity");
    let mut out_override: Option<PathBuf> = None;
    let mut check = false;

    let mut args = env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--lab" => match args.next() {
                Some(dir) => lab = Some(PathBuf::from(dir)),
                None => return usage(),
            },
            "--native-binary" => match args.next() {
                Some(bin) => native_binary = Some(PathBuf::from(bin)),
                None => return usage(),
            },
            "--base" => match args.next() {
                Some(url) => base = Some(url),
                None => return usage(),
            },
            "--parity-dir" => match args.next() {
                Some(dir) => parity = PathBuf::from(dir),
                None => return usage(),
            },
            "--out" => match args.next() {
                Some(path) => out_override = Some(PathBuf::from(path)),
                None => return usage(),
            },
            "--check" => check = true,
            _ => return usage(),
        }
    }

    if lab.is_none() && native_binary.is_none() && base.is_none() {
        return usage();
    }

    let out_path = out_override.unwrap_or_else(|| parity.join(OUTPUT_NAME));
    let generated = if let Some(bin) = native_binary {
        generate_from_native_binary(&bin)
    } else if let Some(url) = base {
        parse_http_base(&url).and_then(|(host, port)| query_live_listing(&host, port))
    } else {
        if let Some(lab_dir) = lab
            && !lab_dir.is_dir()
        {
            eprintln!("lab directory does not exist: {}", lab_dir.display());
            return ExitCode::from(2);
        }
        validate_existing_listing(&out_path)
    };

    let content = match generated {
        Ok(content) => content,
        Err(error) => {
            eprintln!("{error:#}");
            return ExitCode::from(2);
        }
    };

    if check {
        if fs::read_to_string(&out_path).ok().as_deref() != Some(content.as_str()) {
            eprintln!(
                "{} drifted from the generated listing; regenerate with generate-scarlett-listing",
                out_path.display()
            );
            return ExitCode::from(1);
        }
        return ExitCode::SUCCESS;
    }

    match fs::write(&out_path, content) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("{}: {error}", out_path.display());
            ExitCode::from(2)
        }
    }
}
