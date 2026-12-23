use std::env;
use std::fs::{self, OpenOptions};
use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::thread;
use std::time::Duration;

use crate::util::{JsonValue, Result, SupportError, base64_encode, json_quote, parse_json};

const ALLOWED_PATHS: &[&str] = &[
    "/trusted-fixture.git/info/refs",
    "/trusted-fixture.git/git-upload-pack",
    "/trusted-fixture.git/git-receive-pack",
];

pub fn expected_basic_auth() -> String {
    format!("Basic {}", base64_encode(b"x-access-token:fixture-only"))
}

pub fn serve_stream<R: Read, W: Write>(lab_dir: &Path, reader: R, mut writer: W) -> Result<()> {
    let mut buf_reader = BufReader::new(reader);
    let mut request_line = String::new();
    if buf_reader.read_line(&mut request_line)? == 0 {
        return Ok(());
    }
    let mut parts = request_line.split_whitespace();
    let method = parts
        .next()
        .ok_or_else(|| SupportError::new(2, "missing HTTP method"))?
        .to_string();
    let target = parts
        .next()
        .ok_or_else(|| SupportError::new(2, "missing HTTP target"))?
        .to_string();
    let (path_info, query_string) = match target.split_once('?') {
        Some((p, q)) => (p.to_string(), q.to_string()),
        None => (target, String::new()),
    };
    if !ALLOWED_PATHS.contains(&path_info.as_str()) {
        return Err(SupportError::new(
            2,
            format!("disallowed git remote path: {path_info}"),
        ));
    }

    let mut content_type: Option<String> = None;
    let mut content_length: Option<String> = None;
    let mut auth = String::new();
    loop {
        let mut line = String::new();
        if buf_reader.read_line(&mut line)? == 0 {
            break;
        }
        let trimmed = line.trim_end_matches(['\r', '\n']);
        if trimmed.is_empty() {
            break;
        }
        if let Some((name, val)) = trimmed.split_once(':') {
            let lower = name.to_ascii_lowercase();
            let value = val.strip_prefix(' ').unwrap_or(val).to_string();
            match lower.as_str() {
                "content-type" => content_type = Some(value),
                "content-length" => content_length = Some(value),
                "authorization" => auth = value,
                _ => {}
            }
        }
    }

    if auth != expected_basic_auth() {
        writer.write_all(b"HTTP/1.1 401 Unauthorized\r\nConnection: close\r\n\r\n")?;
        writer.flush()?;
        return Ok(());
    }

    let mut req_log = OpenOptions::new()
        .create(true)
        .append(true)
        .open(lab_dir.join("requests"))?;
    writeln!(req_log, "{method} {path_info}")?;

    if lab_dir.join("pause-ls-remote").exists() && path_info == "/trusted-fixture.git/info/refs" {
        fs::write(lab_dir.join("ls-remote-started"), b"")?;
        let mut released = false;
        for _ in 0..600 {
            if lab_dir.join("release-ls-remote").exists() {
                released = true;
                break;
            }
            thread::sleep(Duration::from_millis(100));
        }
        if !released {
            writer.write_all(b"HTTP/1.1 504 Gateway Timeout\r\nConnection: close\r\n\r\n")?;
            writer.flush()?;
            return Ok(());
        }
    }

    let race_file = lab_dir.join("create-branch-on-receive-pack");
    if race_file.exists()
        && path_info == "/trusted-fixture.git/info/refs"
        && query_string == "service=git-receive-pack"
    {
        let content = fs::read_to_string(&race_file)?;
        let mut tokens = content.split_whitespace();
        if let (Some(branch), Some(revision)) = (tokens.next(), tokens.next()) {
            let status = Command::new("git")
                .arg("-C")
                .arg(lab_dir.join("trusted-fixture.git"))
                .args(["update-ref", &format!("refs/heads/{branch}"), revision, ""])
                .status()?;
            if !status.success() {
                return Err(SupportError::fail("git update-ref race failed"));
            }
            fs::rename(&race_file, lab_dir.join("branch-race-created"))?;
        }
    }

    writer.write_all(b"HTTP/1.1 200 OK\r\nConnection: close\r\n")?;
    writer.flush()?;

    let mut cmd = Command::new("git");
    cmd.arg("http-backend")
        .current_dir(lab_dir)
        .env("REQUEST_METHOD", &method)
        .env("PATH_INFO", &path_info)
        .env("QUERY_STRING", &query_string)
        .env("GIT_PROJECT_ROOT", lab_dir)
        .env("GIT_HTTP_EXPORT_ALL", "1")
        .env("REMOTE_USER", "fixture")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit());
    if let Some(ref ct) = content_type {
        cmd.env("CONTENT_TYPE", ct);
    }
    if let Some(ref cl) = content_length {
        cmd.env("CONTENT_LENGTH", cl);
    }

    let mut child = cmd.spawn()?;
    if let Some(mut stdin) = child.stdin.take() {
        let len_opt = content_length
            .as_deref()
            .and_then(|s| s.trim().parse::<u64>().ok());
        if let Some(len) = len_opt {
            let mut limited = buf_reader.take(len);
            let _ = io::copy(&mut limited, &mut stdin);
        } else if method != "GET" {
            // A bodyless GET on a persistent socket does not close its write half.
            let _ = io::copy(&mut buf_reader, &mut stdin);
        }
    }
    if let Some(mut stdout) = child.stdout.take() {
        io::copy(&mut stdout, &mut writer)?;
        writer.flush()?;
    }
    let status = child.wait()?;
    if !status.success() {
        return Err(SupportError::new(
            status.code().unwrap_or(1),
            "git http-backend failed",
        ));
    }
    Ok(())
}

