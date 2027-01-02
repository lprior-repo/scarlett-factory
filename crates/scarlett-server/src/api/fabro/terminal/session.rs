use std::io::ErrorKind;
use std::time::Duration;

use axum::extract::ws::{Message, WebSocket};
use bytes::{Buf, Bytes, BytesMut};
use futures_util::stream::{SplitSink, SplitStream};
use futures_util::{SinkExt, StreamExt};
use scarlett_runtime::workspace_sandbox::local_pty::{
    self, LocalPty, PtyInput, PtyOutput, PtyShell, PtySize,
};
use serde::Deserialize;
use serde_json::json;
use tokio::sync::{mpsc, watch};
use tokio::time::{MissedTickBehavior, interval, timeout};

use std::sync::Arc;

use uuid::Uuid;

use super::{RunSandbox, TerminalAccess, TerminalProject};

const MAX_CONTROL_BYTES: usize = 4096;
const MAX_QUEUED_INPUT: usize = 256 * 1024;
const MAX_QUEUED_REPLIES: usize = 8;
const MAX_LAST_OUTPUT: usize = 1024 * 1024;
const PING_EVERY: Duration = Duration::from_secs(30);
const SILENT_CLIENT: Duration = Duration::from_secs(90);
const STALLED_CLIENT: Duration = Duration::from_secs(60);
const LAST_OUTPUT_WAIT: Duration = Duration::from_secs(1);
const FAREWELL_WAIT: Duration = Duration::from_secs(5);
const REAUTHORIZE_EVERY: Duration = Duration::from_secs(15);

type Sink = SplitSink<WebSocket, Message>;

#[derive(Debug)]
pub(super) enum End {
    Closed,
    Exited,
    Gone,
    Unauthorized,
    Failed(String),
}

#[derive(Debug, PartialEq, Eq)]
pub(super) enum Control {
    Resize(PtySize),
    Close,
}

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum ControlFrame {
    Resize { cols: u16, rows: u16 },
    Close,
}

pub(super) fn parse_control(text: &str) -> Result<Control, &'static str> {
    if text.len() > MAX_CONTROL_BYTES {
        return Err("Terminal control message is too large.");
    }
    match serde_json::from_str(text) {
        Ok(ControlFrame::Resize { cols, rows }) if cols > 0 && rows > 0 => {
            Ok(Control::Resize(PtySize { cols, rows }))
        }
        Ok(ControlFrame::Resize { .. }) => {
            Err("Terminal resize dimensions must be greater than zero.")
        }
        Ok(ControlFrame::Close) => Ok(Control::Close),
        Err(_) => Err("Invalid terminal control message."),
    }
}

pub(super) async fn serve(
    socket: WebSocket,
    sandbox: RunSandbox,
    access: Arc<dyn TerminalAccess>,
    project: TerminalProject,
    run: Uuid,
    host_path: Option<&str>,
    mut stop: watch::Receiver<bool>,
) {
    let (mut sink, mut stream) = socket.split();
    let pty = match open(sandbox, host_path) {
        Ok(pty) => pty,
        Err(message) => {
            return farewell(sink, stream, Some(event("error", Some(&message)))).await;
        }
    };
    let LocalPty {
        input,
        mut output,
        mut shell,
    } = pty;
    let (reply, replies) = mpsc::channel(MAX_QUEUED_REPLIES);
    let mut end = tokio::select! {
        end = receive(&mut stream, input, reply) => end,
        end = transmit(&mut sink, &mut output, &mut shell, replies) => end,
        end = reauthorize(access, project, run) => end,
        _ = stop.wait_for(|stopped| *stopped) => End::Closed,
    };
    if let Err(error) = shell.end().await {
        tracing::warn!(%error, "could not end a run terminal");
    }
    if matches!(end, End::Exited) && !flush_output(&mut sink, &mut output).await {
        end = End::Gone;
    }
    farewell(sink, stream, last_event(&end)).await;
}

pub(super) fn last_event(end: &End) -> Option<Message> {
    match end {
        End::Closed | End::Exited => Some(event("closed", None)),
        End::Unauthorized => Some(event("unauthorized", None)),
        End::Failed(message) => Some(event("error", Some(message))),
        End::Gone => None,
    }
}

pub(super) async fn reauthorize(
    access: Arc<dyn TerminalAccess>,
    project: TerminalProject,
    run: Uuid,
) -> End {
    let mut tick = interval(REAUTHORIZE_EVERY);
    tick.set_missed_tick_behavior(MissedTickBehavior::Delay);
    tick.tick().await;
    loop {
        tick.tick().await;
        if access.still_authorized(&project, run).await.is_err() {
            return End::Unauthorized;
        }
    }
}

