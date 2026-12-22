use std::env;
use std::fs;
use std::thread;
use std::time::{Duration, Instant};

use crate::util::{Result, SupportError, base64_encode, http_request};

pub fn mono_cs() -> u64 {
    if let Ok(content) = fs::read_to_string("/proc/uptime")
        && let Some(first) = content.split_whitespace().next()
    {
        let digits = first.replace('.', "");
        if let Ok(val) = digits.parse::<u64>() {
            return val;
        }
    }
    0
}

pub fn pid_is_alive(pid: u32) -> bool {
    let stat_path = format!("/proc/{pid}/stat");
    let Ok(proc_stat) = fs::read_to_string(stat_path) else {
        return false;
    };
    let Some((_, after)) = proc_stat.rsplit_once(") ") else {
        return false;
    };
    let state = after.split_whitespace().next().unwrap_or("");
    state != "Z"
}

struct ProbeOptions {
    method: String,
    headers: Vec<(String, String)>,
    body: Option<Vec<u8>>,
}

fn parse_probe_args(extra_args: &[String]) -> ProbeOptions {
    let mut method = "GET".to_string();
    let mut headers: Vec<(String, String)> = Vec::new();
    let mut body: Option<Vec<u8>> = None;
    let mut i = 0;
    while i < extra_args.len() {
        match extra_args[i].as_str() {
            "-H" | "--header" if i + 1 < extra_args.len() => {
                if let Some((k, v)) = extra_args[i + 1].split_once(':') {
                    headers.push((k.trim().to_string(), v.trim().to_string()));
                }
                i += 2;
            }
            "-X" | "--request" if i + 1 < extra_args.len() => {
                method = extra_args[i + 1].clone();
                i += 2;
            }
            "-d" | "--data" | "--data-raw" if i + 1 < extra_args.len() => {
                if method == "GET" {
                    method = "POST".to_string();
                }
                body = Some(extra_args[i + 1].as_bytes().to_vec());
                i += 2;
            }
            "-u" | "--user" if i + 1 < extra_args.len() => {
                let encoded = base64_encode(extra_args[i + 1].as_bytes());
                headers.push(("Authorization".to_string(), format!("Basic {encoded}")));
                i += 2;
            }
            _ => {
                i += 1;
            }
        }
    }
    ProbeOptions {
        method,
        headers,
        body,
    }
}

fn probe_url(url: &str, probe_s: u64, extra_args: &[String]) -> bool {
    let opts = parse_probe_args(extra_args);
    let header_refs: Vec<(&str, &str)> = opts
        .headers
        .iter()
        .map(|(k, v)| (k.as_str(), v.as_str()))
        .collect();
    let timeout = Duration::from_secs(probe_s);
    if let Ok((status, _)) = http_request(
        &opts.method,
        url,
        &header_refs,
        opts.body.as_deref(),
        timeout,
    ) {
        return (200..400).contains(&status);
    }
    false
}