pub fn serve_stdio(lab_dir: &Path) -> Result<()> {
    let stdin = io::stdin();
    let stdout = io::stdout();
    serve_stream(lab_dir, stdin.lock(), stdout.lock())
}

pub struct RemoteServerHandle {
    pub child: Child,
    pub remote_url: String,
    pub remote_port: u16,
    pub branch: String,
    pub file: String,
    pub tree: String,
    pub patch_args: String,
    pub publish_args: String,
}

pub fn start_remote(lab: &Path, tls_mode: Option<&str>) -> Result<RemoteServerHandle> {
    let tls_env = env::var("SCARLETT_REPLAY_GIT_TLS").ok();
    let tls = tls_mode
        .or(tls_env.as_deref())
        .filter(|s| !s.is_empty())
        .unwrap_or("no");

    let (scheme, listener) = match tls {
        "no" => (
            "http",
            "TCP-LISTEN:0,bind=127.0.0.1,reuseaddr,fork".to_string(),
        ),
        "yes" => {
            generate_tls_certs(lab)?;
            (
                "https",
                format!(
                    "OPENSSL-LISTEN:0,bind=127.0.0.1,reuseaddr,fork,cert={},key={},verify=0",
                    lab.join("server.crt").display(),
                    lab.join("server.key").display()
                ),
            )
        }
        _ => {
            return Err(SupportError::new(
                2,
                "SCARLETT_REPLAY_GIT_TLS must be yes or no.",
            ));
        }
    };

    let self_exe = env::current_exe()?;
    let exec_spec = format!(
        "EXEC:{} git-remote-serve --lab {}",
        self_exe.display(),
        lab.display()
    );
    let log_path = lab.join("remote.log");
    let log_err = fs::File::create(&log_path)?;
    let child = Command::new("socat")
        .args(["-d", "-d", &listener, &exec_spec])
        .current_dir(lab)
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("HOME", lab.join("pghome"))
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .stderr(Stdio::from(log_err))
        .spawn()?;

    let mut remote_port: Option<u16> = None;
    for _ in 0..100 {
        if let Ok(log) = fs::read_to_string(&log_path)
            && let Some(p) = parse_socat_listening_port(&log)
        {
            remote_port = Some(p);
            break;
        }
        thread::sleep(Duration::from_millis(50));
    }
    let Some(port) = remote_port else {
        if let Ok(log) = fs::read_to_string(&log_path) {
            eprint!("{log}");
        }
        return Err(SupportError::fail("failed to determine remote port"));
    };

    let remote_url = format!("{scheme}:\x2f\x2f127.0.0.1:{port}/trusted-fixture.git");
    if scheme == "https" {
        probe_tls_listener(port, Duration::from_secs(5))?;
    }

    let branch = "scarlett/verified".to_string();
    let file = "approved-tool-fixture/src/lib.rs".to_string();
    let worktree = lab.join("worktree");
    let restore_status = Command::new("git")
        .arg("-C")
        .arg(&worktree)
        .args(["restore", &file])
        .status()?;
    if !restore_status.success() {
        return Err(SupportError::fail("git restore failed"));
    }
    let target_file = worktree.join(&file);
    let original_src = fs::read_to_string(&target_file)?;
    let updated_src = original_src.replace("2 + 2, 4", "3 + 2, 5");
    fs::write(&target_file, updated_src)?;

    let diff_out = Command::new("git")
        .arg("-C")
        .arg(&worktree)
        .args(["diff", "-U1", "--", &file])
        .output()?;
    if !diff_out.status.success() {
        return Err(SupportError::fail("git diff failed"));
    }
    let patch_text = String::from_utf8_lossy(&diff_out.stdout).into_owned();
    fs::write(lab.join("change.patch"), &patch_text)?;

    let add_status = Command::new("git")
        .arg("-C")
        .arg(&worktree)
        .args(["add", &file])
        .status()?;
    if !add_status.success() {
        return Err(SupportError::fail("git add failed"));
    }
    let tree_out = Command::new("git")
        .arg("-C")
        .arg(&worktree)
        .arg("write-tree")
        .output()?;
    if !tree_out.status.success() {
        return Err(SupportError::fail("git write-tree failed"));
    }
    let tree = String::from_utf8_lossy(&tree_out.stdout).trim().to_string();
    fs::write(&target_file, "compile_error!(\"not the remote\");\n")?;

    let patch_args = format!("{{\"patch\":{}}}", json_quote(&patch_text));
    let publish_args = format!(
        "{{\"tree\":{},\"branch\":{},\"repository\":{},\"message\":\"Verify addition in fixture\"}}",
        json_quote(&tree),
        json_quote(&branch),
        json_quote(&remote_url)
    );

    Ok(RemoteServerHandle {
        child,
        remote_url,
        remote_port: port,
        branch,
        file,
        tree,
        patch_args,
        publish_args,
    })
}

