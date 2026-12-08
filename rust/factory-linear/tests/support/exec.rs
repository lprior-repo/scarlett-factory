//! A single-threaded executor modelled on Node's event loop, so the replay interleaves the
//! store, token and GraphQL ports and the coordinator's own awaits as the capture's
//! `setImmediate` fakes did:
//! - a task runs until it blocks (the microtask queue is drained after every callback);
//! - `tick()` is `setImmediate`: it completes in the next round, after the immediates already
//!   queued, and a round runs only the immediates queued before it started.

use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::future::Future;
use std::pin::Pin;
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll, Wake, Waker};

type Ready = Arc<Mutex<VecDeque<usize>>>;
type TaskFuture = Pin<Box<dyn Future<Output = ()>>>;

struct Task {
    future: Option<TaskFuture>,
    waker: Waker,
}

struct TaskWaker {
    id: usize,
    ready: Ready,
}

impl Wake for TaskWaker {
    fn wake(self: Arc<Self>) {
        if let Ok(mut queue) = self.ready.lock()
            && !queue.contains(&self.id)
        {
            queue.push_back(self.id);
        }
    }
}

/// One `setImmediate` callback: completes when its round runs.
struct Immediate {
    done: Cell<bool>,
    waker: RefCell<Option<Waker>>,
}

/// The event loop.
pub struct Loop {
    tasks: RefCell<Vec<Task>>,
    ready: Ready,
    immediates: RefCell<VecDeque<Rc<Immediate>>>,
}

impl Loop {
    pub fn new() -> Rc<Self> {
        Rc::new(Self {
            tasks: RefCell::new(Vec::new()),
            ready: Ready::default(),
            immediates: RefCell::new(VecDeque::new()),
        })
    }

    /// Starts a task and runs it until it first blocks, as calling an async function does.
    pub fn spawn(&self, task: impl Future<Output = ()> + 'static) {
        let id = {
            let mut tasks = self.tasks.borrow_mut();
            let id = tasks.len();
            let waker = Waker::from(Arc::new(TaskWaker {
                id,
                ready: Arc::clone(&self.ready),
            }));
            tasks.push(Task {
                future: Some(Box::pin(task)),
                waker,
            });
            id
        };
        self.poll_task(id);
    }

    fn poll_task(&self, id: usize) {
        let taken = self
            .tasks
            .borrow_mut()
            .get_mut(id)
            .map(|task| (task.future.take(), task.waker.clone()));
        let Some((Some(mut future), waker)) = taken else {
            return;
        };
        if future
            .as_mut()
            .poll(&mut Context::from_waker(&waker))
            .is_pending()
            && let Some(task) = self.tasks.borrow_mut().get_mut(id)
        {
            task.future = Some(future);
        }
    }

    /// Runs every woken task until none is left to run: the microtask drain.
    pub fn drain(&self) {
        loop {
            let next = self
                .ready
                .lock()
                .ok()
                .and_then(|mut queue| queue.pop_front());
            match next {
                Some(id) => self.poll_task(id),
                None => break,
            }
        }
    }

    /// One turn of the loop's immediates: those queued before it, each followed by a drain.
    pub fn round(&self) {
        let batch: Vec<Rc<Immediate>> = self.immediates.borrow_mut().drain(..).collect();
        for immediate in batch {
            immediate.done.set(true);
            if let Some(waker) = immediate.waker.borrow_mut().take() {
                waker.wake();
            }
            self.drain();
        }
    }

    /// `setImmediate` as a future: ready after the round that runs it.
    pub fn tick(self: &Rc<Self>) -> Tick {
        Tick {
            lp: Rc::clone(self),
            immediate: None,
        }
    }
}

/// The future `Loop::tick` returns. The immediate is queued when it is first polled, which is
/// when the awaiting async function reaches it.
pub struct Tick {
    lp: Rc<Loop>,
    immediate: Option<Rc<Immediate>>,
}

impl Future for Tick {
    type Output = ();

    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<()> {
        if let Some(immediate) = &self.immediate {
            return if immediate.done.get() {
                Poll::Ready(())
            } else {
                Poll::Pending
            };
        }
        let immediate = Rc::new(Immediate {
            done: Cell::new(false),
            waker: RefCell::new(Some(cx.waker().clone())),
        });
        self.lp
            .immediates
            .borrow_mut()
            .push_back(Rc::clone(&immediate));
        self.immediate = Some(immediate);
        Poll::Pending
    }
}

/// A promise gate a scenario's `release` step opens.
#[derive(Default)]
pub struct Gate {
    open: Cell<bool>,
    waiters: RefCell<Vec<Waker>>,
}

impl Gate {
    pub fn release(&self) {
        self.open.set(true);
        for waker in self.waiters.borrow_mut().drain(..) {
            waker.wake();
        }
    }

    pub fn wait(self: &Rc<Self>) -> GateWait {
        GateWait {
            gate: Rc::clone(self),
        }
    }
}

pub struct GateWait {
    gate: Rc<Gate>,
}

impl Future for GateWait {
    type Output = ();

    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<()> {
        if self.gate.open.get() {
            return Poll::Ready(());
        }
        self.gate.waiters.borrow_mut().push(cx.waker().clone());
        Poll::Pending
    }
}
