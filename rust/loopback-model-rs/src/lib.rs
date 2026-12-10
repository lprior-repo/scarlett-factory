pub mod fixture;
pub mod server;
pub mod wire;

use std::net::Ipv4Addr;
use std::net::SocketAddr;
use std::path::PathBuf;

use tokio::net::TcpListener;
use tokio::task::JoinHandle;

pub use fixture::FixtureEntry;
pub use fixture::FixtureResponse;
pub use fixture::Fixtures;
pub use server::serve;

pub async fn spawn(fixtures: Fixtures) -> Result<(SocketAddr, JoinHandle<()>), LoopbackError> {
    let runtime = tokio::runtime::Handle::try_current().map_err(|_| LoopbackError::NoRuntime)?;
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
        .await
        .map_err(|source| LoopbackError::Bind { source })?;
    let address = listener
        .local_addr()
        .map_err(|source| LoopbackError::LocalAddress { source })?;
    let handle = runtime.spawn(async move {
        if let Err(error) = server::serve(listener, fixtures).await {
            eprintln!("loopback-model-rs: {error}");
        }
    });
    Ok((address, handle))
}

#[derive(Debug, thiserror::Error)]
pub enum LoopbackError {
    #[error("cannot read fixture directory {path}: {source}")]
    FixtureDirectory {
        path: PathBuf,
        source: std::io::Error,
    },
    #[error("cannot read fixture file {path}: {source}")]
    FixtureFile {
        path: PathBuf,
        source: std::io::Error,
    },
    #[error("fixture line {line} is not valid JSON: {source}")]
    FixtureLine {
        line: usize,
        source: serde_json::Error,
    },
    #[error("fixture line {line} has an invalid shape: {message}")]
    FixtureShape { line: usize, message: String },
    #[error("cannot bind the loopback listener: {source}")]
    Bind { source: std::io::Error },
    #[error("cannot resolve the loopback address: {source}")]
    LocalAddress { source: std::io::Error },
    #[error("spawn requires a running tokio runtime")]
    NoRuntime,
    #[error("loopback serve failed: {source}")]
    Serve { source: std::io::Error },
}
