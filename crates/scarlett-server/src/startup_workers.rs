use std::{future::Future, time::Duration};
use tokio::{sync::watch, task::JoinHandle};

pub(super) struct Workers {
    stop: watch::Receiver<bool>,
    failure: watch::Sender<Option<&'static str>>,
}

struct Exit {
    lane: &'static str,
    stop: watch::Receiver<bool>,
    failure: watch::Sender<Option<&'static str>>,
}

impl Drop for Exit {
    fn drop(&mut self) {
        if !*self.stop.borrow() {
            self.failure.send_if_modified(|first| {
                if first.is_some() {
                    return false;
                }
                *first = Some(self.lane);
                true
            });
        }
    }
}

impl Workers {
    pub(super) fn new(stop: watch::Receiver<bool>) -> Self {
        Self { stop, failure: watch::channel(None).0 }
    }

    pub(super) fn spawn<F>(&self, lane: &'static str, work: F) -> JoinHandle<F::Output>
    where
        F: Future + Send + 'static,
        F::Output: Send + 'static,
    {
        let exit = Exit {
            lane,
            stop: self.stop.clone(),
            failure: self.failure.clone(),
        };
        tokio::spawn(async move {
            let _exit = exit;
            work.await
        })
    }

    pub(super) async fn failed(&self) {
        let mut failure = self.failure.subscribe();
        drop(failure.wait_for(Option::is_some).await);
    }

    pub(super) fn result(&self) -> std::io::Result<()> {
        match *self.failure.borrow() {
            Some(lane) => Err(std::io::Error::other(format!("native {lane} worker exited before shutdown"))),
            None => Ok(()),
        }
    }
}

pub(super) async fn refresh_until_stop(
    mut stop: watch::Receiver<bool>,
    refresh: impl Future<Output = ()>,
) {
    tokio::select! {
        biased;
        _ = stop.wait_for(|done| *done) => {}
        () = refresh => tracing::warn!("Provider registry refresh stopped"),
    }
}

pub(super) async fn drain_index(
    lane: &str,
    worker: Option<JoinHandle<()>>,
) -> std::io::Result<()> {
    let Some(mut worker) = worker else { return Ok(()) };
    let outcome = match tokio::time::timeout(Duration::from_secs(5), &mut worker).await {
        Ok(result) => result,
        Err(_) => {
            worker.abort();
            match tokio::time::timeout(Duration::from_secs(1), worker).await.map_err(|_| {
                std::io::Error::new(std::io::ErrorKind::TimedOut, format!("{lane} index worker did not cancel"))
            })? {
                Err(error) if error.is_cancelled() => {
                    eprintln!("{lane} index builds stopped at shutdown; the next start resumes them");
                    return Ok(());
                }
                result => result,
            }
        }
    };
    outcome.map_err(|error| std::io::Error::other(format!("{lane} index worker: {error}")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn premature_exit_is_retained_before_listener_starts() {
        let (_stop, rx) = watch::channel(false);
        let workers = Workers::new(rx);
        workers.spawn("queue", async {}).await.unwrap();
        tokio::time::timeout(Duration::from_secs(1), workers.failed()).await.unwrap();
        assert!(workers.result().unwrap_err().to_string().contains("queue"));
    }

    #[tokio::test]
    async fn aborted_worker_wakes_server_even_before_first_poll() {
        let (_stop, rx) = watch::channel(false);
        let workers = Workers::new(rx);
        let task = workers.spawn("dispatcher", std::future::pending::<()>());
        task.abort();
        assert!(task.await.unwrap_err().is_cancelled());
        tokio::time::timeout(Duration::from_secs(1), workers.failed()).await.unwrap();
        assert!(workers.result().is_err());
    }

    #[tokio::test]
    async fn orderly_exit_cancels_inflight_refresh_without_failure() {
        let (stop, rx) = watch::channel(false);
        let workers = Workers::new(rx.clone());
        let (started, ready) = tokio::sync::oneshot::channel();
        let (release, pending) = tokio::sync::oneshot::channel::<()>();
        let task = workers.spawn("refresh", refresh_until_stop(rx, async move {
            started.send(()).unwrap();
            pending.await.unwrap();
        }));
        ready.await.unwrap();
        stop.send_replace(true);
        tokio::time::timeout(Duration::from_secs(1), task).await.unwrap().unwrap();
        assert!(release.is_closed());
        workers.result().unwrap();
    }

    #[tokio::test]
    async fn failed_index_join_is_not_a_clean_shutdown() {
        let task = tokio::spawn(std::future::pending::<()>());
        task.abort();
        let error = drain_index("performance", Some(task)).await.unwrap_err();
        assert!(error.to_string().contains("performance"));
    }
}
