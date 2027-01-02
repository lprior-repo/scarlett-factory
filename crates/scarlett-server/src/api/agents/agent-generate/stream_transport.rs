use super::*;

#[derive(Clone, Copy)]
pub(super) enum Delivery {
    More,
    Suspended,
    Complete,
    ProviderFailed,
    Failed,
    Aborted,
}

impl Delivery {
    fn status(self) -> &'static str {
        match self {
            Self::More => "running",
            Self::Suspended => "suspended",
            Self::Complete => "success",
            Self::ProviderFailed | Self::Failed => "failed",
            Self::Aborted => "aborted",
        }
    }
}

#[cfg(test)]
pub(in crate::units) async fn relay_for_test(
    upstream: StreamReply, journal: Journal, headers: &HeaderMap, run_id: &str,
) -> Response {
    relay(RelayInput {
        provider: WireKind::OpenAi.into(), upstream: Some(upstream), approval: None, resume: None,
        agent_id: "code-agent", model_id: "model", turns: &[], headers, retry: None,
        memory: None, subscription: None, journal: Some(journal), builder: None,
        structured_schema: None, run_id, stop_when: None, on_suspended: None, events: None,
    }, None, None).await
}

fn terminal_abort(run_id: &str) -> String {
    let mut out = String::new();
    event(&mut out, json!({"type":"abort","runId":run_id,"from":"AGENT","payload":{}}));
    out.push_str(DONE);
    out
}

impl Relay {
    pub(super) async fn next(mut self, started: bool) -> (Result<String, StreamFailure>, Option<Self>) {
        let (mut result, mut delivery) = if let Some(guard) = self.subscription.as_ref() {
            let cancelled = guard.cancelled();
            tokio::select! {
                biased;
                _=cancelled=>{
                    (Ok(terminal_abort(&self.projection.run_id)), Delivery::Aborted)
                }
                result=self.advance()=>result,
            }
        } else {
            self.advance().await
        };
        let status = delivery.status();
        if let Some(journal) = &mut self.journal {
            let mut empty = String::new();
            match journal.append(result.as_mut().unwrap_or(&mut empty), status).await {
                Ok(true) if !started => {
                    result = Err(StreamFailure::Storage);
                    delivery = Delivery::Failed;
                }
                Ok(true) => delivery = Delivery::Failed,
                Ok(false) => {}
                Err(error) => {
                    tracing::error!(%error, "Agent journal append failed");
                    if self.subscription.as_ref().is_some_and(ThreadRunGuard::is_cancelled) {
                        result = Ok(terminal_abort(&self.projection.run_id));
                        delivery = Delivery::Aborted;
                    } else {
                        result = Err(StreamFailure::Storage);
                        delivery = Delivery::Failed;
                    }
                }
            }
        }

        if matches!(delivery, Delivery::Complete | Delivery::ProviderFailed)
            && let Some(approval) = &self.approval
            && let Err(error) = approval.release_checkpoint().await
        {
            tracing::warn!(%error, "Agent approval settlement could not be persisted");
            if matches!(delivery, Delivery::Complete) {
                result = self
                    .projection
                    .failure(String::new(), StreamFailure::Storage);
                delivery = Delivery::Failed;
            }
        }
        if let (Some((events, topic)), Ok(output)) = (&self.events, &result) {
            for line in output.lines().filter_map(|line| line.strip_prefix("data: ")) {
                if let Ok(event) = serde_json::from_str::<Value>(line) {
                    events.publish(topic, event).await;
                }
            }
        }
        if matches!(delivery, Delivery::More) {
            return (result, Some(self));
        }
        if let Some(guard) = self.subscription.take() {
            guard.finish(if matches!(delivery, Delivery::Complete) {
                "completed"
            } else {
                delivery.status()
            });
        }
        (result, None)
    }
}

