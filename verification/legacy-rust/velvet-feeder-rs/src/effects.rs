use std::env;
use std::fmt::Arguments;
use std::fs::{self, OpenOptions};
use std::io::{Read, Write};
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

use crate::cli::FetchFailure;
use crate::config::{FleetConfig, LaneConfig};
use crate::model::{ACTOR, OWNER, State, now, prefix};

const OUTPUT_LIMIT: u64 = 64 * 1024 * 1024;

pub(crate) struct Effects {
    client: Client,
    factory: String,
    checkout: PathBuf,
    state_file: PathBuf,
    owner: String,
    actor: String,
    fleet: Option<FleetConfig>,
    lane: Option<LaneConfig>,
    _locks: Vec<FileLock>,
}

struct FileLock {
    _file: std::fs::File,
}

impl FileLock {
    fn acquire(state_file: &Path) -> Result<Self> {
        if std::fs::symlink_metadata(state_file).is_ok_and(|metadata| metadata.file_type().is_symlink()) {
            bail!("state file must not be a symlink");
        }
        let parent = state_file.parent().context("state file has no parent directory")?;
        fs::create_dir_all(parent)?;
        let parent = fs::canonicalize(parent)?;
        let name = state_file.file_name().context("state file has no filename")?;
        let lock_file = parent.join(name).with_extension(format!(
            "{}.lock",
            state_file.extension().and_then(|ext| ext.to_str()).unwrap_or_default()
        ));
        let file = OpenOptions::new()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .open(&lock_file)
            .with_context(|| format!("could not open state lock {}", lock_file.display()))?;
        file.try_lock().map_err(|error| match error {
            std::fs::TryLockError::WouldBlock => anyhow::anyhow!("state file is already in use"),
            std::fs::TryLockError::Error(error) => anyhow::Error::from(error).context("could not acquire state lock"),
        })?;
        Ok(Self { _file: file })
    }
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
    pub fn definitely_refused(error: &anyhow::Error) -> bool {
        error.downcast_ref::<Self>().is_some_and(|failure| {
            (400..500).contains(&failure.status) && !matches!(failure.status, 408 | 425 | 429)
        }) || error.downcast_ref::<BdFailure>().is_some_and(BdFailure::definitely_refused)
    }
}

#[derive(Debug, thiserror::Error)]
#[error("Command failed: bd --actor {actor} {command}\n{message}")]
struct BdFailure {
    actor: String,
    command: String,
    message: String,
    permanent_refusal: bool,
}

impl BdFailure {
    fn definitely_refused(&self) -> bool {
        self.permanent_refusal
    }
}

impl Effects {
    pub fn from_env() -> Result<Self> {
        let home = env::home_dir().context("home directory is unavailable")?;
        let client = Client::builder()
            .timeout(Duration::from_secs(60))
            .no_proxy()
            .build()?;
        let factory = env::var("FACTORY_URL").unwrap_or_else(|_| "http://127.0.0.1:4111".into());
        let fleet = FleetConfig::from_env()?;
        Ok(Self {
            client,
            factory,
            checkout: home.join("src/velvet-ballistics"),
            state_file: home.join(".local/state/scarlett/velvet-feeder.json"),
            owner: OWNER.into(),
            actor: ACTOR.into(),
            lane: None,
            fleet,
            _locks: Vec::new(),
        })
    }

    pub fn profiles(&self) -> Vec<Result<Self>> {
        let mut profiles: Vec<Self> = match self.fleet.as_ref() {
            Some(config) => config.lanes.iter().cloned().map(|lane| self.with_lane(lane)).collect(),
            None => vec![self.clone_profile()],
        };
        profiles.sort_by(|left, right| left.state_file.cmp(&right.state_file));
        profiles
            .into_iter()
            .map(|mut profile| {
                profile._locks.push(FileLock::acquire(&profile.state_file)?);
                Ok(profile)
            })
            .collect()
    }

    fn clone_profile(&self) -> Self {
        Self {
            client: self.client.clone(),
            factory: self.factory.clone(),
            checkout: self.checkout.clone(),
            state_file: self.state_file.clone(),
            owner: self.owner.clone(),
            actor: self.actor.clone(),
            fleet: self.fleet.clone(),
            lane: self.lane.clone(),
            _locks: Vec::new(),
        }
    }

    fn with_lane(&self, lane: LaneConfig) -> Self {
        Self {
            client: self.client.clone(),
            factory: self.factory.clone(),
            checkout: lane.checkout.clone(),
            state_file: lane.state_file.clone(),
            owner: lane.owner.clone(),
            actor: lane.actor.clone().unwrap_or_else(|| ACTOR.into()),
            fleet: self.fleet.clone(),
            lane: Some(lane),
            _locks: Vec::new(),
        }
    }

    pub fn lane(&self) -> Option<&LaneConfig> {
        self.lane.as_ref()
    }

    pub fn fleet(&self) -> Option<&FleetConfig> {
        self.fleet.as_ref()
    }

    pub fn owner(&self) -> &str {
        &self.owner
    }