fn generate_tls_certs(lab: &Path) -> Result<()> {
    let ca_key = lab.join("ca.key");
    let ca_crt = lab.join("ca.crt");
    let srv_key = lab.join("server.key");
    let srv_csr = lab.join("server.csr");
    let srv_ext = lab.join("server.ext");
    let srv_crt = lab.join("server.crt");

    let s1 = Command::new("openssl")
        .args(["req", "-x509", "-newkey", "rsa:2048", "-nodes", "-keyout"])
        .arg(&ca_key)
        .arg("-out")
        .arg(&ca_crt)
        .args([
            "-days",
            "1",
            "-subj",
            "/CN=Scarlett replay CA",
            "-addext",
            "basicConstraints=critical,CA:TRUE",
            "-addext",
            "keyUsage=critical,keyCertSign,cRLSign",
        ])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()?;
    if !s1.success() {
        return Err(SupportError::fail("openssl CA generation failed"));
    }

    let s2 = Command::new("openssl")
        .args(["req", "-newkey", "rsa:2048", "-nodes", "-keyout"])
        .arg(&srv_key)
        .arg("-out")
        .arg(&srv_csr)
        .args(["-subj", "/CN=localhost"])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()?;
    if !s2.success() {
        return Err(SupportError::fail("openssl CSR generation failed"));
    }

    fs::write(
        &srv_ext,
        "basicConstraints=critical,CA:FALSE\nkeyUsage=critical,digitalSignature,keyEncipherment\nextendedKeyUsage=serverAuth\nsubjectAltName=DNS:localhost,IP:127.0.0.1\n",
    )?;

    let s3 = Command::new("openssl")
        .args(["x509", "-req", "-in"])
        .arg(&srv_csr)
        .arg("-CA")
        .arg(&ca_crt)
        .arg("-CAkey")
        .arg(&ca_key)
        .args(["-CAcreateserial", "-out"])
        .arg(&srv_crt)
        .args(["-days", "1", "-extfile"])
        .arg(&srv_ext)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()?;
    if !s3.success() {
        return Err(SupportError::fail("openssl cert signing failed"));
    }

    fs::set_permissions(&ca_key, fs::Permissions::from_mode(0o600))?;
    fs::set_permissions(&srv_key, fs::Permissions::from_mode(0o600))?;
    Ok(())
}

