use std::collections::BTreeMap;
use std::fmt::{self, Display, Formatter};
use std::future::{Future, pending};
use std::io;
use std::sync::Arc;
#[cfg(test)]
use std::sync::atomic::AtomicUsize;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, SyncSender, TryRecvError, TrySendError};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use futures_util::TryStreamExt;
use reqwest::{Client, RequestBuilder, Response, Url, header::HeaderMap};
use tokio::io::{AsyncBufRead, AsyncBufReadExt, BufReader};
use tokio::runtime::Builder;
use tokio::sync::Notify;
use tokio::task::JoinSet;
use tokio::time;
use tokio_util::io::StreamReader;

use crate::turn::FactoryError;
use crate::turn::http_endpoint::redacted_reqwest_error;

const REQUEST_QUEUE_CAPACITY: usize = 1;
#[cfg(not(test))]
const MAX_IN_FLIGHT_REQUESTS: usize = 16;
#[cfg(test)]
const MAX_IN_FLIGHT_REQUESTS: usize = 1;
const STREAM_LINE_CAPACITY: usize = 1;
const STREAM_DEADLINE_MESSAGE: &str = "SSE stream exceeds request/response deadline";
const CANCEL_POLL: Duration = Duration::from_millis(20);
const REQUEST_QUEUE_TIMEOUT: Duration = Duration::from_secs(30);
const REQUEST_RESPONSE_TIMEOUT: Duration = Duration::from_secs(180);
const HTTP_CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
const RESPONSE_HEADERS_TIMEOUT: Duration = Duration::from_secs(120);
const RESPONSE_READ_IDLE_TIMEOUT: Duration = Duration::from_secs(120);
const BUFFERED_RESPONSE_TIMEOUT: Duration = Duration::from_secs(30);
const MAX_BUFFERED_BODY_BYTES: usize = 1024 * 1024;
const MAX_SSE_LINE_BYTES: usize = 256 * 1024;
pub(crate) const MAX_SSE_EVENT_BYTES: usize = 4 * 1024 * 1024;

#[derive(Clone)]
pub(crate) struct HttpTransport {
    worker: Result<Arc<Worker>, String>,
}

struct Worker {
    commands: Option<SyncSender<Command>>,
    command_notify: Arc<Notify>,
    thread: Option<JoinHandle<()>>,
    #[cfg(test)]
    submitted: AtomicUsize,
    #[cfg(test)]
    completed: Arc<AtomicUsize>,
}

struct Command {
    request: PostRequest,
    reply: SyncSender<Result<WorkerResponse, TransportError>>,
    deadline: RequestDeadline,
    #[cfg(test)]
    completed: Arc<AtomicUsize>,
}

#[derive(Clone)]
struct RequestDeadline {
    at: Instant,
    #[cfg(test)]
    clock: Option<Arc<StubClock>>,
}

impl RequestDeadline {
    fn after(timeout: Duration) -> Result<Self, TransportError> {
        let at = Instant::now()
            .checked_add(timeout)
            .ok_or_else(|| transport_error("request deadline overflow"))?;
        Ok(Self {
            at,
            #[cfg(test)]
            clock: None,
        })
    }

    fn is_expired(&self) -> bool {
        #[cfg(test)]
        if self
            .clock
            .as_ref()
            .is_some_and(|clock| clock.expired.load(Ordering::Relaxed))
        {
            return true;
        }
        Instant::now() >= self.at
    }

    fn remaining(&self) -> Duration {
        if self.is_expired() {
            Duration::ZERO
        } else {
            self.at.saturating_duration_since(Instant::now())
        }
    }

    fn tokio_instant(&self) -> time::Instant {
        time::Instant::from_std(self.at)
    }

    #[cfg(test)]
    fn with_stub_clock(clock: Arc<StubClock>) -> Result<Self, TransportError> {
        let mut deadline = Self::after(REQUEST_RESPONSE_TIMEOUT)?;
        deadline.clock = Some(clock);
        Ok(deadline)
    }
}

