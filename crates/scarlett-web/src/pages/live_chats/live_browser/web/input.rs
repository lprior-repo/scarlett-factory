use dioxus::prelude::*;
use dioxus_web::WebEventExt;
use serde_json::{Value, json};
use wasm_bindgen::JsCast;
use web_sys::{HtmlElement, MouseEvent, WebSocket};

use super::{Connection, Frame, Viewer, protocol};

const MAX_BUFFERED: u32 = 16 * 1024;
const MAX_INPUT_BYTES: usize = 4096;
const MAX_KEY_BYTES: usize = 256;

#[derive(Clone, Copy)]
enum MouseAction {
    Press,
    Release,
    ReleaseButton(&'static str),
    Move,
    Wheel(f64, f64),
}

fn modifiers(alt: bool, ctrl: bool, meta: bool, shift: bool) -> u8 {
    u8::from(alt) | (u8::from(ctrl) << 1) | (u8::from(meta) << 2) | (u8::from(shift) << 3)
}

fn transmit(viewer: Viewer, input: &Value) -> bool {
    if *viewer.connection.peek() != Connection::Live {
        return false;
    }
    let active = viewer.socket.peek();
    let Some(socket) = active.as_ref().filter(|socket| socket.ready_state() == WebSocket::OPEN) else {
        return false;
    };
    let text = input.to_string();
    if text.len() > MAX_INPUT_BYTES {
        return false;
    }
    if socket.buffered_amount() >= MAX_BUFFERED || socket.send_with_str(&text).is_err() {
        let _ = socket.close();
        return false;
    }
    true
}

fn mouse_input(viewer: Viewer, event: &MouseEvent, action: MouseAction) -> bool {
    let Some(image) = event.target().and_then(|target| target.dyn_into::<web_sys::HtmlImageElement>().ok()) else {
        return false;
    };
    let frame = viewer.frame.peek();
    let Some(Frame { viewport: Some(viewport), .. }) = frame.as_ref() else {
        return false;
    };
    if image.natural_width() == 0 {
        return false;
    }
    let bounds = image.get_bounding_client_rect();
    let point = (f64::from(event.client_x()) - bounds.left(), f64::from(event.client_y()) - bounds.top());
    let Some((x, y)) = protocol::scale(point, (bounds.width(), bounds.height()), *viewport) else {
        return false;
    };
    let (event_type, button, wheel) = match action {
        MouseAction::Press => ("mousePressed", button_name(event.button()), None),
        MouseAction::Release => ("mouseReleased", button_name(event.button()), None),
        MouseAction::ReleaseButton(button) => ("mouseReleased", Some(button), None),
        MouseAction::Move => ("mouseMoved", None, None),
        MouseAction::Wheel(x, y) if x.is_finite() && y.is_finite() => ("mouseWheel", None, Some((x, y))),
        MouseAction::Wheel(..) => return false,
    };
    if matches!(action, MouseAction::Press | MouseAction::Release) && button.is_none() {
        return false;
    }
    let mut input = json!({ "type": "mouse", "eventType": event_type, "x": x, "y": y,
        "modifiers": modifiers(event.alt_key(), event.ctrl_key(), event.meta_key(), event.shift_key()) });
    if let Some(button) = button {
        input["button"] = json!(button);
        input["clickCount"] = json!(event.detail().max(1));
    }
    if let Some((x, y)) = wheel {
        input["deltaX"] = json!(x);
        input["deltaY"] = json!(y);
    }
    transmit(viewer, &input)
}

fn button_name(button: i16) -> Option<&'static str> {
    match button {
        0 => Some("left"),
        1 => Some("middle"),
        2 => Some("right"),
        3 => Some("back"),
        4 => Some("forward"),
        _ => None,
    }
}

fn keyboard_input(viewer: Viewer, event: KeyboardEvent, down: bool) {
    let Some(native) = event.data.try_as_web_event() else { return; };
    let key = native.key();
    let code = native.code();
    if native.is_composing() || key.is_empty() || key.len() > MAX_KEY_BYTES || code.len() > MAX_KEY_BYTES {
        return;
    }
    let flags = modifiers(native.alt_key(), native.ctrl_key(), native.meta_key(), native.shift_key());
    let mut input = json!({ "type": "keyboard", "eventType": if down { "keyDown" } else { "keyUp" },
        "modifiers": flags, "code": code, "key": &key });
    if down && !native.ctrl_key() && !native.meta_key() {
        if key.chars().count() == 1 {
            input["text"] = json!(key);
        } else if key == "Enter" {
            input["text"] = json!("\r");
        }
    }
    if transmit(viewer, &input) {
        event.prevent_default();
        event.stop_propagation();
    }
    if key == "Escape" && !down
        && let Some(surface) = native.target().and_then(|target| target.dyn_into::<HtmlElement>().ok())
    {
        let _ = surface.blur();
    }
}

fn scroll(viewer: Viewer, event: WheelEvent) {
    let Some(native) = event.data.try_as_web_event() else { return; };
    let mode = native.delta_mode();
    let factor = match mode {
        1 => 16.0,
        2 => viewer.frame.peek().as_ref().and_then(|frame| frame.viewport).map_or(0.0, |size| f64::from(size.height)),
        _ => 1.0,
    };
    if mouse_input(viewer, &native, MouseAction::Wheel(native.delta_x() * factor, native.delta_y() * factor)) {
        event.prevent_default();
        event.stop_propagation();
    }
}

#[component]
pub(super) fn Surface(viewer: Viewer) -> Element {
    let frame = viewer.frame.read();
    let Some(frame) = frame.as_ref() else { return rsx! {}; };
    rsx! {
        p { "Focus the image to send input to the browser. Press Esc to leave." }
        img {
            src: frame.source.as_str(),
            alt: "Live view of the agent's browser",
            tabindex: 0,
            draggable: "false",
            style: "display: block; max-inline-size: 100%; block-size: auto; user-select: none;",
            onmousedown: move |event: dioxus::prelude::MouseEvent| {
                if let Some(native) = event.data.try_as_web_event() {
                    if let Some(surface) = native.target().and_then(|target| target.dyn_into::<HtmlElement>().ok()) {
                        let _ = surface.focus();
                    }
                    if mouse_input(viewer, &native, MouseAction::Press) {
                        event.prevent_default();
                    }
                }
            },
            onmouseup: move |event: dioxus::prelude::MouseEvent| {
                if let Some(native) = event.data.try_as_web_event() {
                    mouse_input(viewer, &native, MouseAction::Release);
                }
            },
            onmousemove: move |event: dioxus::prelude::MouseEvent| {
                if let Some(native) = event.data.try_as_web_event() {
                    mouse_input(viewer, &native, MouseAction::Move);
                }
            },
            onmouseleave: move |event| {
                if let Some(native) = event.data.try_as_web_event() {
                    for (mask, button) in [(1, "left"), (2, "right"), (4, "middle"), (8, "back"), (16, "forward")] {
                        if native.buttons() & mask != 0 {
                            mouse_input(viewer, &native, MouseAction::ReleaseButton(button));
                        }
                    }
                }
            },
            oncontextmenu: move |event| event.prevent_default(),
            onwheel: move |event| scroll(viewer, event),
            onkeydown: move |event| keyboard_input(viewer, event, true),
            onkeyup: move |event| keyboard_input(viewer, event, false),
        }
    }
}
