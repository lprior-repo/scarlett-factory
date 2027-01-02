use std::net::TcpListener as StdListener;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use base64::Engine as _;
use tokio::process::{Child, Command};

use crate::cluster;
use crate::error::{BenchError, Result};
use crate::http::Client;

pub const READY_ATTEMPTS: usize = 1_200;
pub const READY_PAUSE: Duration = Duration::from_millis(100);

const WORK_ENV: &str = "LATENCY_WORK_DIR";

pub fn encryption_key(seed: u64) -> String {
    let mut bytes = [0_u8; 32];
    for (chunk, index) in bytes.chunks_mut(8).zip(0_u64..) {
        chunk.copy_from_slice(&(seed ^ index).to_le_bytes());
    }
    base64::engine::general_purpose::STANDARD.encode(bytes)
}

pub fn free_port() -> Result<u16> {
    Ok(StdListener::bind("127.0.0.1:0")?.local_addr()?.port())
}

pub fn work_root() -> Result<PathBuf> {
    if let Some(dir) = std::env::var_os(WORK_ENV) {
        return Ok(PathBuf::from(dir));
    }
    let home = std::env::var_os("HOME")
        .ok_or_else(|| BenchError::Prerequisite(String::from("HOME is not set")))?;
    Ok(PathBuf::from(home).join(".local/state/scarlett-work"))
}

pub fn work_dir(label: &str) -> Result<PathBuf> {
    let dir = work_root()?.join(format!("scarlett-latency-{label}"));
    std::fs::create_dir_all(&dir)?;
    Ok(dir)
}

pub struct Server {
    child: Child,
    pid: u32,
    pub port: u16,
    pub home: PathBuf,
}

impl Server {
    pub async fn start(bin: &Path, home: &Path, url: &str, seed: u64) -> Result<Self> {
        std::fs::create_dir_all(home)?;
        let port = free_port()?;
        let path = std::env::var_os("PATH")
            .ok_or_else(|| BenchError::Server(String::from("PATH missing")))?;
        let log = std::fs::File::create(home.join("server.log"))?;
        let child = Command::new(bin)
            .current_dir(home)
            .env_clear()
            .env("PATH", path)
            .env("HOME", home)
            .env("DATABASE_URL", url)
            .env("FACTORY_CREDENTIAL_ENCRYPTION_KEY", encryption_key(seed))
            .env("SCARLETT_SKIP_DOTENV", "true")
            .env("SCARLETT_OFFLINE", "true")
            .env("SCARLETT_AUTO_REFRESH_PROVIDERS", "false")
            .env("SCARLETT_LOCAL_OBSERVABILITY", "1")
            .env("SCARLETT_LISTEN_ADDRESS", "127.0.0.1")
            .env("PORT", port.to_string())
            .stdin(Stdio::null())
            .stdout(Stdio::from(log.try_clone()?))
            .stderr(Stdio::from(log))
            .kill_on_drop(true)
            .spawn()
            .map_err(|error| {
                BenchError::Server(format!("cannot start {}: {error}", bin.display()))
            })?;
        let pid = child
            .id()
            .ok_or_else(|| BenchError::Server(String::from("server exited before it started")))?;
        cluster::register_pid(pid);
        let mut server = Self {
            child,
            pid,
            port,
            home: home.to_path_buf(),
        };
        server.wait_until_listening().await?;
        Ok(server)
    }

    async fn wait_until_listening(&mut self) -> Result<()> {
        for _ in 0..READY_ATTEMPTS {
            if self.child.try_wait()?.is_some() {
                return Err(BenchError::Server(format!(
                    "server exited before it was ready; see {}",
                    self.home.join("server.log").display()
                )));
            }
            if let Ok(client) = Client::connect(self.port).await {
                drop(client);
                return Ok(());
            }
            tokio::time::sleep(READY_PAUSE).await;
        }
        Err(BenchError::Server(String::from(
            "server never accepted a connection",
        )))
    }

    pub async fn client(&self) -> Result<Client> {
        Client::connect(self.port).await
    }

    pub async fn ready(&self, request: impl Fn(&mut Client) -> Result<()>) -> Result<()> {
        let mut client = self.client().await?;
        let mut last = None;
        for _ in 0..READY_ATTEMPTS {
            match request(&mut client) {
                Ok(()) => return Ok(()),
                Err(error) => last = Some(error),
            }
            client.reconnect().await?;
            tokio::time::sleep(READY_PAUSE).await;
        }
        Err(BenchError::Server(format!(
            "server never answered a request correctly: {}",
            last.map_or_else(|| String::from("no attempt"), |error| error.to_string())
        )))
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        cluster::unregister_pid(self.pid);
    }
}
