use std::fs::{self, OpenOptions};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::thread;
use std::time::Duration;

use crate::util::{Result, SupportError, http_request, json_quote};

#[derive(Debug, Default)]
pub struct HoldTracker {
    pub pids: Vec<u32>,
    pub release_path: Option<PathBuf>,
}

impl HoldTracker {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn set_release(&mut self, path: impl Into<PathBuf>) {
        self.release_path = Some(path.into());
    }

    pub fn track(&mut self, pid: u32) {
        self.pids.push(pid);
    }

    pub fn cleanup(&mut self) {
        if let Some(ref rel) = self.release_path {
            let _ = hold_release(rel);
        }
        for &pid in &self.pids {
            let pgid = format!("-{pid}");
            let pg_ok = Command::new("kill")
                .args(["-TERM", "--", &pgid])
                .status()
                .map(|s| s.success())
                .unwrap_or(false);
            if !pg_ok {
                let _ = Command::new("kill")
                    .args(["-TERM", &pid.to_string()])
                    .status();
            }
        }
        for &pid in &self.pids {
            wait_pid_exit(pid, Duration::from_secs(5));
        }
        self.pids.clear();
        self.release_path = None;
    }
}

impl Drop for HoldTracker {
    fn drop(&mut self) {
        if !self.pids.is_empty() || self.release_path.is_some() {
            self.cleanup();
        }
    }
}

fn wait_pid_exit(pid: u32, timeout: Duration) {
    let stat_path = format!("/proc/{pid}/stat");
    let deadline = std::time::Instant::now() + timeout;
    while std::time::Instant::now() < deadline {
        match fs::read_to_string(&stat_path) {
            Ok(content) => {
                if let Some(after) = content.rsplit_once(") ")
                    && after.1.split_whitespace().next() == Some("Z")
                {
                    break;
                }
            }
            Err(_) => break,
        }
        thread::sleep(Duration::from_millis(50));
    }
}

pub fn hold_script(out: &Path, release: &Path, arrived: &Path, text: Option<&str>) -> Result<()> {
    let text_val = text.unwrap_or("held reply");
    let payload = format!(
        "[{{\"kind\":\"hold\",\"release\":{},\"arrived\":{},\"timeoutSecs\":120,\"then\":{{\"kind\":\"text\",\"text\":{}}}}}\n",
        json_quote(&release.to_string_lossy()),
        json_quote(&arrived.to_string_lossy()),
        json_quote(text_val)
    );
    let fixed = payload.replacen("}\n", "}]\n", 1);
    if let Some(parent) = out.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent)?;
    }
    fs::write(out, fixed)?;
    Ok(())
}

pub fn hold_wait_arrived(arrived: &Path) -> Result<()> {
    hold_wait_arrived_attempts(arrived, 300, Duration::from_millis(100))
}

pub fn hold_wait_arrived_attempts(
    arrived: &Path,
    attempts: usize,
    interval: Duration,
) -> Result<()> {
    for _ in 0..attempts {
        if arrived.exists() {
            return Ok(());
        }
        thread::sleep(interval);
    }
    Err(SupportError::fail("Held model request never arrived."))
}

pub fn hold_send(port: u16, session: &str, message: &str, out_prefix: &Path) -> Result<u16> {
    let body = format!("{{\"message\":{}}}", json_quote(message));
    let url = format!(
        "http:\x2f\x2f127.0.0.1:{port}/api/agent-controller/code/sessions/{session}/messages"
    );
    let headers = [
        ("Content-Type", "application/json"),
        ("accept", "application/json"),
    ];
    let (status, resp_body) = http_request(
        "POST",
        &url,
        &headers,
        Some(body.as_bytes()),
        Duration::from_secs(120),
    )?;
    let body_path = format!("{}.body", out_prefix.display());
    let status_path = format!("{}.status", out_prefix.display());
    fs::write(body_path, resp_body)?;
    fs::write(status_path, format!("{status:03}"))?;
    Ok(status)
}

pub fn hold_release(path: &Path) -> Result<()> {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent)?;
    }
    let _ = OpenOptions::new()
        .create(true)
        .truncate(true)
        .write(true)
        .open(path)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::util::TempDirGuard;
    use std::io::{Read, Write};
    use std::net::TcpListener;

    #[test]
    fn hold_script_writes_valid_json() {
        let dir = TempDirGuard::new("hold-script-test").unwrap();
        let out = dir.path().join("script.json");
        let release = dir.path().join("release");
        let arrived = dir.path().join("arrived");
        hold_script(&out, &release, &arrived, None).unwrap();
        let content = fs::read_to_string(&out).unwrap();
        assert!(content.starts_with("[{\"kind\":\"hold\",\"release\":"));
        assert!(content.contains("\"timeoutSecs\":120"));
        assert!(content.contains("\"text\":\"held reply\""));
        assert!(content.ends_with("}]\n"));
    }

    #[test]
    fn hold_release_and_wait_arrived() {
        let dir = TempDirGuard::new("hold-arrived-test").unwrap();
        let arrived = dir.path().join("arrived");
        let err = hold_wait_arrived_attempts(&arrived, 2, Duration::from_millis(10)).unwrap_err();
        assert_eq!(err.message, "Held model request never arrived.");
        hold_release(&arrived).unwrap();
        hold_wait_arrived_attempts(&arrived, 2, Duration::from_millis(10)).unwrap();
    }

    #[test]
    fn hold_send_posts_json_and_records_status_and_body() {
        let dir = TempDirGuard::new("hold-send-test").unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let handle = thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut buf = [0u8; 4096];
            let n = stream.read(&mut buf).unwrap();
            let req = String::from_utf8_lossy(&buf[..n]).into_owned();
            let resp =
                "HTTP/1.1 200 OK\r\nContent-Length: 11\r\nConnection: close\r\n\r\n{\"ok\":true}";
            stream.write_all(resp.as_bytes()).unwrap();
            req
        });

        let out_prefix = dir.path().join("resp");
        let status = hold_send(port, "sess-1", "hello \"world\"", &out_prefix).unwrap();
        assert_eq!(status, 200);
        let req = handle.join().unwrap();
        assert!(
            req.starts_with("POST /api/agent-controller/code/sessions/sess-1/messages HTTP/1.1")
        );
        assert!(req.contains("{\"message\":\"hello \\\"world\\\"\"}"));
        assert_eq!(
            fs::read_to_string(dir.path().join("resp.status")).unwrap(),
            "200"
        );
        assert_eq!(
            fs::read_to_string(dir.path().join("resp.body")).unwrap(),
            "{\"ok\":true}"
        );
    }
}
