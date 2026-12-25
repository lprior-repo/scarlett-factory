use std::cell::RefCell;
use std::collections::HashMap;
use std::future::Future;
use std::pin::Pin;
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll, Wake, Waker};

use serde_json::{Value, json};

use crate::linear::error::LinearError;
use crate::linear::transport::HttpResponse;

pub type Fut<T> = Pin<Box<dyn Future<Output = T>>>;

pub type RefreshResult = Result<String, LinearError>;

#[derive(Clone, PartialEq)]
pub struct StoredConnection {
    pub access_token: String,
    pub refresh_token: Option<String>,
    pub expires_at_ms: Option<i64>,
    pub scope: Option<String>,
    pub workspace_name: Option<String>,
    pub workspace_url_key: Option<String>,
}

impl std::fmt::Debug for StoredConnection {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("StoredConnection")
            .field("access_token", &"[redacted]")
            .field(
                "refresh_token",
                &self.refresh_token.as_ref().map(|_| "[redacted]"),
            )
            .field("expires_at_ms", &self.expires_at_ms)
            .field("scope", &self.scope)
            .field("workspace_name", &self.workspace_name)
            .field("workspace_url_key", &self.workspace_url_key)
            .finish()
    }
}

impl StoredConnection {
    pub fn from_value(value: &Value) -> Option<Self> {
        Some(Self {
            access_token: value
                .get("accessToken")
                .and_then(Value::as_str)
                .map_or_else(String::new, str::to_owned),
            refresh_token: value
                .get("refreshToken")
                .and_then(Value::as_str)
                .map(str::to_owned),
            expires_at_ms: value.get("expiresAtMs").and_then(Value::as_i64),
            scope: value
                .get("scope")
                .and_then(Value::as_str)
                .map(str::to_owned),
            workspace_name: value
                .get("workspaceName")
                .and_then(Value::as_str)
                .map(str::to_owned),
            workspace_url_key: value
                .get("workspaceUrlKey")
                .and_then(Value::as_str)
                .map(str::to_owned),
        })
    }

    pub fn to_value(&self) -> Value {
        json!({
            "accessToken": self.access_token,
            "refreshToken": self.refresh_token,
            "expiresAtMs": self.expires_at_ms,
            "scope": self.scope,
            "workspaceName": self.workspace_name,
            "workspaceUrlKey": self.workspace_url_key,
        })
    }
}

pub trait TokenFetch {
    fn fetch_tokens(&self, form: Vec<(String, String)>) -> Fut<Result<HttpResponse, LinearError>>;
}

pub trait ConnectionStoreAsync {
    fn load(&self, org_id: &str) -> Fut<Result<Option<StoredConnection>, LinearError>>;
    fn update(
        &self,
        org_id: &str,
        merge: Rc<dyn Fn(StoredConnection) -> StoredConnection>,
    ) -> Fut<Result<(), LinearError>>;
}

#[derive(Default)]
struct WaiterList {
    wakers: Mutex<Vec<Waker>>,
}

impl WaiterList {
    fn register(&self, waker: &Waker) {
        let mut wakers = match self.wakers.lock() {
            Ok(wakers) => wakers,
            Err(poisoned) => poisoned.into_inner(),
        };
        if !wakers.iter().any(|known| known.will_wake(waker)) {
            wakers.push(waker.clone());
        }
    }

    fn wake_all(&self) {
        let mut wakers = match self.wakers.lock() {
            Ok(wakers) => wakers,
            Err(poisoned) => poisoned.into_inner(),
        };
        std::mem::take(&mut *wakers)
            .into_iter()
            .for_each(Waker::wake);
    }
}

impl Wake for WaiterList {
    fn wake(self: Arc<Self>) {
        self.wake_all();
    }

    fn wake_by_ref(self: &Arc<Self>) {
        self.wake_all();
    }
}

struct Shared {
    result: RefCell<Option<RefreshResult>>,
    running: RefCell<Option<Fut<RefreshResult>>>,
    waiters: Arc<WaiterList>,
}

#[derive(Clone)]
pub struct RefreshFlight {
    shared: Rc<Shared>,
}

impl RefreshFlight {
    fn drive(&self) -> Option<RefreshResult> {
        if let Some(done) = self.shared.result.borrow().clone() {
            return Some(done);
        }
        let mut running = self.shared.running.borrow_mut().take()?;
        let waker = Waker::from(Arc::clone(&self.shared.waiters));
        match running.as_mut().poll(&mut Context::from_waker(&waker)) {
            Poll::Ready(done) => {
                *self.shared.result.borrow_mut() = Some(done.clone());
                self.shared.waiters.wake_all();
                Some(done)
            }
            Poll::Pending => {
                *self.shared.running.borrow_mut() = Some(running);
                None
            }
        }
    }

    pub fn wait(&self) -> RefreshWait {
        RefreshWait {
            flight: self.clone(),
        }
    }
}

pub struct RefreshWait {
    flight: RefreshFlight,
}

impl Future for RefreshWait {
    type Output = RefreshResult;

    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<RefreshResult> {
        self.flight.shared.waiters.register(cx.waker());
        match self.flight.drive() {
            Some(done) => Poll::Ready(done),
            None => Poll::Pending,
        }
    }
}

pub struct RefreshCoordinator {
    client_id: Rc<str>,
    client_secret: Rc<str>,
    now_ms: i64,
    token_fetch: Rc<dyn TokenFetch>,
    store: Rc<dyn ConnectionStoreAsync>,
    state: Rc<RefCell<HashMap<String, Rc<RefreshFlight>>>>,
}

impl RefreshCoordinator {
    pub fn new(
        client_id: &str,
        client_secret: &str,
        now_ms: i64,
        token_fetch: Rc<dyn TokenFetch>,
        store: Rc<dyn ConnectionStoreAsync>,
    ) -> Rc<Self> {
        Rc::new(Self {
            client_id: Rc::from(client_id),
            client_secret: Rc::from(client_secret),
            now_ms,
            token_fetch,
            store,
            state: Rc::default(),
        })
    }
}
