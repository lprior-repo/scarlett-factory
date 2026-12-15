use std::collections::BTreeMap;
use std::env;
use std::fmt;
use std::fs::{self, File, OpenOptions};
use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::os::unix::fs::{FileTypeExt, PermissionsExt};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

#[derive(Debug)]
pub struct RunnerError {
    pub code: u8,
    pub message: String,
}

impl RunnerError {
    pub fn usage(msg: impl Into<String>) -> Self {
        Self {
            code: 2,
            message: msg.into(),
        }
    }

    pub fn fail(msg: impl Into<String>) -> Self {
        Self {
            code: 1,
            message: msg.into(),
        }
    }

    pub fn with_code(code: u8, msg: impl Into<String>) -> Self {
        Self {
            code,
            message: msg.into(),
        }
    }
}

impl fmt::Display for RunnerError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for RunnerError {}

impl From<io::Error> for RunnerError {
    fn from(err: io::Error) -> Self {
        Self::fail(err.to_string())
    }
}

pub type Result<T> = std::result::Result<T, RunnerError>;

pub fn env_non_empty(key: &str) -> Option<String> {
    env::var(key).ok().filter(|v| !v.is_empty())
}

pub fn require_env(key: &str) -> Result<String> {
    env_non_empty(key).ok_or_else(|| RunnerError::usage(format!("Set {key} before running.")))
}

pub fn home_dir() -> Result<PathBuf> {
    env_non_empty("HOME")
        .map(PathBuf::from)
        .ok_or_else(|| RunnerError::usage("HOME is not set."))
}

pub fn canonical_existing(path: &Path) -> Result<PathBuf> {
    fs::canonicalize(path)
        .map_err(|err| RunnerError::usage(format!("Cannot resolve {}: {err}", path.display())))
}

pub fn is_executable(path: &Path) -> bool {
    fs::metadata(path)
        .map(|m| m.is_file() && (m.permissions().mode() & 0o111) != 0)
        .unwrap_or(false)
}

pub fn is_socket(path: &Path) -> bool {
    fs::metadata(path)
        .map(|m| m.file_type().is_socket())
        .unwrap_or(false)
}

pub fn set_mode(path: &Path, mode: u32) -> Result<()> {
    let perms = fs::Permissions::from_mode(mode);
    fs::set_permissions(path, perms).map_err(|err| {
        RunnerError::fail(format!(
            "Failed to chmod {:o} {}: {err}",
            mode,
            path.display()
        ))
    })
}

pub fn find_in_path(tool: &str) -> Option<PathBuf> {
    let path_var = env::var_os("PATH")?;
    for dir in env::split_paths(&path_var) {
        let candidate = dir.join(tool);
        if is_executable(&candidate) {
            return Some(candidate);
        }
    }
    None
}

pub fn resolve_executable_arg(arg: &str, label: &str) -> Result<PathBuf> {
    if arg.contains('/') {
        let p = PathBuf::from(arg);
        let parent = p
            .parent()
            .ok_or_else(|| RunnerError::usage(format!("{label} has no parent dir: {arg}")))?;
        let name = p
            .file_name()
            .ok_or_else(|| RunnerError::usage(format!("{label} has no file name: {arg}")))?;
        let resolved_parent = canonical_existing(parent)?;
        let full = resolved_parent.join(name);
        if !is_executable(&full) {
            return Err(RunnerError::usage(format!(
                "{label} is not executable: {}",
                full.display()
            )));
        }
        Ok(full)
    } else {
        find_in_path(arg).ok_or_else(|| RunnerError::usage(format!("{label} was not found: {arg}")))
    }
}

pub fn require_tools(tools: &[&str]) -> Result<()> {
    for tool in tools {
        if find_in_path(tool).is_none() {
            return Err(RunnerError::usage(format!("Missing required tool: {tool}")));
        }
    }
    Ok(())
}