pub fn wait_ready(
    url: &str,
    pid_str: &str,
    timeout_s: Option<u64>,
    extra_args: &[String],
) -> Result<()> {
    if pid_str.is_empty() || !pid_str.bytes().all(|b| b.is_ascii_digit()) {
        return Err(SupportError::fail("non-numeric pid"));
    }
    let pid: u32 = pid_str
        .parse()
        .map_err(|_| SupportError::fail("invalid pid"))?;
    let budget_s = timeout_s
        .or_else(|| {
            env::var("WAIT_READY_TIMEOUT_S")
                .ok()
                .and_then(|v| v.parse::<u64>().ok())
        })
        .unwrap_or(120);
    let deadline = Instant::now() + Duration::from_secs(budget_s);
    loop {
        let now = Instant::now();
        if deadline <= now {
            return Err(SupportError::fail("wait_ready timed out"));
        }
        let remaining = deadline.duration_since(now);
        let remaining_cs = remaining.as_millis() / 10;
        if remaining_cs < 100 {
            return Err(SupportError::fail("wait_ready timed out"));
        }
        let mut probe_s = (remaining_cs / 100) as u64;
        if probe_s > 2 {
            probe_s = 2;
        }
        if probe_url(url, probe_s, extra_args) {
            return Ok(());
        }
        if !pid_is_alive(pid) {
            return Err(SupportError::fail("monitored process exited"));
        }
        thread::sleep(Duration::from_millis(200));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::process::Command;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};

    #[test]
    fn wait_ready_hung_endpoint_respects_budget() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        listener.set_nonblocking(true).unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        let stop_flag = Arc::clone(&stop);
        let server = thread::spawn(move || {
            let mut held = Vec::new();
            while !stop_flag.load(Ordering::Relaxed) {
                if let Ok((conn, _)) = listener.accept() {
                    held.push(conn);
                } else {
                    thread::sleep(Duration::from_millis(20));
                }
            }
        });

        let mut sleeper = Command::new("sleep").arg("300").spawn().unwrap();
        let pid_str = sleeper.id().to_string();
        let t0 = Instant::now();
        let res = wait_ready(
            &format!("http:\x2f\x2f127.0.0.1:{port}/"),
            &pid_str,
            Some(5),
            &[],
        );
        let elapsed = t0.elapsed().as_secs();
        let _ = sleeper.kill();
        let _ = sleeper.wait();
        stop.store(true, Ordering::Relaxed);
        let _ = server.join();

        assert!(res.is_err());
        assert!(elapsed <= 7, "elapsed was {elapsed}s (max 7s)");
    }

    #[test]
    fn wait_ready_already_dead_pid() {
        let mut child = Command::new("true").spawn().unwrap();
        let pid_str = child.id().to_string();
        let _ = child.wait();
        let t0 = Instant::now();
        let res = wait_ready("http:\x2f\x2f127.0.0.1:1/", &pid_str, Some(5), &[]);
        let elapsed = t0.elapsed().as_secs();
        assert!(res.is_err());
        assert!(elapsed <= 1, "elapsed was {elapsed}s (max 1s)");
    }

    #[test]
    fn wait_ready_non_numeric_pid() {
        let t0 = Instant::now();
        let res = wait_ready("http:\x2f\x2f127.0.0.1:1/", "", Some(5), &[]);
        let elapsed = t0.elapsed().as_secs();
        assert!(res.is_err());
        assert_eq!(elapsed, 0);
    }

    #[test]
    fn wait_ready_loopback_ready() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let stop = Arc::new(AtomicBool::new(false));
        let stop_flag = Arc::clone(&stop);
        listener.set_nonblocking(true).unwrap();
        let server = thread::spawn(move || {
            while !stop_flag.load(Ordering::Relaxed) {
                if let Ok((mut stream, _)) = listener.accept() {
                    let mut buf = [0u8; 1024];
                    let _ = stream.read(&mut buf);
                    let _ = stream.write_all(
                        b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok",
                    );
                } else {
                    thread::sleep(Duration::from_millis(10));
                }
            }
        });

        let mut sleeper = Command::new("sleep").arg("30").spawn().unwrap();
        let pid_str = sleeper.id().to_string();
        let t0 = Instant::now();
        let res = wait_ready(
            &format!("http:\x2f\x2f127.0.0.1:{port}/"),
            &pid_str,
            Some(5),
            &[],
        );
        let elapsed = t0.elapsed().as_secs();
        let _ = sleeper.kill();
        let _ = sleeper.wait();
        stop.store(true, Ordering::Relaxed);
        let _ = server.join();

        assert!(res.is_ok());
        assert!(elapsed <= 5, "elapsed was {elapsed}s (max 5s)");
    }

    #[test]
    fn wait_ready_forwards_extra_header_args() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let stop = Arc::new(AtomicBool::new(false));
        let stop_flag = Arc::clone(&stop);
        listener.set_nonblocking(true).unwrap();
        let server = thread::spawn(move || {
            while !stop_flag.load(Ordering::Relaxed) {
                if let Ok((mut stream, _)) = listener.accept() {
                    let mut buf = [0u8; 1024];
                    let n = stream.read(&mut buf).unwrap_or(0);
                    let req = String::from_utf8_lossy(&buf[..n]);
                    let resp = if req.contains("X-Probe: ok") {
                        b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok"
                            .as_slice()
                    } else {
                        b"HTTP/1.1 403 Forbidden\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                            .as_slice()
                    };
                    let _ = stream.write_all(resp);
                } else {
                    thread::sleep(Duration::from_millis(10));
                }
            }
        });

        let mut sleeper = Command::new("sleep").arg("30").spawn().unwrap();
        let pid_str = sleeper.id().to_string();
        let extra = vec!["-H".to_string(), "X-Probe: ok".to_string()];
        let res = wait_ready(
            &format!("http:\x2f\x2f127.0.0.1:{port}/"),
            &pid_str,
            Some(5),
            &extra,
        );
        let _ = sleeper.kill();
        let _ = sleeper.wait();
        stop.store(true, Ordering::Relaxed);
        let _ = server.join();

        assert!(res.is_ok());
    }
}
