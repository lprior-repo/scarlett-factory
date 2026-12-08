//! The cache's own microtask queue and the in-flight load built on it.
//!
//! The original's loads are promise chains that Node's microtask queue runs in the order their
//! promises settle, whoever awaits them. Here every load, preload worker and `forProject` warm-up
//! is a task of [`Sched`]: a first-in first-out queue of woken tasks, drained whenever a caller
//! polls a [`Handle`]. A task woken by a port (or by [`YieldNow`], one turn of the queue) goes to
//! the back of the queue, so overlapping loads resume in the order the original's promises
//! resume, and a step of the original that costs a promise reaction costs one [`YieldNow`] here.
//! The cache holds no runtime: a task makes progress only while a caller keeps polling a handle.

use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::future::Future;
use std::pin::Pin;
use std::rc::{Rc, Weak};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll, Wake, Waker};

use super::types::{BoardDescription, Fut};

/// The outcome every waiter of a load receives.
pub type LoadResult = Result<Rc<BoardDescription>, String>;

/// A task and the generation of its slot, so a wake of a finished task never reaches the next
/// task that reuses the slot.
type Entry = (usize, u64);

#[derive(Default)]
struct Core {
    queue: Mutex<VecDeque<Entry>>,
    /// Wakers of the callers polling a handle, woken when a task is woken outside a drain.
    outer: Mutex<Vec<Waker>>,
    /// Non-zero while a task is being polled: nothing drains or wakes a caller then.
    busy: AtomicUsize,
}

struct TaskWake {
    entry: Entry,
    core: Arc<Core>,
}

impl Wake for TaskWake {
    fn wake(self: Arc<Self>) {
        self.wake_by_ref();
    }

    fn wake_by_ref(self: &Arc<Self>) {
        if let Ok(mut queue) = self.core.queue.lock()
            && !queue.contains(&self.entry)
        {
            queue.push_back(self.entry);
        }
        if self.core.busy.load(Ordering::Acquire) == 0 {
            let callers = self
                .core
                .outer
                .lock()
                .map(|mut callers| std::mem::take(&mut *callers))
                .unwrap_or_default();
            for caller in callers {
                caller.wake();
            }
        }
    }
}

struct Slot {
    generation: u64,
    future: Option<Fut<()>>,
    waker: Waker,
    live: bool,
}

/// The queue of woken tasks.
pub struct Sched {
    core: Arc<Core>,
    /// Callers outside the queue whose awaited task finished, in the order it finished: they
    /// resume in that order, as the original's reactions do.
    callers: RefCell<VecDeque<(u64, Waker)>>,
    tickets: Cell<u64>,
    me: Weak<Sched>,
    slots: RefCell<Vec<Slot>>,
    free: RefCell<Vec<usize>>,
}

impl Sched {
    pub fn new() -> Rc<Self> {
        Rc::new_cyclic(|me| Self {
            core: Arc::default(),
            callers: RefCell::new(VecDeque::new()),
            tickets: Cell::new(0),
            me: me.clone(),
            slots: RefCell::new(Vec::new()),
            free: RefCell::new(Vec::new()),
        })
    }

