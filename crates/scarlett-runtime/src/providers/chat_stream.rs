use std::future::Future;
use std::sync::atomic::Ordering;
use std::time::SystemTime;

use rig_core::completion::{CompletionResponse, FinishReason};
use rig_core::message::AssistantContent;
use rig_core::operation::Completion;
use rig_core::prelude::ProviderError;
use rig_core::streaming::{Item, StreamEvent, Streamed};
use serde_json::{Value, json};

use super::completed_usage::{
    CompletionObserver, InterruptedCompletionObserver, ObservedInvocation,
};
use super::http_transport::{CapturedUsage, partial_response};
use super::{ErrorRedactor, ProviderUsageOutcome, StreamingTextRedactor, UsageHandle};
use crate::turn::FactoryError;
use crate::turn::controller_chat::CancelFlag;

pub(super) struct RigAsyncChatStream {
    streamed: Option<Streamed<Completion>>,
    captured_usage: CapturedUsage,
    cancel: CancelFlag,
    invocation: Option<ObservedInvocation>,
    error_redactor: Option<ErrorRedactor>,
    stream_redactor: Option<Box<dyn StreamingTextRedactor>>,
    pending_output: std::collections::VecDeque<Value>,
    finishing: Option<
        crate::turn::controller_chat::TurnFuture<
            'static,
            Result<CompletionResponse, ProviderError>,
        >,
    >,
    pending_partial: Option<CompletionResponse>,
    cancel_wake: std::pin::Pin<Box<tokio::time::Sleep>>,
    usage: UsageHandle,
    terminal: bool,
}

impl RigAsyncChatStream {
    #[allow(clippy::too_many_arguments)]
    pub(super) fn new(
        streamed: Streamed<Completion>,
        captured_usage: CapturedUsage,
        cancel: CancelFlag,
        observer: Option<CompletionObserver>,
        interrupted_observer: Option<InterruptedCompletionObserver>,
        configured_provider: Option<&str>,
        error_redactor: Option<ErrorRedactor>,
        stream_redactor: Option<Box<dyn StreamingTextRedactor>>,
        usage: UsageHandle,
    ) -> Self {
        let invocation = Some(ObservedInvocation::begin_configured(
            observer,
            interrupted_observer,
            configured_provider,
        ));
        Self {
            streamed: Some(streamed),
            captured_usage,
            cancel,
            invocation,
            error_redactor,
            stream_redactor,
            pending_output: std::collections::VecDeque::new(),
            finishing: None,
            pending_partial: None,
            cancel_wake: Box::pin(tokio::time::sleep(std::time::Duration::from_millis(20))),
            usage,
            terminal: false,
        }
    }

    fn finish(&mut self, response: &CompletionResponse) -> Option<Result<Value, FactoryError>> {
        self.terminal = true;
        if let Some(invocation) = self.invocation.take() {
            let completed =
                invocation.complete(response, SystemTime::now(), self.error_redactor.as_ref());
            self.usage.completed(completed);
        } else {
            self.usage.missing();
        }
        self.finish_chunks(response)
    }

    fn finish_chunks(
        &mut self,
        response: &CompletionResponse,
    ) -> Option<Result<Value, FactoryError>> {
        let refusal = response
            .raw
            .pointer("/choices/0/message/refusal")
            .and_then(Value::as_str)
            .is_some_and(|text| !text.is_empty());
        let content_filtered = response.finish_reason() == Some(FinishReason::ContentFilter);
        if refusal || content_filtered {
            if let Some(redactor) = &mut self.stream_redactor {
                redactor.cancel();
            }
            return Some(Err(FactoryError::new("provider refused completion")));
        }
        let usage = usage_chunk(&response.usage);
        if let Some(redactor) = &mut self.stream_redactor {
            match redactor.push("", true) {
                Ok(text) if !text.is_empty() => {
                    self.pending_output.extend(usage.into_iter().take(1));
                    return Some(Ok(chunk(json!({"content": text}))));
                }
                Ok(_) => {}
                Err(error) => {
                    redactor.cancel();
                    return Some(Err(FactoryError::new(error)));
                }
            }
        }
        usage.map(Ok)
    }