pub fn repo_root() -> Result<PathBuf> {
    if let Some(p) = env_non_empty("SCARLETT_PARITY_REPO") {
        return canonical_existing(Path::new(&p));
    }
    if let Ok(exe) = env::current_exe() {
        let mut cur = exe.parent().map(Path::to_path_buf);
        while let Some(dir) = cur {
            if dir.join("rust").join("parity").is_dir() {
                return Ok(dir);
            }
            cur = dir.parent().map(Path::to_path_buf);
        }
    }
    let cwd = env::current_dir()?;
    let mut cur = Some(cwd);
    while let Some(dir) = cur {
        if dir.join("rust").join("parity").is_dir() {
            return Ok(dir);
        }
        cur = dir.parent().map(Path::to_path_buf);
    }
    Err(RunnerError::usage(
        "Could not locate repository root; set SCARLETT_PARITY_REPO.",
    ))
}

pub fn unique_temp_dir(base: &Path, prefix: &str) -> Result<PathBuf> {
    fs::create_dir_all(base)?;
    let pid = std::process::id();
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    for _ in 0..1000 {
        let seq = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
        let candidate = base.join(format!("{prefix}.{pid}.{nanos}.{seq}"));
        match fs::create_dir(&candidate) {
            Ok(()) => {
                set_mode(&candidate, 0o700)?;
                return Ok(candidate);
            }
            Err(err) if err.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(err) => return Err(RunnerError::from(err)),
        }
    }
    Err(RunnerError::fail(format!(
        "Unable to allocate temporary directory under {}",
        base.display()
    )))
}

pub fn ensure_no_runtime_env_files(lab: &Path) -> Result<()> {
    for entry in fs::read_dir(lab)? {
        let entry = entry?;
        let name = entry.file_name();
        let name_str = name.to_string_lossy();
        if name_str.starts_with(".env") && name_str != ".env.example" {
            return Err(RunnerError::usage(format!(
                "Refusing runtime env file: {}",
                entry.path().display()
            )));
        }
    }
    Ok(())
}

pub fn ensure_loopback_only_netns() -> Result<()> {
    let content = fs::read_to_string("/proc/net/dev")?;
    for line in content.lines() {
        if line.contains('|') {
            continue;
        }
        if let Some((iface, _)) = line.split_once(':') {
            let trimmed = iface.trim();
            if !trimmed.is_empty() && trimmed != "lo" {
                return Err(RunnerError::usage(
                    "Run this parity command in a network namespace with only loopback.",
                ));
            }
        }
    }
    Ok(())
}

pub fn reexec_via_scratch_launcher(args: &[String]) -> Result<()> {
    if env_non_empty("TARGET_REAPER_RUN_ROOT").is_some() {
        return Ok(());
    }
    let launcher = env_non_empty("TARGET_REAPER_SCRATCH_LAUNCHER")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            home_dir()
                .unwrap_or_else(|_| PathBuf::from("/root"))
                .join(".local/bin/target-reaper-scratch")
        });
    let exe = env::current_exe()?;
    let mut cmd = Command::new(&launcher);
    cmd.arg("run").arg("--").arg(&exe).args(args);
    let err = cmd.exec();
    Err(RunnerError::fail(format!(
        "Failed to exec scratch launcher {}: {err}",
        launcher.display()
    )))
}

pub fn copy_dir_recursive(src: &Path, dst: &Path, excludes: &[&str]) -> Result<()> {
    fs::create_dir_all(dst)?;
    for entry in fs::read_dir(src)? {
        let entry = entry?;
        let name = entry.file_name();
        let name_str = name.to_string_lossy();
        if excludes.iter().any(|ex| *ex == name_str.as_ref()) {
            continue;
        }
        let src_path = entry.path();
        let dst_path = dst.join(&name);
        let meta = fs::symlink_metadata(&src_path)?;
        if meta.file_type().is_symlink() {
            let target = fs::read_link(&src_path)?;
            std::os::unix::fs::symlink(target, &dst_path)?;
        } else if meta.is_dir() {
            copy_dir_recursive(&src_path, &dst_path, excludes)?;
        } else if meta.is_file() {
            fs::copy(&src_path, &dst_path)?;
            fs::set_permissions(&dst_path, meta.permissions())?;
        }
    }
    Ok(())
}

pub fn tail_file(path: &Path, max_lines: usize) -> String {
    let Ok(content) = fs::read_to_string(path) else {
        return String::new();
    };
    let lines: Vec<&str> = content.lines().collect();
    let start = lines.len().saturating_sub(max_lines);
    lines[start..].join("\n")
}