fn open(sandbox: RunSandbox, host_path: Option<&str>) -> Result<LocalPty, String> {
    match sandbox {
        RunSandbox::Local(spec) => local_pty::open(host_path, &spec, PtySize::default())
            .map_err(|error| format!("Failed to open sandbox terminal: {error}")),
        RunSandbox::Unsupported => Err("Sandbox provider does not support terminals.".to_owned()),
        RunSandbox::UnknownRun | RunSandbox::Missing => Err("Not Found".to_owned()),
    }
}

async fn transmit(
    sink: &mut Sink,
    output: &mut PtyOutput,
    shell: &mut PtyShell,
    mut replies: mpsc::Receiver<&'static str>,
) -> End {
    if !send(sink, event("ready", None)).await {
        return End::Gone;
    }
    let mut ping = interval(PING_EVERY);
    ping.set_missed_tick_behavior(MissedTickBehavior::Delay);
    let mut buffer = BytesMut::new();
    loop {
        let message = tokio::select! {
            read = output.read(&mut buffer) => match read {
                Ok(0) => return End::Exited,
                Ok(_) => Message::Binary(buffer.split().freeze()),
                Err(error) => return End::Failed(error.to_string()),
            },
            Some(reply) = replies.recv() => event("error", Some(reply)),
            exit = shell.exited() => match exit {
                Ok(()) => return End::Exited,
                Err(error) => return End::Failed(error.to_string()),
            },
            _ = ping.tick() => Message::Ping(Bytes::new()),
        };
        if !send(sink, message).await {
            return End::Gone;
        }
    }
}

async fn flush_output(sink: &mut Sink, output: &mut PtyOutput) -> bool {
    let mut buffer = BytesMut::new();
    let mut sent = 0;
    while sent < MAX_LAST_OUTPUT
        && let Ok(Ok(count @ 1..)) = timeout(LAST_OUTPUT_WAIT, output.read(&mut buffer)).await
    {
        sent += count;
        if !send(sink, Message::Binary(buffer.split().freeze())).await {
            return false;
        }
    }
    true
}

async fn receive(
    stream: &mut SplitStream<WebSocket>,
    mut input: PtyInput,
    reply: mpsc::Sender<&'static str>,
) -> End {
    let mut queue = BytesMut::new();
    loop {
        let message = tokio::select! {
            written = input.write(&queue), if !queue.is_empty() => {
                match written {
                    Ok(count) => queue.advance(count),
                    Err(error) if error.kind() == ErrorKind::BrokenPipe => {
                        return std::future::pending().await;
                    }
                    Err(error) => return End::Failed(error.to_string()),
                }
                continue;
            }
            message = timeout(SILENT_CLIENT, stream.next()), if queue.len() < MAX_QUEUED_INPUT => message,
        };
        match message {
            Ok(Some(Ok(Message::Binary(bytes)))) => queue.extend_from_slice(&bytes),
            Ok(Some(Ok(Message::Text(text)))) => match parse_control(text.as_str()) {
                Ok(Control::Resize(size)) => {
                    if let Err(error) = input.resize(size) {
                        return End::Failed(error.to_string());
                    }
                }
                Ok(Control::Close) => return End::Closed,
                Err(message) => drop(reply.try_send(message)),
            },
            Ok(Some(Ok(Message::Ping(_) | Message::Pong(_)))) => {}
            Ok(Some(Ok(Message::Close(_)) | Err(_)) | None) | Err(_) => return End::Gone,
        }
    }
}

async fn send(sink: &mut Sink, message: Message) -> bool {
    matches!(
        timeout(STALLED_CLIENT, sink.send(message)).await,
        Ok(Ok(()))
    )
}

async fn farewell(mut sink: Sink, mut stream: SplitStream<WebSocket>, last: Option<Message>) {
    let Some(last) = last else {
        return;
    };
    let _ = timeout(FAREWELL_WAIT, async {
        sink.send(last).await?;
        sink.close().await?;
        while stream.next().await.is_some_and(|message| message.is_ok()) {}
        Ok::<_, axum::Error>(())
    })
    .await;
}

fn event(kind: &str, message: Option<&str>) -> Message {
    let frame = match message {
        Some(message) => json!({"type": kind, "message": message}),
        None => json!({"type": kind}),
    };
    Message::Text(frame.to_string().into())
}