    pub fn actor(&self) -> &str {
        &self.actor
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
        Ok(serde_json::from_slice(&run_bd(&self.checkout, &self.actor, args)?)?)
    }

    pub fn bead_write(&self, args: &[&str]) -> Result<()> {
        run_bd(&self.checkout, &self.actor, args).map(drop)
    }

    pub fn load(&self) -> Result<State> {
        match fs::read(&self.state_file) {
            Ok(bytes) => serde_json::from_slice(&bytes).context("invalid feeder state JSON"),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(State::default()),
            Err(error) => Err(error).context("could not read feeder state"),
        }
    }

    pub fn save(&self, state: &State) -> Result<()> {
        let parent = self
            .state_file
            .parent()
            .context("state file lacks a parent directory")?;
        fs::create_dir_all(parent)?;
        let mut json = serde_json::to_vec_pretty(state)?;
        json.push(b'\n');
        let temp = self.state_file.with_extension(format!(
            "{}.{}.tmp",
            self.state_file.extension().and_then(|ext| ext.to_str()).unwrap_or_default(),
            request_id()?
        ));
        let mut file = OpenOptions::new().write(true).create_new(true).open(&temp)?;
        let write_result = file.write_all(&json).and_then(|()| file.sync_all());
        if let Err(error) = write_result {
            let _ = fs::remove_file(&temp);
            return Err(error).context("could not write feeder state replacement");
        }
        drop(file);
        if let Err(error) = fs::rename(&temp, &self.state_file) {
            let _ = fs::remove_file(&temp);
            return Err(error).context("could not publish feeder state replacement");
        }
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

fn run_bd(checkout: &Path, actor: &str, args: &[&str]) -> Result<Vec<u8>> {
    let mut child = Command::new("bd")
        .args(["--actor", actor])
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
        return Err(BdFailure {
            actor: actor.to_owned(),
            command: args.join(" "),
            message: String::from_utf8_lossy(&stderr).into_owned(),
            permanent_refusal: status.code().is_some_and(|code| code != 0) && permanent_bd_refusal(&stderr),
        }
        .into());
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

fn permanent_bd_refusal(stderr: &[u8]) -> bool {
    let message = String::from_utf8_lossy(stderr).to_ascii_lowercase();
    [
        "bead not found",
        "issue not found",
        "already claimed",
        "cannot be claimed",
        "not claimable",
        "invalid issue",
        "issue is closed",
        "issue is not open",
    ]
    .iter()
    .any(|marker| message.contains(marker))
}

pub(crate) fn definitely_refused(error: &anyhow::Error) -> bool {
    HttpFailure::definitely_refused(error)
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
    use crate::model::{ACTOR, OWNER};

    #[test]
    fn bd_failure_records_the_invoked_actor_and_command() {
        let failure = super::BdFailure {
            actor: "lane-specific-actor".into(),
            command: "comments add vb-abc reason".into(),
            message: "database unavailable".into(),
            permanent_refusal: false,
        };
        let display = failure.to_string();
        assert!(display.contains("bd --actor lane-specific-actor comments add vb-abc reason"));
        assert!(display.contains("database unavailable"));
    }
    #[test]
    fn bd_permanent_refusal_is_distinguished_from_unknown_failure() -> Result<(), Box<dyn std::error::Error>> {
        use super::{BdFailure, definitely_refused, permanent_bd_refusal};

        let refused = anyhow::Error::new(BdFailure {
            actor: "lane-actor".into(),
            command: "update vb-abc --claim".into(),
            message: "bead already claimed".into(),
            permanent_refusal: true,
        });
        let ambiguous = anyhow::Error::new(BdFailure {
            actor: "lane-actor".into(),
            command: "update vb-abc --claim".into(),
            message: "connection reset".into(),
            permanent_refusal: false,
        });
        assert!(definitely_refused(&refused));
        assert!(!definitely_refused(&ambiguous));
        assert!(permanent_bd_refusal(b"bead not found: vb-abc"));
        assert!(permanent_bd_refusal(b"issue is closed"));
        assert!(!permanent_bd_refusal(b"could not connect to beads database"));
        assert!(!permanent_bd_refusal(b"timeout while updating issue"));
        assert!(refused.to_string().contains("bd --actor lane-actor"));
        Ok(())
    }

    #[test]
    fn state_lock_collapses_symlinked_parent_aliases() -> Result<(), Box<dyn std::error::Error>> {
        use std::fs;
        use std::time::{SystemTime, UNIX_EPOCH};

        let stamp = SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos();
        let root = std::env::temp_dir().join(format!("fleet-state-lock-{}-{stamp}", std::process::id()));
        fs::create_dir_all(root.join("real"))?;
        std::os::unix::fs::symlink(root.join("real"), root.join("alias"))?;
        let first_path = root.join("real/state.json");
        let alias_path = root.join("alias/state.json");
        let first = super::FileLock::acquire(&first_path)?;
        assert!(super::FileLock::acquire(&alias_path).is_err());
        drop(first);
        fs::remove_dir_all(root)?;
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
            owner: OWNER.into(),
            actor: ACTOR.into(),
            fleet: None,
            lane: None,
            _locks: Vec::new(),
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