pub fn run_status_logged(cmd: &mut Command, log_path: &Path) -> Result<i32> {
    let log_file = File::create(log_path)?;
    let err_file = log_file.try_clone()?;
    let status = cmd
        .stdout(Stdio::from(log_file))
        .stderr(Stdio::from(err_file))
        .status()?;
    Ok(status.code().unwrap_or(1))
}

pub fn kill_process_group(pid: u32, signal: &str) {
    let _ = Command::new("kill")
        .arg(signal)
        .arg(format!("-{pid}"))
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
}

pub struct ServerGuard {
    child: Option<Child>,
}

impl ServerGuard {
    pub fn spawn(mut cmd: Command, log_path: &Path) -> Result<Self> {
        let log_file = File::create(log_path)?;
        let err_file = log_file.try_clone()?;
        cmd.process_group(0)
            .stdout(Stdio::from(log_file))
            .stderr(Stdio::from(err_file));
        let child = cmd.spawn()?;
        Ok(Self { child: Some(child) })
    }

    pub fn try_exited(&mut self) -> Result<bool> {
        if let Some(child) = self.child.as_mut() {
            Ok(child.try_wait()?.is_some())
        } else {
            Ok(true)
        }
    }

    pub fn stop(&mut self) {
        if let Some(mut child) = self.child.take() {
            let pid = child.id();
            kill_process_group(pid, "-TERM");
            let deadline = Instant::now() + Duration::from_secs(5);
            loop {
                match child.try_wait() {
                    Ok(Some(_)) => break,
                    Ok(None) if Instant::now() < deadline => {
                        thread::sleep(Duration::from_millis(50));
                    }
                    _ => {
                        kill_process_group(pid, "-KILL");
                        let _ = child.wait();
                        break;
                    }
                }
            }
        }
    }
}

impl Drop for ServerGuard {
    fn drop(&mut self) {
        self.stop();
    }
}

pub struct HttpResponse {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

pub fn http_request(
    port: u16,
    method: &str,
    path: &str,
    headers: &[(String, String)],
    body: Option<&[u8]>,
    timeout: Duration,
) -> Result<HttpResponse> {
    let addr: SocketAddr = format!("127.0.0.1:{port}")
        .parse()
        .map_err(|_| RunnerError::fail("Invalid loopback address"))?;
    let mut stream = TcpStream::connect_timeout(&addr, timeout)?;
    stream.set_read_timeout(Some(timeout))?;
    stream.set_write_timeout(Some(timeout))?;

    let mut has_host = false;
    let mut has_connection = false;
    let mut req = format!("{method} {path} HTTP/1.1\r\n");
    for (k, v) in headers {
        let lower = k.to_ascii_lowercase();
        if lower == "host" {
            has_host = true;
        }
        if lower == "connection" {
            has_connection = true;
        }
        req.push_str(k);
        req.push_str(": ");
        req.push_str(v);
        req.push_str("\r\n");
    }
    if !has_host {
        req.push_str(&format!("Host: 127.0.0.1:{port}\r\n"));
    }
    if !has_connection {
        req.push_str("Connection: close\r\n");
    }
    if let Some(payload) = body {
        req.push_str(&format!("Content-Length: {}\r\n", payload.len()));
    }
    req.push_str("\r\n");
    stream.write_all(req.as_bytes())?;
    if let Some(payload) = body {
        stream.write_all(payload)?;
    }
    stream.flush()?;

    let mut reader = BufReader::new(stream);
    let mut status_line = String::new();
    reader.read_line(&mut status_line)?;
    let status = status_line
        .split_whitespace()
        .nth(1)
        .and_then(|s| s.parse::<u16>().ok())
        .ok_or_else(|| {
            RunnerError::fail(format!(
                "Malformed HTTP status line: {}",
                status_line.trim()
            ))
        })?;

    let mut resp_headers = Vec::new();
    let mut is_chunked = false;
    let mut content_length: Option<usize> = None;
    loop {
        let mut line = String::new();
        let n = reader.read_line(&mut line)?;
        if n == 0 || line == "\r\n" || line == "\n" {
            break;
        }
        let trimmed = line.trim_end_matches(['\r', '\n']);
        if let Some((k, v)) = trimmed.split_once(':') {
            let key = k.trim().to_ascii_lowercase();
            let val = v.trim().to_string();
            if key == "transfer-encoding" && val.to_ascii_lowercase().contains("chunked") {
                is_chunked = true;
            } else if key == "content-length" {
                content_length = val.parse::<usize>().ok();
            }
            resp_headers.push((key, val));
        }
    }

    let mut resp_body = Vec::new();
    if method != "HEAD" && status != 204 && status != 304 {
        if is_chunked {
            loop {
                let mut size_line = String::new();
                if reader.read_line(&mut size_line)? == 0 {
                    break;
                }
                let hex = size_line.trim().split(';').next().unwrap_or("");
                let chunk_len = usize::from_str_radix(hex, 16)
                    .map_err(|_| RunnerError::fail(format!("Invalid chunk size: {hex}")))?;
                if chunk_len == 0 {
                    break;
                }
                let mut chunk = vec![0u8; chunk_len];
                reader.read_exact(&mut chunk)?;
                resp_body.extend_from_slice(&chunk);
                let mut crlf = [0u8; 2];
                let _ = reader.read_exact(&mut crlf);
            }
        } else if let Some(len) = content_length {
            resp_body.resize(len, 0);
            reader.read_exact(&mut resp_body)?;
        } else {
            reader.read_to_end(&mut resp_body)?;
        }
    }

    Ok(HttpResponse {
        status,
        headers: resp_headers,
        body: resp_body,
    })
}

pub fn wait_for_health(
    port: u16,
    server: &mut ServerGuard,
    timeout: Duration,
    log_path: &Path,
) -> Result<()> {
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        if let Ok(resp) = http_request(port, "GET", "/health", &[], None, Duration::from_secs(1))
            && (200..300).contains(&resp.status)
        {
            return Ok(());
        }
        if server.try_exited()? {
            let tail = tail_file(log_path, 60);
            return Err(RunnerError::fail(format!(
                "Server exited before /health became ready:\n{tail}"
            )));
        }
        thread::sleep(Duration::from_millis(200));
    }
    let tail = tail_file(log_path, 60);
    Err(RunnerError::fail(format!(
        "Server on port {port} did not become ready in {}s:\n{tail}",
        timeout.as_secs()
    )))
}