    fn abort(&mut self) {
        if let Some(finishing) = self.finishing.take() {
            drop(finishing);
        }
        if let Some(partial) = self.pending_partial.take()
            && let Some(invocation) = self.invocation.take()
        {
            self.usage.partial(invocation.interrupt(
                &partial,
                SystemTime::now(),
                self.error_redactor.as_ref(),
            ));
        }
        if let Some(streamed) = self.streamed.as_ref() {
            let partial = partial_response(streamed, &self.captured_usage);
            if let Some(invocation) = self.invocation.take() {
                self.usage.partial(invocation.interrupt(
                    &partial,
                    SystemTime::now(),
                    self.error_redactor.as_ref(),
                ));
            } else {
                self.usage.missing();
            }
        }
        self.streamed = None;
        if matches!(self.usage.snapshot(), ProviderUsageOutcome::Pending) {
            self.usage.missing();
        }
        if let Some(redactor) = &mut self.stream_redactor {
            redactor.cancel();
        }
        self.terminal = true;
    }
}

impl futures::Stream for RigAsyncChatStream {
    type Item = Result<Value, FactoryError>;

    fn poll_next(
        mut self: std::pin::Pin<&mut Self>,
        context: &mut std::task::Context<'_>,
    ) -> std::task::Poll<Option<Self::Item>> {
        loop {
            if self.cancel_wake.as_mut().poll(context).is_ready() {
                self.cancel_wake
                    .as_mut()
                    .reset(tokio::time::Instant::now() + std::time::Duration::from_millis(20));
                context.waker().wake_by_ref();
            }
            if self.cancel.load(Ordering::Relaxed) {
                self.abort();
                return std::task::Poll::Ready(Some(Err(FactoryError::new(
                    "chat stream cancelled",
                ))));
            }
            if let Some(output) = self.pending_output.pop_front() {
                return std::task::Poll::Ready(Some(Ok(output)));
            }
            if let Some(finishing) = self.finishing.as_mut() {
                match finishing.as_mut().poll(context) {
                    std::task::Poll::Pending => return std::task::Poll::Pending,
                    std::task::Poll::Ready(Ok(response)) => {
                        self.finishing = None;
                        self.pending_partial = None;
                        if let Some(item) = self.finish(&response) {
                            return std::task::Poll::Ready(Some(item));
                        }
                        continue;
                    }
                    std::task::Poll::Ready(Err(error)) => {
                        self.finishing = None;
                        self.terminal = true;
                        if let (Some(invocation), Some(partial)) =
                            (self.invocation.take(), self.pending_partial.take())
                        {
                            self.usage.partial(invocation.interrupt(
                                &partial,
                                SystemTime::now(),
                                self.error_redactor.as_ref(),
                            ));
                        } else {
                            self.usage.missing();
                        }
                        return std::task::Poll::Ready(Some(Err(provider_error(
                            &self.error_redactor,
                            &error,
                        ))));
                    }
                }
            }
            if self.streamed.is_none() {
                return std::task::Poll::Ready(None);
            }
            if self.cancel.load(Ordering::Relaxed) {
                self.abort();
                return std::task::Poll::Ready(Some(Err(FactoryError::new(
                    "chat stream cancelled",
                ))));
            }
            let Some(streamed) = self.streamed.as_mut() else {
                return std::task::Poll::Ready(None);
            };
            match futures::Stream::poll_next(std::pin::Pin::new(streamed), context) {
                std::task::Poll::Pending => return std::task::Poll::Pending,
                std::task::Poll::Ready(None) => {
                    let Some(streamed) = self.streamed.take() else {
                        self.usage.missing();
                        return std::task::Poll::Ready(None);
                    };
                    let partial = partial_response(&streamed, &self.captured_usage);
                    self.pending_partial = Some(partial);
                    self.finishing = Some(Box::pin(streamed.finish()));
                }
                std::task::Poll::Ready(Some(Err(error))) => {
                    // The transport's own status, never a code from the body.
                    // Outcomes are set once, so this outranks partial usage.
                    if let Some(status) = error.provider_response_status()
                        && !status.is_success()
                    {
                        self.usage.http_failure(status.as_u16());
                    }
                    let partial = self
                        .streamed
                        .as_ref()
                        .map(|streamed| partial_response(streamed, &self.captured_usage));
                    self.streamed = None;
                    self.terminal = true;
                    if let (Some(invocation), Some(partial)) = (self.invocation.take(), partial) {
                        self.usage.partial(invocation.interrupt(
                            &partial,
                            SystemTime::now(),
                            self.error_redactor.as_ref(),
                        ));
                    } else {
                        self.usage.missing();
                    }
                    return std::task::Poll::Ready(Some(Err(provider_error(
                        &self.error_redactor,
                        &error,
                    ))));
                }
                std::task::Poll::Ready(Some(Ok(Item::Event(event)))) => {
                    if let Some(mut delta) = stream_delta(event) {
                        if let Some(text) = delta.get("content").and_then(Value::as_str) {
                            if let Some(redactor) = &mut self.stream_redactor {
                                match redactor.push(text, false) {
                                    Ok(text) if !text.is_empty() => {
                                        return std::task::Poll::Ready(Some(Ok(chunk(
                                            json!({"content": text}),
                                        ))));
                                    }
                                    Ok(_) => continue,
                                    Err(error) => {
                                        self.abort();
                                        return std::task::Poll::Ready(Some(Err(
                                            FactoryError::new(error),
                                        )));
                                    }
                                }
                            }
                        } else if let Some(redactor) = &mut self.stream_redactor {
                            match redactor.push("", true) {
                                Ok(text) if !text.is_empty() => {
                                    if let Err(error) =
                                        sanitize_value(&self.error_redactor, &mut delta)
                                    {
                                        self.abort();
                                        return std::task::Poll::Ready(Some(Err(error)));
                                    }
                                    self.pending_output.push_back(chunk(delta));
                                    return std::task::Poll::Ready(Some(Ok(chunk(
                                        json!({"content": text}),
                                    ))));
                                }
                                Ok(_) => {}
                                Err(error) => {
                                    self.abort();
                                    return std::task::Poll::Ready(Some(Err(FactoryError::new(
                                        error,
                                    ))));
                                }
                            }
                        }
                        if let Err(error) = sanitize_value(&self.error_redactor, &mut delta) {
                            self.abort();
                            return std::task::Poll::Ready(Some(Err(error)));
                        }
                        return std::task::Poll::Ready(Some(Ok(chunk(delta))));
                    }
                }
                std::task::Poll::Ready(Some(Ok(Item::Unknown(_)))) => {}
            }
        }
    }
}

