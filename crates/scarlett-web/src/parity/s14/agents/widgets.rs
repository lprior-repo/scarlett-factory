use dioxus::prelude::*;
use serde_json::Value;
use wasm_bindgen::JsCast;
use web_sys::{HtmlDialogElement, HtmlElement};

use super::{
    client::{Call, Failure, Http, Transport},
    session::Session,
};
use crate::ui::{Button, EmptyState, Icon};

#[derive(Clone, PartialEq)]
pub(super) struct Toast {
    id: u64,
    pub error: bool,
    pub text: String,
}

static TOASTS: GlobalSignal<Vec<Toast>> = Signal::global(Vec::new);

#[derive(Clone, Copy, PartialEq)]
pub(super) struct Editor {
    pub session: Signal<Session>,
}

impl Editor {
    pub(super) fn net(&self) -> Http {
        Http {
            project: self.session.peek().project.clone(),
        }
    }

    pub(super) fn is_locked(&self) -> bool {
        self.session.read().viewing.is_some()
    }

    fn toast(self, error: bool, text: String) {
        let id = TOASTS.peek().last().map_or(0, |toast| toast.id + 1);
        TOASTS.write().push(Toast { id, error, text });
        if !error {
            dioxus::core::spawn_forever(async move {
                pause(5_000).await;
                TOASTS.write().retain(|toast| toast.id != id);
            });
        }
    }

    pub(super) fn say(self, text: impl Into<String>) {
        self.toast(false, text.into());
    }

    pub(super) fn fail(self, text: impl Into<String>) {
        self.toast(true, text.into());
    }
}

pub(super) fn use_editor() -> Editor {
    use_context()
}

pub(super) async fn pause(milliseconds: i32) {
    let timer = js_sys::Promise::new(&mut |resolve, _| {
        if let Some(window) = web_sys::window()
            && let Err(error) =
                window.set_timeout_with_callback_and_timeout_and_arguments_0(&resolve, milliseconds)
        {
            tracing::warn!(?error, "Could not start a timer");
        }
    });
    if let Err(error) = wasm_bindgen_futures::JsFuture::from(timer).await {
        tracing::warn!(?error, "A timer failed");
    }
}

#[component]
pub(super) fn Toasts() -> Element {
    let toasts = TOASTS.read().clone();
    rsx! {
        div { class: "cms-toasts", aria_live: "polite",
            for toast in toasts {
                div { key: "{toast.id}", class: if toast.error { "cms-toast error" } else { "cms-toast" },
                    role: if toast.error { "alert" } else { "status" },
                    span { "{toast.text}" }
                    button { r#type: "button", aria_label: "Dismiss message",
                        onclick: move |_| TOASTS.write().retain(|other| other.id != toast.id),
                        {Icon::Cancel.draw()}
                    }
                }
            }
        }
    }
}

pub(super) type Loaded = Result<(Request, Value), (Request, Failure)>;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Request {
    project: String,
    url: Option<String>,
}

