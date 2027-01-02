use dioxus::prelude::*;
use serde::{Deserialize, Serialize};
use std::cell::RefCell;
use std::rc::Rc;
use wasm_bindgen::{JsCast, JsValue, closure::Closure};

use super::{ClientError, Registration, error_state, loading_state, status_pill};

pub type BoxFuture<'a, T> = std::pin::Pin<Box<dyn Future<Output = T> + 'a>>;

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TerminalConnectError {
    pub message: String,
    pub recoverable: bool,
}

pub trait TerminalApi: Send + Sync {
    fn connect<'a>(
        &'a self,
        run_id: &'a str,
        project_id: Option<&'a str>,
        events: TerminalEvents,
    ) -> BoxFuture<'a, Result<TerminalSocketBox, TerminalConnectError>>;
}

pub fn project_required_failure() -> TerminalFailure {
    TerminalFailure {
        message: "Choose a project before opening the terminal.".to_owned(),
        recoverable: false,
    }
}

#[derive(Clone)]
pub struct TerminalSocketBox(pub Rc<RefCell<dyn TerminalSocket>>);

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum TerminalEvent {
    Binary(Vec<u8>),
    Text(String),
    Closed { interrupted: bool },
    Error(ClientError),
    ProtocolRejected,
}

#[derive(Clone, Default)]
pub struct TerminalEvents(pub Rc<RefCell<Option<Box<dyn FnMut(TerminalEvent)>>>>);