pub fn parse_socat_listening_port(log: &str) -> Option<u16> {
    for line in log.lines() {
        if let Some(idx) = line.find("listening on ") {
            let tail = &line[idx..];
            if let Some((_, port_str)) = tail.rsplit_once("127.0.0.1:")
                && let Ok(port) = port_str.trim().parse::<u16>()
            {
                return Some(port);
            }
        }
    }
    None
}

fn probe_tls_listener(port: u16, timeout: Duration) -> Result<()> {
    let addr = SocketAddr::from(([127, 0, 0, 1], port));
    let mut stream = TcpStream::connect_timeout(&addr, timeout)?;
    stream.set_read_timeout(Some(timeout))?;
    stream.set_write_timeout(Some(timeout))?;
    let client_hello: [u8; 52] = [
        0x16, 0x03, 0x01, 0x00, 0x2f, 0x01, 0x00, 0x00, 0x2b, 0x03, 0x03, 0x00, 0x01, 0x02, 0x03,
        0x04, 0x05, 0x06, 0x07, 0x08, 0x09, 0x0a, 0x0b, 0x0c, 0x0d, 0x0e, 0x0f, 0x10, 0x11, 0x12,
        0x13, 0x14, 0x15, 0x16, 0x17, 0x18, 0x19, 0x1a, 0x1b, 0x1c, 0x1d, 0x1e, 0x1f, 0x00, 0x00,
        0x04, 0x00, 0x2f, 0xc0, 0x2f, 0x01, 0x00,
    ];
    stream.write_all(&client_hello)?;
    stream.flush()?;
    let mut resp = [0u8; 2];
    stream.read_exact(&mut resp)?;
    if (resp[0] == 0x16 || resp[0] == 0x15) && resp[1] == 0x03 {
        Ok(())
    } else {
        Err(SupportError::fail(format!(
            "expected TLS handshake response on 127.0.0.1:{port}, got {:02x} {:02x}",
            resp[0], resp[1]
        )))
    }
}

pub fn model_call(
    original_dir: &Path,
    fixtures_dir: &Path,
    index: usize,
    name: &str,
    args_json: &str,
) -> Result<()> {
    let src = original_dir.join("x1_turn_tool_call.jsonl");
    let dst = fixtures_dir.join(format!("x{index}.jsonl"));
    let parsed_args = parse_json(args_json)?;
    let compact_args = parsed_args.to_compact_string();
    let content = fs::read_to_string(&src)?;
    let mut out = String::new();
    for line in content.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let mut doc = parse_json(trimmed)?;
        let tool_call = doc
            .get_mut("response")
            .and_then(|v| v.get_mut("chunks"))
            .and_then(|v| v.get_index_mut(1))
            .and_then(|v| v.get_mut("choices"))
            .and_then(|v| v.get_index_mut(0))
            .and_then(|v| v.get_mut("delta"))
            .and_then(|v| v.get_mut("tool_calls"))
            .and_then(|v| v.get_index_mut(0))
            .ok_or_else(|| SupportError::fail("model_call fixture missing tool_calls[0] entry"))?;
        tool_call.insert("id", JsonValue::String(format!("fixture_{index}")));
        tool_call.insert(
            "function",
            JsonValue::Object(vec![
                ("name".to_string(), JsonValue::String(name.to_string())),
                (
                    "arguments".to_string(),
                    JsonValue::String(compact_args.clone()),
                ),
            ]),
        );
        out.push_str(&doc.to_compact_string());
        out.push('\n');
    }
    fs::create_dir_all(fixtures_dir)?;
    fs::write(&dst, out)?;
    Ok(())
}

