use std::env;
use std::fmt::Arguments;
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc;
use std::thread;
use std::time::Duration;

use anyhow::{Context, Result, bail};
use reqwest::Method;
use reqwest::blocking::Client;
use serde::de::DeserializeOwned;
use serde_json::Value;

use crate::model::{ACTOR, State, now, prefix};

const OUTPUT_LIMIT: u64 = 64 * 1024 * 1024;

pub(crate) struct Effects {
    client: Client,
    factory: String,
    checkout: PathBuf,
    state_file: PathBuf,
}

#[derive(Debug, thiserror::Error)]
#[error("{method} {path} -> {status}: {body}")]
pub(crate) struct HttpFailure {
    method: Method,
    path: String,
    status: u16,
    body: String,
}

impl HttpFailure {
    pub fn refused(error: &anyhow::Error) -> bool {
        error.downcast_ref::<Self>().is_some_and(|failure| {
            (400..500).contains(&failure.status) && !matches!(failure.status, 408 | 425 | 429)
        })
    }
}

#[derive(Debug, thiserror::Error)]
#[error("TypeError: fetch failed")]
pub(crate) struct FetchFailure;

impl Effects {
    pub fn from_env() -> Result<Self> {
        let home = env::home_dir().context("home directory is unavailable")?;
        let client = Client::builder()
            .timeout(Duration::from_secs(60))
            .no_proxy()
            .build()?;
        Ok(Self {
            client,
            factory: env::var("FACTORY_URL").unwrap_or_else(|_| "http://127.0.0.1:4111".into()),
            checkout: home.join("src/velvet-ballistics"),
            state_file: home.join(".local/state/scarlett/velvet-feeder.json"),
        })
    }

    pub fn get<T: DeserializeOwned>(&self, path: &str) -> Result<T> {
        self.request(Method::GET, path, None)
    }

    pub fn patch(&self, path: &str, body: &Value) -> Result<()> {
        self.request::<Value>(Method::PATCH, path, Some(body))
            .map(drop)
    }

    pub fn post<T: DeserializeOwned>(&self, path: &str, body: Option<&Value>) -> Result<T> {
        self.request(Method::POST, path, body)
    }

    fn request<T: DeserializeOwned>(
        &self,
        method: Method,
        path: &str,
        body: Option<&Value>,
    ) -> Result<T> {
        let request = self
            .client
            .request(method.clone(), format!("{}{path}", self.factory));
        let request = match body {
            Some(body) => request.json(body),
            None => request,
        };
        let response = request.send().map_err(|_| FetchFailure)?;

        let status = response.status();
        let body = response.text()?;
        if !status.is_success() {
            return Err(HttpFailure {
                method,
                path: path.into(),
                status: status.as_u16(),
                body: prefix(&body, 500).into(),
            }
            .into());
        }
        Ok(serde_json::from_str(if body.is_empty() {
            "{}"
        } else {
            &body
        })?)
    }

    pub fn bead_json<T: DeserializeOwned>(&self, args: &[&str]) -> Result<T> {
        Ok(serde_json::from_slice(&run_bd(&self.checkout, args)?)?)
    }

    pub fn bead_write(&self, args: &[&str]) -> Result<()> {
        run_bd(&self.checkout, args).map(drop)
    }

    pub fn load(&self) -> State {
        fs::read(&self.state_file)
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default()
    }

    pub fn save(&self, state: &State) -> Result<()> {
        let parent = self
            .state_file
            .parent()
            .context("state file lacks a parent directory")?;
        fs::create_dir_all(parent)?;
        let mut json = serde_json::to_vec_pretty(state)?;
        json.push(b'\n');
        fs::write(&self.state_file, json)?;
        Ok(())
    }
}

fn capture(reader: impl Read) -> Result<Vec<u8>> {
    let mut bytes = Vec::new();
    reader.take(OUTPUT_LIMIT + 1).read_to_end(&mut bytes)?;
    if u64::try_from(bytes.len())? > OUTPUT_LIMIT {
        bail!("bd output exceeded its 64 MiB limit");
    }
    Ok(bytes)
}