#[cfg(test)]
#[derive(Default)]
struct StubClock {
    expired: AtomicBool,
}

#[cfg(test)]
impl StubClock {
    fn expire(&self) {
        self.expired.store(true, Ordering::Relaxed);
    }
}

struct PostRequest {
    url: Url,
    headers: HeaderMap,
    body: String,
    buffered: bool,
    stream_cancel: Option<Arc<AtomicBool>>,
}

struct WorkerResponse {
    status: u16,
    headers: BTreeMap<String, String>,
    body: WorkerBody,
}

enum WorkerBody {
    Text(String),
    Stream(StreamParts),
}

struct StreamParts {
    lines: Receiver<Result<String, String>>,
    control: Arc<StreamControl>,
}

pub(crate) struct HttpResponse {
    pub(crate) status: u16,
    pub(crate) headers: BTreeMap<String, String>,
    pub(crate) body: ResponseBody,
}

pub(crate) enum ResponseBody {
    Text(String),
    Stream(StreamBody),
}

pub(crate) struct StreamBody {
    lines: Receiver<Result<String, String>>,
    control: Arc<StreamControl>,
    _owner: Arc<Worker>,
}

struct StreamControl {
    stopped: AtomicBool,
    external_cancel: Arc<AtomicBool>,
    stop_signal: Notify,
    capacity_changed: Notify,
    /// Set once the producer reached a clean end of the response body, or
    /// delivered its own terminal error line. A closed channel without it is
    /// a truncated stream, never a success.
    finished: AtomicBool,
    deadline_exceeded: AtomicBool,
    #[cfg(test)]
    outstanding: AtomicUsize,
    #[cfg(test)]
    peak_outstanding: AtomicUsize,
    #[cfg(test)]
    blocked_sends: AtomicUsize,
}

enum LineRead {
    Line(Vec<u8>),
    End,
    Cancelled,
}

impl HttpTransport {
    pub(crate) fn new() -> Self {
        Self {
            worker: Worker::start(),
        }
    }

    pub(crate) fn post(
        &self,
        url: Url,
        headers: HeaderMap,
        body: &str,
        stream_cancel: Option<Arc<AtomicBool>>,
    ) -> Result<HttpResponse, TransportError> {
        self.post_with_mode(url, headers, body, false, stream_cancel)
    }

    pub(crate) fn post_buffered(
        &self,
        url: Url,
        headers: HeaderMap,
        body: &str,
        stream_cancel: Option<Arc<AtomicBool>>,
    ) -> Result<HttpResponse, TransportError> {
        self.post_with_mode(url, headers, body, true, stream_cancel)
    }

    fn post_with_mode(
        &self,
        url: Url,
        headers: HeaderMap,
        body: &str,
        buffered: bool,
        stream_cancel: Option<Arc<AtomicBool>>,
    ) -> Result<HttpResponse, TransportError> {
        if is_cancelled(stream_cancel.as_ref()) {
            return Err(TransportError::Cancelled);
        }
        let deadline = RequestDeadline::after(REQUEST_RESPONSE_TIMEOUT)?;
        self.post_until(url, headers, body, buffered, stream_cancel, deadline)
    }