impl Request {
    pub(super) fn new(project: &str, url: Option<String>) -> Self {
        Self {
            project: project.to_owned(),
            url,
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
pub(super) struct Listing {
    resource: Resource<Loaded>,
    visible: Memo<Option<Result<Value, Failure>>>,
}

fn current_result<'a>(
    request: &Request,
    loaded: &'a Option<Loaded>,
) -> Option<Result<&'a Value, &'a Failure>> {
    loaded.as_ref().and_then(|loaded| match loaded {
        Ok((completed, value)) if completed == request => Some(Ok(value)),
        Err((completed, error)) if completed == request => Some(Err(error)),
        _ => None,
    })
}

pub(super) fn visible_result(
    loaded: &Option<Loaded>,
    request: &Request,
) -> Option<Result<Value, Failure>> {
    current_result(request, loaded).map(|loaded| match loaded {
        Ok(value) => Ok(value.clone()),
        Err(error) => Err(error.clone()),
    })
}

impl Listing {
    pub(super) fn read(&self) -> ReadableRef<'static, Memo<Option<Result<Value, Failure>>>> {
        self.visible.read_unchecked()
    }

    pub(super) fn restart(&mut self) {
        self.resource.restart();
    }
}

pub(super) fn use_listing(url: impl Fn() -> Option<String> + 'static) -> Listing {
    let editor = use_editor();
    let request = Request::new(&editor.session.read().project, url());
    let mut current = use_signal(|| request.clone());
    if &*current.peek() != &request {
        current.set(request.clone());
    }
    let resource = use_resource(use_reactive!(|request| {
        let net = Http {
            project: request.project.clone(),
        };
        let address = request.url.clone();
        async move {
            match address {
                Some(address) => match net.send(Call::get(address)).await {
                    Ok(value) => Ok((request, value)),
                    Err(error) => Err((request, error)),
                },
                None => Ok((request, Value::Null)),
            }
        }
    }));
    let visible = use_memo(move || {
        if matches!(
            resource.state()(),
            UseResourceState::Ready | UseResourceState::Stopped
        ) {
            visible_result(&resource(), &current())
        } else {
            None
        }
    });
    Listing { resource, visible }
}

#[component]
pub(super) fn ListingState(listing: Listing, what: &'static str, children: Element) -> Element {
    match &*listing.read() {
        Some(Ok(_)) => children,
        None => rsx! { p { class: "muted", role: "status", "Loading {what}..." } },
        Some(Err(failure)) => {
            rsx! { Problem { failure: failure.clone(), what, retry: move |()| listing.restart() } }
        }
    }
}

#[component]
pub(super) fn Problem(failure: Failure, what: String, retry: EventHandler<()>) -> Element {
    let forbidden = failure.status == Some(403);
    rsx! {
        div { class: "cms-problem", role: "alert",
            if forbidden {
                strong { "You don't have permission to see {what}" }
                p { "Ask a project administrator for access." }
            } else {
                strong { "Couldn't load {what}" }
                p { class: "error", "{failure}" }
                Button { icon: Icon::Refresh, onclick: move |_| retry.call(()), "Try again" }
            }
        }
    }
}

#[component]
pub(super) fn Switch(label: String, checked: bool, on_change: EventHandler<bool>) -> Element {
    rsx! {
        button { r#type: "button", class: "cms-switch", role: "switch", aria_checked: checked.to_string(), aria_label: label,
            onclick: move |_| on_change.call(!checked),
            span { aria_hidden: "true" }
        }
    }
}

#[component]
pub(super) fn Search(
    label: &'static str,
    value: Signal<String>,
    on_change: Option<EventHandler<String>>,
) -> Element {
    rsx! {
        input { r#type: "search", class: "cms-search", aria_label: label, placeholder: label, value: "{value}",
            oninput: move |event| {
                let next = event.value();
                value.set(next.clone());
                if let Some(on_change) = on_change {
                    on_change.call(next);
                }
            },
        }
    }
}

#[component]
pub(super) fn PageTitle(title: String, subtitle: String, children: Element) -> Element {
    rsx! {
        header { class: "section-header",
            div { h2 { "{title}" } p { class: "muted", "{subtitle}" } }
            {children}
        }
    }
}

#[component]
pub(super) fn FieldError(message: Option<String>) -> Element {
    match message {
        Some(message) => rsx! { p { class: "error", role: "alert", "{message}" } },
        None => rsx! {},
    }
}

fn focused() -> Option<HtmlElement> {
    web_sys::window()?
        .document()?
        .active_element()?
        .dyn_into()
        .ok()
}

fn focus(element: &HtmlElement) {
    if let Err(error) = element.focus() {
        tracing::warn!(?error, "Could not move focus");
    }
}

fn use_returning_focus() {
    #[cfg(target_arch = "wasm32")]
    {
        let before = use_hook(focused);
        use_drop(move || {
            if let Some(before) = before {
                wasm_bindgen_futures::spawn_local(async move {
                    if before.is_connected() {
                        focus(&before);
                    }
                });
            }
        });
    }
}

#[component]
pub(super) fn Dialog(
    title: String,
    #[props(default)] description: String,
    #[props(default)] wide: bool,
    on_close: EventHandler<()>,
    children: Element,
) -> Element {
    use_returning_focus();
    rsx! {
        dialog { class: if wide { "cms-dialog wide" } else { "cms-dialog" }, aria_label: title.clone(),
            onmounted: move |event: MountedEvent| {
                let opened = event.downcast::<web_sys::Element>()
                    .and_then(|element| element.dyn_ref::<HtmlDialogElement>())
                    .is_some_and(|dialog| dialog.show_modal().is_ok());
                if !opened { tracing::warn!("Could not open a dialog"); }
            },
            oncancel: move |event| { event.prevent_default(); event.stop_propagation(); on_close.call(()); },
            header { class: "section-header",
                h3 { "{title}" }
                button { r#type: "button", class: "cms-icon", aria_label: "Close", onclick: move |_| on_close.call(()), {Icon::Cancel.draw()} }
            }
            if !description.is_empty() { p { class: "muted", "{description}" } }
            {children}
        }
    }
}

#[component]
pub(super) fn Confirm(
    title: String,
    description: String,
    action: String,
    on_confirm: EventHandler<()>,
    on_close: EventHandler<()>,
) -> Element {
    rsx! {
        Dialog { title, description, on_close,
            div { class: "actions",
                Button { onclick: move |_| on_close.call(()), "Cancel" }
                Button { primary: true, onclick: move |_| on_confirm.call(()), "{action}" }
            }
        }
    }
}

fn step_focus(event: &KeyboardEvent) -> bool {
    let Some(current) = focused() else {
        return false;
    };
    let sibling = |start: &HtmlElement, forward: bool| {
        let mut next = if forward {
            start.next_element_sibling()
        } else {
            start.previous_element_sibling()
        };
        while let Some(element) = next {
            if !element.has_attribute("disabled") {
                return element.dyn_into::<HtmlElement>().ok();
            }
            next = if forward {
                element.next_element_sibling()
            } else {
                element.previous_element_sibling()
            };
        }
        None
    };
    let furthest = |forward: bool| {
        let mut last = current.clone();
        while let Some(next) = sibling(&last, forward) {
            last = next;
        }
        last
    };
    let target = match event.key() {
        Key::ArrowDown => sibling(&current, true).unwrap_or_else(|| furthest(false)),
        Key::ArrowUp => sibling(&current, false).unwrap_or_else(|| furthest(true)),
        Key::Home => furthest(false),
        Key::End => furthest(true),
        _ => return false,
    };
    focus(&target);
    true
}

#[derive(Clone, Copy, PartialEq)]
struct MenuOpen(Signal<bool>);

#[component]
pub(super) fn Menu(
    label: String,
    #[props(default)] text: String,
    #[props(default = Icon::Menu)] icon: Icon,
    children: Element,
) -> Element {
    let mut open = use_signal(|| false);
    use_context_provider(|| MenuOpen(open));
    rsx! {
        div { class: "cms-menu",
            button { r#type: "button", class: if text.is_empty() { "cms-icon" } else { "action" },
                aria_label: if text.is_empty() { Some(label.clone()) } else { None },
                aria_haspopup: "menu", aria_expanded: open().to_string(),
                onclick: move |_| open.toggle(),
                {icon.draw()}
                if !text.is_empty() { "{text}" }
            }
            if open() {
                div { class: "cms-backdrop", onclick: move |_| open.set(false) }
                MenuList { label: label.clone(), {children} }
            }
        }
    }
}

#[component]
fn MenuList(label: String, children: Element) -> Element {
    let MenuOpen(mut open) = use_context();
    use_returning_focus();
    rsx! {
        div { class: "cms-menu-list", role: "menu", aria_label: label,
            onmounted: move |event: MountedEvent| {
                let first = event.downcast::<web_sys::Element>()
                    .and_then(|menu| menu.query_selector("button:not([disabled])").ok().flatten())
                    .and_then(|item| item.dyn_into::<HtmlElement>().ok());
                if let Some(first) = first { focus(&first); }
            },
            onkeydown: move |event| {
                if matches!(event.key(), Key::Escape | Key::Tab) {
                    event.stop_propagation();
                    event.prevent_default();
                    open.set(false);
                } else if step_focus(&event) {
                    event.prevent_default();
                }
            },
            {children}
        }
    }
}

#[component]
pub(super) fn MenuItem(
    #[props(default)] disabled: bool,
    #[props(default)] danger: bool,
    onclick: EventHandler<()>,
    children: Element,
) -> Element {
    let MenuOpen(mut open) = use_context();
    rsx! {
        button { r#type: "button", role: "menuitem", tabindex: "-1", class: if danger { "danger" }, disabled,
            onclick: move |_| { open.set(false); onclick.call(()); },
            {children}
        }
    }
}

#[component]
pub(super) fn NumberInput(
    id: String,
    label: String,
    #[props(default)] help: String,
    value: Option<f64>,
    min: f64,
    max: Option<f64>,
    #[props(default = 1.0)] step: f64,
    placeholder: String,
    on_change: EventHandler<Option<f64>>,
) -> Element {
    let read = move |text: &str| {
        text.trim()
            .parse::<f64>()
            .ok()
            .filter(|number| number.is_finite())
            .map(|number| if step == 1.0 { number.trunc() } else { number })
    };
    let mut typed = use_signal(String::new);
    let shown = if read(&typed.read()) == value {
        typed()
    } else {
        value.map(|value| value.to_string()).unwrap_or_default()
    };
    rsx! {
        div { class: "field",
            label { r#for: id.clone(), "{label}" }
            if !help.is_empty() { p { id: "{id}-help", class: "muted", "{help}" } }
            input { id: id.clone(), r#type: "number", min, max, step: if step == 1.0 { "1" } else { "any" }, placeholder,
                aria_describedby: (!help.is_empty()).then(|| format!("{id}-help")),
                value: shown,
                oninput: move |event| {
                    typed.set(event.value());
                    on_change.call(read(&event.value()));
                },
            }
        }
    }
}

#[component]
pub(super) fn Nothing(
    title: String,
    description: Option<String>,
    child: Option<Element>,
) -> Element {
    rsx! { div { class: "cms-empty", EmptyState { title, description, child } } }
}