pub fn publish_fixtures(
    original_dir: &Path,
    fixtures_dir: &Path,
    file: &str,
    patch_args: &str,
    cargo_args: &str,
    publish_args: &str,
    mode: &str,
) -> Result<()> {
    let read_args = format!("{{\"path\":{}}}", json_quote(file));
    model_call(
        original_dir,
        fixtures_dir,
        1,
        "factory_read_file",
        &read_args,
    )?;
    model_call(
        original_dir,
        fixtures_dir,
        2,
        "factory_apply_patch",
        patch_args,
    )?;
    if mode != "--unverified-publish" {
        model_call(original_dir, fixtures_dir, 3, "run_cargo_test", cargo_args)?;
    }
    model_call(
        original_dir,
        fixtures_dir,
        4,
        "factory_publish",
        publish_args,
    )?;
    let final_src = fs::read_to_string(original_dir.join("x2_turn_final_text.jsonl"))?;
    let mut x5_out = String::new();
    for line in final_src.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let mut doc = parse_json(trimmed)?;
        doc.remove("matchContains");
        x5_out.push_str(&doc.to_compact_string());
        x5_out.push('\n');
    }
    fs::write(fixtures_dir.join("x5.jsonl"), x5_out)?;
    Ok(())
}

pub fn verify_publish(
    lab: &Path,
    mirror_revision: &str,
    branch: &str,
    tree: &str,
    mode: &str,
) -> Result<()> {
    let mirror = lab.join("trusted-fixture.git");
    let secret_b64 = base64_encode(b"x-access-token:fixture-only");
    for path in [lab.join("events"), lab.join("before.json")] {
        let content = fs::read_to_string(&path)?;
        if content.contains("fixture-only") || content.contains(&secret_b64) {
            return Err(SupportError::fail(format!(
                "credential leaked into {}",
                path.display()
            )));
        }
    }

    let head = git_rev_parse(&mirror, "HEAD")?;
    if head != mirror_revision {
        return Err(SupportError::fail(format!(
            "mirror HEAD mismatch: got {head}, want {mirror_revision}"
        )));
    }
    let requests = fs::read_to_string(lab.join("requests"))?;
    if !requests
        .lines()
        .any(|l| l == "POST /trusted-fixture.git/git-upload-pack")
    {
        return Err(SupportError::fail("missing git-upload-pack request"));
    }

    if mode == "--deny-publish" {
        let refs_out = Command::new("git")
            .arg("-C")
            .arg(&mirror)
            .args(["for-each-ref", &format!("refs/heads/{branch}")])
            .output()?;
        if !refs_out.stdout.is_empty() {
            return Err(SupportError::fail(
                "branch was created under --deny-publish",
            ));
        }
        let receive_count = requests
            .lines()
            .filter(|l| l.contains("git-receive-pack"))
            .count();
        if receive_count != 0 {
            return Err(SupportError::fail(
                "unexpected git-receive-pack under --deny-publish",
            ));
        }
        return Ok(());
    }

    let branch_tree = git_rev_parse(&mirror, &format!("{branch}^{{tree}}"))?;
    if branch_tree != tree {
        return Err(SupportError::fail("branch tree mismatch"));
    }
    let branch_parent = git_rev_parse(&mirror, &format!("{branch}^"))?;
    if branch_parent != mirror_revision {
        return Err(SupportError::fail("branch parent mismatch"));
    }
    let receive_exact = requests
        .lines()
        .filter(|l| *l == "POST /trusted-fixture.git/git-receive-pack")
        .count();
    if receive_exact != 1 {
        return Err(SupportError::fail(format!(
            "expected 1 git-receive-pack, got {receive_exact}"
        )));
    }
    let commit = git_rev_parse(&mirror, branch)?;
    let before = fs::read_to_string(lab.join("before.json"))?;
    if !before.contains(&commit) {
        return Err(SupportError::fail(
            "before.json does not contain published commit",
        ));
    }
    Ok(())
}