    fn post_until(
        &self,
        url: Url,
        headers: HeaderMap,
        body: &str,
        buffered: bool,
        stream_cancel: Option<Arc<AtomicBool>>,
        deadline: RequestDeadline,
    ) -> Result<HttpResponse, TransportError> {
        if is_cancelled(stream_cancel.as_ref()) {
            return Err(TransportError::Cancelled);
        }
        let worker = match &self.worker {
            Ok(worker) => worker,
            Err(error) => return Err(transport_error(error)),
        };
        let sender = match worker.commands.as_ref() {
            Some(sender) => sender,
            None => return Err(transport_error("worker stopped")),
        };
        let (reply, response) = mpsc::sync_channel(1);
        let command = Command {
            request: PostRequest {
                url,
                headers,
                body: body.to_owned(),
                buffered,
                stream_cancel: stream_cancel.clone(),
            },
            reply,
            deadline: deadline.clone(),
            #[cfg(test)]
            completed: Arc::clone(&worker.completed),
        };
        enqueue_command(
            sender,
            &worker.command_notify,
            command,
            stream_cancel.as_ref(),
            &deadline,
        )?;
        #[cfg(test)]
        worker.submitted.fetch_add(1, Ordering::Relaxed);
        let response = receive_response(response, stream_cancel.as_ref(), &deadline)?;
        if is_cancelled(stream_cancel.as_ref()) {
            return Err(TransportError::Cancelled);
        }
        let body = match response.body {
            WorkerBody::Text(text) => ResponseBody::Text(text),
            WorkerBody::Stream(parts) => ResponseBody::Stream(StreamBody {
                lines: parts.lines,
                control: parts.control,
                _owner: Arc::clone(worker),
            }),
        };
        Ok(HttpResponse {
            status: response.status,
            headers: response.headers,
            body,
        })
    }
}

#[cfg(test)]
impl HttpTransport {
    fn post_with_deadline(
        &self,
        url: Url,
        headers: HeaderMap,
        body: &str,
        stream_cancel: Option<Arc<AtomicBool>>,
        deadline: RequestDeadline,
    ) -> Result<HttpResponse, TransportError> {
        self.post_until(url, headers, body, false, stream_cancel, deadline)
    }
}

fn enqueue_command(
    sender: &SyncSender<Command>,
    command_notify: &Notify,
    mut command: Command,
    cancel: Option<&Arc<AtomicBool>>,
    deadline: &RequestDeadline,
) -> Result<(), TransportError> {
    let queue_deadline = Instant::now()
        .checked_add(REQUEST_QUEUE_TIMEOUT)
        .ok_or_else(|| transport_error("request queue deadline overflow"))?;
    loop {
        if is_cancelled(cancel) {
            return Err(TransportError::Cancelled);
        }
        if deadline.is_expired() {
            return Err(TransportError::Timeout("request/response"));
        }
        let now = Instant::now();
        if now >= queue_deadline {
            return Err(TransportError::Timeout("request queue"));
        }
        match sender.try_send(command) {
            Ok(()) => {
                command_notify.notify_one();
                return Ok(());
            }
            Err(TrySendError::Full(returned)) => {
                command = returned;
                thread::sleep(
                    CANCEL_POLL
                        .min(queue_deadline.saturating_duration_since(now))
                        .min(deadline.remaining()),
                );
            }
            Err(TrySendError::Disconnected(_)) => {
                return Err(transport_error("worker stopped"));
            }
        }
    }
}

fn receive_response(
    response: Receiver<Result<WorkerResponse, TransportError>>,
    cancel: Option<&Arc<AtomicBool>>,
    deadline: &RequestDeadline,
) -> Result<WorkerResponse, TransportError> {
    loop {
        if is_cancelled(cancel) {
            return Err(TransportError::Cancelled);
        }
        if deadline.is_expired() {
            return Err(TransportError::Timeout("request/response"));
        }
        match response.recv_timeout(CANCEL_POLL.min(deadline.remaining())) {
            Ok(result) => {
                if is_cancelled(cancel) {
                    stop_discarded_response(result);
                    return Err(TransportError::Cancelled);
                }
                if deadline.is_expired() {
                    stop_discarded_response(result);
                    return Err(TransportError::Timeout("request/response"));
                }
                return result;
            }
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => {
                return Err(transport_error("worker stopped"));
            }
        }
    }
}

fn is_cancelled(cancel: Option<&Arc<AtomicBool>>) -> bool {
    cancel.is_some_and(|cancel| cancel.load(Ordering::Relaxed))
}

