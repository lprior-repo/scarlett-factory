use dioxus::{core::Task, prelude::*};
use futures::{channel::oneshot, future::{Either, select}};
use gloo_net::http::Request;
use gloo_timers::future::TimeoutFuture;
use serde::Deserialize;
use std::{cell::Cell, rc::Rc, result::Result::{Err, Ok}};
use wasm_bindgen::{JsCast, closure::Closure};
use web_sys::{AbortController, Event, MessageEvent, WebSocket};

use super::protocol::{self, Connection, Message, Status, Viewport};
use crate::api;

mod input;

const SUBPROTOCOL: &str = "scarlett.v1";
const TICKET_TIMEOUT_MS: u32 = 10_000;
const STREAM_START_TIMEOUT_MS: u32 = 60_000;
const JPEG_PREFIX: &str = "data:image/jpeg;base64,";

struct Frame {
    source: String,
    viewport: Option<Viewport>,
}

#[derive(Clone, Copy, PartialEq)]
struct Viewer {
    connection: Signal<Connection>,
    url: Signal<Option<String>>,
    frame: Signal<Option<Frame>>,
    socket: Signal<Option<WebSocket>>,
}

impl Viewer {
    fn reset(mut self) {
        self.connection.set(Connection::Connecting);
        self.url.set(None);
        self.frame.set(None);
    }

    fn accept(mut self, message: Message<'_>, viewport: &Cell<Option<Viewport>>) {
        match message {
            Message::Status(status) => self.connection.set(protocol::server_state(status)),
            Message::Url(url) => {
                self.url.set(protocol::display_url(&url));
                self.frame.set(None);
            }
            Message::Viewport(size) => viewport.set(Some(size)),
            Message::Frame(encoded) => {
                let mut source = String::with_capacity(JPEG_PREFIX.len() + encoded.len());
                source.push_str(JPEG_PREFIX);
                source.push_str(encoded);
                self.frame.set(Some(Frame { source, viewport: viewport.get() }));
            }
        }
    }
}

struct TicketRequest(AbortController);

impl Drop for TicketRequest {
    fn drop(&mut self) {
        self.0.abort();
    }
}

#[derive(Deserialize)]
struct Ticket {
    ticket: String,
}

async fn fetch_ticket(project: &str, agent: &str, thread: &str) -> Result<Ticket, Connection> {
    let (header, value) = api::project_header(project).map_err(|_| Connection::Denied)?;
    let abort = TicketRequest(AbortController::new().map_err(|_| Connection::Disconnected)?);
    let path = format!("/api/agents/{}/browser/stream-ticket", api::encode(agent));
    let request = Request::post(&path)
        .header("accept", "application/json")
        .header(header, value)
        .abort_signal(Some(&abort.0.signal()))
        .json(&serde_json::json!({ "threadId": thread }))
        .map_err(|_| Connection::Disconnected)?;
    let response = request.send().await.map_err(|_| Connection::Disconnected)?;
    if !response.ok() {
        return Err(protocol::ticket_failure(response.status()));
    }
    let ticket: Ticket = response.json().await.map_err(|_| Connection::Disconnected)?;
    if ticket.ticket.is_empty() {
        return Err(Connection::Disconnected);
    }
    Ok(ticket)
}

fn connect(agent: &str, thread: &str, ticket: Ticket) -> Result<WebSocket, Connection> {
    let disconnected = |_| Connection::Disconnected;
    let location = web_sys::window().ok_or(Connection::Disconnected)?.location();
    let host = location.host().map_err(disconnected)?;
    let scheme = match location.protocol().map_err(disconnected)?.as_str() {
        "http:" => "ws",
        "https:" => "wss",
        _ => return Err(Connection::Unavailable),
    };
    let url = format!("{scheme}://{host}/browser/{}/stream?threadId={}&ticket={}",
        api::encode(agent), api::encode(thread), api::encode(&ticket.ticket));
    WebSocket::new_with_str(&url, SUBPROTOCOL).map_err(disconnected)
}

struct StreamSocket {
    socket: WebSocket,
    _message: Closure<dyn FnMut(MessageEvent)>,
    _disconnect: Closure<dyn FnMut(Event)>,
}

impl Drop for StreamSocket {
    fn drop(&mut self) {
        self.socket.set_onmessage(None);
        self.socket.set_onclose(None);
        self.socket.set_onerror(None);
        let _ = self.socket.close();
    }
}

