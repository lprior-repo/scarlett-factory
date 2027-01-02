mod bootstrap;
mod error;
mod tools;

pub use error::ReplayDbError;
pub use tools::ToolPaths;

use std::fs;
use std::path::{Path, PathBuf};

use tempfile::TempDir;

use bootstrap::{
    DB_NAME, DB_USER, HOST, allocate_port, pg_ctl_stop_command, run_initdb, run_pg_ctl_start,
    run_pg_ctl_stop, wait_for_ready,
};
use tools::ValidatedToolPaths;

const DATA_SUBDIR: &str = "data";
const SOCKET_SUBDIR: &str = "socket";
const LOG_FILE: &str = "server.log";

pub struct ReplayDb {
    tools: ValidatedToolPaths,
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
        let _ = pg_ctl_stop_command(self.tools.pg_ctl_path(), &self.data_dir)
            .into_std()
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status();
    }
}

impl ReplayDb {
    pub async fn start(tools: ToolPaths) -> Result<Self, ReplayDbError> {
        let tools = tools.validate()?;
        let tempdir = TempDir::new()?;
        let root = tempdir.path().to_path_buf();
        let data_dir = root.join(DATA_SUBDIR);
        let socket_dir = root.join(SOCKET_SUBDIR);
        let log_path = root.join(LOG_FILE);
        fs::create_dir_all(&socket_dir)?;
        run_initdb(&tools, &data_dir).await?;
        // PostgreSQL must bind the port itself. Minimize the handoff window and
        // retry once only if another process won the bind.
        let mut port = allocate_port()?;
        let mut started = run_pg_ctl_start(&tools, &data_dir, &log_path, &socket_dir, port).await;
        if matches!(&started, Err(ReplayDbError::ToolFailed { stderr, .. })
            if stderr.contains("Address already in use"))
        {
            port = allocate_port()?;
            started = run_pg_ctl_start(&tools, &data_dir, &log_path, &socket_dir, port).await;
        }
        let ready = match started {
            Ok(()) => wait_for_ready(port, &log_path).await,
            Err(error) => Err(error),
        };
        // A failed or timed-out start can still leave the server running.
        if let Err(error) = ready {
            let _ = run_pg_ctl_stop(&tools, &data_dir).await;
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
        run_pg_ctl_stop(&self.tools, &self.data_dir).await?;
        if let Some(mut tempdir) = self.tempdir.take() {
            tempdir.disable_cleanup(true);
        }
        let root = std::mem::take(&mut self.root);
        fs::remove_dir_all(&root).map_err(|error| ReplayDbError::Removal {
            path: root,
            message: error.to_string(),
            error: Box::new(error),
        })?;
        Ok(())
    }
}