impl Worker {
    fn start() -> Result<Arc<Self>, String> {
        let (commands, receiver) = mpsc::sync_channel(REQUEST_QUEUE_CAPACITY);
        let command_notify = Arc::new(Notify::new());
        let worker_notify = Arc::clone(&command_notify);
        let (ready_sender, ready_receiver) = mpsc::sync_channel(1);
        #[cfg(test)]
        let completed = Arc::new(AtomicUsize::new(0));
        let worker_thread = thread::Builder::new()
            .name("factory-turn-http".to_owned())
            .spawn(move || run_worker(receiver, worker_notify, ready_sender))
            .map_err(|error| error.to_string())?;
        match ready_receiver.recv() {
            Ok(Ok(())) => Ok(Arc::new(Self {
                commands: Some(commands),
                command_notify,
                thread: Some(worker_thread),
                #[cfg(test)]
                submitted: AtomicUsize::new(0),
                #[cfg(test)]
                completed,
            })),
            Ok(Err(error)) => match worker_thread.join() {
                Ok(()) => Err(error),
                Err(_) => Err(format!("{error}; transport worker panicked during startup")),
            },
            Err(_) => match worker_thread.join() {
                Ok(()) => Err("transport worker exited before startup".to_owned()),
                Err(_) => Err("transport worker panicked before startup".to_owned()),
            },
        }
    }
}

impl Drop for Worker {
    fn drop(&mut self) {
        drop(self.commands.take());
        self.command_notify.notify_one();
        if let Some(worker_thread) = self.thread.take() {
            match worker_thread.join() {
                Ok(()) => {}
                Err(_) => tracing::error!("HTTP transport worker panicked during shutdown"),
            }
        }
    }
}

impl StreamControl {
    fn new(external_cancel: Arc<AtomicBool>) -> Self {
        Self {
            stopped: AtomicBool::new(false),
            external_cancel,
            stop_signal: Notify::new(),
            capacity_changed: Notify::new(),
            finished: AtomicBool::new(false),
            deadline_exceeded: AtomicBool::new(false),
            #[cfg(test)]
            outstanding: AtomicUsize::new(0),
            #[cfg(test)]
            peak_outstanding: AtomicUsize::new(0),
            #[cfg(test)]
            blocked_sends: AtomicUsize::new(0),
        }
    }

    fn cancelled(&self) -> bool {
        self.stopped.load(Ordering::Relaxed) || self.external_cancel.load(Ordering::Relaxed)
    }

    fn stop(&self) {
        self.stopped.store(true, Ordering::Relaxed);
        self.stop_signal.notify_one();
    }

    fn finish(&self) {
        self.finished.store(true, Ordering::Relaxed);
    }

    fn exceed_deadline(&self) {
        self.deadline_exceeded.store(true, Ordering::Relaxed);
    }

    /// Explicit terminal failure for a channel that closed without a clean
    /// finish; yields at most once, then the stream reads as closed.
    fn truncation(&self) -> Option<String> {
        if self.cancelled() || self.finished.swap(true, Ordering::Relaxed) {
            return None;
        }
        Some(if self.deadline_exceeded.load(Ordering::Relaxed) {
            STREAM_DEADLINE_MESSAGE.to_owned()
        } else {
            "SSE stream ended before completion".to_owned()
        })
    }

    fn line_started(&self) {
        #[cfg(test)]
        {
            let outstanding = self
                .outstanding
                .fetch_add(1, Ordering::Relaxed)
                .saturating_add(1);
            self.peak_outstanding
                .fetch_max(outstanding, Ordering::Relaxed);
        }
    }

    fn line_finished(&self) {
        #[cfg(test)]
        self.outstanding.fetch_sub(1, Ordering::Relaxed);
    }

    fn send_blocked(&self) {
        #[cfg(test)]
        self.blocked_sends.fetch_add(1, Ordering::Relaxed);
    }
}

impl StreamBody {
    pub(crate) fn recv_timeout(
        &self,
        timeout: Duration,
    ) -> Result<Result<String, String>, mpsc::RecvTimeoutError> {
        let received = self.lines.recv_timeout(timeout);
        if received.is_ok() {
            self.control.line_finished();
            self.control.capacity_changed.notify_one();
        }
        match received {
            Err(mpsc::RecvTimeoutError::Disconnected) => match self.control.truncation() {
                Some(message) => Ok(Err(message)),
                None => Err(mpsc::RecvTimeoutError::Disconnected),
            },
            other => other,
        }
    }