fn git_rev_parse(repo: &Path, rev: &str) -> Result<String> {
    let out = Command::new("git")
        .arg("-C")
        .arg(repo)
        .args(["rev-parse", rev])
        .output()?;
    if !out.status.success() {
        return Err(SupportError::fail(format!("git rev-parse {rev} failed")));
    }
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
}

pub fn lab_path_or_cwd(lab: Option<&Path>) -> Result<PathBuf> {
    match lab {
        Some(p) => Ok(p.to_path_buf()),
        None => Ok(env::current_dir()?),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::util::TempDirGuard;

    #[test]
    fn serve_stream_rejects_unauthenticated_and_bad_path() {
        let dir = TempDirGuard::new("git-remote-test").unwrap();
        let req = b"GET /trusted-fixture.git/info/refs?service=git-upload-pack HTTP/1.1\r\nHost: localhost\r\n\r\n";
        let mut resp = Vec::new();
        serve_stream(dir.path(), &req[..], &mut resp).unwrap();
        assert_eq!(
            String::from_utf8_lossy(&resp),
            "HTTP/1.1 401 Unauthorized\r\nConnection: close\r\n\r\n"
        );

        let bad_req = b"GET /other.git/info/refs HTTP/1.1\r\n\r\n";
        let mut resp2 = Vec::new();
        let err = serve_stream(dir.path(), &bad_req[..], &mut resp2).unwrap_err();
        assert_eq!(err.code, 2);
    }

    #[test]
    fn parses_socat_listening_port() {
        let log = "2026/01/01 socat[1] N listening on AF=2 127.0.0.1:43210\n";
        assert_eq!(parse_socat_listening_port(log), Some(43210));
    }

    #[test]
    fn model_call_and_publish_fixtures_transform_json() {
        let dir = TempDirGuard::new("git-remote-json-test").unwrap();
        let orig = dir.path().join("orig");
        let out = dir.path().join("out");
        fs::create_dir_all(&orig).unwrap();

        let x1 = r#"{"match":{"model":"loopback-replay"},"response":{"kind":"stream","chunks":[{"choices":[{"delta":{"role":"assistant"}}]},{"choices":[{"delta":{"tool_calls":[{"index":0,"id":"old","type":"function","function":{"name":"old_fn","arguments":"{}"}}]}}]}]}}"#;
        let x2 = r#"{"match":{"model":"loopback-replay"},"matchContains":"drop-me","response":{"kind":"stream","chunks":[]}}"#;
        fs::write(orig.join("x1_turn_tool_call.jsonl"), format!("{x1}\n")).unwrap();
        fs::write(orig.join("x2_turn_final_text.jsonl"), format!("{x2}\n")).unwrap();

        publish_fixtures(
            &orig,
            &out,
            "src/lib.rs",
            r#"{"patch":"diff"}"#,
            r#"{"args":["test"]}"#,
            r#"{"branch":"b"}"#,
            "",
        )
        .unwrap();

        let x1_out = fs::read_to_string(out.join("x1.jsonl")).unwrap();
        assert!(x1_out.contains(r#""id":"fixture_1""#));
        assert!(x1_out.contains(r#""name":"factory_read_file""#));
        assert!(x1_out.contains(r#""arguments":"{\"path\":\"src/lib.rs\"}""#));

        let x5_out = fs::read_to_string(out.join("x5.jsonl")).unwrap();
        assert!(!x5_out.contains("matchContains"));
        assert!(x5_out.contains(r#""model":"loopback-replay""#));
    }

    #[test]
    fn probe_tls_listener_accepts_tls_handshake_record() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = thread::spawn(move || {
            if let Ok((mut stream, _)) = listener.accept() {
                let mut buf = [0u8; 64];
                let _ = stream.read(&mut buf);
                let _ = stream.write_all(&[0x16, 0x03, 0x03, 0x00, 0x00]);
            }
        });
        probe_tls_listener(port, Duration::from_secs(2)).unwrap();
        let _ = server.join();
    }
}
