//! A shared in-flight load: the original's `#loading` promise. Every `describe` of a project that
//! finds a load running awaits the same one, and it keeps running when the caller that started it
//! goes away, because whichever waiter is polled drives it.

use std::cell::RefCell;
use std::future::Future;
use std::pin::Pin;
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll, Wake, Waker};

use super::types::{BoardDescription, Fut};

/// The outcome every waiter of a load receives.
pub type LoadResult = Result<Rc<BoardDescription>, String>;

/// Wakes every waiter of a load when anything the load awaits becomes ready.
#[derive(Default)]
struct WaiterList {
    wakers: Mutex<Vec<Waker>>,
}

impl WaiterList {
    fn register(&self, waker: &Waker) {
        if let Ok(mut wakers) = self.wakers.lock()
            && !wakers.iter().any(|known| known.will_wake(waker))
        {
            wakers.push(waker.clone());
        }
    }

    fn wake_all(&self) {
        let woken = self
            .wakers
            .lock()
            .map(|mut wakers| std::mem::take(&mut *wakers))
            .unwrap_or_default();
        for waker in woken {
            waker.wake();
        }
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
    result: RefCell<Option<LoadResult>>,
    running: RefCell<Option<Fut<LoadResult>>>,
    waiters: Arc<WaiterList>,
}

/// One load of a project's boards, shared by everyone who asks while it runs.
#[derive(Clone)]
pub struct Flight {
    id: u64,
    shared: Rc<Shared>,
}

impl Flight {
    pub fn new(id: u64, load: Fut<LoadResult>) -> Self {
        Self {
            id,
            shared: Rc::new(Shared {
                result: RefCell::new(None),
                running: RefCell::new(Some(load)),
                waiters: Arc::default(),
            }),
        }
    }

    pub fn id(&self) -> u64 {
        self.id
    }

    /// Runs the load as far as it can go now, and records its result when it finishes.
    pub fn drive(&self) -> Option<LoadResult> {
        if let Some(done) = self.shared.result.borrow().clone() {
            return Some(done);
        }
        let mut load = self.shared.running.borrow_mut().take()?;
        let waker = Waker::from(Arc::clone(&self.shared.waiters));
        match load.as_mut().poll(&mut Context::from_waker(&waker)) {
            Poll::Ready(done) => {
                *self.shared.result.borrow_mut() = Some(done.clone());
                self.shared.waiters.wake_all();
                Some(done)
            }
            Poll::Pending => {
                *self.shared.running.borrow_mut() = Some(load);
                None
            }
        }
    }

    /// A future of the load's result.
    pub fn wait(&self) -> FlightWait {
        FlightWait {
            flight: self.clone(),
        }
    }
}

/// Awaits a [`Flight`].
pub struct FlightWait {
    flight: Flight,
}

impl Future for FlightWait {
    type Output = LoadResult;

    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<LoadResult> {
        let flight = &self.flight;
        flight.shared.waiters.register(cx.waker());
        match flight.drive() {
            Some(done) => Poll::Ready(done),
            None => Poll::Pending,
        }
    }
}

/// Polls every future until all have finished (`Promise.all` of futures that never fail).
pub struct JoinAll {
    pending: Vec<Option<Fut<()>>>,
}

impl JoinAll {
    pub fn new(futures: Vec<Fut<()>>) -> Self {
        Self {
            pending: futures.into_iter().map(Some).collect(),
        }
    }
}

impl Future for JoinAll {
    type Output = ();

    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<()> {
        let mut all_done = true;
        for slot in &mut self.pending {
            if let Some(future) = slot
                && future.as_mut().poll(cx).is_ready()
            {
                *slot = None;
            }
            all_done &= slot.is_none();
        }
        if all_done {
            Poll::Ready(())
        } else {
            Poll::Pending
        }
    }
}

/// Gives up the turn once: the `await` of an already settled value in the original, which still
/// lets everything queued run first. It wakes itself, so whoever polls the flight resumes it.
#[derive(Default)]
pub struct YieldNow {
    yielded: bool,
}

impl Future for YieldNow {
    type Output = ();

    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<()> {
        if self.yielded {
            return Poll::Ready(());
        }
        self.yielded = true;
        cx.waker().wake_by_ref();
        Poll::Pending
    }
}