pub(super) async fn drain_relay<T>(
    mut chunks: impl futures_util::Stream<Item = T> + Unpin,
    tx: tokio::sync::mpsc::Sender<T>,
    idle: std::time::Duration,
) {
    let mut output = Some(tx);
    while let Ok(Some(chunk)) = tokio::time::timeout(idle, chunks.next()).await {
        if let Some(tx) = &output
            && (tx.is_closed()
                || !matches!(tokio::time::timeout(idle, tx.send(chunk)).await, Ok(Ok(()))))
        {
            output = None;
        }
    }
}

pub(in crate::units) async fn relay(input: RelayInput<'_>, pacing: Option<super::super::stream_pacing::Pacing>, batching: Option<super::super::stream_batch::StreamBatch>) -> Response {
    let headers = input.headers;
    let run_id = input.run_id.to_owned();
    let relay = start_relay(input);
    let chunks = stream::unfold((Some(relay), false), |(state, started)| async move {
        let (chunk, next) = state?.next(started).await;
        let started = started || chunk.as_ref().is_ok_and(|chunk| !chunk.is_empty());
        Some((chunk, (next, started)))
    })
    .filter_map(|chunk| {
        future::ready(match chunk {
            Ok(chunk) if chunk.is_empty() => None,
            chunk => Some(chunk),
        })
    });
    let mut chunks = Box::pin(chunks);
    let first = match chunks.next().await.unwrap_or(Err(StreamFailure::Invalid)) {
        Ok(chunk) => chunk,
        Err(error) => {
            let status = match error {
                StreamFailure::Storage => StatusCode::INTERNAL_SERVER_ERROR,
                StreamFailure::Transport | StreamFailure::Invalid => StatusCode::BAD_GATEWAY,
            };
            return native_json(status, json!({"error":error.message()}), headers);
        }
    };
    let (tx, rx) = tokio::sync::mpsc::channel(8);
    scarlett_runtime::background::spawn(drain_relay(chunks, tx, std::time::Duration::from_secs(300)));
    let pending = (!first.ends_with(DONE)).then_some((rx, run_id));
    let remaining = stream::unfold(pending, |state| async move {
        let (mut rx, run_id) = state?;
        let chunk = match rx.recv().await {
            Some(Ok(chunk)) => chunk,
            other => stream_terminal(&run_id, other.and_then(Result::err).map_or(StreamFailure::Transport, |error| error)),
        };
        let pending = (!chunk.ends_with(DONE)).then_some((rx, run_id));
        Some((Ok::<_, std::io::Error>(chunk), pending))
    });
    let chunks = stream::once(future::ready(Ok(first))).chain(remaining);
    let chunks: std::pin::Pin<Box<dyn futures_util::Stream<Item = Result<Bytes, std::io::Error>> + Send>> = match pacing {
        Some(pacing) => Box::pin(pacing.apply(chunks)),
        None => Box::pin(chunks.map(|chunk| chunk.map(Bytes::from))),
    };
    let body = match batching {
        Some(batching) => Body::from_stream(batching.apply(chunks)),
        None => Body::from_stream(chunks),
    };
    let mut downstream = native_raw_json(StatusCode::OK, body, headers);
    downstream.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("text/event-stream"),
    );
    downstream
}

fn stream_terminal(run_id: &str, failure: StreamFailure) -> String {
    let mut out = String::new();
    event(&mut out, json!({"type":"error","runId":run_id,"from":"AGENT",
        "payload":{"error":{"message":failure.message()}}}));
    out.push_str(DONE);
    out
}

#[cfg(test)]
#[tokio::test]
async fn slow_receiver_does_not_stop_the_relay() {
    let (tx, mut rx) = tokio::sync::mpsc::channel(1);
    let processed = std::cell::Cell::new(0);
    let chunks = stream::iter(0..4).inspect(|_| processed.set(processed.get() + 1));
    drain_relay(chunks, tx, std::time::Duration::ZERO).await;
    assert_eq!(processed.get(), 4);
    assert_eq!(rx.recv().await, Some(0));
    assert_eq!(rx.recv().await, None);
}