pub trait TerminalSocket {
    fn send(&mut self, frame: TerminalFrame) -> Result<(), ClientError>;
    fn close(&mut self);
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum TerminalFrame {
    Input(Vec<u8>),
    Resize { cols: u16, rows: u16 },
    Close,
}

#[derive(Clone, Debug, Serialize, Deserialize, Eq, PartialEq)]
#[serde(tag = "type", rename_all = "lowercase")]
pub enum ServerMessage {
    Ready,
    Error { message: Option<String> },
    Unauthorized,
    Closed,
    Resize { cols: u16, rows: u16 },
    Close,
}

pub fn parse_server_message(text: &str) -> Option<ServerMessage> {
    serde_json::from_str(text).ok()
}

pub fn resize_message(cols: u16, rows: u16) -> String {
    serde_json::to_string(&ServerMessage::Resize { cols, rows }).unwrap_or_default()
}

pub fn close_message() -> String {
    serde_json::to_string(&ServerMessage::Close).unwrap_or_default()
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TerminalStatus {
    Connecting,
    Connected,
    Closed,
    Error,
}

impl TerminalStatus {
    pub fn label(self) -> &'static str {
        match self {
            Self::Connecting => "Connecting",
            Self::Connected => "Connected",
            Self::Closed => "Closed",
            Self::Error => "Error",
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TerminalFailure {
    pub message: String,
    pub recoverable: bool,
}

pub fn apply_server_message(
    status: TerminalStatus,
    message: &ServerMessage,
) -> (TerminalStatus, Option<TerminalFailure>) {
    match message {
        ServerMessage::Ready => (TerminalStatus::Connected, None),
        ServerMessage::Unauthorized => (
            TerminalStatus::Error,
            Some(TerminalFailure {
                message: "Terminal authentication expired (401). Sign in again.".to_owned(),
                recoverable: false,
            }),
        ),
        ServerMessage::Closed => (TerminalStatus::Closed, None),
        ServerMessage::Error { message } => (
            TerminalStatus::Error,
            Some(TerminalFailure {
                message: message
                    .clone()
                    .filter(|message| !message.is_empty())
                    .unwrap_or_else(|| "Terminal session failed.".to_owned()),
                recoverable: false,
            }),
        ),
        ServerMessage::Resize { .. } | ServerMessage::Close => (status, None),
    }
}

pub fn socket_closed(
    status: TerminalStatus,
    interrupted: bool,
) -> (TerminalStatus, Option<TerminalFailure>) {
    match status {
        TerminalStatus::Error => (TerminalStatus::Error, None),
        TerminalStatus::Connecting => (TerminalStatus::Error, Some(socket_error())),
        TerminalStatus::Connected if interrupted => (TerminalStatus::Error, Some(socket_error())),
        TerminalStatus::Connected | TerminalStatus::Closed => (TerminalStatus::Closed, None),
    }
}

pub fn socket_error() -> TerminalFailure {
    TerminalFailure {
        message: "Terminal network connection was interrupted.".to_owned(),
        recoverable: true,
    }
}

pub fn protocol_error() -> TerminalFailure {
    TerminalFailure {
        message: "Terminal protocol negotiation failed.".to_owned(),
        recoverable: false,
    }
}

pub fn connection_failure(error: &ClientError) -> TerminalFailure {
    match error.status {
        Some(401) => TerminalFailure {
            message: "Terminal authentication failed (401). Sign in again.".to_owned(),
            recoverable: false,
        },
        Some(403) => TerminalFailure {
            message: "Terminal access was denied (403).".to_owned(),
            recoverable: false,
        },
        Some(404) => TerminalFailure {
            message: "Terminal run or project was not found (404).".to_owned(),
            recoverable: false,
        },
        Some(409) => TerminalFailure {
            message: error.description("No terminal sandbox is available for this run (409)."),
            recoverable: false,
        },
        Some(501) => TerminalFailure {
            message: error
                .description("This sandbox provider does not support terminals (501)."),
            recoverable: false,
        },
        Some(status) => TerminalFailure {
            message: format!("Terminal request failed (HTTP {status})."),
            recoverable: status == 408 || status == 429 || status >= 500 && status != 501,
        },
        None => socket_error(),
    }
}

#[derive(Clone, Debug, Default)]
pub struct Utf8Decoder {
    pending: Vec<u8>,
}

impl Utf8Decoder {
    pub fn push(&mut self, bytes: &[u8]) -> String {
        self.pending.extend_from_slice(bytes);
        let mut text = String::new();
        loop {
            match std::str::from_utf8(&self.pending) {
                Ok(valid) => {
                    text.push_str(valid);
                    self.pending.clear();
                    break;
                }
                Err(error) => {
                    let valid_up_to = error.valid_up_to();
                    if valid_up_to > 0 {
                        let valid =
                            std::str::from_utf8(&self.pending[..valid_up_to]).unwrap_or_default();
                        text.push_str(valid);
                        self.pending.drain(..valid_up_to);
                    }
                    match error.error_len() {
                        Some(invalid) => {
                            text.push('\u{FFFD}');
                            self.pending.drain(..invalid);
                        }
                        None => break,
                    }
                }
            }
        }
        text
    }
}

pub const TERMINAL_CELL_WIDTH: f64 = 8.0;
pub const TERMINAL_CELL_HEIGHT: f64 = 16.0;

pub fn should_send_resize(status: TerminalStatus, width_px: f64, height_px: f64) -> bool {
    status == TerminalStatus::Connected && width_px > 0.0 && height_px > 0.0
}

pub fn terminal_dimensions(width_px: f64, height_px: f64) -> (u16, u16) {
    fn cells(pixels: f64, cell: f64) -> u16 {
        if !pixels.is_finite() || pixels <= 0.0 {
            return 1;
        }
        (pixels / cell).floor().clamp(1.0, f64::from(u16::MAX)) as u16
    }
    (
        cells(width_px, TERMINAL_CELL_WIDTH),
        cells(height_px, TERMINAL_CELL_HEIGHT),
    )
}

pub fn close_socket(socket: &TerminalSocketBox) -> Result<(), ClientError> {
    let mut socket = socket.0.borrow_mut();
    let result = socket.send(TerminalFrame::Close);
    socket.close();
    result
}

fn record_resize(
    result: Option<Result<(), ClientError>>,
    failure: &mut Signal<Option<TerminalFailure>>,
) {
    match result {
        Some(Err(error)) => failure.set(Some(TerminalFailure {
            message: error.description("Could not resize the terminal."),
            recoverable: true,
        })),
        Some(Ok(())) | None => {}
    }
}

pub fn set_document_title(title: &str) -> Result<(), ClientError> {
    let document = web_sys::window()
        .and_then(|window| window.document())
        .ok_or_else(|| ClientError::transport("Browser document is unavailable.".to_owned()))?;
    document.set_title(title);
    Ok(())
}

pub fn key_bytes(key: &str) -> Option<Vec<u8>> {
    match key {
        "Enter" => Some(vec![b'\r']),
        "Backspace" => Some(vec![0x7f]),
        "Tab" => Some(vec![b'\t']),
        "Escape" => Some(vec![0x1b]),
        "ArrowUp" => Some(b"\x1b[A".to_vec()),
        "ArrowDown" => Some(b"\x1b[B".to_vec()),
        "ArrowRight" => Some(b"\x1b[C".to_vec()),
        "ArrowLeft" => Some(b"\x1b[D".to_vec()),
        "Home" => Some(b"\x1b[H".to_vec()),
        "End" => Some(b"\x1b[F".to_vec()),
        "Delete" => Some(b"\x1b[3~".to_vec()),
        _ if key.chars().count() == 1 => Some(key.as_bytes().to_vec()),
        _ => None,
    }
}

#[derive(Clone, Debug)]
pub struct UnavailableTerminal;

impl TerminalApi for UnavailableTerminal {
    fn connect<'a>(
        &'a self,
        _run_id: &'a str,
        _project_id: Option<&'a str>,
        _events: TerminalEvents,
    ) -> BoxFuture<'a, Result<TerminalSocketBox, TerminalConnectError>> {
        Box::pin(async {
            Err(TerminalConnectError {
                message: "Terminal transport is not registered.".to_owned(),
                recoverable: false,
            })
        })
    }
}

#[derive(Clone, Debug)]
pub struct BrowserTerminal;

type SocketCallback = Rc<Closure<dyn FnMut(JsValue)>>;
type EventCallback = Rc<RefCell<Option<Box<dyn FnMut(TerminalEvent)>>>>;

struct BrowserSocket {
    socket: JsValue,
    _callbacks: Rc<RefCell<Vec<SocketCallback>>>,
}

impl Drop for BrowserSocket {
    fn drop(&mut self) {
        self.close();
    }
}

fn detach_handlers(socket: &JsValue) {
    for key in ["onmessage", "onopen", "onerror", "onclose"] {
        let _ = js_sys::Reflect::set(socket, &JsValue::from_str(key), &JsValue::NULL);
    }
}

fn js_error(error: JsValue) -> String {
    error.as_string().unwrap_or_else(|| format!("{error:?}"))
}

fn reflect(value: &JsValue, key: &str) -> Result<JsValue, String> {
    js_sys::Reflect::get(value, &JsValue::from_str(key)).map_err(js_error)
}

fn function(value: &JsValue, key: &str) -> Result<js_sys::Function, String> {
    reflect(value, key)?
        .dyn_into::<js_sys::Function>()
        .map_err(js_error)
}

fn set_handler(
    socket: &JsValue,
    key: &str,
    callback: &SocketCallback,
    callbacks: &Rc<RefCell<Vec<SocketCallback>>>,
) -> Result<(), String> {
    js_sys::Reflect::set(
        socket,
        &JsValue::from_str(key),
        AsRef::<JsValue>::as_ref(callback.as_ref()),
    )
    .map_err(js_error)?;
    callbacks.borrow_mut().push(callback.clone());
    Ok(())
}

impl TerminalSocket for BrowserSocket {
    fn send(&mut self, frame: TerminalFrame) -> Result<(), ClientError> {
        let result = match frame {
            TerminalFrame::Input(bytes) => {
                let array = js_sys::Uint8Array::from(bytes.as_slice());
                function(&self.socket, "send").and_then(|send| {
                    send.call1(&self.socket, array.as_ref())
                        .map(|_| ())
                        .map_err(js_error)
                })
            }
            TerminalFrame::Resize { cols, rows } => {
                function(&self.socket, "send").and_then(|send| {
                    send.call1(
                        &self.socket,
                        &JsValue::from_str(&resize_message(cols, rows)),
                    )
                    .map(|_| ())
                    .map_err(js_error)
                })
            }
            TerminalFrame::Close => function(&self.socket, "send").and_then(|send| {
                send.call1(&self.socket, &JsValue::from_str(&close_message()))
                    .map(|_| ())
                    .map_err(js_error)
            }),
        };
        result.map_err(ClientError::transport)
    }

    fn close(&mut self) {
        detach_handlers(&self.socket);
        if let Ok(close) = function(&self.socket, "close") {
            let _ = close.call0(&self.socket);
        }
    }
}

impl TerminalApi for BrowserTerminal {
    fn connect<'a>(
        &'a self,
        run_id: &'a str,
        project_id: Option<&'a str>,
        events: TerminalEvents,
    ) -> BoxFuture<'a, Result<TerminalSocketBox, TerminalConnectError>> {
        let run_id = run_id.to_owned();
        let project_id = project_id.map(str::to_owned);
        Box::pin(async move {
            let project_id = super::api::required_project(project_id.as_deref()).map_err(|error| {
                TerminalConnectError {
                    message: error.description("Choose a project before opening the terminal."),
                    recoverable: false,
                }
            })?;
            super::api::preflight_terminal(&run_id, project_id)
                .await
                .map_err(|error| {
                    let failure = connection_failure(&error);
                    TerminalConnectError {
                        message: failure.message,
                        recoverable: failure.recoverable,
                    }
                })?;
            let protocols = super::api::project_subprotocols(project_id).map_err(|error| {
                TerminalConnectError {
                    message: error.description("Choose a project before opening the terminal."),
                    recoverable: false,
                }
            })?;
            let window = web_sys::window().ok_or_else(|| TerminalConnectError {
                message: "Browser window is unavailable.".to_owned(),
                recoverable: false,
            })?;
            let location = window.location();
            let host = location.host().map_err(|error| TerminalConnectError {
                message: js_error(error),
                recoverable: false,
            })?;
            let https = location.protocol().map_err(|error| TerminalConnectError {
                message: js_error(error),
                recoverable: false,
            })? == "https:";
            let url = super::sandbox::terminal_ws_url(&host, https, &run_id);
            let global = js_sys::global();
            let constructor =
                function(&global, "WebSocket").map_err(|message| TerminalConnectError {
                    message,
                    recoverable: false,
                })?;
            let protocol_values = js_sys::Array::new();
            for protocol in protocols {
                protocol_values.push(&JsValue::from_str(&protocol));
            }
            let arguments = js_sys::Array::of2(&JsValue::from_str(&url), &protocol_values);
            let socket = js_sys::Reflect::construct(&constructor, &arguments).map_err(|_| {
                TerminalConnectError {
                    message: socket_error().message,
                    recoverable: true,
                }
            })?;
            js_sys::Reflect::set(
                &socket,
                &JsValue::from_str("binaryType"),
                &JsValue::from_str("arraybuffer"),
            )
            .map_err(|error| TerminalConnectError {
                message: js_error(error),
                recoverable: false,
            })?;

            let callbacks = Rc::new(RefCell::new(Vec::<SocketCallback>::new()));
            let event_callback: EventCallback = events.0;

            let message_callback = event_callback.clone();
            let onmessage: SocketCallback =
                Rc::new(Closure::<dyn FnMut(JsValue)>::new(move |event: JsValue| {
                    let Ok(data) = reflect(&event, "data") else {
                        return;
                    };
                    let message = if let Some(text) = data.as_string() {
                        Some(TerminalEvent::Text(text))
                    } else if let Ok(buffer) = data.dyn_into::<js_sys::ArrayBuffer>() {
                        Some(TerminalEvent::Binary(
                            js_sys::Uint8Array::new(&buffer).to_vec(),
                        ))
                    } else {
                        None
                    };
                    if let (Some(message), Some(callback)) =
                        (message, message_callback.borrow_mut().as_mut())
                    {
                        callback(message);
                    }
                }));
            set_handler(&socket, "onmessage", &onmessage, &callbacks).map_err(|message| {
                TerminalConnectError {
                    message,
                    recoverable: false,
                }
            })?;

            let open_callback = event_callback.clone();
            let socket_for_open = socket.clone();
            let onopen: SocketCallback = Rc::new(Closure::<dyn FnMut(JsValue)>::new(move |_| {
                let protocol = reflect(&socket_for_open, "protocol")
                    .ok()
                    .and_then(|value| value.as_string())
                    .unwrap_or_default();
                if super::api::validate_reply_protocol(&protocol).is_err() {
                    if let Ok(close) = function(&socket_for_open, "close") {
                        let _ = close.call0(&socket_for_open);
                    }
                    if let Some(callback) = open_callback.borrow_mut().as_mut() {
                        callback(TerminalEvent::ProtocolRejected);
                    }
                    return;
                }
                let resized = function(&socket_for_open, "send").and_then(|send| {
                    send.call1(
                        &socket_for_open,
                        &JsValue::from_str(&resize_message(80, 24)),
                    )
                    .map(|_| ())
                    .map_err(js_error)
                });
                if let Err(error) = resized {
                    if let Some(callback) = open_callback.borrow_mut().as_mut() {
                        callback(TerminalEvent::Error(ClientError::transport(error)));
                    }
                }
            }));
            set_handler(&socket, "onopen", &onopen, &callbacks).map_err(|message| {
                TerminalConnectError {
                    message,
                    recoverable: false,
                }
            })?;

            let error_callback = event_callback.clone();
            let onerror: SocketCallback = Rc::new(Closure::<dyn FnMut(JsValue)>::new(move |_| {
                if let Some(callback) = error_callback.borrow_mut().as_mut() {
                    callback(TerminalEvent::Error(ClientError::transport(
                        socket_error().message,
                    )));
                }
            }));
            set_handler(&socket, "onerror", &onerror, &callbacks).map_err(|message| {
                TerminalConnectError {
                    message,
                    recoverable: false,
                }
            })?;

            let close_callback = event_callback.clone();
            let onclose: SocketCallback = Rc::new(Closure::<dyn FnMut(JsValue)>::new(move |event| {
                let interrupted = reflect(&event, "wasClean")
                    .ok()
                    .and_then(|value| value.as_bool())
                    .is_none_or(|clean| !clean);
                if let Some(callback) = close_callback.borrow_mut().as_mut() {
                    callback(TerminalEvent::Closed { interrupted });
                }
            }));
            set_handler(&socket, "onclose", &onclose, &callbacks).map_err(|message| {
                TerminalConnectError {
                    message,
                    recoverable: false,
                }
            })?;

            Ok(TerminalSocketBox(Rc::new(RefCell::new(BrowserSocket {
                socket,
                _callbacks: callbacks,
            }))))
        })
    }
}

