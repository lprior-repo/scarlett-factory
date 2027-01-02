use std::rc::Rc;

use dioxus::{
    core::{Runtime, queue_effect},
    prelude::*,
};
use js_sys::{Function, Promise, Reflect};
use wasm_bindgen::{JsCast, JsValue, closure::Closure, convert::FromWasmAbi};
use wasm_bindgen_futures::JsFuture;
use web_sys::{HtmlDialogElement, HtmlElement};

use super::{api::Failure, query::Refresh};
use crate::ui::{Button, Icon};

struct WindowListener<E: 'static> {
    window: web_sys::Window,
    name: &'static str,
    handler: Closure<dyn FnMut(E)>,
}

impl<E> Drop for WindowListener<E> {
    fn drop(&mut self) {
        if let Err(error) = self
            .window
            .remove_event_listener_with_callback(self.name, self.handler.as_ref().unchecked_ref())
        {
            tracing::warn!(
                ?error,
                name = self.name,
                "Could not remove a window listener"
            );
        }
    }
}

pub(super) fn use_window_event<E: FromWasmAbi + 'static>(
    name: &'static str,
    handler: impl FnMut(E) + 'static,
) {
    let handler = use_callback(handler);
    use_hook(move || {
        let window = web_sys::window()?;
        let callback: Box<dyn FnMut(E)> = Box::new(move |event| handler.call(event));
        let handler = Closure::wrap(callback);
        if let Err(error) =
            window.add_event_listener_with_callback(name, handler.as_ref().unchecked_ref())
        {
            tracing::warn!(?error, name, "Could not add a window listener");
            return None;
        }
        Some(Rc::new(WindowListener {
            window,
            name,
            handler,
        }))
    });
}

pub(super) fn focus_id(id: &str) -> bool {
    let Some(element) = element_by_id(id) else {
        return false;
    };
    let Ok(element) = element.dyn_into::<HtmlElement>() else {
        return false;
    };
    match element.focus() {
        Ok(()) => true,
        Err(_) => false,
    }
}

pub(super) fn after_render(run: impl FnOnce() + 'static) {
    Runtime::current().in_scope(ScopeId::ROOT, || queue_effect(run));
}

pub(super) fn focus_next(id: String) {
    after_render(move || {
        focus_id(&id);
    });
}

pub(super) fn active_element() -> Option<web_sys::Element> {
    web_sys::window()?.document()?.active_element()
}

pub(super) fn focus_if_lost(id: &'static str) {
    after_render(move || {
        if active_element()
            .is_none_or(|element| matches!(element.tag_name().as_str(), "BODY" | "DIALOG"))
        {
            focus_id(id);
        }
    });
}

pub(super) fn in_text_entry(event: &KeyboardEvent) -> bool {
    event
        .downcast::<web_sys::KeyboardEvent>()
        .and_then(|event| event.target())
        .and_then(|target| match target.dyn_into::<web_sys::Element>() {
            Ok(element) => Some(element),
            Err(_) => None,
        })
        .is_some_and(|element| match element.tag_name().as_str() {
            "TEXTAREA" => true,
            "INPUT" => !matches!(
                element.get_attribute("type").as_deref(),
                Some("checkbox" | "radio" | "button")
            ),
            _ => false,
        })
}

fn element_by_id(id: &str) -> Option<web_sys::Element> {
    web_sys::window()?.document()?.get_element_by_id(id)
}

fn caret_index(number: f64) -> usize {
    if number.is_nan() || number <= 0.0 {
        return 0;
    }
    if !number.is_finite() {
        return usize::MAX;
    }
    match number.trunc().to_string().parse::<usize>() {
        Ok(offset) => offset,
        Err(_) => usize::MAX,
    }
}

pub(super) fn caret_of(id: &str) -> Option<usize> {
    let element = element_by_id(id)?;
    let offset = |name: &str| match Reflect::get(&element, &name.into()) {
        Ok(offset) => offset.as_f64(),
        Err(_) => None,
    };
    let start = offset("selectionStart")?;
    let end = offset("selectionEnd")?;
    if end.total_cmp(&start).is_ne() {
        return None;
    }
    Some(caret_index(start))
}