    pub(crate) fn stop(&self) {
        self.control.stop();
    }
}

impl Drop for StreamBody {
    fn drop(&mut self) {
        self.stop();
    }
}

fn run_worker(
    commands: Receiver<Command>,
    command_notify: Arc<Notify>,
    ready_sender: SyncSender<Result<(), String>>,
) {
    let runtime = match Builder::new_current_thread().enable_all().build() {
        Ok(runtime) => runtime,
        Err(error) => {
            report_startup(&ready_sender, Err(error.to_string()));
            return;
        }
    };
    let client = {
        let _runtime = runtime.enter();
        Client::builder()
            .connect_timeout(HTTP_CONNECT_TIMEOUT)
            .read_timeout(RESPONSE_READ_IDLE_TIMEOUT)
            .redirect(reqwest::redirect::Policy::none())
            .build()
    };
    let client = match client {
        Ok(client) => client,
        Err(error) => {
            report_startup(&ready_sender, Err(error.to_string()));
            return;
        }
    };
    if !report_startup(&ready_sender, Ok(())) {
        return;
    }
    runtime.block_on(worker_loop(client, commands, command_notify));
}

fn report_startup(sender: &SyncSender<Result<(), String>>, result: Result<(), String>) -> bool {
    match sender.send(result) {
        Ok(()) => true,
        Err(_) => {
            tracing::error!("HTTP transport startup result receiver was dropped");
            false
        }
    }
}

async fn worker_loop(client: Client, commands: Receiver<Command>, command_notify: Arc<Notify>) {
    let mut tasks = JoinSet::new();
    let mut disconnected = false;
    loop {
        if disconnected {
            match tasks.join_next().await {
                Some(Ok(())) => {}
                Some(Err(error)) => tracing::error!("HTTP request task failed: {error}"),
                None => break,
            }
            continue;
        }
        if tasks.len() >= MAX_IN_FLIGHT_REQUESTS {
            if let Some(Err(error)) = tasks.join_next().await {
                tracing::error!("HTTP request task failed: {error}");
            }
            continue;
        }
        let command_ready = command_notify.notified();
        tokio::pin!(command_ready);
        match commands.try_recv() {
            Ok(command) => {
                let client = client.clone();
                #[cfg(test)]
                let completed = Arc::clone(&command.completed);
                tasks.spawn(async move {
                    run_request(&client, command).await;
                    #[cfg(test)]
                    completed.fetch_add(1, Ordering::Relaxed);
                });
            }
            Err(TryRecvError::Disconnected) => disconnected = true,
            Err(TryRecvError::Empty) => {
                if tasks.is_empty() {
                    command_ready.await;
                } else {
                    tokio::select! {
                        _ = &mut command_ready => {}
                        joined = tasks.join_next() => {
                            if let Some(Err(error)) = joined {
                                tracing::error!("HTTP request task failed: {error}");
                            }
                        }
                    }
                }
            }
        }
    }
}

async fn run_request(client: &Client, command: Command) {
    let Command {
        request,
        reply,
        deadline,
        ..
    } = command;
    let PostRequest {
        url,
        headers,
        body,
        buffered,
        stream_cancel,
    } = request;
    if is_cancelled(stream_cancel.as_ref()) {
        deliver_error(&reply, TransportError::Cancelled);
        return;
    }
    if deadline.is_expired() {
        deliver_error(&reply, TransportError::Timeout("request/response"));
        return;
    }
    let builder = client.post(url).headers(headers);
    let response = match send_request(builder.body(body), stream_cancel.clone(), &deadline).await {
        Ok(response) => response,
        Err(error) => {
            deliver_error(&reply, error);
            return;
        }
    };
    if is_cancelled(stream_cancel.as_ref()) {
        deliver_error(&reply, TransportError::Cancelled);
        return;
    }
    if deadline.is_expired() {
        deliver_error(&reply, TransportError::Timeout("request/response"));
        return;
    }
    let status = response.status().as_u16();
    let response_headers = response_headers(&response);
    match (buffered, stream_cancel) {
        (false, Some(cancel)) if (200..300).contains(&status) => {
            run_stream_response(
                response,
                status,
                response_headers,
                cancel,
                &reply,
                &deadline,
            )
            .await;
        }
        (_, cancel) => {
            run_buffered_response(
                response,
                status,
                response_headers,
                &reply,
                cancel,
                &deadline,
            )
            .await;
        }
    }
}