pub fn port_is_listening(port: u16) -> bool {
    let Ok(addr) = format!("127.0.0.1:{port}").parse::<SocketAddr>() else {
        return false;
    };
    TcpStream::connect_timeout(&addr, Duration::from_millis(150)).is_ok()
}

pub fn sha256_hex(data: &[u8]) -> String {
    const K: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4,
        0xab1c5ed5, 0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe,
        0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f,
        0x4a7484aa, 0x5cb0a9dc, 0x76f988da, 0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7,
        0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967, 0x27b70a85, 0x2e1b2138, 0x4d2c6dfc,
        0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85, 0xa2bfe8a1, 0xa81a664b,
        0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070, 0x19a4c116,
        0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
        0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7,
        0xc67178f2,
    ];
    let mut h: [u32; 8] = [
        0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab,
        0x5be0cd19,
    ];
    let bit_len = (data.len() as u64).wrapping_mul(8);
    let mut msg = data.to_vec();
    msg.push(0x80);
    while (msg.len() % 64) != 56 {
        msg.push(0);
    }
    msg.extend_from_slice(&bit_len.to_be_bytes());

    for chunk in msg.chunks_exact(64) {
        let mut w = [0u32; 64];
        for (i, slot) in w.iter_mut().enumerate().take(16) {
            let o = i * 4;
            *slot = u32::from_be_bytes([chunk[o], chunk[o + 1], chunk[o + 2], chunk[o + 3]]);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16]
                .wrapping_add(s0)
                .wrapping_add(w[i - 7])
                .wrapping_add(s1);
        }
        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut hh] = h;
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let temp1 = hh
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(K[i])
                .wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let temp2 = s0.wrapping_add(maj);

            hh = g;
            g = f;
            f = e;
            e = d.wrapping_add(temp1);
            d = c;
            c = b;
            b = a;
            a = temp1.wrapping_add(temp2);
        }
        h[0] = h[0].wrapping_add(a);
        h[1] = h[1].wrapping_add(b);
        h[2] = h[2].wrapping_add(c);
        h[3] = h[3].wrapping_add(d);
        h[4] = h[4].wrapping_add(e);
        h[5] = h[5].wrapping_add(f);
        h[6] = h[6].wrapping_add(g);
        h[7] = h[7].wrapping_add(hh);
    }

    let mut out = String::with_capacity(64);
    for word in h {
        out.push_str(&format!("{word:08x}"));
    }
    out
}