impl Drop for RigAsyncChatStream {
    fn drop(&mut self) {
        if !self.terminal {
            self.cancel.store(true, Ordering::Relaxed);
            if let Some(partial) = self.pending_partial.take() {
                if let Some(invocation) = self.invocation.take() {
                    self.usage.partial(invocation.interrupt(
                        &partial,
                        SystemTime::now(),
                        self.error_redactor.as_ref(),
                    ));
                } else {
                    self.usage.missing();
                }
            } else if let Some(streamed) = self.streamed.as_ref() {
                if let Some(invocation) = self.invocation.take() {
                    let partial = partial_response(streamed, &self.captured_usage);
                    self.usage.partial(invocation.interrupt(
                        &partial,
                        SystemTime::now(),
                        self.error_redactor.as_ref(),
                    ));
                } else {
                    self.usage.missing();
                }
            }
        }
    }
}

pub(super) struct RigChatStream {
    runtime: tokio::runtime::Handle,
    streamed: Option<Streamed<Completion>>,
    captured_usage: CapturedUsage,
    cancel: CancelFlag,
    observer: Option<CompletionObserver>,
    interrupted_observer: Option<InterruptedCompletionObserver>,
    invocation: Option<ObservedInvocation>,
    error_redactor: Option<ErrorRedactor>,
    stream_redactor: Option<Box<dyn StreamingTextRedactor>>,
    pending_output: std::collections::VecDeque<Value>,
}