fn run_bd(checkout: &Path, args: &[&str]) -> Result<Vec<u8>> {
    let mut child = Command::new("bd")
        .args(["--actor", ACTOR])
        .args(args)
        .current_dir(checkout)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    let result = collect_output(&mut child);
    let status = child.wait()?;
    let (stdout, stderr) = result?;
    if !status.success() {
        bail!(
            "Command failed: bd --actor {ACTOR} {}\n{}",
            args.join(" "),
            String::from_utf8_lossy(&stderr)
        );
    }
    Ok(stdout)
}

type Output = (Vec<u8>, Vec<u8>);

fn collect_output(child: &mut Child) -> Result<Output> {
    let stdout = child.stdout.take().context("bd stdout is not piped")?;
    let stderr = child.stderr.take().context("bd stderr is not piped")?;
    thread::scope(|scope| {
        let (send, receive) = mpsc::sync_channel(2);
        let stderr_send = send.clone();
        let stdout_reader =
            thread::Builder::new().spawn_scoped(scope, move || send.send((true, capture(stdout))));
        let stderr_reader = thread::Builder::new()
            .spawn_scoped(scope, move || stderr_send.send((false, capture(stderr))));
        let captured = (|| {
            let stdout_reader = stdout_reader?;
            let stderr_reader = stderr_reader?;
            let (first_stdout, first) = receive.recv()?;
            let first = first?;
            let (_, second) = receive.recv()?;
            let second = second?;
            stdout_reader
                .join()
                .map_err(|_| anyhow::anyhow!("bd stdout reader failed"))??;
            stderr_reader
                .join()
                .map_err(|_| anyhow::anyhow!("bd stderr reader failed"))??;
            Ok(if first_stdout {
                (first, second)
            } else {
                (second, first)
            })
        })();
        if captured.is_err() && child.try_wait()?.is_none() {
            child
                .kill()
                .context("stopping bd after output capture failed")?;
        }
        captured
    })
}

pub(crate) fn request_id() -> Result<String> {
    let mut entropy = [0_u8; 16];
    getrandom::fill(&mut entropy)
        .map_err(|error| anyhow::anyhow!("request ID entropy: {error}"))?;
    Ok(uuid::Builder::from_random_bytes(entropy)
        .into_uuid()
        .to_string())
}

pub(crate) fn log(message: Arguments<'_>) {
    println!("{} {message}", now());
}

pub(crate) fn first_line(message: &str) -> &str {
    message.split('\n').next().unwrap_or_default()
}

#[cfg(test)]
mod http_error_recording_tests {
    use std::net::TcpListener;
    use std::path::PathBuf;

    use reqwest::Method;
    use reqwest::blocking::Client;
    use serde_json::Value;

    use super::{Effects, FetchFailure, HttpFailure, prefix};

    #[test]
    fn http_error_message_matches_node_recording() -> Result<(), Box<dyn std::error::Error>> {
        let body = "factory outage ".repeat(40);
        let failure = HttpFailure {
            method: Method::GET,
            path: "/web/config/models".to_owned(),
            status: 503,
            body: prefix(&body, 500).to_owned(),
        };
        let cases: serde_json::Value =
            serde_json::from_str(include_str!("../../parity/velvet-error-recordings.json"))?;
        assert_eq!(failure.to_string(), cases["feeder_http_503"]["message"]);
        Ok(())
    }

    #[test]
    fn refused_factory_connection_maps_to_fetch_failure() -> Result<(), Box<dyn std::error::Error>>
    {
        let listener = TcpListener::bind("127.0.0.1:0")?;
        let address = listener.local_addr()?;
        drop(listener);
        let effects = Effects {
            client: Client::builder().no_proxy().build()?,
            factory: format!("http://{address}"),
            checkout: PathBuf::new(),
            state_file: PathBuf::new(),
        };
        let error = effects
            .get::<Value>("/")
            .err()
            .ok_or_else(|| std::io::Error::other("refused connection unexpectedly succeeded"))?;
        let failure = error
            .downcast_ref::<FetchFailure>()
            .ok_or_else(|| std::io::Error::other("connection error was not mapped"))?;
        assert_eq!(failure.to_string(), "TypeError: fetch failed");
        Ok(())
    }
}
