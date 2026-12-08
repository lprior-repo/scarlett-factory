//! Linear OAuth single-flight refresh: `getFreshAccessToken` with the JS per-org
//! in-flight map, ported from `integrations/linear/integration.js`.
//!
//! The JS coordinates concurrent refreshes with a `Map<orgId, promise>`: the first
//! caller starts the refresh and stores the promise, and concurrent callers for the
//! same org join that promise instead of starting a second exchange (Linear rotates
//! refresh tokens, so two exchanges with the same token would invalidate each
//! other). This port mirrors that with [`RefreshCoordinator`], which holds the same
//! map and shares one [`RefreshFlight`] per org.
//!
//! The ports are async, as the JS awaits `storage.connections.*` and `fetch`; the
//! coordinator is driven by the caller's executor, so two racing callers interleave
//! exactly as they do in Node. The synchronous single-caller projection lives in
//! [`crate::oauth::fresh_access_token`].

use std::cell::RefCell;
use std::collections::HashMap;
use std::future::Future;
use std::pin::Pin;
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll, Wake, Waker};

use serde_json::{Value, json};

use crate::error::LinearError;
use crate::oauth::{TokenSet, is_expiring, normalize_token_response, token_form, usable};
use crate::transport::HttpResponse;

/// A boxed future, the Rust form of the JS promise the original returns.
pub type Fut<T> = Pin<Box<dyn Future<Output = T>>>;

/// The outcome every caller of a refresh receives: the fresh access token, or the
/// error that ended the refresh.
pub type RefreshResult = Result<String, LinearError>;

/// The org's stored Linear connection as `storage.connections` holds it. The token
/// fields are what the refresh rules read; the workspace fields are the row's other
/// data, which `#updateTokens` preserves with `...data`.
#[derive(Debug, Clone, PartialEq)]
pub struct StoredConnection {
    pub access_token: String,
    pub refresh_token: Option<String>,
    pub expires_at_ms: Option<i64>,
    pub scope: Option<String>,
    pub workspace_name: Option<String>,
    pub workspace_url_key: Option<String>,
}

impl StoredConnection {
    /// Builds the row from the `data` object the JS storage returns.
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

    /// The `data` object shape, for the journal and the final-row comparison.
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

/// Linear's token endpoint: the `fetch` inside `#requestTokens`. The coordinator
/// builds the form and normalizes the response; this seam performs the POST.
pub trait TokenFetch {
    fn fetch_tokens(&self, form: Vec<(String, String)>) -> Fut<Result<HttpResponse, LinearError>>;
}

/// The host's connection storage, awaited as the JS awaits `storage.connections.*`.
/// `update` mirrors `storage.connections.update`: `merge` is applied to the row as it
/// is at write time, so the rotation is never based on a stale read.
pub trait ConnectionStoreAsync {
    fn load(&self, org_id: &str) -> Fut<Result<Option<StoredConnection>, LinearError>>;
    fn update(
        &self,
        org_id: &str,
        merge: Rc<dyn Fn(StoredConnection) -> StoredConnection>,
    ) -> Fut<Result<(), LinearError>>;
}

/// Wakes every waiter of a flight when anything the flight awaits becomes ready.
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

/// One refresh of an org's Linear connection, shared by everyone who asks while it
/// runs: the JS `#inflightRefreshes` value. Whichever waiter is polled drives it.
#[derive(Clone)]
pub struct RefreshFlight {
    shared: Rc<Shared>,
}

impl RefreshFlight {
    fn new(running: Fut<RefreshResult>) -> Self {
        Self {
            shared: Rc::new(Shared {
                result: RefCell::new(None),
                running: RefCell::new(Some(running)),
                waiters: Arc::default(),
            }),
        }
    }

    /// Runs the refresh as far as it can go now, recording its result when it ends.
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

    /// A future of the refresh's outcome.
    pub fn wait(&self) -> RefreshWait {
        RefreshWait {
            flight: self.clone(),
        }
    }
}

/// Awaits a [`RefreshFlight`].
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

/// Coordinates concurrent access-token refreshes for one Linear integration, holding
/// the JS `#inflightRefreshes` map. One exchange per org; concurrent callers share it.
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