impl RigChatStream {
    #[allow(clippy::too_many_arguments)]
    pub(super) fn new(
        runtime: tokio::runtime::Handle,
        streamed: Streamed<Completion>,
        captured_usage: CapturedUsage,
        cancel: CancelFlag,
        observer: Option<CompletionObserver>,
        interrupted_observer: Option<InterruptedCompletionObserver>,
        error_redactor: Option<ErrorRedactor>,
        stream_redactor: Option<Box<dyn StreamingTextRedactor>>,
    ) -> Self {
        Self {
            runtime,
            streamed: Some(streamed),
            captured_usage,
            cancel,
            observer,
            interrupted_observer,
            invocation: None,
            error_redactor,
            stream_redactor,
            pending_output: std::collections::VecDeque::new(),
        }
    }

    fn finish(&mut self) -> Option<Result<Value, FactoryError>> {
        let streamed = self.streamed.take()?;
        let observed = self.invocation.take();
        let partial = observed
            .as_ref()
            .filter(|invocation| invocation.observes_interruption())
            .map(|_| partial_response(&streamed, &self.captured_usage));
        let result = self.runtime.block_on(streamed.finish());
        let response = match result {
            Ok(response) => response,
            Err(error) => {
                if let (Some(invocation), Some(partial)) = (observed, partial) {
                    invocation.interrupt(&partial, SystemTime::now(), self.error_redactor.as_ref());
                }
                return Some(Err(self.provider_error(error)));
            }
        };
        if let Some(invocation) = observed {
            invocation.complete(&response, SystemTime::now(), self.error_redactor.as_ref());
        }
        self.finish_chunks(&response)
    }

    fn finish_chunks(
        &mut self,
        response: &CompletionResponse,
    ) -> Option<Result<Value, FactoryError>> {
        // Rig normalizes Chat Completions' `delta.refusal` to text events;
        // the completed response's raw document is where its source survives.
        let refusal = response
            .raw
            .pointer("/choices/0/message/refusal")
            .and_then(Value::as_str)
            .is_some_and(|text| !text.is_empty());
        let content_filtered = response.finish_reason() == Some(FinishReason::ContentFilter);
        if refusal || content_filtered {
            if let Some(redactor) = &mut self.stream_redactor {
                redactor.cancel();
            }
            return Some(Err(FactoryError::new(
                "provider refused completion".to_owned(),
            )));
        }

        let usage = usage_chunk(&response.usage);
        if let Some(redactor) = &mut self.stream_redactor {
            match redactor.push("", true) {
                Ok(text) if !text.is_empty() => {
                    self.pending_output.extend(usage.into_iter().take(1));
                    return Some(Ok(chunk(json!({"content": text}))));
                }
                Ok(_) => {}
                Err(error) => {
                    redactor.cancel();
                    return Some(Err(FactoryError::new(error)));
                }
            }
        }
        usage.map(Ok)
    }

    fn abort(&mut self) {
        self.interrupt_pending();
        self.streamed = None;
        if let Some(redactor) = &mut self.stream_redactor {
            redactor.cancel();
        }
    }

    fn interrupt_pending(&mut self) {
        let Some(invocation) = self.invocation.take() else {
            return;
        };
        let Some(streamed) = self.streamed.as_ref() else {
            return;
        };
        let partial = partial_response(streamed, &self.captured_usage);
        invocation.interrupt(&partial, SystemTime::now(), self.error_redactor.as_ref());
    }