fn subscribe(socket: WebSocket, viewer: Viewer) -> (StreamSocket, oneshot::Receiver<()>, oneshot::Receiver<Connection>) {
    let (ready, streaming) = oneshot::channel();
    let (terminal, closed) = oneshot::channel();
    let terminal = Rc::new(Cell::new(Some(terminal)));
    let ended = terminal.clone();
    let disconnect = Closure::<dyn FnMut(Event)>::own_assert_unwind_safe(move |_: Event| {
        if let Some(terminal) = terminal.take() {
            let _ = terminal.send(Connection::Disconnected);
        }
    });
    let wire = socket.clone();
    let mut ready = Some(ready);
    let mut negotiated = false;
    let viewport = Cell::new(None);
    let message = Closure::<dyn FnMut(MessageEvent)>::own_assert_unwind_safe(move |event: MessageEvent| {
        let Some(terminal) = ended.take() else { return; };
        if !negotiated && wire.protocol() != SUBPROTOCOL {
            let _ = terminal.send(Connection::Disconnected);
            return;
        }
        negotiated = true;
        ended.set(Some(terminal));
        let Ok(data) = event.data().dyn_into::<js_sys::JsString>() else { return; };
        if data.length() as usize > protocol::MAX_FRAME_BYTES {
            return;
        }
        let Some(text) = data.as_string() else { return; };
        let Some(message) = protocol::parse(&text) else { return; };
        match message {
            Message::Status(Status::BrowserClosed) => {
                if let Some(terminal) = ended.take() {
                    let _ = terminal.send(Connection::Ended);
                }
                return;
            }
            Message::Status(Status::Streaming) => {
                if let Some(ready) = ready.take() {
                    let _ = ready.send(());
                }
            }
            _ => {}
        }
        viewer.accept(message, &viewport);
    });
    socket.set_onmessage(Some(message.as_ref().unchecked_ref()));
    socket.set_onclose(Some(disconnect.as_ref().unchecked_ref()));
    socket.set_onerror(Some(disconnect.as_ref().unchecked_ref()));
    (StreamSocket { socket, _message: message, _disconnect: disconnect }, streaming, closed)
}

async fn wait_for_stream(streaming: oneshot::Receiver<()>, closed: oneshot::Receiver<Connection>) -> Connection {
    let startup = select(streaming, TimeoutFuture::new(STREAM_START_TIMEOUT_MS));
    match select(startup, closed).await {
        Either::Left((Either::Left((Ok(()), deadline)), closed)) => {
            drop(deadline);
            closed.await.map_or(Connection::Disconnected, |end| end)
        }
        Either::Right((Ok(end), _)) => end,
        _ => Connection::Disconnected,
    }
}

async fn attempt(mut viewer: Viewer, project: &str, agent: &str, thread: &str) -> Connection {
    let ticket = {
        let fetch = std::pin::pin!(fetch_ticket(project, agent, thread));
        match select(fetch, TimeoutFuture::new(TICKET_TIMEOUT_MS)).await {
            Either::Left((Ok(ticket), _)) => ticket,
            Either::Left((Err(state), _)) => return state,
            Either::Right(_) => return Connection::Disconnected,
        }
    };
    let socket = match connect(agent, thread, ticket) {
        Ok(socket) => socket,
        Err(state) => return state,
    };
    let (socket, streaming, closed) = subscribe(socket, viewer);
    viewer.socket.set(Some(socket.socket.clone()));
    let outcome = wait_for_stream(streaming, closed).await;
    viewer.socket.set(None);
    drop(socket);
    outcome
}

async fn watch(mut viewer: Viewer, project: &str, agent: &str, thread: &str) {
    let mut retries = 0;
    loop {
        viewer.reset();
        let state = attempt(viewer, project, agent, thread).await;
        viewer.frame.set(None);
        viewer.url.set(None);
        let Some(delay) = protocol::retry_delay(state, retries) else {
            viewer.connection.set(state);
            return;
        };
        retries += 1;
        viewer.connection.set(Connection::Retrying);
        TimeoutFuture::new(delay).await;
    }
}

fn label(state: Connection, has_frame: bool) -> &'static str {
    match state {
        Connection::Connecting => "Connecting to the browser…",
        Connection::Starting => "Waiting for the browser to start…",
        Connection::Live if has_frame => "Browser connected",
        Connection::Live => "Browser connected. Waiting for the first frame…",
        Connection::Retrying => "Connection lost. Reconnecting…",
        Connection::Disconnected => "Could not connect to the live browser.",
        Connection::Denied => "Browser access denied. Check project access or sign in again.",
        Connection::Unavailable => "No live browser is available for this agent in this project.",
        Connection::Ended => "The browser session ended or could not start.",
    }
}

#[component]
pub(super) fn LiveBrowser(project_id: String, agent_id: String, thread_id: String) -> Element {
    let viewer = Viewer {
        connection: use_signal(|| Connection::Connecting),
        url: use_signal(|| None),
        frame: use_signal(|| None),
        socket: use_signal(|| None),
    };
    let mut restart = use_signal(|| false);
    let task = use_hook(|| Rc::new(Cell::new(None::<Task>)));
    let running = task.clone();
    use_drop(move || {
        if let Some(task) = running.take() {
            task.cancel();
        }
    });
    use_effect(move || {
        restart.read();
        if let Some(task) = task.take() {
            task.cancel();
        }
        let (project, agent, thread) = (project_id.clone(), agent_id.clone(), thread_id.clone());
        task.set(Some(spawn(async move { watch(viewer, &project, &agent, &thread).await; })));
    });
    let state = *viewer.connection.read();
    let page = viewer.url.read();
    let has_frame = use_memo(move || viewer.frame.read().is_some());
    let status = label(state, has_frame());
    rsx! {
        div { style: "display: grid; gap: var(--sm); min-inline-size: 0;",
            p { role: "status", "{status}" }
            if let Some(url) = page.as_deref() {
                p { style: "overflow-wrap: anywhere;", title: "Page URL without credentials, query, or fragment", "Page: {url}" }
            }
            if state == Connection::Live {
                input::Surface { viewer }
            }
            if matches!(state, Connection::Disconnected | Connection::Denied | Connection::Unavailable | Connection::Ended) {
                button { r#type: "button", onclick: move |_| restart.toggle(), "Reconnect" }
            }
        }
    }
}