    /// `getFreshAccessToken`: return a usable access token for `connection`,
    /// refreshing it when the recorded expiry is past or imminent. An unexpired token
    /// is returned as is. Otherwise the stored row is re-read; if it is still expired
    /// the refresh runs against the row's refresh token and the rotated set is stored,
    /// and a caller that got there first has its in-flight refresh shared instead. A
    /// 400/401 from the refresh endpoint, or a missing row or refresh token, means
    /// reauthorization is required.
    pub fn get_fresh_access_token(
        self: &Rc<Self>,
        org_id: &str,
        connection: StoredConnection,
    ) -> Fut<RefreshResult> {
        let me = Rc::clone(self);
        let org_key = org_id.to_owned();
        Box::pin(async move {
            if !is_expiring(connection.expires_at_ms, me.now_ms) {
                return Ok(connection.access_token);
            }
            if usable(connection.refresh_token.as_deref()).is_none() {
                return Err(LinearError::ReauthRequired);
            }
            let existing = me.state.borrow().get(&org_key).cloned();
            if let Some(flight) = existing {
                return flight.wait().await;
            }
            let latest = match me.store.load(&org_key).await {
                Ok(Some(latest)) => latest,
                Ok(None) => return Err(LinearError::ReauthRequired),
                Err(error) => return Err(error),
            };
            let existing = me.state.borrow().get(&org_key).cloned();
            if let Some(flight) = existing {
                return flight.wait().await;
            }
            if !is_expiring(latest.expires_at_ms, me.now_ms) {
                return Ok(latest.access_token);
            }
            let refresh_token = match usable(latest.refresh_token.as_deref()) {
                Some(token) => token.to_owned(),
                None => return Err(LinearError::ReauthRequired),
            };
            let flight = me.start_refresh(&org_key, &refresh_token);
            me.state
                .borrow_mut()
                .insert(org_key.clone(), Rc::clone(&flight));
            flight.wait().await
        })
    }

    /// The refresh the JS runs as an immediately-invoked async function: exchange the
    /// refresh token, store the rotated set, return the new access token. A 400/401
    /// becomes reauthorization; any other error is rethrown. The in-flight entry is
    /// removed when the refresh settles, as the JS `finally` does.
    fn start_refresh(self: &Rc<Self>, org_key: &str, refresh_token: &str) -> Rc<RefreshFlight> {
        let state = Rc::clone(&self.state);
        let store = Rc::clone(&self.store);
        let token_fetch = Rc::clone(&self.token_fetch);
        let client_id = Rc::clone(&self.client_id);
        let client_secret = Rc::clone(&self.client_secret);
        let now_ms = self.now_ms;
        let org = org_key.to_owned();
        let refresh = refresh_token.to_owned();
        let running: Fut<RefreshResult> = Box::pin(async move {
            let outcome = async {
                let form = token_form(
                    &[
                        ("grant_type", "refresh_token"),
                        ("refresh_token", refresh.as_str()),
                    ],
                    &client_id,
                    &client_secret,
                );
                let response = token_fetch.fetch_tokens(form).await?;
                let tokens = normalize_token_response(&response, "token refresh", now_ms)?;
                let access_token = tokens.access_token.clone();
                let merge: Rc<dyn Fn(StoredConnection) -> StoredConnection> =
                    Rc::new(move |row| apply_tokens_stored(row, &tokens));
                store.update(&org, merge).await?;
                Ok::<String, LinearError>(access_token)
            }
            .await;
            let outcome = match outcome {
                Err(LinearError::TokenRequest {
                    status: 400 | 401, ..
                }) => Err(LinearError::ReauthRequired),
                other => other,
            };
            state.borrow_mut().remove(&org);
            outcome
        });
        Rc::new(RefreshFlight::new(running))
    }
}

/// `#updateTokens`' row merge on the stored row: the rotated tokens replace the row's
/// tokens, the workspace fields are preserved (`...data`), and the scope is kept when
/// the response carried none (`tokens.scope ?? data.scope`).
fn apply_tokens_stored(row: StoredConnection, tokens: &TokenSet) -> StoredConnection {
    StoredConnection {
        access_token: tokens.access_token.clone(),
        refresh_token: tokens.refresh_token.clone(),
        expires_at_ms: tokens.expires_at_ms,
        scope: tokens.scope.clone().or(row.scope),
        workspace_name: row.workspace_name,
        workspace_url_key: row.workspace_url_key,
    }
}
