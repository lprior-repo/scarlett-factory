use dioxus::prelude::*;
use serde::{Deserialize, Serialize};
use std::cell::{Cell as StdCell, RefCell};
use std::rc::Rc;
use wasm_bindgen::{JsCast, JsValue, closure::Closure};

use super::terminal_emulator::{CELL_HEIGHT, TerminalEmulator, dimensions};
use super::{ClientError, Registration, SandboxDetails, error_state, loading_state, status_pill};
use crate::{routes::Route, workflow_runs::WorkflowSegment};
use dioxus::html::geometry::WheelDelta;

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

pub fn should_send_resize(
    status: TerminalStatus,
    previous: Option<(u16, u16)>,
    next: (u16, u16),
) -> bool {
    status == TerminalStatus::Connected && previous != Some(next)
}

pub fn terminal_dimensions(width_px: f64, height_px: f64) -> (u16, u16) {
    dimensions(width_px, height_px)
}

fn paste_text(event: &Event<ClipboardData>) -> Option<String> {
    event
        .data
        .downcast::<web_sys::Event>()
        .cloned()
        .map(|event| event.unchecked_into::<web_sys::ClipboardEvent>())
        .and_then(|event| event.clipboard_data())
        .and_then(|data| data.get_data("text/plain").ok())
}

fn wheel_lines(event: &Event<WheelData>) -> isize {
    match event.data.delta() {
        WheelDelta::Pixels(delta) => (delta.y / CELL_HEIGHT).round() as isize,
        WheelDelta::Lines(delta) => delta.y.round() as isize,
        WheelDelta::Pages(delta) => (delta.y * 24.0).round() as isize,
    }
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
    let detail = registration.sandbox.clone();
    let id = run_id.clone();
    let details = use_resource(move || {
        let detail = detail.clone();
        let id = id.clone();
        async move { detail.details(&id).await }
    });
    rsx! { TerminalView { registration, project_id, run_id, workflow_id, leading, chromeless, details } }
}

