mod bootstrap;
mod error;
mod tools;

pub use error::ReplayDbError;
pub use tools::ToolPaths;

use std::fs;
use std::path::{Path, PathBuf};

use tempfile::TempDir;

use bootstrap::{
    DB_NAME, DB_USER, HOST, allocate_port, run_initdb, run_pg_ctl_start, run_pg_ctl_stop,
    wait_for_ready,
};

const DATA_SUBDIR: &str = "data";
const SOCKET_SUBDIR: &str = "socket";
const LOG_FILE: &str = "server.log";

pub struct ReplayDb {
    tools: ToolPaths,
    root: PathBuf,
    data_dir: PathBuf,
    socket_dir: PathBuf,
    port: u16,
    tempdir: Option<TempDir>,
}

impl Drop for ReplayDb {
    fn drop(&mut self) {
        if self.tempdir.is_none() {
            return;
        }
        let _ = std::process::Command::new(&self.tools.pg_ctl)
            .arg("-D")
            .arg(&self.data_dir)
            .arg("-w")
            .arg("-t")
            .arg("30")
            .arg("-m")
            .arg("fast")
            .arg("stop")
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status();
    }
}

impl ReplayDb {
    pub async fn start(tools: ToolPaths) -> Result<Self, ReplayDbError> {
        tools.validate()?;
        let tempdir = TempDir::new()?;
        let root = tempdir.path().to_path_buf();
        let data_dir = root.join(DATA_SUBDIR);
        let socket_dir = root.join(SOCKET_SUBDIR);
        let log_path = root.join(LOG_FILE);
        fs::create_dir_all(&socket_dir)?;
        let port = allocate_port()?;
        run_initdb(&tools.initdb, &data_dir).await?;
        run_pg_ctl_start(&tools.pg_ctl, &data_dir, &log_path, &socket_dir, port).await?;
        if let Err(error) = wait_for_ready(port, &log_path).await {
            let _ = run_pg_ctl_stop(&tools.pg_ctl, &data_dir).await;
            return Err(error);
        }
        Ok(Self {
            tools,
            root,
            data_dir,
            socket_dir,
            port,
            tempdir: Some(tempdir),
        })
    }

    #[must_use]
    pub fn url(&self) -> String {
        format!(
            "postgres://{DB_USER}@{HOST}:{port}/{DB_NAME}?sslmode=disable",
            port = self.port
        )
    }

    #[must_use]
    pub fn port(&self) -> u16 {
        self.port
    }

    #[must_use]
    pub fn data_dir(&self) -> &Path {
        &self.data_dir
    }

    #[must_use]
    pub fn socket_dir(&self) -> &Path {
        &self.socket_dir
    }

    pub async fn apply(&self, schema_sql: &str) -> Result<(), ReplayDbError> {
        let pool = sqlx::PgPool::connect(&self.url()).await?;
        sqlx::raw_sql(schema_sql).execute(&pool).await?;
        pool.close().await;
        Ok(())
    }

    pub async fn stop(mut self) -> Result<(), ReplayDbError> {
        run_pg_ctl_stop(&self.tools.pg_ctl, &self.data_dir).await?;
        if let Some(mut tempdir) = self.tempdir.take() {
            tempdir.disable_cleanup(true);
        }
        fs::remove_dir_all(&self.root).map_err(|error| ReplayDbError::Removal {
            path: self.root.clone(),
            message: error.to_string(),
        })?;
        Ok(())
    }
}