pub async fn copy_text(text: &str) -> Result<(), ClientError> {
    let window = web_sys::window()
        .ok_or_else(|| ClientError::transport("Clipboard is unavailable.".to_owned()))?;
    let navigator = reflect(window.as_ref(), "navigator").map_err(ClientError::transport)?;
    let clipboard = reflect(&navigator, "clipboard").map_err(ClientError::transport)?;
    let write = function(&clipboard, "writeText").map_err(ClientError::transport)?;
    let promise = write
        .call1(&clipboard, &JsValue::from_str(text))
        .map_err(|error| ClientError::transport(js_error(error)))?;
    let promise = promise
        .dyn_into::<js_sys::Promise>()
        .map_err(|error| ClientError::transport(js_error(error)))?;
    wasm_bindgen_futures::JsFuture::from(promise)
        .await
        .map_err(|error| ClientError::transport(js_error(error)))?;
    Ok(())
}

#[component]
pub fn TerminalScreen(
    registration: Registration,
    project_id: Option<String>,
    run_id: String,
    workflow_id: Option<String>,
    leading: Option<Element>,
    chromeless: bool,
) -> Element {
    let mut status = use_signal(|| TerminalStatus::Connecting);
    let mut failure = use_signal(|| None::<TerminalFailure>);
    let mut output = use_signal(String::new);
    let mut connection = use_signal(|| 0_u64);
    let mut active = use_signal(|| None::<TerminalSocketBox>);
    let detail = registration.sandbox.clone();
    let id = run_id.clone();
    let details = use_resource(move || {
        let detail = detail.clone();
        let id = id.clone();
        async move { detail.details(&id).await }
    });
    let provider = details
        .read()
        .as_ref()
        .and_then(|result| result.as_ref().ok())
        .and_then(Option::as_ref)
        .map(|details| details.sandbox.provider.clone());
    let status_detail = details
        .read()
        .as_ref()
        .and_then(|result| result.as_ref().ok())
        .and_then(Option::as_ref)
        .and_then(|details| {
            Some(if details.sandbox.runtime.id.is_empty() {
                details.sandbox.provider.clone()
            } else {
                details.sandbox.runtime.id.clone()
            })
        });
    let access = super::sandbox::access_label(provider.as_deref());
    let mut copy_error = use_signal(|| None::<String>);
    let mut copied = use_signal(|| None::<&'static str>);
    let api = registration.terminal.clone();
    let selected_project = project_id.or_else(|| registration.project_id.clone());
    let mut generation = use_signal(|| 0_u64);
    let mut decoder = use_signal(Utf8Decoder::default);
    let mut measured_size = use_signal(|| (0.0, 0.0));
    let resize_active = active;
    let resize_status = status;
    let mut resize_failure = failure;
    let send_resize = Rc::new(move |width: f64, height: f64| {
        if !should_send_resize(*resize_status.peek(), width, height) {
            return;
        }
        let (cols, rows) = terminal_dimensions(width, height);
        let result = resize_active.read().as_ref().map(|socket| {
            socket
                .0
                .borrow_mut()
                .send(TerminalFrame::Resize { cols, rows })
        });
        record_resize(result, &mut resize_failure);
    });
    let mut active_drop = active;
    use_drop(move || {
        if let Some(socket) = active_drop.write().take() {
            let _ = close_socket(&socket);
        }
    });
    let reactive_project = selected_project.clone();
    let reactive_run_id = run_id.clone();
    use_effect(use_reactive!(|reactive_project, reactive_run_id| {
        connection.read();
        let current_generation = {
            let mut generation = generation.write();
            *generation += 1;
            *generation
        };
        let api = api.clone();
        let project_id = reactive_project.clone();
        let id = reactive_run_id.clone();
        if let Some(socket) = active.write().take() {
            let _ = close_socket(&socket);
        }
        output.set(String::new());
        decoder.set(Utf8Decoder::default());
        failure.set(None);
        if super::api::required_project(project_id.as_deref()).is_err() {
            status.set(TerminalStatus::Error);
            failure.set(Some(project_required_failure()));
            return;
        }
        status.set(TerminalStatus::Connecting);
        let events = TerminalEvents(Rc::new(RefCell::new(Some(Box::new(move |message| {
            if *generation.peek() != current_generation {
                return;
            }
            match message {
                TerminalEvent::Binary(bytes) => {
                    let text = decoder.write().push(&bytes);
                    output.write().push_str(&text);
                }
                TerminalEvent::Text(text) => {
                    if let Some(message) = parse_server_message(&text) {
                        let (next, error) = apply_server_message(*status.peek(), &message);
                        status.set(next);
                        failure.set(error);
                    }
                }
                TerminalEvent::Closed { interrupted } => {
                    let (next, error) = socket_closed(*status.peek(), interrupted);
                    status.set(next);
                    if error.is_some() {
                        failure.set(error);
                    }
                }
                TerminalEvent::Error(error) => {
                    status.set(TerminalStatus::Error);
                    failure.set(Some(connection_failure(&error)));
                }
                TerminalEvent::ProtocolRejected => {
                    status.set(TerminalStatus::Error);
                    failure.set(Some(protocol_error()));
                }
            }
        })))));
        spawn(async move {
            match api.connect(&id, project_id.as_deref(), events).await {
                Ok(socket) => {
                    if *generation.peek() != current_generation {
                        let _ = close_socket(&socket);
                        return;
                    }
                    active.set(Some(socket));
                }
                Err(error) => {
                    if *generation.peek() != current_generation {
                        return;
                    }
                    status.set(TerminalStatus::Error);
                    failure.set(Some(TerminalFailure {
                        message: error.message,
                        recoverable: error.recoverable,
                    }));
                }
            }
        });
    }));
    let terminal_path = workflow_id.as_deref().map(|workflow| {
        super::routes::terminal_full_path(workflow, &run_id, selected_project.as_deref())
    });
    let connected_resize = send_resize.clone();
    use_effect(move || {
        if *status.read() == TerminalStatus::Connected {
            let (width, height) = *measured_size.read();
            connected_resize(width, height);
        }
    });
    rsx! {
        section { class: if chromeless { "h-screen w-screen overflow-hidden bg-[#05080F]" } else { "flex min-h-0 flex-1 flex-col" }, aria_label: "Terminal",
            h2 { class: "sr-only", "Terminal" }
            if !chromeless {
                div { class: "flex flex-wrap items-center gap-2 pb-3",
                    if let Some(leading) = leading { {leading} }
                    {status_pill(status.read().label(), status_detail.as_deref(), if *status.read() == TerminalStatus::Error { "error" } else if *status.read() == TerminalStatus::Connecting { "connecting" } else { "connected" })}
                    span { class: "flex-1" }
                    if let Some(path) = terminal_path {
                        a { aria_label: "Open terminal in new tab", href: path, target: "_blank", rel: "noreferrer", class: "rounded border px-2 py-1 text-xs", "Open in new tab" }
                    }
                    button {
                        r#type: "button",
                        aria_label: "Reconnect terminal",
                        title: "Reconnect",
                        class: "rounded border px-2 py-1 text-xs",
                        onclick: move |_| *connection.write() += 1,
                        "Reconnect"
                    }
                    if let Some(access) = access {
                        button {
                            r#type: "button",
                            aria_label: if access == "SSH" { "Copy SSH command" } else { "Copy Exec command" },
                            class: "rounded border px-2 py-1 text-xs",
                            onclick: move |_| {
                                let api = registration.sandbox.clone();
                                let run_id = run_id.clone();
                                spawn(async move {
                                    let result = match api.access_command(&run_id).await {
                                        Ok(command) => copy_text(&command).await,
                                        Err(error) => Err(error),
                                    };
                                    match result {
                                        Ok(()) => {
                                            copied.set(Some(if access == "SSH" { "SSH command copied." } else { "Docker exec command copied." }));
                                            copy_error.set(None);
                                        }
                                        Err(error) => {
                                            copied.set(None);
                                            copy_error.set(Some(error.description(if access == "SSH" { "Could not copy SSH command." } else { "Could not copy Docker exec command." })));
                                        }
                                    }
                                });
                            },
                            "{access}"
                        }
                    }
                }
            }
            if let Some(message) = copied.read().as_ref() {
                output { role: "status", class: "text-sm text-teal-500", "{message}" }
            }
            if let Some(error) = copy_error.read().as_ref() {
                p { role: "alert", class: "text-sm text-coral", "{error}" }
            }
            if let Some(message) = failure.read().as_ref() {
                {error_state("Terminal unavailable", &message.message, message.recoverable.then(|| {
                    let mut connection = connection;
                    move |_| *connection.write() += 1
                }))}
            } else if *status.read() == TerminalStatus::Connecting {
                {loading_state("Connecting to terminal…")}
            }
            div {
                class: if chromeless { "h-full w-full overflow-auto bg-[#05080F] p-3 font-mono text-sm whitespace-pre-wrap text-fg" } else { "min-h-64 flex-1 overflow-auto rounded border border-line bg-[#05080F] p-3 font-mono text-sm whitespace-pre-wrap text-fg" },
                role: "log",
                aria_label: "Terminal output",
                tabindex: 0,
                onresize: move |event| {
                    if let Ok(size) = event.get_content_box_size() {
                        measured_size.set((size.width, size.height));
                        send_resize(size.width, size.height);
                    }
                },
                onkeydown: move |event| {
                    if *status.read() != TerminalStatus::Connected {
                        return;
                    }
                    let Some(bytes) = key_bytes(&event.key().to_string()) else { return };
                    event.prevent_default();
                    let result = active.read().as_ref().map(|socket| socket.0.borrow_mut().send(TerminalFrame::Input(bytes)));
                    match result {
                        Some(Ok(())) => {}
                        Some(Err(error)) => {
                            status.set(TerminalStatus::Error);
                            failure.set(Some(TerminalFailure { message: error.description("Terminal WebSocket connection failed."), recoverable: true }));
                        }
                        None => {
                            status.set(TerminalStatus::Error);
                            failure.set(Some(socket_error()));
                        }
                    }
                },
                "{output.read()}"
            }
        }
    }
}