#[component]
pub(super) fn TerminalView(
    registration: Registration,
    project_id: Option<String>,
    run_id: String,
    workflow_id: Option<String>,
    leading: Option<Element>,
    chromeless: bool,
    details: Resource<Result<Option<SandboxDetails>, ClientError>>,
) -> Element {
    let mut status = use_signal(|| TerminalStatus::Connecting);
    let mut failure = use_signal(|| None::<TerminalFailure>);
    let mut emulator = use_signal(TerminalEmulator::default);
    let mut frame = use_signal(|| emulator.peek().frame());
    let dirty = use_hook(|| Rc::new(StdCell::new(false)));
    let scheduler = use_hook(|| Rc::new(RefCell::new(None::<gloo_timers::callback::Interval>)));
    let mut connection = use_signal(|| 0_u64);
    let mut active = use_signal(|| None::<TerminalSocketBox>);
    let details = details.read();
    let sandbox = details
        .as_ref()
        .and_then(|result| result.as_ref().ok())
        .and_then(Option::as_ref)
        .map(|details| &details.sandbox);
    let provider = sandbox.map(|sandbox| sandbox.provider.as_str());
    let status_detail = sandbox.map(|sandbox| {
        if sandbox.runtime.id.is_empty() {
            sandbox.provider.as_str()
        } else {
            sandbox.runtime.id.as_str()
        }
    });
    let access = super::sandbox::access_label(provider);
    let mut copy_error = use_signal(|| None::<String>);
    let mut copied = use_signal(|| None::<&'static str>);
    let api = registration.terminal.clone();
    let selected_project = project_id.or_else(|| registration.project_id.clone());
    let mut generation = use_signal(|| 0_u64);
    let mut measured_size = use_signal(|| (0.0, 0.0));
    let input_active = active;
    let mut input_status = status;
    let mut input_failure = failure;
    let send_input = Rc::new(RefCell::new(move |bytes: Vec<u8>| {
        if bytes.is_empty() || *input_status.peek() != TerminalStatus::Connected {
            return;
        }
        let result = input_active
            .read()
            .as_ref()
            .map(|socket| socket.0.borrow_mut().send(TerminalFrame::Input(bytes)));
        match result {
            Some(Ok(())) => {}
            Some(Err(error)) => {
                input_status.set(TerminalStatus::Error);
                input_failure.set(Some(TerminalFailure {
                    message: error.description("Terminal WebSocket connection failed."),
                    recoverable: true,
                }));
            }
            None => {
                input_status.set(TerminalStatus::Error);
                input_failure.set(Some(socket_error()));
            }
        }
    }));
    let resize_active = active;
    let resize_status = status;
    let resize_failure = failure;
    let mut resize_emulator = emulator;
    let mut resize_frame = frame;
    let resize_dirty = dirty.clone();
    let sent_size = use_hook(|| Rc::new(StdCell::new(None::<(u16, u16)>)));
    let resize_sent_size = sent_size.clone();
    let send_resize = Rc::new(RefCell::new(move |width: f64, height: f64| {
        if !width.is_finite() || !height.is_finite() || width <= 0.0 || height <= 0.0 {
            return;
        }
        let (requested_cols, requested_rows) = terminal_dimensions(width, height);
        let size = (requested_cols, requested_rows);
        let (cols, rows) = resize_emulator
            .write()
            .resize(requested_rows, requested_cols);
        let snapshot = resize_emulator.peek().frame();
        resize_frame.set(snapshot);
        resize_dirty.set(false);
        if !should_send_resize(*resize_status.peek(), resize_sent_size.get(), size) {
            return;
        }
        let result = resize_active.read().as_ref().map(|socket| {
            socket
                .0
                .borrow_mut()
                .send(TerminalFrame::Resize { cols, rows })
        });
        if matches!(result, Some(Ok(()))) {
            resize_sent_size.set(Some(size));
        }
        let mut failure = resize_failure;
        record_resize(result, &mut failure);
    }));
    #[cfg(target_arch = "wasm32")]
    let timer_slot = scheduler.clone();
    #[cfg(target_arch = "wasm32")]
    let scheduled_dirty = dirty.clone();
    #[cfg(target_arch = "wasm32")]
    use_hook(move || {
        let scheduled_emulator = emulator;
        let mut scheduled_frame = frame;
        let mut refresh = std::panic::AssertUnwindSafe(move || {
            if scheduled_dirty.replace(false) {
                let snapshot = scheduled_emulator.peek().frame();
                scheduled_frame.set(snapshot);
            }
        });
        *timer_slot.borrow_mut() = Some(gloo_timers::callback::Interval::new(16, move || {
            let refresh = &mut refresh;
            (refresh.0)();
        }));
    });
    let mut scheduler_drop = scheduler.clone();
    use_drop(move || {
        scheduler_drop.borrow_mut().take();
    });
    let mut active_drop = active;
    use_drop(move || {
        if let Some(socket) = active_drop.write().take() {
            let _ = close_socket(&socket);
        }
    });
    let reactive_project = selected_project.clone();
    let reactive_run_id = run_id.clone();
    let event_dirty = dirty.clone();
    let alive = use_hook(|| Rc::new(StdCell::new(true)));
    let events_alive = alive.clone();
    let connect_alive = alive.clone();
    use_drop(move || {
        alive.set(false);
    });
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
        let reset = TerminalEmulator::default();
        let snapshot = reset.frame();
        emulator.set(reset);
        frame.set(snapshot);
        event_dirty.set(false);
        sent_size.set(None);
        failure.set(None);
        if super::api::required_project(project_id.as_deref()).is_err() {
            status.set(TerminalStatus::Error);
            failure.set(Some(project_required_failure()));
            return;
        }
        status.set(TerminalStatus::Connecting);
        let message_dirty = event_dirty.clone();
        let events_alive = events_alive.clone();
        let connect_alive = connect_alive.clone();
        let events = TerminalEvents(Rc::new(RefCell::new(Some(Box::new(move |message| {
            if !events_alive.get() || *generation.peek() != current_generation {
                return;
            }
            match message {
                TerminalEvent::Binary(bytes) => {
                    emulator.write().process(&bytes);
                    message_dirty.set(true);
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
                    if !connect_alive.get() || *generation.peek() != current_generation {
                        let _ = close_socket(&socket);
                        return;
                    }
                    active.set(Some(socket));
                }
                Err(error) => {
                    if !connect_alive.get() || *generation.peek() != current_generation {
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
        let route = Route::RunTerminalFull {
            workflow_id: WorkflowSegment(workflow.to_owned()),
            run_id: WorkflowSegment(run_id.clone()),
            project: None,
        };
        match selected_project.as_deref() {
            Some(project) => route.in_project(project).to_string(),
            None => route.to_string(),
        }
    });
    let connected_resize = send_resize.clone();
    use_effect(move || {
        if *status.read() == TerminalStatus::Connected {
            let (width, height) = *measured_size.read();
            (*connected_resize.borrow_mut())(width, height);
        }
    });
    let key_emulator = emulator;
    let key_input = send_input.clone();
    let paste_emulator = emulator;
    let paste_input = send_input.clone();
    let mut wheel_emulator = emulator;
    let mut wheel_frame = frame;
    let wheel_dirty = dirty.clone();
    rsx! {
        section { class: if chromeless { "h-screen w-screen overflow-hidden bg-[#05080F]" } else { "flex min-h-0 flex-1 flex-col" }, aria_label: "Terminal",
            h2 { class: "sr-only", "Terminal" }
            if !chromeless {
                div { class: "flex flex-wrap items-center gap-2 pb-3",
                    if let Some(leading) = leading { {leading} }
                    {status_pill(status.read().label(), status_detail, if *status.read() == TerminalStatus::Error { "error" } else if *status.read() == TerminalStatus::Connecting { "connecting" } else { "connected" })}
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
                class: if chromeless { "h-full w-full overflow-hidden bg-[#05080F] p-3 font-mono text-sm outline-none focus:ring-1 focus:ring-teal-500" } else { "min-h-64 flex-1 overflow-hidden rounded border border-line bg-[#05080F] p-3 font-mono text-sm outline-none focus:ring-1 focus:ring-teal-500" },
                role: "log",
                aria_label: "Terminal output",
                tabindex: 0,
                onresize: move |event| {
                    if let Ok(size) = event.get_content_box_size() {
                        measured_size.set((size.width, size.height));
                        (*send_resize.borrow_mut())(size.width, size.height);
                    }
                },
                onkeydown: move |event| {
                    if event.is_composing() {
                        return;
                    }
                    let Some(bytes) = key_emulator.peek().key_bytes(&event.key(), event.modifiers())
                    else {
                        return;
                    };
                    event.prevent_default();
                    (*key_input.borrow_mut())(bytes);
                },
                onpaste: move |event| {
                    let Some(text) = paste_text(&event) else { return };
                    event.prevent_default();
                    let bytes = paste_emulator.peek().paste_bytes(&text);
                    (*paste_input.borrow_mut())(bytes);
                },
                onwheel: move |event| {
                    let lines = wheel_lines(&event);
                    if lines == 0 {
                        return;
                    }
                    event.prevent_default();
                    wheel_emulator.write().scroll_by(-lines);
                    let snapshot = wheel_emulator.peek().frame();
                    wheel_frame.set(snapshot);
                    wheel_dirty.set(false);
                },
                {super::terminal_view::terminal_grid(&frame.read())}
            }
        }
    }
}