pub fn sha256_file(path: &Path) -> Result<String> {
    let bytes = fs::read(path)?;
    Ok(sha256_hex(&bytes))
}

#[derive(Debug, Clone, PartialEq)]
pub enum JsonValue {
    Null,
    Bool(bool),
    Number(String),
    Str(String),
    Array(Vec<JsonValue>),
    Object(BTreeMap<String, JsonValue>),
}

impl JsonValue {
    pub fn parse(input: &str) -> Result<Self> {
        let mut parser = JsonParser::new(input);
        let val = parser.parse_value()?;
        parser.skip_ws();
        if parser.pos != parser.bytes.len() {
            return Err(RunnerError::fail("Trailing characters after JSON value"));
        }
        Ok(val)
    }

    pub fn as_object(&self) -> Option<&BTreeMap<String, JsonValue>> {
        match self {
            Self::Object(map) => Some(map),
            _ => None,
        }
    }

    pub fn as_array(&self) -> Option<&[JsonValue]> {
        match self {
            Self::Array(items) => Some(items),
            _ => None,
        }
    }

    pub fn as_str(&self) -> Option<&str> {
        match self {
            Self::Str(s) => Some(s),
            _ => None,
        }
    }

    pub fn as_u64(&self) -> Option<u64> {
        match self {
            Self::Number(s) => s.parse::<u64>().ok(),
            _ => None,
        }
    }

    pub fn as_bool(&self) -> Option<bool> {
        match self {
            Self::Bool(b) => Some(*b),
            _ => None,
        }
    }

    pub fn get(&self, key: &str) -> Option<&JsonValue> {
        self.as_object()?.get(key)
    }

    pub fn normalize_uuids_and_timestamps(self) -> Self {
        match self {
            Self::Str(s) => {
                if is_uuid(&s) {
                    Self::Str("<uuid>".to_string())
                } else if is_iso_timestamp(&s) {
                    Self::Str("<timestamp>".to_string())
                } else {
                    Self::Str(s)
                }
            }
            Self::Array(items) => Self::Array(
                items
                    .into_iter()
                    .map(Self::normalize_uuids_and_timestamps)
                    .collect(),
            ),
            Self::Object(map) => Self::Object(
                map.into_iter()
                    .map(|(k, v)| (k, v.normalize_uuids_and_timestamps()))
                    .collect(),
            ),
            other => other,
        }
    }

    pub fn to_canonical_string(&self) -> String {
        let mut out = String::new();
        self.write_canonical(&mut out);
        out
    }

    fn write_canonical(&self, out: &mut String) {
        match self {
            Self::Null => out.push_str("null"),
            Self::Bool(true) => out.push_str("true"),
            Self::Bool(false) => out.push_str("false"),
            Self::Number(n) => out.push_str(n),
            Self::Str(s) => write_json_string(s, out),
            Self::Array(items) => {
                out.push('[');
                for (idx, item) in items.iter().enumerate() {
                    if idx > 0 {
                        out.push(',');
                    }
                    item.write_canonical(out);
                }
                out.push(']');
            }
            Self::Object(map) => {
                out.push('{');
                for (idx, (k, v)) in map.iter().enumerate() {
                    if idx > 0 {
                        out.push(',');
                    }
                    write_json_string(k, out);
                    out.push(':');
                    v.write_canonical(out);
                }
                out.push('}');
            }
        }
    }
}

