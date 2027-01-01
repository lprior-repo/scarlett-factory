use std::sync::{Arc, Weak};
use std::time::Duration;

use sqlx::{PgPool, postgres::PgListener};
use tokio::sync::broadcast;
use tokio::task::JoinHandle;
use uuid::Uuid;

pub const CHANNEL: &str = "scarlett_run_stream";
const RECONNECT: Duration = Duration::from_secs(1);
const BACKLOG: usize = 1024;

struct Listener(JoinHandle<()>);

impl Drop for Listener {
    fn drop(&mut self) {
        self.0.abort();
    }
}

#[derive(Clone)]
pub struct Signals {
    sender: Arc<broadcast::Sender<Uuid>>,
    _listener: Option<Arc<Listener>>,
}

impl Signals {
    pub fn silent() -> Self {
        Self {
            sender: Arc::new(broadcast::channel(BACKLOG).0),
            _listener: None,
        }
    }

    pub fn listen(pool: &PgPool) -> Self {
        let sender = Arc::new(broadcast::channel(BACKLOG).0);
        let task = tokio::spawn(run_listener(pool.clone(), Arc::downgrade(&sender)));
        Self {
            sender,
            _listener: Some(Arc::new(Listener(task))),
        }
    }

    pub fn wake(&self, run: Uuid) {
        let _ = self.sender.send(run);
    }

    pub(super) fn subscribe(&self, run: Uuid) -> Subscription {
        Subscription {
            run,
            receiver: self.sender.subscribe(),
        }
    }
}

pub(super) struct Subscription {
    run: Uuid,
    receiver: broadcast::Receiver<Uuid>,
}

impl Subscription {
    pub(super) async fn changed(&mut self) {
        for _ in 0..=BACKLOG {
            match self.receiver.recv().await {
                Ok(woken) if woken == self.run || woken.is_nil() => return,
                Ok(_) => {}
                Err(broadcast::error::RecvError::Lagged(_)) => return,
                Err(broadcast::error::RecvError::Closed) => {
                    std::future::pending::<()>().await;
                }
            }
        }
    }
}

async fn run_listener(pool: PgPool, inner: Weak<broadcast::Sender<Uuid>>) {
    loop {
        let Some(live) = inner.upgrade() else {
            return;
        };
        let connected = connect(&pool).await;
        let _ = live.send(Uuid::nil());
        drop(live);
        match connected {
            Ok(mut listener) => loop {
                match listener.recv().await {
                    Ok(notification) => {
                        let Some(live) = inner.upgrade() else {
                            return;
                        };
                        match notification.payload().parse::<Uuid>() {
                            Ok(run) => {
                                let _ = live.send(run);
                            }
                            Err(_) => {
                                let _ = live.send(Uuid::nil());
                            }
                        }
                    }
                    Err(error) => {
                        tracing::warn!(%error, "run stream listener lost its connection");
                        break;
                    }
                }
            },
            Err(error) => tracing::warn!(%error, "run stream listener cannot connect"),
        }
        tokio::time::sleep(RECONNECT).await;
    }
}

async fn connect(pool: &PgPool) -> Result<PgListener, sqlx::Error> {
    let mut listener = PgListener::connect_with(pool).await?;
    listener.listen(CHANNEL).await?;
    Ok(listener)
}
