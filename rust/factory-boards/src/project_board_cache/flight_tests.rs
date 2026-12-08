//! The cache's microtask queue on its own: the order tasks resume in, which the replay of the
//! original's journals can only see through the cache.

use std::cell::{Cell, RefCell};
use std::future::Future;
use std::pin::Pin;
use std::rc::Rc;
use std::task::{Context, Poll, Waker};

use super::flight::{Sched, YieldNow};

/// A future that stays pending until `open` is set, remembering the waker it was last polled with.
#[derive(Default)]
struct Gate {
    waker: RefCell<Option<Waker>>,
    open: Cell<bool>,
    polls: Cell<u32>,
}

impl Gate {
    fn wake(&self) {
        if let Some(waker) = self.waker.borrow().as_ref() {
            waker.wake_by_ref();
        }
    }

    fn waker(&self) -> Option<Waker> {
        self.waker.borrow().clone()
    }
}

struct Parked(Rc<Gate>);

impl Future for Parked {
    type Output = ();

    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<()> {
        self.0.polls.set(self.0.polls.get() + 1);
        if self.0.open.get() {
            return Poll::Ready(());
        }
        *self.0.waker.borrow_mut() = Some(cx.waker().clone());
        Poll::Pending
    }
}

type Log = Rc<RefCell<Vec<&'static str>>>;

/// Parks on `gate`, then logs `first`, takes one turn and logs `second`.
async fn two_steps(gate: Rc<Gate>, log: Log, first: &'static str, second: &'static str) {
    Parked(gate).await;
    log.borrow_mut().push(first);
    YieldNow::default().await;
    log.borrow_mut().push(second);
}

/// Parks on `gate`, then finishes with `value`.
async fn parked_then<T>(gate: Rc<Gate>, value: T) -> T {
    Parked(gate).await;
    value
}

fn poll_once<F: Future + Unpin>(future: &mut F) -> Poll<F::Output> {
    Pin::new(future).poll(&mut Context::from_waker(Waker::noop()))
}

#[test]
fn a_task_woken_twice_before_it_runs_still_takes_one_turn_per_yield() {
    let sched = Sched::new();
    let log: Log = Rc::default();
    let (gate_a, gate_b) = (Rc::new(Gate::default()), Rc::new(Gate::default()));
    let a = sched.spawn(two_steps(Rc::clone(&gate_a), Rc::clone(&log), "a1", "a2"));
    let b = sched.spawn(two_steps(Rc::clone(&gate_b), Rc::clone(&log), "b1", "b2"));
    gate_a.open.set(true);
    gate_b.open.set(true);
    gate_a.wake();
    gate_a.wake();
    gate_b.wake();
    let (mut wait_a, mut wait_b) = (a.wait(), b.wait());
    assert!(poll_once(&mut wait_a).is_ready());
    assert!(poll_once(&mut wait_b).is_ready());
    assert_eq!(*log.borrow(), ["a1", "b1", "a2", "b2"]);
}

#[test]
fn a_wake_that_outlives_its_task_never_reaches_the_task_that_reuses_its_place() {
    let sched = Sched::new();
    let first = Rc::new(Gate::default());
    let early = sched.spawn(parked_then(Rc::clone(&first), ()));
    first.open.set(true);
    let stale = first.waker();
    first.wake();
    let mut wait_early = early.wait();
    assert!(poll_once(&mut wait_early).is_ready());

    let second = Rc::new(Gate::default());
    let late = sched.spawn(parked_then(Rc::clone(&second), ()));
    assert_eq!(second.polls.get(), 1);
    if let Some(stale) = stale {
        stale.wake_by_ref();
    }
    let mut wait_late = late.wait();
    assert!(poll_once(&mut wait_late).is_pending());
    assert_eq!(
        second.polls.get(),
        1,
        "the finished task's waker woke its successor"
    );
}

#[test]
fn callers_outside_the_queue_resume_in_the_order_their_tasks_finished() {
    let sched = Sched::new();
    let (gate_slow, gate_fast) = (Rc::new(Gate::default()), Rc::new(Gate::default()));
    let slow = sched.spawn(parked_then(Rc::clone(&gate_slow), 7));
    let fast = sched.spawn(parked_then(Rc::clone(&gate_fast), 9));
    let (mut wait_slow, mut wait_fast) = (slow.wait(), fast.wait());
    assert!(poll_once(&mut wait_slow).is_pending());
    assert!(poll_once(&mut wait_fast).is_pending());
    gate_fast.open.set(true);
    gate_slow.open.set(true);
    gate_fast.wake();
    gate_slow.wake();
    // Both tasks finish inside the next poll, the fast one first, so it resumes first even though
    // the slow one's caller asked first and is polled first.
    assert!(poll_once(&mut wait_slow).is_pending());
    assert_eq!(poll_once(&mut wait_fast), Poll::Ready(9));
    assert_eq!(poll_once(&mut wait_slow), Poll::Ready(7));
}

#[test]
fn a_caller_that_gives_up_does_not_hold_the_others_back() {
    let sched = Sched::new();
    let (gate_one, gate_two) = (Rc::new(Gate::default()), Rc::new(Gate::default()));
    let one = sched.spawn(parked_then(Rc::clone(&gate_one), ()));
    let two = sched.spawn(parked_then(Rc::clone(&gate_two), 2));
    let (mut wait_one, mut wait_two) = (one.wait(), two.wait());
    assert!(poll_once(&mut wait_one).is_pending());
    assert!(poll_once(&mut wait_two).is_pending());
    gate_one.open.set(true);
    gate_two.open.set(true);
    gate_one.wake();
    gate_two.wake();
    assert!(poll_once(&mut wait_two).is_pending());
    drop(wait_one);
    assert_eq!(poll_once(&mut wait_two), Poll::Ready(2));
}

#[test]
fn a_caller_dropped_before_its_task_finishes_leaves_no_place_in_line() {
    let sched = Sched::new();
    let (gate_one, gate_two) = (Rc::new(Gate::default()), Rc::new(Gate::default()));
    let one = sched.spawn(parked_then(Rc::clone(&gate_one), ()));
    let two = sched.spawn(parked_then(Rc::clone(&gate_two), 2));
    let (mut wait_one, mut wait_two) = (one.wait(), two.wait());
    assert!(poll_once(&mut wait_one).is_pending());
    assert!(poll_once(&mut wait_two).is_pending());
    drop(wait_one);
    gate_one.open.set(true);
    gate_two.open.set(true);
    gate_one.wake();
    gate_two.wake();
    assert_eq!(poll_once(&mut wait_two), Poll::Ready(2));
}