    #[cfg(test)]
    pub(super) fn cancel(&self) {
        self.cancel.store(true, Ordering::Relaxed);
    }

    fn provider_error(&self, error: ProviderError) -> FactoryError {
        provider_error(&self.error_redactor, &error)
    }
}

impl Iterator for RigChatStream {
    type Item = Result<serde_json::Value, FactoryError>;

    fn next(&mut self) -> Option<Self::Item> {
        loop {
            if let Some(output) = self.pending_output.pop_front() {
                return Some(Ok(output));
            }
            let streamed = self.streamed.as_mut()?;
            if self.invocation.is_none()
                && (self.observer.is_some() || self.interrupted_observer.is_some())
            {
                self.invocation = Some(ObservedInvocation::begin(
                    self.observer.take(),
                    self.interrupted_observer.take(),
                ));
            }
            if self.cancel.load(Ordering::Relaxed) {
                self.abort();
                return Some(Err(FactoryError::new("chat stream cancelled".to_owned())));
            }
            let next = self.runtime.block_on(async {
                tokio::select! {
                    next = futures::StreamExt::next(streamed) => Some(next),
                    _ = tokio::time::sleep(std::time::Duration::from_millis(100)) => None,
                }
            });
            match next {
                None => continue,
                Some(None) => return self.finish(),
                Some(Some(Err(error))) => {
                    self.interrupt_pending();
                    self.streamed = None;
                    return Some(Err(self.provider_error(error)));
                }
                Some(Some(Ok(Item::Event(event)))) => {
                    if let Some(delta) = stream_delta(event) {
                        if let Some(text) = delta.get("content").and_then(Value::as_str) {
                            if let Some(redactor) = &mut self.stream_redactor {
                                let text = match redactor.push(text, false) {
                                    Ok(text) => text,
                                    Err(error) => {
                                        self.abort();
                                        return Some(Err(FactoryError::new(error)));
                                    }
                                };
                                if !text.is_empty() {
                                    return Some(Ok(chunk(json!({"content": text}))));
                                }
                                continue;
                            }
                        } else if let Some(redactor) = &mut self.stream_redactor {
                            let text = match redactor.push("", true) {
                                Ok(text) => text,
                                Err(error) => {
                                    self.abort();
                                    return Some(Err(FactoryError::new(error)));
                                }
                            };
                            if !text.is_empty() {
                                let mut delta = delta;
                                if let Err(error) = sanitize_value(&self.error_redactor, &mut delta)
                                {
                                    self.abort();
                                    return Some(Err(error));
                                }
                                self.pending_output.push_back(chunk(delta));
                                return Some(Ok(chunk(json!({"content": text}))));
                            }
                        }
                        let mut delta = delta;
                        if let Err(error) = sanitize_value(&self.error_redactor, &mut delta) {
                            self.abort();
                            return Some(Err(error));
                        }
                        return Some(Ok(chunk(delta)));
                    }
                }
                Some(Some(Ok(Item::Unknown(_)))) => {}
            }
        }
    }
}

/// Every reason [`provider_error_text`] can append.
const TRANSPORT_FAILURES: [&str; 6] = [
    "DNS lookup failed",
    "TLS failed",
    "connection refused",
    "connection reset",
    "timed out",
    "unreachable",
];

/// The reason [`provider_error_text`] appended to `text`, if it appended one.
pub fn named_transport_failure(text: &str) -> Option<&'static str> {
    let text = text.strip_suffix(']')?;
    TRANSPORT_FAILURES.into_iter().find(|reason| {
        text.strip_suffix(reason)
            .is_some_and(|text| text.ends_with(" ["))
    })
}

