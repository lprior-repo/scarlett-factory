//! Shared loopback `git://` fixture server for checkout tests.

use std::error::Error;
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::{Command, Stdio};

pub(super) struct LoopbackDaemon {
    child: std::process::Child,
}

impl Drop for LoopbackDaemon {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}
/// Serves `root` over loopback HTTP using the git dumb protocol, which
/// `validate_remote_url` permits for loopback hosts with an explicit port.
pub(super) struct LoopbackHttp {
    addr: std::net::SocketAddr,
    url_string: String,
    shutdown: std::sync::Arc<std::sync::atomic::AtomicBool>,
    handle: Option<std::thread::JoinHandle<()>>,
}

impl Drop for LoopbackHttp {
    fn drop(&mut self) {
        self.shutdown
            .store(true, std::sync::atomic::Ordering::Relaxed);
        // Wake the accept loop so the join below can finish.
        let _ = std::net::TcpStream::connect(self.addr);
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

impl LoopbackHttp {
    pub(super) fn url(&self) -> &str {
        &self.url_string
    }
}

/// Serves `root` over loopback HTTP using the git dumb protocol, which
/// `validate_remote_url` permits for loopback hosts with an explicit port.
pub(super) fn serve_dumb_http(root: &Path) -> Result<LoopbackHttp, Box<dyn Error>> {
    let listener = std::net::TcpListener::bind(("127.0.0.1", 0))?;
    let addr = listener.local_addr()?;
    let url_string = format!("http://{}:{}/trusted.git", addr.ip(), addr.port());
    let shutdown = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let flag = std::sync::Arc::clone(&shutdown);
    let root = root.to_owned();
    let handle = std::thread::spawn(move || {
        for stream in listener.incoming() {
            if flag.load(std::sync::atomic::Ordering::Relaxed) {
                return;
            }
            let Ok(mut stream) = stream else {
                continue;
            };
            let mut buffer = [0u8; 4096];
            let Ok(read) = std::io::Read::read(&mut stream, &mut buffer) else {
                continue;
            };
            let request = String::from_utf8_lossy(&buffer[..read]).to_string();
            // Git's smart-protocol discovery is ?service=…; answering the bare
            // path with a plain file makes it fall back to the dumb protocol.
            let Some(path) = request
                .split_whitespace()
                .nth(1)
                .map(|path| path.split_once('?').map_or(path, |(path, _)| path))
            else {
                continue;
            };
            // Only files below the repository root are served.
            let mut file_path = root.clone();
            let mut safe = true;
            for component in std::path::Path::new(path.trim_start_matches('/')).components() {
                match component {
                    std::path::Component::Normal(part) => file_path.push(part),
                    _ => safe = false,
                }
            }
            if !safe || !file_path.is_file() {
                let _ = std::io::Write::write_all(
                    &mut stream,
                    b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\n\r\n",
                );
                continue;
            }
            let Ok(body) = std::fs::read(&file_path) else {
                continue;
            };
            let header = format!(
                "HTTP/1.0 200 OK\r\nContent-Type: text/plain\r\nContent-Length: {}\r\n\r\n",
                body.len()
            );
            let _ = std::io::Write::write_all(&mut stream, header.as_bytes());
            let _ = std::io::Write::write_all(&mut stream, &body);
        }
    });
    Ok(LoopbackHttp {
        addr,
        url_string,
        shutdown,
        handle: Some(handle),
    })
}

/// Refreshes dumb-protocol metadata after mirror refs change.
pub(super) fn refresh_dumb_info(mirror: &Path) -> std::io::Result<()> {
    Command::new("git")
        .args(["--git-dir", &mirror.to_string_lossy(), "update-server-info"])
        .status()
        .map(|_| ())
}

/// Serves `repo` (relative to `lab`) over loopback `git://` and returns its URL.
pub(super) fn loopback_remote(
    lab: &Path,
    repo: &str,
) -> Result<(LoopbackDaemon, String), Box<dyn Error>> {
    let exec_path = Command::new("git").arg("--exec-path").output()?;
    if !exec_path.status.success() {
        return Err("could not resolve Git executable path".into());
    }
    let git_daemon = Path::new(std::str::from_utf8(&exec_path.stdout)?.trim()).join("git-daemon");
    for _ in 0..8 {
        let port = {
            let listener = std::net::TcpListener::bind(("127.0.0.1", 0))?;
            listener.local_addr()?.port()
        };
        let mut child = Command::new(&git_daemon)
            .current_dir(lab)
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .args([
                "--listen=127.0.0.1",
                &format!("--port={port}"),
                &format!("--base-path={}", lab.display()),
                "--export-all",
                "--enable=receive-pack",
            ])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .process_group(0)
            .spawn()?;
        let url = format!("git://127.0.0.1:{port}/{repo}");
        for _ in 0..50 {
            if !matches!(child.try_wait(), Ok(None)) {
                break;
            }
            if Command::new("git")
                .args(["ls-remote", &url])
                .output()
                .map(|out| out.status.success())
                .unwrap_or(false)
            {
                return Ok((LoopbackDaemon { child }, url));
            }
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
        let _ = child.kill();
        let _ = child.wait();
    }
    Err("loopback git daemon never became ready".into())
}