async fn send_request(
    request: RequestBuilder,
    cancel: Option<Arc<AtomicBool>>,
    deadline: &RequestDeadline,
) -> Result<Response, TransportError> {
    wait_for_response(
        request.send(),
        cancel,
        deadline,
        RESPONSE_HEADERS_TIMEOUT,
        "response headers",
        |error| transport_error(&redacted_reqwest_error(&error)),
    )
    .await
}

async fn wait_for_response<T, E, F>(
    future: F,
    cancel: Option<Arc<AtomicBool>>,
    deadline: &RequestDeadline,
    response_timeout: Duration,
    timeout_stage: &'static str,
    map_error: impl FnOnce(E) -> TransportError,
) -> Result<T, TransportError>
where
    F: Future<Output = Result<T, E>>,
{
    let cancelled = async {
        match cancel {
            Some(cancel) => wait_for_cancel(cancel).await,
            None => pending().await,
        }
    };
    tokio::pin!(cancelled);
    let response = tokio::select! {
        biased;
        _ = &mut cancelled => return Err(TransportError::Cancelled),
        _ = time::sleep_until(deadline.tokio_instant()) => {
            return Err(TransportError::Timeout("request/response"));
        },
        response = time::timeout(response_timeout, future) => response,
    };
    match response {
        Ok(Ok(response)) => Ok(response),
        Ok(Err(error)) => Err(map_error(error)),
        Err(_) => Err(TransportError::Timeout(timeout_stage)),
    }
}

async fn wait_for_cancel(cancel: Arc<AtomicBool>) {
    loop {
        if cancel.load(Ordering::Relaxed) {
            return;
        }
        time::sleep(CANCEL_POLL).await;
    }
}

async fn run_buffered_response(
    response: Response,
    status: u16,
    headers: BTreeMap<String, String>,
    reply: &SyncSender<Result<WorkerResponse, TransportError>>,
    cancel: Option<Arc<AtomicBool>>,
    deadline: &RequestDeadline,
) {
    match read_buffered_body(response, cancel, deadline).await {
        Ok(body) => {
            deliver_response(
                reply,
                WorkerResponse {
                    status,
                    headers,
                    body: WorkerBody::Text(body),
                },
            );
        }
        Err(TransportError::Cancelled) => deliver_error(reply, TransportError::Cancelled),
        Err(error) if (200..300).contains(&status) => deliver_error(reply, error),
        Err(error) => {
            deliver_response(
                reply,
                WorkerResponse {
                    status,
                    headers,
                    body: WorkerBody::Text(error.to_string()),
                },
            );
        }
    }
}

async fn read_buffered_body(
    response: Response,
    cancel: Option<Arc<AtomicBool>>,
    deadline: &RequestDeadline,
) -> Result<String, TransportError> {
    let stream = response
        .bytes_stream()
        .map_err(|error| redacted_reqwest_error(&error));
    let body = stream.try_fold(Vec::new(), |mut body, chunk| async move {
        let next_len = body
            .len()
            .checked_add(chunk.len())
            .ok_or_else(|| format!("response body exceeds {MAX_BUFFERED_BODY_BYTES} bytes"))?;
        if next_len > MAX_BUFFERED_BODY_BYTES {
            return Err(format!(
                "response body exceeds {MAX_BUFFERED_BODY_BYTES} bytes"
            ));
        }
        body.try_reserve(chunk.len())
            .map_err(|error| error.to_string())?;
        body.extend_from_slice(&chunk);
        Ok(body)
    });
    let body = wait_for_response(
        body,
        cancel,
        deadline,
        BUFFERED_RESPONSE_TIMEOUT,
        "buffered response body",
        |error| transport_error(&error),
    )
    .await?;
    String::from_utf8(body).map_err(|error| transport_error(&error.to_string()))
}