/// Why a request got no reply, from the causes beneath the client's own error,
/// whose text stops at the URL.
fn transport_failure(error: &(dyn std::error::Error + 'static)) -> Option<&'static str> {
    use std::io::ErrorKind;

    let [dns, tls, refused, reset, timed_out, unreachable] = TRANSPORT_FAILURES;
    std::iter::successors(Some(error), |cause| cause.source()).find_map(|cause| {
        let text = cause.to_string();
        if text.starts_with("dns error") {
            return Some(dns);
        }
        if text.starts_with("invalid peer certificate") || text.starts_with("received fatal alert")
        {
            return Some(tls);
        }
        match cause.downcast_ref::<std::io::Error>()?.kind() {
            ErrorKind::ConnectionRefused => Some(refused),
            ErrorKind::ConnectionReset | ErrorKind::ConnectionAborted | ErrorKind::BrokenPipe => {
                Some(reset)
            }
            ErrorKind::TimedOut => Some(timed_out),
            ErrorKind::HostUnreachable | ErrorKind::NetworkUnreachable => Some(unreachable),
            _ => None,
        }
    })
}

pub(super) fn provider_error(redactor: &Option<ErrorRedactor>, error: &ProviderError) -> FactoryError {
    let mut text = error.to_string();
    if redactor.is_some() && let Some(body) = error.provider_response_body() {
        text.push_str(": ");
        text.push_str(body);
    }
    let text = sanitize_error(redactor, &text);
    match error {
        ProviderError::Http(cause) => FactoryError::new(match transport_failure(&**cause) {
            Some(reason) => format!("{text} [{reason}]"),
            None => text,
        }),
        ProviderError::ProviderResponse(response)
        | ProviderError::InvalidAuthentication(response) => {
            FactoryError::answered(text, response.status.map(|status| status.as_u16()))
        }
        _ => FactoryError::new(text),
    }
}

fn sanitize_error(redactor: &Option<ErrorRedactor>, message: &str) -> String {
    redactor
        .as_ref()
        .map_or_else(|| message.to_owned(), |redactor| redactor(message))
}

pub(super) fn sanitize_value(redactor: &Option<ErrorRedactor>, value: &mut Value) -> Result<(), FactoryError> {
    let Some(redactor) = redactor else {
        return Ok(());
    };
    let Some(calls) = value.get("tool_calls").and_then(Value::as_array) else {
        return Ok(());
    };
    for call in calls {
        let id = call.get("id").and_then(Value::as_str).unwrap_or_default();
        let name = call
            .pointer("/function/name")
            .and_then(Value::as_str)
            .unwrap_or_default();
        let arguments = call
            .pointer("/function/arguments")
            .and_then(Value::as_str)
            .unwrap_or_default();
        if redactor(id) != id || redactor(name) != name || redactor(arguments) != arguments {
            return Err(FactoryError::new(
                "custom provider tool call contained a configured secret".to_owned(),
            ));
        }
    }
    Ok(())
}

pub(super) fn stream_delta(event: StreamEvent) -> Option<Value> {
    match event {
        StreamEvent::End {
            part,
            content: AssistantContent::ToolCall(call),
        } => Some(json!({
            "tool_calls": [{
                "index": part.index(),
                "id": call.id.wire(),
                "type": "function",
                "function": {"name": call.function.name.as_str(), "arguments": call.function.raw_arguments()}
            }]
        })),
        StreamEvent::Text { text, .. } => Some(json!({"content":text})),
        _ => None,
    }
}

pub(super) fn usage_chunk(usage: &rig_core::completion::Usage) -> Option<Value> {
    if !usage.is_reported() {
        return None;
    }
    let tokens = usage
        .total_tokens
        .or_else(|| Some(usage.input_tokens?.saturating_add(usage.output_tokens?)));
    let cost = usage
        .cost
        .as_ref()
        .filter(|cost| cost.is_complete())
        .map(|cost| cost.total);
    let mut report = chunk(json!({}));
    report["usage"] = json!({"total_tokens": tokens, "cost_usd": cost});
    Some(report)
}

pub(super) fn chunk(delta: serde_json::Value) -> serde_json::Value {
    json!({
        "object": "chat.completion.chunk",
        "choices": [{"index": 0, "delta": delta, "finish_reason": null}]
    })
}