pub(super) fn place_caret(id: &'static str, offset: usize) {
    after_render(move || {
        let Some(element) = element_by_id(id) else {
            return;
        };
        for name in ["selectionEnd", "selectionStart"] {
            if let Err(error) = Reflect::set(&element, &name.into(), &offset.into()) {
                tracing::warn!(?error, name, "Could not place the caret");
            }
        }
    });
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Tone {
    Success,
    Error,
}

#[derive(Clone, PartialEq)]
struct Toast {
    id: u32,
    tone: Tone,
    message: String,
}

#[derive(Default)]
struct ToastList {
    next: u32,
    shown: Vec<Toast>,
}

static TOASTS: GlobalSignal<ToastList> = Signal::global(ToastList::default);

fn toast(tone: Tone, message: String) {
    let mut toasts = TOASTS.write();
    let id = toasts.next;
    toasts.next = id.wrapping_add(1);
    toasts.shown.push(Toast { id, tone, message });
}

pub(super) fn toast_success(message: &str) {
    toast(Tone::Success, message.to_owned());
}

pub(super) fn toast_error(message: String) {
    toast(Tone::Error, message);
}

fn dismiss(id: u32) {
    TOASTS.write().shown.retain(|toast| toast.id != id);
}

#[component]
pub(super) fn Toasts() -> Element {
    rsx! {
        div { class: "prompt-toasts", "aria-live": "polite",
            for toast in TOASTS.read().shown.iter().cloned() {
                div {
                    key: "{toast.id}",
                    class: "prompt-toast",
                    role: if toast.tone == Tone::Error { "alert" } else { "status" },
                    "data-tone": if toast.tone == Tone::Error { "error" } else { "success" },
                    onanimationend: move |_| dismiss(toast.id),
                    if toast.tone == Tone::Error { {Icon::Cancel.draw()} } else { {Icon::Done.draw()} }
                    p { "{toast.message}" }
                    button { r#type: "button", class: "prompt-icon", aria_label: "Dismiss", onclick: move |_| dismiss(toast.id),
                        {Icon::Cancel.draw()}
                    }
                }
            }
        }
    }
}

#[component]
pub(super) fn Modal(
    mut open: Signal<bool>,
    id: &'static str,
    title: String,
    description: String,
    #[props(default)] alert: bool,
    #[props(default)] busy: bool,
    children: Element,
) -> Element {
    let mut dialog = use_signal(|| None::<HtmlDialogElement>);
    use_effect(move || {
        let Some(dialog) = dialog() else { return };
        if open() && !dialog.open() {
            if let Err(error) = dialog.show_modal() {
                tracing::warn!(?error, "Could not open a dialog");
                open.set(false);
            }
        } else if !open() && dialog.open() {
            dialog.close();
        }
    });
    rsx! {
        dialog {
            id,
            class: "prompt-dialog",
            "data-testid": id,
            role: if alert { "alertdialog" } else { "dialog" },
            "aria-labelledby": "{id}-title",
            "aria-describedby": "{id}-description",
            onmounted: move |event: MountedEvent| {
                dialog.set(
                    event
                        .downcast::<web_sys::Element>()
                        .and_then(|element| element.dyn_ref::<HtmlDialogElement>())
                        .cloned(),
                );
            },
            oncancel: move |event| {
                event.prevent_default();
                if !busy {
                    open.set(false);
                }
            },
            if open() {
                header {
                    h2 { id: "{id}-title", "{title}" }
                    if !alert {
                        button { r#type: "button", class: "prompt-icon", aria_label: "Close", onclick: move |_| open.set(false),
                            {Icon::Cancel.draw()}
                        }
                    }
                }
                p { id: "{id}-description", class: "muted", "{description}" }
                {children}
            }
        }
    }
}

#[component]
pub(super) fn StaleNotice(error: Failure, refresh: Refresh) -> Element {
    let title = if error.is_unreachable() {
        "Connection lost"
    } else {
        "Couldn't refresh"
    };
    rsx! {
        div { class: "prompt-notice", "data-tone": "warning", role: "status",
            p { strong { "{title}" } " Showing what was last loaded. {error}" }
            RetryButton { refresh }
        }
    }
}

#[component]
pub(super) fn RetryButton(refresh: Refresh) -> Element {
    rsx! {
        Button { icon: Icon::Refresh, disabled: refresh.busy, onclick: move |_| refresh.run(), "Try again" }
    }
}

#[component]
pub(super) fn Problem(
    title: String,
    detail: Option<String>,
    #[props(default)] failed: bool,
    children: Element,
) -> Element {
    rsx! {
        div { class: "prompt-state", "data-testid": "prompt-state", role: if failed { "alert" }, "data-tone": if failed { "error" } else { "plain" },
            h2 { "{title}" }
            if let Some(detail) = detail {
                p { class: "muted", "{detail}" }
            }
            {children}
        }
    }
}

#[component]
pub(super) fn LoadFailure(title: String, error: Failure, refresh: Refresh) -> Element {
    let (title, detail) = match error.status() {
        Some(401) => (
            "Session Expired".to_owned(),
            "Your session has expired. Please log in again to continue.".to_owned(),
        ),
        Some(403) => (
            "Permission Denied".to_owned(),
            "You don't have permission to access prompt blocks. Contact your administrator for access."
                .to_owned(),
        ),
        _ => (title, error.to_string()),
    };
    rsx! {
        Problem { title, detail, failed: true, RetryButton { refresh } }
    }
}

#[component]
pub(super) fn Skeleton(label: &'static str, #[props(default = 3)] rows: usize) -> Element {
    rsx! {
        div { class: "prompt-skeleton", role: "status", aria_label: label,
            for row in 0..rows {
                span { key: "{row}", "aria-hidden": "true" }
            }
        }
    }
}

pub(super) async fn copy(text: &str) -> Result<(), JsValue> {
    let window = web_sys::window().ok_or(JsValue::NULL)?;
    let navigator = Reflect::get(&window, &"navigator".into())?;
    let clipboard = Reflect::get(&navigator, &"clipboard".into())?;
    let write: Function = Reflect::get(&clipboard, &"writeText".into())?.dyn_into()?;
    let written: Promise = write.call1(&clipboard, &text.into())?.dyn_into()?;
    JsFuture::from(written).await.map(drop)
}