async fn run_stream_response(
    response: Response,
    status: u16,
    headers: BTreeMap<String, String>,
    external_cancel: Arc<AtomicBool>,
    reply: &SyncSender<Result<WorkerResponse, TransportError>>,
    deadline: &RequestDeadline,
) {
    let (line_sender, lines) = mpsc::sync_channel(STREAM_LINE_CAPACITY);
    let control = Arc::new(StreamControl::new(external_cancel));
    let stream_control = Arc::clone(&control);
    let deadline_control = Arc::clone(&control);
    let stream = StreamParts { lines, control };
    if !deliver_response(
        reply,
        WorkerResponse {
            status,
            headers,
            body: WorkerBody::Stream(stream),
        },
    ) {
        stream_control.stop();
        return;
    }
    let forwarded = time::timeout(
        deadline.remaining(),
        forward_lines(response, line_sender.clone(), stream_control),
    )
    .await;
    if forwarded.is_err() {
        fail_stream_on_deadline(&deadline_control, &line_sender);
    }
}

/// Terminal deadline failure that never waits on a consumer that is not
/// draining. A free slot carries the message as a line and the stream is then
/// finished, so closing the channel adds no second error. A full channel
/// keeps its buffered lines; the deadline flag makes the closed channel read
/// as exactly one explicit deadline failure after them.
fn fail_stream_on_deadline(control: &StreamControl, sender: &SyncSender<Result<String, String>>) {
    control.exceed_deadline();
    if sender
        .try_send(Err(STREAM_DEADLINE_MESSAGE.to_owned()))
        .is_ok()
    {
        control.finish();
    }
}

fn deliver_response(
    reply: &SyncSender<Result<WorkerResponse, TransportError>>,
    response: WorkerResponse,
) -> bool {
    match reply.send(Ok(response)) {
        Ok(()) => true,
        Err(error) => {
            stop_discarded_response(error.0);
            false
        }
    }
}

fn stop_discarded_response(result: Result<WorkerResponse, TransportError>) {
    if let Ok(response) = result
        && let WorkerBody::Stream(stream) = response.body
    {
        stream.control.stop();
    }
}

fn deliver_error(
    reply: &SyncSender<Result<WorkerResponse, TransportError>>,
    error: TransportError,
) {
    if reply.send(Err(error)).is_err() {
        tracing::debug!("HTTP transport caller dropped before receiving an error");
    }
}

fn response_headers(response: &Response) -> BTreeMap<String, String> {
    response
        .headers()
        .iter()
        .filter_map(|(name, value)| {
            value
                .to_str()
                .ok()
                .map(|value| (name.as_str().to_owned(), value.to_owned()))
        })
        .collect()
}

async fn forward_lines(
    response: Response,
    sender: SyncSender<Result<String, String>>,
    control: Arc<StreamControl>,
) {
    let byte_stream = response
        .bytes_stream()
        .map_err(|error| io::Error::other(redacted_reqwest_error(&error)));
    let mut reader = BufReader::new(StreamReader::new(byte_stream));
    loop {
        match read_line(&mut reader, &control).await {
            Ok(LineRead::Line(bytes)) => {
                let line = String::from_utf8(bytes).map_err(|error| error.to_string());
                let failed = line.is_err();
                if !send_line(&sender, &control, line).await {
                    return;
                }
                if failed {
                    control.finish();
                    return;
                }
            }
            Ok(LineRead::End) => {
                control.finish();
                return;
            }
            Ok(LineRead::Cancelled) => return,
            Err(error) => {
                if send_line(&sender, &control, Err(error)).await {
                    control.finish();
                }
                return;
            }
        }
    }
}

