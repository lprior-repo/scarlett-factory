//! The loopback Git remote the harness publishes to. One HTTP request per
//! process: `systemd-socket-activate --inetd` hands each connection to
//! `acceptance git-remote-serve <lab>` as stdin and stdout.

use anyhow::{Context, Result, bail, ensure};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use std::fs::{self, OpenOptions};
use std::io::{self, BufRead, BufReader, Read, Write};
use std::path::Path;
use std::process::{Command, Stdio};

const ALLOWED_PATHS: [&str; 3] = [
    "/trusted-fixture.git/info/refs",
    "/trusted-fixture.git/git-upload-pack",
    "/trusted-fixture.git/git-receive-pack",
];
const CREDENTIAL: &[u8] = b"x-access-token:fixture-only";

/// Answers the request on `reader` through `git http-backend` and logs its
/// method and path to `<lab>/requests`.
pub(super) fn serve(lab: &Path, reader: impl Read, mut writer: impl Write) -> Result<()> {
    let mut reader = BufReader::new(reader);
    let mut line = String::new();
    if reader.read_line(&mut line)? == 0 {
        return Ok(());
    }
    let mut parts = line.split_whitespace();
    let method = parts.next().context("missing HTTP method")?.to_owned();
    let target = parts.next().context("missing HTTP target")?;
    let (path, query) = target.split_once('?').unwrap_or((target, ""));
    let (path, query) = (path.to_owned(), query.to_owned());
    ensure!(
        ALLOWED_PATHS.contains(&path.as_str()),
        "disallowed git remote path: {path}"
    );

    let (mut content_type, mut content_length, mut authorization) = (None, None, String::new());
    loop {
        line.clear();
        if reader.read_line(&mut line)? == 0 {
            break;
        }
        let header = line.trim_end_matches(['\r', '\n']);
        if header.is_empty() {
            break;
        }
        if let Some((name, value)) = header.split_once(':') {
            let value = value.strip_prefix(' ').unwrap_or(value).to_owned();
            match name.to_ascii_lowercase().as_str() {
                "content-type" => content_type = Some(value),
                "content-length" => content_length = Some(value),
                "authorization" => authorization = value,
                _ => {}
            }
        }
    }
    if authorization != format!("Basic {}", STANDARD.encode(CREDENTIAL)) {
        writer.write_all(b"HTTP/1.1 401 Unauthorized\r\nConnection: close\r\n\r\n")?;
        writer.flush()?;
        return Ok(());
    }

    let mut log = OpenOptions::new()
        .create(true)
        .append(true)
        .open(lab.join("requests"))?;
    writeln!(log, "{method} {path}")?;

    writer.write_all(b"HTTP/1.1 200 OK\r\nConnection: close\r\n")?;
    writer.flush()?;

    let mut command = Command::new("git");
    command
        .arg("http-backend")
        .current_dir(lab)
        .env("REQUEST_METHOD", &method)
        .env("PATH_INFO", &path)
        .env("QUERY_STRING", &query)
        .env("GIT_PROJECT_ROOT", lab)
        .env("GIT_HTTP_EXPORT_ALL", "1")
        .env("REMOTE_USER", "fixture")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit());
    if let Some(value) = &content_type {
        command.env("CONTENT_TYPE", value);
    }
    if let Some(value) = &content_length {
        command.env("CONTENT_LENGTH", value);
    }

    let mut child = command.spawn()?;
    if let Some(mut stdin) = child.stdin.take() {
        // git may stop reading early; its exit status reports real failures.
        if let Some(length) = content_length
            .as_deref()
            .and_then(|value| value.trim().parse::<u64>().ok())
        {
            let _ = io::copy(&mut reader.take(length), &mut stdin);
        } else if method != "GET" {
            // A bodyless GET on a persistent socket does not close its write half.
            let _ = io::copy(&mut reader, &mut stdin);
        }
    }
    if let Some(mut stdout) = child.stdout.take() {
        io::copy(&mut stdout, &mut writer)?;
        writer.flush()?;
    }
    if !child.wait()?.success() {
        bail!("git http-backend failed");
    }
    Ok(())
}

/// Checks that exactly one push created `branch` with `tree` on top of the
/// pinned revision, and that the credential never reached the evidence.
pub(super) fn verify_publish(lab: &Path, pin: &str, branch: &str, tree: &str) -> Result<()> {
    let encoded = STANDARD.encode(CREDENTIAL);
    for name in ["events", "before.json"] {
        let content = fs::read_to_string(lab.join(name))?;
        ensure!(
            !content.contains("fixture-only") && !content.contains(&encoded),
            "credential leaked into {name}"
        );
    }
    let mirror = lab.join("trusted-fixture.git");
    let head = rev_parse(&mirror, "HEAD")?;
    ensure!(head == pin, "mirror HEAD mismatch: got {head}, want {pin}");

    let requests = fs::read_to_string(lab.join("requests"))?;
    ensure!(
        requests
            .lines()
            .any(|line| line == "POST /trusted-fixture.git/git-upload-pack"),
        "missing git-upload-pack request"
    );
    ensure!(
        rev_parse(&mirror, &format!("{branch}^{{tree}}"))? == tree,
        "branch tree mismatch"
    );
    ensure!(
        rev_parse(&mirror, &format!("{branch}^"))? == pin,
        "branch parent mismatch"
    );
    let pushes = requests
        .lines()
        .filter(|line| *line == "POST /trusted-fixture.git/git-receive-pack")
        .count();
    ensure!(pushes == 1, "expected 1 git-receive-pack, got {pushes}");
    let commit = rev_parse(&mirror, branch)?;
    ensure!(
        fs::read_to_string(lab.join("before.json"))?.contains(&commit),
        "before.json does not contain published commit"
    );
    Ok(())
}

fn rev_parse(repo: &Path, revision: &str) -> Result<String> {
    let output = Command::new("git")
        .arg("-C")
        .arg(repo)
        .args(["rev-parse", revision])
        .output()?;
    ensure!(output.status.success(), "git rev-parse {revision} failed");
    Ok(String::from_utf8_lossy(&output.stdout).trim().to_owned())
}

#[cfg(test)]
mod tests {
    use super::serve;

    #[test]
    fn refuses_unknown_paths_and_missing_credentials() -> anyhow::Result<()> {
        let lab = tempfile::tempdir()?;
        let mut reply = Vec::new();
        let other = b"GET /other.git/info/refs HTTP/1.1\r\n\r\n".as_slice();
        assert!(serve(lab.path(), other, &mut reply).is_err());
        assert!(reply.is_empty());

        let anonymous = b"GET /trusted-fixture.git/info/refs HTTP/1.1\r\n\r\n".as_slice();
        serve(lab.path(), anonymous, &mut reply)?;
        assert!(reply.starts_with(b"HTTP/1.1 401"));
        assert!(!lab.path().join("requests").exists());
        Ok(())
    }
}
