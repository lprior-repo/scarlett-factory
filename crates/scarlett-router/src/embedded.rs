//! Runs the router inside a host process on a loopback listener.

use crate::{
    LUNA, TARGETS,
    benchmark::{self, Benchmarks, slug},
    heartbeat::{affordable, now},
    net::{client, get, load, save},
    plan::Tuning,
    serve::{self, ReqwestUpstream},
};
use ai_deals_core::domain::LOCAL_MODEL;
use anyhow::{Context, Result, ensure};
use reqwest::Client;
use std::{
    io,
    net::SocketAddr,
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};
use tokio::{net::TcpListener, sync::watch, task::JoinHandle};
use tokio_util::sync::CancellationToken;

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
    pub async fn start(config: Config) -> Result<Self> {
        let Config {
            listen,
            state_dir,
            tuning,
            grace,
        } = config;
        ensure!(
            listen.ip().is_loopback(),
            "the model router must listen on a loopback address, not {listen}"
        );
        tokio::fs::create_dir_all(&state_dir)
            .await
            .with_context(|| format!("creating {}", state_dir.display()))?;
        let listener = TcpListener::bind(listen)
            .await
            .with_context(|| format!("model router cannot listen on {listen}"))?;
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
    match loaded.map_err(anyhow::Error::from).flatten() {
        Ok(scores) => scores,
        Err(error) => {
            eprintln!("model router: ignoring cached scores: {error:#}");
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
    let catalog = match get(http, &format!("{surplus}/api/markets")).await {
        Ok(page) => affordable(&page).unwrap_or_default(),
        Err(_) => Default::default(), // The book poll reports catalog failures.
    };
    let wanted = TARGETS
        .into_iter()
        .chain([LOCAL_MODEL, LUNA])
        .chain(catalog.iter().map(String::as_str))
        .map(slug)
        .collect();
    let mut errors = Vec::new();
    let found = benchmark::lookup(http, cached_scores(dir).await, wanted, &mut errors).await;
    for error in errors {
        eprintln!("model router: {error}");
    }
    let scores = match found {
        Ok((scores, true)) => Arc::new(scores),
        Ok((_, false)) => return,
        Err(error) => {
            eprintln!("model router: scores unavailable: {error:#}");
            return;
        }
    };
    updates.send_replace(Arc::clone(&scores));
    let dir = dir.to_owned();
    let saved = tokio::task::spawn_blocking(move || save(&dir, SCORES, scores.as_ref())).await;
    if let Err(error) = saved.map_err(anyhow::Error::from).flatten() {
        eprintln!("model router: scores not saved: {error:#}");
    }
}