pub fn write_json_string(s: &str, out: &mut String) {
    out.push('"');
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\x08' => out.push_str("\\b"),
            '\x0c' => out.push_str("\\f"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
}

pub fn is_uuid(s: &str) -> bool {
    let b = s.as_bytes();
    if b.len() != 36 {
        return false;
    }
    for (i, &ch) in b.iter().enumerate() {
        if matches!(i, 8 | 13 | 18 | 23) {
            if ch != b'-' {
                return false;
            }
        } else if !ch.is_ascii_hexdigit() {
            return false;
        }
    }
    true
}

pub fn is_iso_timestamp(s: &str) -> bool {
    let b = s.as_bytes();
    if b.len() < 11 {
        return false;
    }
    b[0..4].iter().all(u8::is_ascii_digit)
        && b[4] == b'-'
        && b[5..7].iter().all(u8::is_ascii_digit)
        && b[7] == b'-'
        && b[8..10].iter().all(u8::is_ascii_digit)
        && b[10] == b'T'
}

struct JsonParser<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> JsonParser<'a> {
    fn new(input: &'a str) -> Self {
        Self {
            bytes: input.as_bytes(),
            pos: 0,
        }
    }

    fn skip_ws(&mut self) {
        while self.pos < self.bytes.len() {
            match self.bytes[self.pos] {
                b' ' | b'\t' | b'\r' | b'\n' => self.pos += 1,
                _ => break,
            }
        }
    }

    fn peek(&self) -> Option<u8> {
        self.bytes.get(self.pos).copied()
    }

    fn parse_value(&mut self) -> Result<JsonValue> {
        self.skip_ws();
        match self.peek() {
            Some(b'n') => {
                self.expect_literal(b"null")?;
                Ok(JsonValue::Null)
            }
            Some(b't') => {
                self.expect_literal(b"true")?;
                Ok(JsonValue::Bool(true))
            }
            Some(b'f') => {
                self.expect_literal(b"false")?;
                Ok(JsonValue::Bool(false))
            }
            Some(b'"') => Ok(JsonValue::Str(self.parse_string()?)),
            Some(b'[') => self.parse_array(),
            Some(b'{') => self.parse_object(),
            Some(b'-' | b'0'..=b'9') => self.parse_number(),
            _ => Err(RunnerError::fail(format!(
                "Unexpected JSON byte at offset {}",
                self.pos
            ))),
        }
    }

    fn expect_literal(&mut self, lit: &[u8]) -> Result<()> {
        if self.bytes.get(self.pos..self.pos + lit.len()) == Some(lit) {
            self.pos += lit.len();
            Ok(())
        } else {
            Err(RunnerError::fail("Invalid JSON literal"))
        }
    }

    fn parse_string(&mut self) -> Result<String> {
        if self.peek() != Some(b'"') {
            return Err(RunnerError::fail("Expected '\"'"));
        }
        self.pos += 1;
        let mut out = String::new();
        while self.pos < self.bytes.len() {
            let b = self.bytes[self.pos];
            self.pos += 1;
            match b {
                b'"' => return Ok(out),
                b'\\' => {
                    let esc = self
                        .bytes
                        .get(self.pos)
                        .copied()
                        .ok_or_else(|| RunnerError::fail("Unterminated JSON escape"))?;
                    self.pos += 1;
                    match esc {
                        b'"' => out.push('"'),
                        b'\\' => out.push('\\'),
                        b'/' => out.push('/'),
                        b'b' => out.push('\x08'),
                        b'f' => out.push('\x0c'),
                        b'n' => out.push('\n'),
                        b'r' => out.push('\r'),
                        b't' => out.push('\t'),
                        b'u' => {
                            let code = self.parse_hex4()?;
                            if (0xD800..=0xDBFF).contains(&code)
                                && self.bytes.get(self.pos..self.pos + 2) == Some(b"\\u")
                            {
                                self.pos += 2;
                                let low = self.parse_hex4()?;
                                if !(0xDC00..=0xDFFF).contains(&low) {
                                    return Err(RunnerError::fail("Invalid low surrogate"));
                                }
                                let combined = 0x10000
                                    + (((code as u32 - 0xD800) << 10) | (low as u32 - 0xDC00));
                                let ch = char::from_u32(combined)
                                    .ok_or_else(|| RunnerError::fail("Invalid surrogate pair"))?;
                                out.push(ch);
                            } else {
                                let ch = char::from_u32(code as u32)
                                    .ok_or_else(|| RunnerError::fail("Invalid unicode scalar"))?;
                                out.push(ch);
                            }
                        }
                        _ => return Err(RunnerError::fail("Unknown JSON escape")),
                    }
                }
                _ => {
                    let start = self.pos - 1;
                    while self.pos < self.bytes.len()
                        && self.bytes[self.pos] != b'"'
                        && self.bytes[self.pos] != b'\\'
                    {
                        self.pos += 1;
                    }
                    let slice = std::str::from_utf8(&self.bytes[start..self.pos])
                        .map_err(|_| RunnerError::fail("Invalid UTF-8 in JSON string"))?;
                    out.push_str(slice);
                }
            }
        }
        Err(RunnerError::fail("Unterminated JSON string"))
    }

    fn parse_hex4(&mut self) -> Result<u16> {
        let slice = self
            .bytes
            .get(self.pos..self.pos + 4)
            .ok_or_else(|| RunnerError::fail("Short \\u escape"))?;
        self.pos += 4;
        let s = std::str::from_utf8(slice).map_err(|_| RunnerError::fail("Bad \\u escape"))?;
        u16::from_str_radix(s, 16).map_err(|_| RunnerError::fail("Invalid hex in \\u escape"))
    }

    fn parse_number(&mut self) -> Result<JsonValue> {
        let start = self.pos;
        if self.peek() == Some(b'-') {
            self.pos += 1;
        }
        while let Some(b) = self.peek() {
            if matches!(b, b'0'..=b'9' | b'.' | b'e' | b'E' | b'+' | b'-') {
                self.pos += 1;
            } else {
                break;
            }
        }
        let s = std::str::from_utf8(&self.bytes[start..self.pos])
            .map_err(|_| RunnerError::fail("Invalid JSON number"))?;
        Ok(JsonValue::Number(s.to_string()))
    }

    fn parse_array(&mut self) -> Result<JsonValue> {
        self.pos += 1;
        let mut items = Vec::new();
        self.skip_ws();
        if self.peek() == Some(b']') {
            self.pos += 1;
            return Ok(JsonValue::Array(items));
        }
        loop {
            items.push(self.parse_value()?);
            self.skip_ws();
            match self.peek() {
                Some(b',') => self.pos += 1,
                Some(b']') => {
                    self.pos += 1;
                    return Ok(JsonValue::Array(items));
                }
                _ => return Err(RunnerError::fail("Expected ',' or ']' in JSON array")),
            }
        }
    }

    fn parse_object(&mut self) -> Result<JsonValue> {
        self.pos += 1;
        let mut map = BTreeMap::new();
        self.skip_ws();
        if self.peek() == Some(b'}') {
            self.pos += 1;
            return Ok(JsonValue::Object(map));
        }
        loop {
            self.skip_ws();
            let key = self.parse_string()?;
            self.skip_ws();
            if self.peek() != Some(b':') {
                return Err(RunnerError::fail("Expected ':' in JSON object"));
            }
            self.pos += 1;
            let val = self.parse_value()?;
            map.insert(key, val);
            self.skip_ws();
            match self.peek() {
                Some(b',') => self.pos += 1,
                Some(b'}') => {
                    self.pos += 1;
                    return Ok(JsonValue::Object(map));
                }
                _ => return Err(RunnerError::fail("Expected ',' or '}' in JSON object")),
            }
        }
    }
}

pub fn append_line(path: &Path, line: &str) -> Result<()> {
    let mut file = OpenOptions::new().create(true).append(true).open(path)?;
    writeln!(file, "{line}")?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sha256_matches_standard_vector() {
        assert_eq!(
            sha256_hex(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        assert_eq!(
            sha256_hex(b""),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
    }

    #[test]
    fn json_canonical_and_normalization() {
        let parsed = JsonValue::parse(
            r#"{"z":1,"a":"a1000000-0000-4000-8000-000000000001","t":"2026-02-03T10:00:00Z"}"#,
        );
        assert!(parsed.is_ok());
        if let Ok(val) = parsed {
            let norm = val.normalize_uuids_and_timestamps();
            assert_eq!(
                norm.to_canonical_string(),
                r#"{"a":"<uuid>","t":"<timestamp>","z":1}"#
            );
        }
        assert_eq!(
            JsonValue::parse(r#""\uD83D\uDE00""#).ok(),
            Some(JsonValue::Str("😀".to_string()))
        );
        assert!(JsonValue::parse(r#""\uD83D\u0041""#).is_err());
    }
}