    /// Starts a task and runs it until it first blocks, as calling an async function does.
    pub fn spawn<T: Clone + 'static>(
        self: &Rc<Self>,
        task: impl Future<Output = T> + 'static,
    ) -> Handle<T> {
        let done = Rc::new(Done {
            value: RefCell::new(None),
            waiters: RefCell::new(Vec::new()),
        });
        let finished = Rc::clone(&done);
        let sched = self.me.clone();
        let wrapped: Fut<()> = Box::pin(async move {
            let value = task.await;
            *finished.value.borrow_mut() = Some(value);
            let waiters: Vec<Waiter> = finished.waiters.borrow_mut().drain(..).collect();
            for waiter in waiters {
                match (waiter.ticket, sched.upgrade()) {
                    (Some(slot), Some(sched)) => {
                        if Rc::strong_count(&slot) > 1 {
                            sched.line_up(&slot, waiter.waker);
                        }
                    }
                    (_, _) => waiter.waker.wake(),
                }
            }
        });
        let entry = self.install(wrapped);
        self.poll_entry(entry);
        Handle {
            done,
            sched: Rc::clone(self),
        }
    }

    /// A caller outside the queue whose task just finished takes the next place in line.
    fn line_up(&self, slot: &Cell<Option<u64>>, waker: Waker) {
        let ticket = self.tickets.get();
        self.tickets.set(ticket + 1);
        slot.set(Some(ticket));
        self.callers.borrow_mut().push_back((ticket, waker.clone()));
        waker.wake();
    }

    /// Whether `ticket` is the caller due next; if so it leaves the line and the next one is woken.
    fn take_turn(&self, ticket: u64) -> bool {
        let mut callers = self.callers.borrow_mut();
        if callers.front().map(|(first, _)| *first) != Some(ticket) {
            return false;
        }
        callers.pop_front();
        if let Some((_, next)) = callers.front() {
            next.wake_by_ref();
        }
        true
    }

    /// A caller gave up waiting: its place in line goes to the one behind it.
    fn forfeit(&self, ticket: u64) {
        let mut callers = self.callers.borrow_mut();
        let was_first = callers.front().map(|(first, _)| *first) == Some(ticket);
        callers.retain(|(other, _)| *other != ticket);
        if was_first && let Some((_, next)) = callers.front() {
            next.wake_by_ref();
        }
    }

    fn install(&self, future: Fut<()>) -> Entry {
        let mut slots = self.slots.borrow_mut();
        let reused = self.free.borrow_mut().pop();
        let id = reused.unwrap_or(slots.len());
        let generation = slots.get(id).map_or(0, |slot| slot.generation + 1);
        let waker = Waker::from(Arc::new(TaskWake {
            entry: (id, generation),
            core: Arc::clone(&self.core),
        }));
        let slot = Slot {
            generation,
            future: Some(future),
            waker,
            live: true,
        };
        match slots.get_mut(id) {
            Some(old) => *old = slot,
            None => slots.push(slot),
        }
        (id, generation)
    }

    fn poll_entry(&self, (id, generation): Entry) {
        let taken = {
            let mut slots = self.slots.borrow_mut();
            slots
                .get_mut(id)
                .filter(|slot| slot.live && slot.generation == generation)
                .and_then(|slot| {
                    slot.future
                        .take()
                        .map(|future| (future, slot.waker.clone()))
                })
        };
        let Some((mut future, waker)) = taken else {
            return;
        };
        self.core.busy.fetch_add(1, Ordering::AcqRel);
        let polled = future.as_mut().poll(&mut Context::from_waker(&waker));
        self.core.busy.fetch_sub(1, Ordering::AcqRel);
        let mut slots = self.slots.borrow_mut();
        let Some(slot) = slots.get_mut(id) else {
            return;
        };
        if polled.is_pending() {
            slot.future = Some(future);
        } else {
            slot.live = false;
            self.free.borrow_mut().push(id);
        }
    }

    /// Runs woken tasks, oldest wake first, until none is left; does nothing inside a task.
    fn drain(&self, caller: &Waker) {
        if self.core.busy.load(Ordering::Acquire) != 0 {
            return;
        }
        if let Ok(mut callers) = self.core.outer.lock()
            && !callers.iter().any(|known| known.will_wake(caller))
        {
            callers.push(caller.clone());
        }
        self.core.busy.fetch_add(1, Ordering::AcqRel);
        loop {
            let next = self
                .core
                .queue
                .lock()
                .ok()
                .and_then(|mut queue| queue.pop_front());
            match next {
                Some(entry) => self.poll_entry(entry),
                None => break,
            }
        }
        self.core.busy.fetch_sub(1, Ordering::AcqRel);
    }
}

struct Done<T> {
    value: RefCell<Option<T>>,
    waiters: RefCell<Vec<Waiter>>,
}

/// Someone awaiting a task: another task (resumed through the queue) or a caller outside it, which
/// is handed a place in line when the task finishes.
struct Waiter {
    waker: Waker,
    ticket: Option<Rc<Cell<Option<u64>>>>,
}

/// A running task's result: the original's promise.
pub struct Handle<T> {
    done: Rc<Done<T>>,
    sched: Rc<Sched>,
}

impl<T> Clone for Handle<T> {
    fn clone(&self) -> Self {
        Self {
            done: Rc::clone(&self.done),
            sched: Rc::clone(&self.sched),
        }
    }
}

impl<T: Clone> Handle<T> {
    /// A future of the result; every waiter resumes a turn after the task finishes, in the order
    /// the tasks they wait on finished.
    pub fn wait(&self) -> HandleWait<T> {
        HandleWait {
            handle: self.clone(),
            line: None,
            registered: false,
        }
    }
}

/// Awaits a [`Handle`].
pub struct HandleWait<T> {
    handle: Handle<T>,
    /// Set once a caller outside the queue has started waiting: its place in line.
    line: Option<Rc<Cell<Option<u64>>>>,
    registered: bool,
}

impl<T> Drop for HandleWait<T> {
    fn drop(&mut self) {
        if let Some(ticket) = self.line.as_ref().and_then(|line| line.get()) {
            self.handle.sched.forfeit(ticket);
        }
    }
}

impl<T: Clone> Future for HandleWait<T> {
    type Output = T;

    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<T> {
        let handle = self.handle.clone();
        let inside = handle.sched.core.busy.load(Ordering::Acquire) != 0;
        handle.sched.drain(cx.waker());
        let value = handle.done.value.borrow().clone();
        match (&self.line, value) {
            (None, Some(value)) => Poll::Ready(value),
            (Some(line), Some(value)) => match line.get() {
                Some(ticket) if handle.sched.take_turn(ticket) => Poll::Ready(value),
                _ => Poll::Pending,
            },
            (_, None) => {
                if !self.registered {
                    self.registered = true;
                    let ticket = (!inside).then(|| Rc::new(Cell::new(None)));
                    self.line = ticket.clone();
                    handle.done.waiters.borrow_mut().push(Waiter {
                        waker: cx.waker().clone(),
                        ticket,
                    });
                }
                Poll::Pending
            }
        }
    }
}

/// One load of a project's boards, shared by everyone who asks while it runs.
#[derive(Clone)]
pub struct Flight {
    pub id: u64,
    pub handle: Handle<LoadResult>,
}

/// Gives up the turn once: the `await` of an already settled value in the original, which still
/// lets everything queued run first. It wakes itself, so the task resumes behind the queue.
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
