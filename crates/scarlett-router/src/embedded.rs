//! Runs the router inside a host process on a loopback listener.

use crate::{
    LUNA, TARGETS,
    benchmark::{self, Benchmarks, slug},
    heartbeat::{affordable, now},
    net::{client, get, load, save},
    plan::Tuning,
    serve::{self, ReqwestUpstream},
};
use ai_deals_core::domain::BASELINE_MODEL;
use reqwest::Client;
use std::{
    io,
    net::SocketAddr,
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};
use thiserror::Error;
use tokio::{net::TcpListener, sync::watch, task::JoinHandle};
use tokio_util::sync::CancellationToken;

/// Typed error for [`Embedded::start`]: callers can match on the failure kind
/// instead of parsing flattened strings.
#[derive(Debug, Error)]
pub enum EmbeddedError {
    #[error("the model router must listen on a loopback address, not {0}")]
    NotLoopback(SocketAddr),
    #[error("creating {}: {}", .1.display(), .0)]
    CreateStateDir(#[source] std::io::Error, PathBuf),
    #[error("model router cannot listen on {}: {}", .1, .0)]
    Listen(#[source] std::io::Error, SocketAddr),
    #[error("reading the model router listener address")]
    LocalAddr(#[from] std::io::Error),
    #[error("building the model router HTTP client")]
    Client(#[from] reqwest::Error),
    #[error("starting the model router server")]
    Serve(#[from] anyhow::Error),
}

const SCORES: &str = "benchmarks.json";
const SCORE_REFRESH: Duration = Duration::from_secs(300);
const SCORE_RETRY: Duration = Duration::from_secs(30);

pub struct Config {
    pub listen: SocketAddr,
    /// Holds the cached benchmark scores between restarts.
    pub state_dir: PathBuf,
    pub tuning: Tuning,
    /// How long active requests may finish after shutdown starts.
    pub grace: Duration,
}

pub struct Embedded {
    addr: SocketAddr,
    stop: CancellationToken,
    failed: CancellationToken,
    task: JoinHandle<io::Result<()>>,
}

impl Embedded {
    /// Binds before returning, so a taken port fails the host's startup.
    pub async fn start(config: Config) -> Result<Self, EmbeddedError> {
        let Config {
            listen,
            state_dir,
            tuning,
            grace,
        } = config;
        if !listen.ip().is_loopback() {
            return Err(EmbeddedError::NotLoopback(listen));
        }
        tokio::fs::create_dir_all(&state_dir)
            .await
            .map_err(|error| EmbeddedError::CreateStateDir(error, state_dir.clone()))?;
        let listener = TcpListener::bind(listen)
            .await
            .map_err(|error| EmbeddedError::Listen(error, listen))?;
        let addr = listener.local_addr()?;
        let http = client().build()?;
        let (updates, scores) = watch::channel(Arc::new(cached_scores(&state_dir).await));
        let surplus = tuning.surplus.clone();
        let (router, background, drain) =
            serve::live_app(scores, http.clone(), ReqwestUpstream(http.clone()), tuning)?;
        let stop = CancellationToken::new();
        let stopped = stop.clone().cancelled_owned();
        let failed = CancellationToken::new();
        let on_exit = failed.clone().drop_guard();
        let task = tokio::spawn(async move {
            let _on_exit = on_exit;
            let work = async {
                // The first book poll fails without scores.
                if !updates.borrow().recent(now().get()) {
                    refresh_scores(&http, &state_dir, &surplus, &updates).await;
                }
                tokio::join!(background, async {
                    loop {
                        let wait = if updates.borrow().recent(now().get()) {
                            SCORE_REFRESH
                        } else {
                            SCORE_RETRY
                        };
                        tokio::time::sleep(wait).await;
                        refresh_scores(&http, &state_dir, &surplus, &updates).await;
                    }
                });
            };
            tokio::select! {
                result = drain.serve(listener, router, stopped, grace) => result,
                () = work => Err(io::Error::other("model router background work stopped")),
            }
        });
        Ok(Self {
            addr,
            stop,
            failed,
            task,
        })
    }

    /// Resolves when the router stops, including by a panic.
    pub fn failure(&self) -> impl Future<Output = ()> + Send + use<> {
        self.failed.clone().cancelled_owned()
    }

    pub fn base_url(&self) -> String {
        format!("http://{}/v1", self.addr)
    }

    /// Refuses new requests, lets active ones finish within the grace period.
    pub async fn shutdown(self) -> io::Result<()> {
        self.stop.cancel();
        self.task.await.map_err(io::Error::other)?
    }
}

async fn cached_scores(dir: &Path) -> Benchmarks {
    let dir = dir.to_owned();
    let loaded = tokio::task::spawn_blocking(move || load(&dir, SCORES)).await;
    match loaded
        .map_err(anyhow::Error::from)
        .and_then(|r| r.map_err(anyhow::Error::from))
    {
        Ok(scores) => scores,
        Err(error) => {
            crate::elog!("model router: ignoring cached scores: {error:#}");
            Benchmarks::default()
        }
    }
}

async fn refresh_scores(
    http: &Client,
    dir: &Path,
    surplus: &str,
    updates: &watch::Sender<Arc<Benchmarks>>,
) {
    let catalog = match get(http, &crate::plan::join_base(surplus, "api/markets")).await {
        Ok(page) => affordable(&page).unwrap_or_default(),
        Err(_) => Default::default(), // The book poll reports catalog failures.
    };
    let wanted = TARGETS
        .into_iter()
        .chain([BASELINE_MODEL, LUNA])
        .chain(catalog.iter().map(String::as_str))
        .map(slug)
        .collect();
    let mut errors = Vec::new();
    let found = benchmark::lookup(http, cached_scores(dir).await, wanted, &mut errors).await;
    for error in errors {
        crate::elog!("model router: {error}");
    }
    let scores = match found {
        Ok((scores, true)) => Arc::new(scores),
        Ok((_, false)) => return,
        Err(error) => {
            crate::elog!("model router: scores unavailable: {error:#}");
            return;
        }
    };
    updates.send_replace(Arc::clone(&scores));
    let dir = dir.to_owned();
    let saved = tokio::task::spawn_blocking(move || save(&dir, SCORES, scores.as_ref())).await;
    if let Err(error) = saved
        .map_err(anyhow::Error::from)
        .and_then(|r| r.map_err(anyhow::Error::from))
    {
        crate::elog!("model router: scores not saved: {error:#}");
    }
}
