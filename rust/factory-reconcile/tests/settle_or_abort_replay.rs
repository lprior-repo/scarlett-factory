//! Replays `fixtures/settle_or_abort_capture.jsonl` (captured from the original JS under Node 20)
//! against `settle_or_abort::settle_or_abort`. Each row runs its ops in order (settle the shared
//! upstream, abort the caller's signal), polling the caller between ops as the JS event loop does.

use async_trait::async_trait;
use factory_reconcile::settle_or_abort::{AbortSignal, settle_or_abort};
use futures_util::future::{BoxFuture, FutureExt, Shared};
use serde_json::Value;
use std::error::Error;
use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::task::{Context, Poll};
use tokio::sync::{Notify, oneshot};

type TestResult = Result<(), Box<dyn Error>>;

const FIXTURE: &str = include_str!("fixtures/settle_or_abort_capture.jsonl");
const FALLBACK: &str = "FALLBACK";

/// A caller's abort signal: a flag plus a wake-up for waiters.
#[derive(Default)]
struct Flag {
    aborted: AtomicBool,
    notify: Notify,
}

impl Flag {
    fn abort(&self) {
        self.aborted.store(true, Ordering::SeqCst);
        self.notify.notify_waiters();
    }
}

#[async_trait]
impl AbortSignal for Flag {
    fn is_aborted(&self) -> bool {
        self.aborted.load(Ordering::SeqCst)
    }

    async fn aborted(&self) {
        loop {
            let notified = self.notify.notified();
            if self.is_aborted() {
                return;
            }
            notified.await;
        }
    }
}

/// Polls `future` once, returning its output if it is ready.
async fn poll_once<F>(future: &mut Pin<Box<F>>) -> Option<F::Output>
where
    F: Future + ?Sized,
{
    std::future::poll_fn(|cx: &mut Context<'_>| match future.as_mut().poll(cx) {
        Poll::Ready(output) => Poll::Ready(Some(output)),
        Poll::Pending => Poll::Ready(None),
    })
    .await
}

fn outcome_of(output: &Value) -> Result<Option<Result<String, String>>, Box<dyn Error>> {
    if output.get("pending").is_some() {
        return Ok(None);
    }
    if let Some(ok) = output.get("ok") {
        return Ok(Some(Ok(ok.as_str().ok_or("ok")?.to_owned())));
    }
    let err = output.get("err").and_then(Value::as_str).ok_or("err")?;
    Ok(Some(Err(err.to_owned())))
}

async fn run_row(row: &Value) -> Result<Option<Result<String, String>>, Box<dyn Error>> {
    let input = &row["input"];
    let signal_kind = input["signal"].as_str().ok_or("signal")?;
    let resolves = input["outcome"].as_str() == Some("resolve");
    let (sender, receiver) = oneshot::channel::<()>();
    let upstream: Shared<BoxFuture<'static, Result<String, String>>> = async move {
        match receiver.await {
            Ok(()) if resolves => Ok("UPSTREAM".to_owned()),
            Ok(()) => Err("UPSTREAM_ERR".to_owned()),
            Err(_) => Err("DROPPED".to_owned()),
        }
    }
    .boxed()
    .shared();
    let flag = Flag::default();
    if signal_kind == "pre_aborted" {
        flag.abort();
    }
    let signal: Option<&dyn AbortSignal> = match signal_kind {
        "none" => None,
        _ => Some(&flag),
    };
    let mut sender = Some(sender);
    let mut result = Box::pin(settle_or_abort(upstream, signal, FALLBACK.to_owned()));
    let mut settled = poll_once(&mut result).await;
    for op in input["ops"].as_array().ok_or("ops")? {
        match op.as_str().ok_or("op")? {
            "settle" => {
                if let Some(sender) = sender.take() {
                    let _ = sender.send(());
                }
            }
            "abort" => flag.abort(),
            other => return Err(format!("unknown op {other}").into()),
        }
        if settled.is_none() {
            settled = poll_once(&mut result).await;
        }
    }
    Ok(settled)
}

#[tokio::test]
async fn settle_or_abort_matches_js() -> TestResult {
    let mut checked = 0_usize;
    for line in FIXTURE.lines().filter(|line| !line.is_empty()) {
        let row: Value = serde_json::from_str(line)?;
        let actual = run_row(&row).await?;
        let expected = outcome_of(&row["output"])?;
        assert_eq!(actual, expected, "row {}", row["input"]);
        checked += 1;
    }
    assert_eq!(checked, 18, "fixture rows");
    Ok(())
}