async fn read_line<R>(reader: &mut R, control: &StreamControl) -> Result<LineRead, String>
where
    R: AsyncBufRead + Unpin,
{
    let mut line = Vec::new();
    loop {
        if control.cancelled() {
            return Ok(LineRead::Cancelled);
        }
        let stopped = control.stop_signal.notified();
        tokio::pin!(stopped);
        let bytes = tokio::select! {
            biased;
            _ = &mut stopped => {
                if control.cancelled() {
                    return Ok(LineRead::Cancelled);
                }
                continue;
            }
            _ = time::sleep(CANCEL_POLL) => {
                if control.cancelled() {
                    return Ok(LineRead::Cancelled);
                }
                continue;
            }
            result = reader.fill_buf() => result.map_err(|error| error.to_string())?,
        };
        if bytes.is_empty() {
            return Ok(match line.is_empty() {
                true => LineRead::End,
                false => LineRead::Line(line),
            });
        }
        let newline = bytes.iter().position(|byte| *byte == b'\n');
        let length = match newline {
            Some(index) => index.saturating_add(1),
            None => bytes.len(),
        };
        let fragment = bytes
            .get(..length)
            .ok_or_else(|| "transport: invalid stream buffer range".to_owned())?;
        let next_len = line
            .len()
            .checked_add(fragment.len())
            .ok_or_else(|| format!("SSE line exceeds {MAX_SSE_LINE_BYTES} bytes"))?;
        if next_len > MAX_SSE_LINE_BYTES {
            return Err(format!("SSE line exceeds {MAX_SSE_LINE_BYTES} bytes"));
        }
        line.try_reserve(fragment.len())
            .map_err(|error| error.to_string())?;
        line.extend_from_slice(fragment);
        reader.consume(length);
        if newline.is_some() {
            return Ok(LineRead::Line(line));
        }
    }
}

async fn send_line(
    sender: &SyncSender<Result<String, String>>,
    control: &StreamControl,
    item: Result<String, String>,
) -> bool {
    control.line_started();
    let mut current = item;
    loop {
        if control.cancelled() {
            control.line_finished();
            return false;
        }
        let capacity_changed = control.capacity_changed.notified();
        let stopped = control.stop_signal.notified();
        tokio::pin!(capacity_changed);
        tokio::pin!(stopped);
        match sender.try_send(current) {
            Ok(()) => return true,
            Err(TrySendError::Disconnected(_)) => {
                control.line_finished();
                return false;
            }
            Err(TrySendError::Full(returned)) => {
                current = returned;
                control.send_blocked();
                tokio::select! {
                    biased;
                    _ = &mut stopped => {},
                    _ = &mut capacity_changed => {},
                    _ = time::sleep(CANCEL_POLL) => {},
                }
            }
        }
    }
}

#[derive(Debug)]
pub(crate) enum TransportError {
    Cancelled,
    Timeout(&'static str),
    Failure(FactoryError),
}

impl TransportError {
    pub(crate) fn into_factory_error(self) -> FactoryError {
        match self {
            Self::Cancelled => FactoryError::new("transport: request cancelled"),
            Self::Timeout(stage) => FactoryError::new(format!("transport: {stage} timed out")),
            Self::Failure(error) => error,
        }
    }
}

impl Display for TransportError {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        match self {
            Self::Cancelled => formatter.write_str("transport: request cancelled"),
            Self::Timeout(stage) => write!(formatter, "transport: {stage} timed out"),
            Self::Failure(error) => Display::fmt(error, formatter),
        }
    }
}

impl std::error::Error for TransportError {}

fn transport_error(error: &str) -> TransportError {
    TransportError::Failure(FactoryError::new(format!("transport: {error}")))
}

#[cfg(test)]
#[path = "http_transport_tests.rs"]
mod tests;
