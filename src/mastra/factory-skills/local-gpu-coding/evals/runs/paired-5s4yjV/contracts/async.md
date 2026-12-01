# Bounded async runner contract v1
Implement a Rust 2024 library `bench_subject`. Frozen dependency: tokio =1.53.3 with rt,macros,sync,time,test-util. std/core otherwise; no other dependencies, unsafe, production panics, network or filesystem. This is a finite async adapter, not a production service. Allocating bounded-by-input results and Tokio task state is allowed. No telemetry/server infrastructure required. Explicit finite scheduling loops are permitted where needed by this contract; unnecessary state/copies are not.

```rust
use std::future::Future;
use tokio::sync::watch;
#[derive(Debug, PartialEq, Eq)]
pub enum RunError { ZeroConcurrency, TaskFailed }
#[derive(Debug, PartialEq, Eq)]
pub struct Report { pub completed: Vec<(usize, u32)>, pub cancelled: bool }
pub async fn run_bounded<F>(jobs: Vec<F>, limit: usize, cancel: watch::Receiver<bool>) -> Result<Report, RunError>
where F: Future<Output = u32> + Send + 'static;
```

Each job's identity is its zero-based input index, not its returned value. All jobs are finite/cooperative futures or pending cooperative futures; no blocking job or unbounded CPU poll is in scope.

1. limit == 0 returns ZeroConcurrency, even when jobs are empty or cancellation is initially true. No job may be polled on this path.
2. For positive limit, cancellation initially true returns Report { completed: [], cancelled: true }, even for empty input, without polling any job. All supplied job futures must be dropped before return.
3. Otherwise run at most limit jobs at once, admitted in input order. Do not spawn every job and gate polling with a semaphore: the total spawned/in-flight child task count is also <= limit. If at least limit unfinished jobs exist, the runner must admit limit without waiting for one to finish. When a slot completes, admit the next job without waiting for slower earlier jobs (no head-of-line blocking).
4. Normal completion returns all (index, value) pairs sorted by input index and cancelled=false. Duplicate values must not collapse results. Empty input returns empty completed and cancelled=false.
5. A watch update to false is NOT cancellation. Closing all watch senders is NOT cancellation: continue executing jobs and do not spin on the closed channel. A retained true value DOES mean cancellation, including after sender closure.
6. When true cancellation is observed, stop admitting jobs, abort/cancel all in-flight jobs, and drain/finalize them before returning. Drop all queued futures. Return cancelled=true and only already-collected completed outputs, sorted by input index. Do not collect previously uncollected successes during shutdown. If cancellation and a completion are both ready at the decision point, cancellation has priority.
7. A child panic/join failure returns TaskFailed, NOT a panic of the runner. Stop admission and cancel/drain all remaining jobs before returning the error. Cancellation has priority if also ready. No task/resources owned by a job may remain alive when run_bounded returns success, cancellation or error.
8. If the caller drops the runner future, no child may keep running indefinitely: owned child tasks must be aborted, queued jobs dropped. Asynchronous scheduler cleanup after caller-drop is allowed; synchronous drain is required on the runner's explicit return paths.

Use owned structured task management. No detached tasks. Do not change the API or convert panics into successful zero-valued results. No requirement to run tasks on multiple OS threads.
